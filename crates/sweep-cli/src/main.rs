use std::time::Duration;

mod mcp;

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use sweep_actions::config::{Config, GB};
use sweep_actions::{Entry, Outcome, State, Trigger, cache, daemon, journal, quarantine, session_end};
use sweep_core::{Action, Candidate, ScanConfig, Verdict};

/// How long `scan` reuses the saved report.
const CACHE_MAX_AGE: Duration = Duration::from_secs(15 * 60);

#[derive(Parser)]
#[command(name = "sweep", version, about = "Reclaim disk space left by dev tools and AI agents")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// List cleanup candidates. Read-only: nothing is deleted.
    Scan {
        #[arg(long)]
        json: bool,
        /// Ignore the cached report and walk the disk again.
        #[arg(long)]
        fresh: bool,
    },
    /// Clean every candidate with a `safe` verdict, plus the `review` ones named with --approve.
    /// Shows the plan unless --apply is given.
    Clean {
        #[arg(long)]
        apply: bool,
        /// Also clean the `review` candidate with exactly this label, as the dry run prints it
        /// (repeatable, case-insensitive). `keep` candidates and manual-only ones are never included.
        #[arg(long, value_name = "LABEL")]
        approve: Vec<String>,
    },
    /// Show what sweep did, manual and automatic runs alike.
    History {
        #[arg(long)]
        json: bool,
        /// Number of most recent entries to show.
        #[arg(short, long, default_value_t = 50)]
        limit: usize,
        /// Show only the entries of this run.
        #[arg(long, value_name = "RUN_ID")]
        run: Option<String>,
    },
    /// Background loop: scan on a schedule, clean safe items if `auto_clean` is on, expire the quarantine.
    Daemon {
        /// Run a single pass and exit.
        #[arg(long)]
        once: bool,
    },
    /// List agent processes whose launcher is gone, with the memory they hold. Read-only.
    Ps {
        #[arg(long)]
        json: bool,
    },
    /// Serve read-only tools to an AI agent over MCP (stdio). Agents can look, never clean.
    Mcp,
    /// Print a low-disk warning for a Claude Code SessionStart hook. Read-only and instant.
    Hook,
    /// For a Claude Code SessionEnd hook: reads the hook input on stdin and, when the session is
    /// really ending, starts the removal of its worktree in the background. Prints nothing.
    SessionEnd,
    /// Remove the linked worktree holding DIR once every gate passes. Started by `session-end`.
    #[command(hide = true)]
    Reap { dir: std::path::PathBuf },
    /// Print how to register the MCP server, the session hook and the background task. Changes nothing.
    Install,
    /// Print the settings in use and where they are stored.
    Config,
    /// Put back everything a run moved to quarantine.
    Undo { run_id: String },
    /// Permanently delete quarantined items: those older than --days, or one run with --run.
    /// This is what frees their space.
    Purge {
        /// Defaults to `quarantine_days` from the settings.
        #[arg(long)]
        days: Option<u64>,
        /// Delete this run now, whatever its age.
        #[arg(long, value_name = "RUN_ID", conflicts_with = "days")]
        run: Option<String>,
    },
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    match cli.command {
        Command::Scan { json, fresh } => {
            let max_age = if fresh { Duration::ZERO } else { CACHE_MAX_AGE };
            let report = cache::scan_cached(&state()?, &config()?, max_age)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                print_candidates(&report.candidates);
                let total = |v: Verdict| human(report.candidates.iter().filter(|c| c.verdict == v).map(|c| c.bytes).sum());
                println!(
                    "\nsafe {} · review {} · keep {} · scanned {} in {:.1} s",
                    total(Verdict::Safe),
                    total(Verdict::Review),
                    total(Verdict::Keep),
                    utc(report.scanned_at_ms),
                    report.elapsed_ms as f64 / 1000.0
                );
            }
        }
        Command::Clean { apply, approve } => {
            let scan_config = config()?;
            let state = state()?;
            // Taken before the scan, which takes minutes: a daemon pass in progress is reported at once.
            let mut lock = if apply { Some(state.lock()?) } else { None };
            // Never the cached report: acting on a stale one could remove something that changed since.
            let report = sweep_core::scan(&scan_config);
            let plan = sweep_actions::plan(&report.candidates, &approve);
            let Some(lock) = lock.as_mut() else {
                print_candidates(&plan.iter().map(|c| (*c).clone()).collect::<Vec<_>>());
                println!("\nDry run: nothing was changed. Re-run with --apply to clean these {} item(s).", plan.len());
                let approvable: Vec<&Candidate> = report
                    .candidates
                    .iter()
                    .filter(|c| c.verdict == Verdict::Review && !matches!(c.action, Action::Manual { .. }))
                    .filter(|c| !plan.iter().any(|planned| std::ptr::eq(*planned, *c)))
                    .collect();
                if !approvable.is_empty() {
                    println!("\nNeeds review. To include one, add its exact label:");
                    for c in approvable {
                        println!("  --approve \"{}\"  ({}, {})", c.label, human(c.bytes), c.reason);
                    }
                }
                return Ok(());
            };
            let (run_id, entries) = sweep_actions::apply_with_lock(lock, &state, &scan_config, &plan, Trigger::Manual, &approve)?;
            print_entries(&entries);
            // The scan above is the freshest there is: saved, `scan` and the MCP server stop
            // listing what this run removed.
            let mut report = report;
            cache::save_after_run(&state, &mut report, &entries)?;
            let done = |quarantined: bool| -> u64 {
                let matches = |e: &&Entry| e.outcome == Outcome::Done && e.quarantined_at.is_some() == quarantined;
                entries.iter().filter(matches).map(|e| e.bytes).sum()
            };
            println!(
                "\nrun {run_id} · quarantined {} (still on disk until purged; undo with: sweep undo {run_id}, free it now with: sweep purge --run {run_id}) · freed {}",
                human(done(true)),
                human(done(false))
            );
        }
        Command::History { json, limit, run } => {
            let recent = history(&journal::read_all(&state()?)?, run.as_deref(), limit);
            if json {
                println!("{}", serde_json::to_string_pretty(&recent)?);
            } else {
                print_entries(&recent);
            }
        }
        Command::Daemon { once } => loop {
            // A failed pass (state dir briefly unavailable, a manual run holding the lock) must not
            // end a process meant to run unattended for weeks; the next interval tries again.
            let interval = match daemon_pass() {
                Ok(minutes) => minutes,
                Err(e) if once => return Err(e),
                Err(e) => {
                    eprintln!("{}  pass failed, retrying next interval: {e:#}", utc(sweep_actions::now_millis()));
                    Config::default().scan_interval_minutes
                }
            };
            if once {
                break;
            }
            std::thread::sleep(Duration::from_secs(interval.saturating_mul(60)));
        },
        Command::Ps { json } => {
            let found = sweep_core::processes::leftovers().context("could not read the process table")?;
            if json {
                println!("{}", serde_json::to_string_pretty(&found)?);
            } else {
                for l in &found {
                    println!("{:>9}  PID {:<6}  {:<14}  up {:>4} h  {}", human(l.memory_bytes), l.pid, l.name, l.age_secs / 3600, l.reason);
                    println!("{:>20}{}", "", l.command);
                }
                println!("\n{} leftover process(es) holding {}", found.len(), human(found.iter().map(|l| l.memory_bytes).sum()));
            }
        }
        Command::Mcp => mcp::serve(&state()?, &config()?)?,
        Command::Hook => {
            // Silent unless space is actually low: a hook that talks on every session start is noise.
            if let Some(free) = low_free_space() {
                println!(
                    "Disk space is low: {} free. Avoid creating large caches or extra worktrees, and tell the user they can run `sweep clean` to review what is reclaimable.",
                    human(free)
                );
            }
        }
        // Every failure is silent: a hook that errors only adds noise to the end of a session.
        Command::SessionEnd => {
            let _ = start_reaper();
        }
        Command::Reap { dir } => {
            let entries = session_end::reap(&state()?, &config()?, &dir)?;
            print_entries(&entries);
        }
        Command::Install => {
            let exe = std::env::current_exe()?;
            let exe = exe.display();
            println!("sweep changes nothing on its own. Run the lines you want.\n");
            println!("# MCP server for Claude Code (read-only tools)\nclaude mcp add sweep -- \"{exe}\" mcp\n");
            println!("# Low-disk warning at session start: add to the hooks section of your Claude Code settings\n{{ \"hooks\": {{ \"SessionStart\": [{{ \"hooks\": [{{ \"type\": \"command\", \"command\": \"\\\"{}\\\" hook\" }}] }}] }} }}\n", exe.to_string().replace('\\', "\\\\"));
            println!("# Optional: when a session ends, remove its worktree if every gate passes (clean, commits kept elsewhere, unused).\n# This one changes the disk, journaled like any clean: add it only if you want that.\n{{ \"hooks\": {{ \"SessionEnd\": [{{ \"hooks\": [{{ \"type\": \"command\", \"command\": \"\\\"{}\\\" session-end\", \"timeout\": 10 }}] }}] }} }}\n", exe.to_string().replace('\\', "\\\\"));
            let (switch, place) = startup_switch(std::env::consts::OS);
            println!("# Background scans: the Sweep desktop app runs them from the {place} and never opens a terminal.\n# To start it at logon, open the app, go to Settings and turn on \"{switch}\".");
        }
        Command::Config => {
            let state = state()?;
            println!("{}", state.root.join("config.toml").display());
            println!("{}", serde_json::to_string_pretty(&Config::load(&state)?)?);
        }
        Command::Undo { run_id } => {
            let entries = quarantine::restore(&state()?, &run_id)?;
            print_entries(&entries);
            let restored = entries.iter().filter(|e| e.outcome == Outcome::Restored).count();
            println!("\nrestored {restored} item(s) · {} left in quarantine", entries.len() - restored);
        }
        Command::Purge { days, run } => {
            let state = state()?;
            let purged = match (run, days) {
                (Some(run_id), _) => quarantine::purge_run(&state, &run_id, Trigger::Manual)?,
                (None, Some(days)) => quarantine::purge(&state, Duration::from_secs(days.saturating_mul(86_400)), Trigger::Manual)?,
                (None, None) => quarantine::purge(&state, quarantine::retention(&Config::load(&state)?, false), Trigger::Manual)?,
            };
            print_entries(&purged)
        }
    }
    Ok(())
}

/// One daemon pass. Returns the minutes to wait before the next one.
fn daemon_pass() -> Result<u64> {
    let state = state()?;
    // Reloaded every pass so a settings change applies without restarting the daemon.
    let settings = Config::load(&state)?;
    let status = daemon::tick(&state, &config()?, &settings)?;
    println!(
        "{}  free {}  safe {}  review {}  cleaned {} item(s)  quarantined {}  freed {}  purged {} run(s){}",
        utc(status.at_ms),
        status.free_bytes.map_or("unknown".into(), human),
        human(status.safe_bytes),
        human(status.review_bytes),
        status.cleaned_items,
        human(status.quarantined_bytes),
        human(status.freed_bytes),
        status.purged_runs,
        if status.low_space_alert { "  LOW SPACE" } else { "" }
    );
    Ok(settings.scan_interval_minutes)
}

/// Free space on the home volume when it is under the alert threshold. Every failure (invalid
/// config.toml, unreadable state, unknown volume) reads as "nothing to say": a session hook
/// that errors would break the start of every session.
fn low_free_space() -> Option<u64> {
    let settings = Config::load(&State::from_env()?).ok()?;
    let free = sweep_core::disk::free_bytes(&ScanConfig::from_env()?.home)?;
    (free < settings.alert_free_gb.saturating_mul(GB)).then_some(free)
}

/// Claude Code gives SessionEnd hooks 1.5 s and does not wait for the session's own exit, so the
/// removal runs in a detached process that waits for the worktree to be released.
fn start_reaper() -> Result<()> {
    let mut raw = String::new();
    std::io::Read::read_to_string(&mut std::io::stdin(), &mut raw)?;
    let input: serde_json::Value = serde_json::from_str(&raw)?;
    // The folder the session was started in, not the hook's `cwd`: a session started in the main
    // repository can `cd` into another session's worktree, which must not lose its age gate.
    let (Some(project), Some(reason)) = (std::env::var_os("CLAUDE_PROJECT_DIR"), input["reason"].as_str()) else {
        return Ok(());
    };
    if !session_end::ends_session(reason) {
        return Ok(());
    }
    let state = state()?;
    std::fs::create_dir_all(&state.root)?;
    let exe = std::env::current_exe()?;
    let spawn = |breakaway: bool| {
        sweep_core::process::background(&exe, breakaway)
            .arg("reap")
            .arg(&project)
            // Outside every repository, so that the reaper itself never holds the worktree.
            .current_dir(&state.root)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
    };
    spawn(true).or_else(|_| spawn(false))?;
    Ok(())
}

fn config() -> Result<ScanConfig> {
    let mut scan = ScanConfig::from_env().context("could not locate the user profile directories")?;
    Config::load(&state()?)?.apply_to(&mut scan);
    Ok(scan)
}

fn state() -> Result<State> {
    State::from_env().context("could not locate the state directory")
}

fn print_candidates(candidates: &[Candidate]) {
    for c in candidates {
        println!("{}", candidate_lines(c));
    }
}

fn candidate_lines(c: &Candidate) -> String {
    let verdict = match c.verdict {
        Verdict::Safe => "safe",
        Verdict::Review => "review",
        Verdict::Keep => "keep",
    };
    let bound = if c.exact { " " } else { "≤" };
    let mut lines = format!("{bound}{:>9}  {verdict:<6}  {}  —  {}\n{:>20}{}", human(c.bytes), c.label, c.reason, "", c.path.display());
    // sweep never acts on these, so the hint is the only way the user learns what to do.
    if let Action::Manual { hint } = &c.action {
        lines.push_str(&format!("\n{:>20}by hand: {hint}", ""));
    }
    lines
}

/// The journal entries `history` shows: those of `run` when given, at most the last `limit`.
fn history(all: &[Entry], run: Option<&str>, limit: usize) -> Vec<Entry> {
    // An intent line is only worth showing when no result followed it, i.e. after a crash.
    let entries: Vec<Entry> = all
        .iter()
        .enumerate()
        .filter(|(i, e)| {
            e.outcome != Outcome::Pending || !all[i + 1..].iter().any(|later| later.run_id == e.run_id && later.path == e.path)
        })
        // Before the limit, so an older run is still found.
        .filter(|(_, e)| run.is_none_or(|id| e.run_id == id))
        .map(|(_, e)| e.clone())
        .collect();
    entries[entries.len().saturating_sub(limit)..].to_vec()
}

fn print_entries(entries: &[Entry]) {
    if entries.is_empty() {
        println!("Nothing to show.");
    }
    for e in entries {
        let trigger = match e.trigger {
            Trigger::Manual => "manual",
            Trigger::Daemon => "daemon",
            Trigger::Session => "session",
        };
        let outcome = match &e.outcome {
            Outcome::Pending => "pending (no result recorded yet)".to_owned(),
            // A quarantined item still takes its space; only the other actions release it.
            Outcome::Done if e.quarantined_at.is_some() => "quarantined".to_owned(),
            Outcome::Done => "freed".to_owned(),
            Outcome::Restored => "restored".to_owned(),
            Outcome::Purged => "purged".to_owned(),
            Outcome::Skipped { reason, .. } => format!("skipped: {reason}"),
            Outcome::Failed { error, .. } => format!("failed: {error}"),
        };
        println!(
            "{}  run {}  {trigger:<6}  {:<18}  {:>9}  {outcome}\n{:>20}{}",
            utc(e.at_ms),
            e.run_id,
            e.action,
            human(e.bytes),
            "",
            e.path.display()
        );
        if let Some(note) = &e.note {
            println!("{:>20}{note}", "");
        }
    }
}

/// The app's start-at-login switch as Settings names it on `os`, and where its icon lives.
fn startup_switch(os: &str) -> (&'static str, &'static str) {
    match os {
        "windows" => ("Start with Windows", "tray"),
        "macos" => ("Open at login", "menu bar"),
        _ => ("Start at login", "tray"),
    }
}

fn human(bytes: u64) -> String {
    const GB: f64 = 1024.0 * 1024.0 * 1024.0;
    let b = bytes as f64;
    const MB: f64 = 1024.0 * 1024.0;
    if b >= GB {
        format!("{:.1} GB", b / GB)
    } else if b >= MB {
        format!("{:.0} MB", b / MB)
    } else {
        format!("{:.0} KB", b / 1024.0)
    }
}

/// Civil-from-days conversion, so the CLI needs no date dependency for a UTC timestamp.
fn utc(ms: u64) -> String {
    let secs = ms / 1000;
    let (days, rem) = ((secs / 86_400) as i64, secs % 86_400);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let (d, m) = (doy - (153 * mp + 2) / 5 + 1, if mp < 10 { mp + 3 } else { mp - 9 });
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02} {:02}:{:02}Z", rem / 3600, rem % 3600 / 60)
}

#[cfg(test)]
mod tests {
    use clap::Parser;
    use sweep_actions::{Entry, Outcome, Trigger};
    use sweep_core::{Action, Candidate, Kind, Verdict};

    #[test]
    fn purge_takes_a_run_or_an_age_but_not_both() {
        let parse = |args: &[&str]| super::Cli::try_parse_from([&["sweep", "purge"], args].concat());
        assert!(parse(&[]).is_ok());
        assert!(parse(&["--days", "3"]).is_ok());
        assert!(parse(&["--run", "1796745900318"]).is_ok());
        assert!(parse(&["--run", "1796745900318", "--days", "3"]).is_err());
    }

    #[test]
    fn history_takes_a_run_and_a_limit() {
        let parse = |args: &[&str]| super::Cli::try_parse_from([&["sweep", "history"], args].concat());
        assert!(parse(&[]).is_ok());
        assert!(parse(&["--run", "1796745900318"]).is_ok());
        assert!(parse(&["--run", "1796745900318", "--limit", "5", "--json"]).is_ok());
        assert!(parse(&["--run"]).is_err());
    }

    fn entry(run_id: &str, path: &str, outcome: Outcome) -> Entry {
        Entry {
            at_ms: 0,
            run_id: run_id.into(),
            trigger: Trigger::Manual,
            label: "Cargo registry".into(),
            path: path.into(),
            action: "quarantine".into(),
            bytes: 1024,
            outcome,
            quarantined_at: None,
            note: None,
        }
    }

    #[test]
    fn history_keeps_one_run_before_the_limit_and_drops_answered_intents() {
        let all = vec![
            entry("1", "a", Outcome::Pending),
            entry("1", "a", Outcome::Done),
            entry("1", "b", Outcome::Pending),
            entry("2", "c", Outcome::Done),
            entry("2", "d", Outcome::Done),
        ];
        let paths = |entries: Vec<Entry>| entries.into_iter().map(|e| e.path.display().to_string()).collect::<Vec<_>>();
        // The answered intent for "a" goes; the one for "b" never got a result, so it stays.
        assert_eq!(paths(super::history(&all, Some("1"), 1)), ["b"]);
        assert_eq!(paths(super::history(&all, Some("1"), 50)), ["a", "b"]);
        assert_eq!(paths(super::history(&all, None, 2)), ["c", "d"]);
        assert_eq!(paths(super::history(&all, None, 50)), ["a", "b", "c", "d"]);
        assert!(super::history(&all, Some("3"), 50).is_empty());
    }

    #[test]
    fn prints_the_hint_under_manual_candidates_only() {
        let candidate = |action: Action| Candidate {
            kind: Kind::ToolCache,
            label: "Ollama models".into(),
            path: "/home/u/.ollama/models".into(),
            bytes: 2 * 1024 * 1024,
            exact: true,
            verdict: Verdict::Review,
            reason: "Models take long to download again.".into(),
            action,
            reason_text: None,
            hint_text: None,
        };
        let manual = super::candidate_lines(&candidate(Action::Manual { hint: "Run `ollama list`".into() }));
        assert_eq!(manual.lines().count(), 3);
        assert_eq!(manual.lines().last(), Some(format!("{:>20}by hand: Run `ollama list`", "").as_str()));
        assert_eq!(super::candidate_lines(&candidate(Action::QuarantinePath)).lines().count(), 2);
    }

    #[test]
    fn formats_sizes_under_one_megabyte_in_kilobytes() {
        assert_eq!(super::human(0), "0 KB");
        assert_eq!(super::human(1023), "1 KB");
        assert_eq!(super::human(1024 * 700), "700 KB");
        assert_eq!(super::human(1024 * 1024), "1 MB");
        assert_eq!(super::human(3 * 1024 * 1024 * 1024 / 2), "1.5 GB");
    }

    #[test]
    fn formats_utc_timestamps() {
        assert_eq!(super::utc(0), "1970-01-01 00:00Z");
        assert_eq!(super::utc(1_797_505_800_000), "2026-12-17 11:10Z");
    }

    #[test]
    fn install_names_the_startup_switch_of_each_os() {
        assert_eq!(super::startup_switch("windows"), ("Start with Windows", "tray"));
        assert_eq!(super::startup_switch("macos"), ("Open at login", "menu bar"));
        assert_eq!(super::startup_switch("linux"), ("Start at login", "tray"));
    }
}
