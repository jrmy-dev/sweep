use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use sweep_core::rules::git::git_command;
use sweep_core::rules::{builds, caches, worktrees};
use sweep_core::size::dir_size;
use sweep_core::candidate::Text;
use sweep_core::{Action, Candidate, ScanConfig, Verdict};

use crate::journal::{self, Entry, Outcome, Trigger};
use crate::{Lock, State, compact, now_millis, quarantine, tool};

/// Window in which a cleaner is not run again and a failed item is not retried.
pub(crate) const RETRY_AFTER_MS: u64 = 24 * 3600 * 1000;

/// Constant, so that the same skip on the next tick is recognised and not journaled again.
pub(crate) const OVER_BUDGET: &str = "larger than what is left of the automatic cleaning budget";

/// A `review` candidate the user named explicitly. `keep` is never overridable, and a `Manual`
/// action has nothing sweep could execute. The whole label must match: a fragment such as "e"
/// would approve nearly everything.
fn is_approved(candidate: &Candidate, approve: &[String]) -> bool {
    let label = candidate.label.to_lowercase();
    candidate.verdict == Verdict::Review
        && !matches!(candidate.action, Action::Manual { .. })
        && approve.iter().any(|a| a.trim().to_lowercase() == label)
}

/// Candidates whose deterministic checks all passed, plus the `review` ones whose label is in
/// `approve` (whole label, case-insensitive). Nothing else is ever cleaned.
pub fn plan<'a>(candidates: &'a [Candidate], approve: &[String]) -> Vec<&'a Candidate> {
    candidates.iter().filter(|c| c.verdict == Verdict::Safe || is_approved(c, approve)).collect()
}

/// Executes the plan and journals every item. Returns the run id and what happened.
pub fn apply(
    state: &State,
    config: &ScanConfig,
    candidates: &[&Candidate],
    trigger: Trigger,
    approve: &[String],
) -> io::Result<(String, Vec<Entry>)> {
    apply_with_lock(&mut state.lock()?, state, config, candidates, trigger, approve)
}

/// `apply` for a caller that took `state.lock()` itself, before scanning: a conflict with another
/// instance then fails at once instead of after a scan that takes minutes.
pub fn apply_with_lock(
    lock: &mut Lock,
    state: &State,
    config: &ScanConfig,
    candidates: &[&Candidate],
    trigger: Trigger,
    approve: &[String],
) -> io::Result<(String, Vec<Entry>)> {
    apply_locked(lock, state, config, candidates, trigger, approve, u64::MAX)
}

/// `budget` caps the bytes this run may quarantine or remove.
pub(crate) fn apply_locked(
    lock: &mut Lock,
    state: &State,
    config: &ScanConfig,
    candidates: &[&Candidate],
    trigger: Trigger,
    approve: &[String],
    budget: u64,
) -> io::Result<(String, Vec<Entry>)> {
    let cutoff = now_millis().saturating_sub(RETRY_AFTER_MS);
    let recent = journal::read_all(state)?.into_iter().filter(|e| e.at_ms >= cutoff).collect();
    let tool_path = tool::search_path(config.os, std::env::var_os("PATH"), &config.home);
    let mut run = Run { state, id: lock.next_run_id()?, trigger, recent, entries: Vec::new(), budget, tool_path, started_docker: false };
    // A disk is compacted last, once everything else has freed what it can inside it.
    let mut candidates = candidates.to_vec();
    candidates.sort_by_key(|c| c.action == Action::CompactDisk);
    for candidate in candidates {
        let approved = is_approved(candidate, approve);
        if candidate.verdict == Verdict::Safe || approved {
            execute(&mut run, config, candidate, approved)?;
        } else {
            let text = journal::wrapping("journal.not_safe", &candidate.reason, candidate.reason_text.as_ref());
            run.skip(candidate, format!("verdict is not safe: {}", candidate.reason), text)?;
        }
    }
    if run.started_docker
        && let Some(docker) = run.resolve("docker")
    {
        // Left running if it will not stop: nothing on disk depends on it, and the user can quit it.
        let _ = compact::desktop(&docker, &run.state.root, "stop");
    }
    Ok((run.id, run.entries))
}

/// One invocation of `apply`: what it journals and what it may still spend.
pub(crate) struct Run<'a> {
    pub state: &'a State,
    pub id: String,
    trigger: Trigger,
    /// Journal of the last 24 h, read once.
    recent: Vec<Entry>,
    /// Results only; intents go to the journal alone.
    pub(crate) entries: Vec<Entry>,
    pub budget: u64,
    /// Where tool cleaners are looked up.
    tool_path: Option<OsString>,
    /// Docker Desktop was stopped and this run started it for an approved prune: the run stops
    /// it again before it ends, and a compaction leaves it stopped.
    pub(crate) started_docker: bool,
}

impl<'a> Run<'a> {
    pub fn entry(&self, candidate: &Candidate, path: PathBuf, bytes: u64, outcome: Outcome) -> Entry {
        Entry {
            at_ms: now_millis(),
            run_id: self.id.clone(),
            trigger: self.trigger,
            label: candidate.label.clone(),
            path,
            action: action_name(&candidate.action).into(),
            bytes,
            outcome,
            quarantined_at: None,
            note: None,
        }
    }

    /// Reports a result. On automatic runs a skip or failure identical to one journaled in the last
    /// 24 h is returned but not written again: the daemon meets the same cooldown on every tick.
    pub fn record(&mut self, mut entry: Entry) -> io::Result<()> {
        entry.at_ms = now_millis();
        let repeated = self.trigger != Trigger::Manual
            && matches!(entry.outcome, Outcome::Skipped { .. } | Outcome::Failed { .. })
            && self.recent.iter().any(|e| e.path == entry.path && e.action == entry.action && e.outcome.same_result(&entry.outcome));
        if !repeated {
            journal::append(self.state, &entry)?;
        }
        self.entries.push(entry);
        Ok(())
    }

    /// Where `program` is on the search path this run was started with.
    pub(crate) fn resolve(&self, program: &str) -> Option<PathBuf> {
        self.tool_path.as_deref().and_then(|path| tool::resolve_on(program, path))
    }

    #[cfg(test)]
    pub(crate) fn for_test(state: &'a State, trigger: Trigger) -> Self {
        Self { state, id: "1".into(), trigger, recent: Vec::new(), entries: Vec::new(), budget: 0, tool_path: None, started_docker: false }
    }

    pub(crate) fn skip(&mut self, candidate: &Candidate, reason: String, text: impl Into<Option<Text>>) -> io::Result<()> {
        let entry = self.entry(candidate, candidate.path.clone(), 0, Outcome::Skipped { reason, reason_text: text.into() });
        self.record(entry)
    }

    fn recently(&self, path: &Path, matching: impl Fn(&Entry) -> bool) -> bool {
        self.recent.iter().any(|e| e.path == path && e.action != "restore" && matching(e))
    }

    /// Automatic runs leave alone what failed in the last 24 h. A manual run retries: the user
    /// may just have closed whatever held the file, and expects an answer either way.
    pub fn failed_recently(&self, path: &Path) -> bool {
        self.trigger != Trigger::Manual && self.recently(path, |e| matches!(e.outcome, Outcome::Failed { .. }))
    }
}

fn execute(run: &mut Run, config: &ScanConfig, candidate: &Candidate, approved: bool) -> io::Result<()> {
    match &candidate.action {
        Action::QuarantineStaleChildren { min_age_secs } => {
            quarantine::move_stale_children(run, candidate, Duration::from_secs(*min_age_secs))
        }
        Action::RunCommand { program, args } => {
            let start = |run: &Run| {
                let docker = run.resolve("docker").ok_or_else(|| "docker was not found on PATH".to_owned())?;
                compact::desktop(&docker, &run.state.root, "start")
            };
            if program == "docker" && !docker_ready(run, candidate, approved, &tool::docker_desktop_running, &start)? {
                return Ok(());
            }
            run_cleaner(run, candidate, program, args)
        }
        Action::GitWorktreeRemove { repo } => remove_worktree(run, config, candidate, repo, approved),
        // Never on a verdict alone: a person decides for each directory.
        Action::QuarantinePath if approved => quarantine_path(run, config, candidate),
        Action::QuarantinePath => run.skip(candidate, "needs an explicit approval".into(), Text::new("journal.needs_approval")),
        Action::QuarantineStale if approved => quarantine_stale(run, config, candidate, &tool::is_running),
        Action::QuarantineStale => run.skip(candidate, "needs an explicit approval".into(), Text::new("journal.needs_approval")),
        // It stops Docker and raises an administrator prompt: only for a person who asked for
        // it by name and is there to answer, never from a background pass.
        Action::CompactDisk if approved && run.trigger == Trigger::Manual => compact::run(run, config, candidate),
        Action::CompactDisk => run.skip(
            candidate,
            "needs an explicit approval, from a run started by hand".into(),
            Text::new("journal.needs_manual_approval"),
        ),
        Action::Manual { hint } => run.skip(candidate, hint.clone(), candidate.hint_text.clone()),
    }
}

/// Docker's prunes need its engine. A stopped Docker Desktop is started for them only in a run a
/// person started and approved this prune in, never from a background pass. False when the prune
/// must not go on, with the reason journaled.
fn docker_ready(
    run: &mut Run,
    candidate: &Candidate,
    approved: bool,
    running: &dyn Fn() -> Option<bool>,
    start: &dyn Fn(&Run) -> Result<(), String>,
) -> io::Result<bool> {
    // Elsewhere the prune runs as before, and fails on its own if the engine is down. A prune in
    // its cooldown is skipped by run_cleaner: Docker is not started for it.
    if !approved || run.trigger != Trigger::Manual || cleaner_ran_recently(run, candidate) {
        return Ok(true);
    }
    let not_started = |run: &mut Run, e: String| {
        let text = Text::new("journal.docker_not_started").with("error", &e);
        run.skip(candidate, format!("Docker Desktop did not start: {e}"), text).map(|()| false)
    };
    match running() {
        Some(true) => Ok(true),
        None => run.skip(candidate, "could not read the process table".into(), Text::new("journal.no_process_table")).map(|()| false),
        // Tried once per run: a second wait would only add minutes to a start that already failed.
        Some(false) if run.started_docker => not_started(run, "an earlier start in this run failed".into()),
        Some(false) => {
            // Set before the attempt: a start that timed out may still bring Docker up, and the
            // run must stop it again either way.
            run.started_docker = true;
            match start(run) {
                Ok(()) => Ok(true),
                Err(e) => not_started(run, e),
            }
        }
    }
}

/// A started run counts even if it failed or never reported back: the tool did its work or cannot.
/// By label as well: Docker's cleaners share one path, the data disk they all work in.
fn cleaner_ran_recently(run: &Run, candidate: &Candidate) -> bool {
    run.recently(&candidate.path, |e| {
        e.label == candidate.label && matches!(e.outcome, Outcome::Pending | Outcome::Done | Outcome::Failed { .. })
    })
}

/// Homebrew and python.org install only `pip3` on macOS, as some distributions do. The running
/// check and the journal still say `pip`, whose launchers include `pip3`.
fn cleaner_executable(run: &Run, program: &str) -> Option<PathBuf> {
    run.resolve(program).or_else(|| if program == "pip" { run.resolve("pip3") } else { None })
}

fn run_cleaner(run: &mut Run, candidate: &Candidate, program: &str, args: &[String]) -> io::Result<()> {
    if cleaner_ran_recently(run, candidate) {
        return run.skip(candidate, "this cleaner already ran in the last 24 h".into(), Text::new("journal.ran_recently"));
    }
    let Some(executable) = cleaner_executable(run, program) else {
        return run.skip(candidate, format!("{program} was not found on PATH"), Text::new("journal.not_on_path").with("tool", program));
    };
    // The budget does not gate a cleaner: a prune is all or nothing and frees only what nothing
    // references, so comparing the whole cache with the cap would leave a large one growing forever.
    // Measured before the check below, not after: sizing a cache takes minutes, time in which
    // the tool could start.
    let before = dir_size(&candidate.path);
    let running = if tool::locks_its_cache(program) { Some(false) } else { tool::is_running(program) };
    match running {
        Some(false) => {}
        Some(true) => return run.skip(candidate, format!("{program} is running"), Text::new("journal.tool_running").with("tool", program)),
        None => return run.skip(candidate, "could not read the process table".into(), Text::new("journal.no_process_table")),
    }
    let mut entry = run.entry(candidate, candidate.path.clone(), 0, Outcome::Pending);
    journal::append(run.state, &entry)?;
    entry.outcome = match tool::run(&executable, args, &run.state.root, tool::TIMEOUT, run.tool_path.as_deref()) {
        Ok(said) => {
            // The tool's own figure is kept next to the measured one, never instead of it.
            entry.note = Some(said).filter(|said| !said.is_empty()).map(|said| format!("{program}: {said}"));
            Outcome::Done
        }
        Err(failure) => Outcome::Failed { error: failure.error, error_text: failure.text },
    };
    // Measured rather than trusted: a prune frees only what nothing references, and what Docker
    // frees stays inside its virtual disk.
    entry.bytes = before.saturating_sub(dir_size(&candidate.path));
    run.budget = run.budget.saturating_sub(entry.bytes);
    run.record(entry)
}

fn remove_worktree(run: &mut Run, config: &ScanConfig, candidate: &Candidate, repo: &Path, approved: bool) -> io::Result<()> {
    // Git refusing a removal is stable until someone acts on the worktree; no point asking every tick.
    if run.failed_recently(&candidate.path) {
        return Ok(());
    }
    // Everything slow happens before the recheck, so that the removal follows it at once.
    let bytes = dir_size(&candidate.path);
    if bytes > run.budget {
        return run.skip(candidate, OVER_BUDGET.into(), Text::new("journal.over_budget"));
    }
    // The checkout cannot be restored, only recreated, and that needs the branch and commit.
    let Some(head) = worktrees::describe_head(&candidate.path) else {
        return run.skip(candidate, "could not read the branch and commit to journal".into(), Text::new("journal.no_head"));
    };
    let (verdict, reason, reason_text) = worktrees::recheck(repo, &candidate.path, config);
    // An approval covers what the user saw: `review`. A worktree that turned `keep` since is spared.
    if verdict != Verdict::Safe && !(approved && verdict == Verdict::Review) {
        let text = journal::wrapping("journal.no_longer_safe", &reason, Some(&reason_text));
        return run.skip(candidate, format!("no longer safe: {reason}"), text);
    }
    let mut entry = run.entry(candidate, candidate.path.clone(), bytes, Outcome::Pending);
    entry.note = Some(head);
    journal::append(run.state, &entry)?;
    // No `--force`: git itself refuses if anything uncommitted appeared since the recheck.
    // The branch is left in place, so the work stays reachable.
    let out = git_command(repo).args(["worktree", "remove"]).arg(&candidate.path).output();
    entry.outcome = match out {
        Ok(out) if out.status.success() => Outcome::Done,
        Ok(out) => Outcome::Failed { error: String::from_utf8_lossy(&out.stderr).trim().to_owned(), error_text: None },
        Err(e) => Outcome::failed(&e),
    };
    if entry.outcome == Outcome::Done {
        run.budget = run.budget.saturating_sub(entry.bytes);
    } else {
        entry.bytes = 0;
    }
    run.record(entry)
}

/// Moves the candidate's own directory into the quarantine as one item.
fn quarantine_path(run: &mut Run, config: &ScanConfig, candidate: &Candidate) -> io::Result<()> {
    // Everything slow happens before the recheck, so that the move follows it at once.
    let bytes = dir_size(&candidate.path);
    if bytes > run.budget {
        return run.skip(candidate, OVER_BUDGET.into(), Text::new("journal.over_budget"));
    }
    // Only `safe` passes: `review` here means a gate could not run, which no approval covers.
    let (verdict, reason) = builds::recheck(&candidate.path, config);
    if verdict != Verdict::Safe {
        let text = journal::wrapping("journal.no_longer_eligible", &reason, None);
        return run.skip(candidate, format!("no longer eligible: {reason}"), text);
    }
    // The recheck only passes names from a fixed ASCII list, so the conversion loses nothing.
    let name = candidate.path.file_name().unwrap_or_default().to_string_lossy();
    quarantine::move_into(run, candidate, candidate.path.clone(), &name, bytes)
}

/// Moves the idle entries of a tool or agent folder the user approved. `running` reads the
/// process table: `None` when it could not be read.
fn quarantine_stale(run: &mut Run, config: &ScanConfig, candidate: &Candidate, running: &dyn Fn(&str) -> Option<bool>) -> io::Result<()> {
    let Some(plan) = caches::quarantine_plan(config, &candidate.label, &candidate.path) else {
        return run.skip(candidate, "no rule covers this folder any more".into(), Text::new("journal.no_rule"));
    };
    for &program in plan.unless_running {
        match running(program) {
            Some(false) => {}
            Some(true) => return run.skip(candidate, format!("{program} is running"), Text::new("journal.tool_running").with("tool", program)),
            None => return run.skip(candidate, "could not read the process table".into(), Text::new("journal.no_process_table")),
        }
    }
    if let Err(e) = fs::read_dir(&candidate.path) {
        let entry = run.entry(candidate, candidate.path.clone(), 0, Outcome::failed(&e));
        return run.record(entry);
    }
    quarantine::move_items(run, candidate, plan.items())
}

fn action_name(action: &Action) -> &'static str {
    match action {
        Action::RunCommand { .. } => "run_tool_cleaner",
        Action::GitWorktreeRemove { .. } => "git_worktree_remove",
        Action::QuarantineStaleChildren { .. } | Action::QuarantinePath | Action::QuarantineStale => "quarantine",
        Action::CompactDisk => "compact_disk",
        Action::Manual { .. } => "manual",
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::{Path, PathBuf};

    use sweep_core::Kind;
    use sweep_core::sessions::Liveness;

    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("sweep-actions-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn config() -> ScanConfig {
        ScanConfig::from_env().unwrap()
    }

    fn candidate(path: PathBuf, verdict: Verdict) -> Candidate {
        Candidate {
            kind: Kind::Temp,
            label: "Fixture".into(),
            path,
            bytes: 0,
            exact: true,
            verdict,
            reason: String::new(),
            action: Action::QuarantineStaleChildren { min_age_secs: 0 },
            reason_text: None,
            hint_text: None,
        }
    }

    fn approve(label: &str) -> Vec<String> {
        vec![label.to_owned()]
    }

    #[test]
    fn quarantine_then_restore_then_purge() {
        let root = scratch("flow");
        let state = State { root: root.join("state") };
        let target = root.join("target");
        fs::create_dir_all(target.join("old-dir")).unwrap();
        fs::write(target.join("old-dir/a.bin"), [0u8; 64]).unwrap();
        fs::write(target.join("b.log"), [0u8; 36]).unwrap();

        let c = candidate(target.clone(), Verdict::Safe);
        let (run_id, entries) = apply(&state, &config(), &[&c], Trigger::Daemon, &[]).unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries.iter().map(|e| e.bytes).sum::<u64>(), 100);
        assert!(entries.iter().all(|e| e.outcome == Outcome::Done && e.trigger == Trigger::Daemon));
        assert_eq!(fs::read_dir(&target).unwrap().count(), 0);

        // Write-ahead: each move is preceded by its intent, naming both ends of the rename.
        let journal = journal::read_all(&state).unwrap();
        let outcomes: Vec<&Outcome> = journal.iter().map(|e| &e.outcome).collect();
        assert_eq!(outcomes, [&Outcome::Pending, &Outcome::Done, &Outcome::Pending, &Outcome::Done]);
        assert_eq!((&journal[0].path, &journal[0].quarantined_at), (&journal[1].path, &journal[1].quarantined_at));
        assert!(journal[0].quarantined_at.as_ref().unwrap().exists());

        let restored = quarantine::restore(&state, &run_id).unwrap();
        assert_eq!(restored.len(), 2);
        assert!(restored.iter().all(|e| e.outcome == Outcome::Restored));
        assert_eq!(fs::read(target.join("old-dir/a.bin")).unwrap().len(), 64);
        assert!(target.join("b.log").exists());

        let (run_id, _) = apply(&state, &config(), &[&c], Trigger::Manual, &[]).unwrap();
        assert!(quarantine::purge(&state, Duration::from_secs(3600), Trigger::Manual).unwrap().is_empty());
        let purged = quarantine::purge(&state, Duration::ZERO, Trigger::Manual).unwrap();
        assert!(purged.iter().any(|e| e.run_id == run_id && e.outcome == Outcome::Purged && e.bytes == 100));
        assert!(!state.quarantine_dir().join(&run_id).exists());

        // Every result has its intent line, hence twice the entries returned.
        assert_eq!(journal::read_all(&state).unwrap().len(), 2 * (2 + 2 + 2 + purged.len()));
        fs::remove_dir_all(&root).unwrap();
    }

    /// A scan configuration whose folders all lie under `root`.
    fn scratch_config(root: &Path) -> ScanConfig {
        ScanConfig {
            os: "windows",
            home: root.join("home"),
            local_app_data: root.join("local"),
            roaming_app_data: root.join("roaming"),
            repo_roots: Vec::new(),
            worktree_min_age: Duration::ZERO,
            temp_min_age: Duration::ZERO,
            transcript_min_age: Duration::ZERO,
            build_min_age: Duration::ZERO,
        }
    }

    fn stale_candidate(label: &str, path: PathBuf) -> Candidate {
        Candidate { kind: Kind::ToolCache, label: label.into(), action: Action::QuarantineStale, ..candidate(path, Verdict::Review) }
    }

    #[test]
    fn an_approved_stale_quarantine_moves_only_what_the_rule_picks_and_restores_it() {
        let root = scratch("stale-quarantine");
        let state = State { root: root.join("state") };
        let config = scratch_config(&root);
        let projects = config.home.join(".claude/projects");
        for (relative, len) in [("proj/a.jsonl", 30), ("proj/a/subagents/b.jsonl", 20), ("proj/memory/MEMORY.md", 900), ("proj/notes.txt", 5)] {
            let path = projects.join(relative);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, vec![0u8; len]).unwrap();
        }
        let c = stale_candidate("Claude Code session history", projects.clone());

        // Not approved: nothing moves, and the journal says why.
        let (_, entries) = apply(&state, &config, &[&c], Trigger::Manual, &[]).unwrap();
        assert!(matches!(&entries[0].outcome, Outcome::Skipped { reason_text: Some(t), .. } if t.key == "journal.not_safe"));
        assert!(projects.join("proj/a.jsonl").exists());

        let (run_id, entries) = apply(&state, &config, &[&c], Trigger::Manual, &approve("Claude Code session history")).unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries.iter().map(|e| e.bytes).sum::<u64>(), 50);
        assert!(entries.iter().all(|e| e.outcome == Outcome::Done && e.action == "quarantine"));
        // `memory` and loose files stay where they were.
        assert!(projects.join("proj/memory/MEMORY.md").exists() && projects.join("proj/notes.txt").exists());
        assert!(!projects.join("proj/a.jsonl").exists() && !projects.join("proj/a").exists());

        let journal: Vec<Entry> = journal::read_all(&state).unwrap().into_iter().filter(|e| e.run_id == run_id).collect();
        let outcomes: Vec<&Outcome> = journal.iter().map(|e| &e.outcome).collect();
        assert_eq!(outcomes, [&Outcome::Pending, &Outcome::Done, &Outcome::Pending, &Outcome::Done]);
        assert!(journal.iter().all(|e| e.label == "Claude Code session history" && e.quarantined_at.is_some()));

        let restored = quarantine::restore(&state, &run_id).unwrap();
        assert!(restored.iter().all(|e| e.outcome == Outcome::Restored));
        assert_eq!(fs::read(projects.join("proj/a/subagents/b.jsonl")).unwrap().len(), 20);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_stale_quarantine_waits_for_its_tool_and_for_a_readable_process_table() {
        let root = scratch("stale-gate");
        let state = State { root: root.join("state") };
        let config = scratch_config(&root);
        // No environment variable moves this folder, unlike the Gradle or Cargo homes.
        let storage = config.roaming_app_data.join("Code/User/workspaceStorage");
        let workspace = storage.join("abc");
        fs::create_dir_all(&workspace).unwrap();
        fs::write(workspace.join("state.vscdb"), [0u8; 10]).unwrap();
        // Older than the rule's 30 days, the folder's own time included.
        let old = std::time::SystemTime::now() - Duration::from_secs(40 * 86_400);
        for path in [workspace.join("state.vscdb"), workspace.clone()] {
            let mut options = fs::File::options();
            #[cfg(windows)]
            {
                use std::os::windows::fs::OpenOptionsExt;
                // FILE_FLAG_BACKUP_SEMANTICS: Windows refuses to open a directory without it.
                options.write(true).custom_flags(0x0200_0000);
            }
            #[cfg(not(windows))]
            if path.is_dir() {
                options.read(true);
            } else {
                options.write(true);
            }
            options.open(path).unwrap().set_modified(old).unwrap();
        }
        let c = stale_candidate("VS Code workspace storage", storage.clone());
        let attempt = |running: &dyn Fn(&str) -> Option<bool>| {
            let mut run = Run { budget: u64::MAX, ..Run::for_test(&state, Trigger::Manual) };
            quarantine_stale(&mut run, &config, &c, running).unwrap();
            run.entries
        };
        let skipped = |entries: &[Entry], key: &str| {
            entries.len() == 1 && matches!(&entries[0].outcome, Outcome::Skipped { reason_text: Some(t), .. } if t.key == key)
        };

        // Gate trips: the editor is open.
        let entries = attempt(&|program| Some(program == "code"));
        assert!(skipped(&entries, "journal.tool_running"), "{entries:?}");
        // Gate cannot run: an unreadable process table never reads as "not running".
        let entries = attempt(&|_| None);
        assert!(skipped(&entries, "journal.no_process_table"), "{entries:?}");
        assert!(workspace.join("state.vscdb").exists());
        let journaled = journal::read_all(&state).unwrap();
        assert_eq!(journaled.len(), 2);
        assert!(journaled.iter().all(|e| matches!(e.outcome, Outcome::Skipped { .. })));

        let entries = attempt(&|_| Some(false));
        assert_eq!((entries.len(), &entries[0].outcome, entries[0].bytes), (1, &Outcome::Done, 10));
        assert!(!workspace.exists());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn docker_is_started_for_a_prune_only_in_an_approved_run_started_by_hand() {
        let root = scratch("docker-start");
        let state = State { root: root.join("state") };
        let prune = Candidate { kind: Kind::VirtualDisk, label: "Docker unused images".into(), ..candidate(root.clone(), Verdict::Review) };
        let starts = std::cell::Cell::new(0);
        let start_ok = |_: &Run| {
            starts.set(starts.get() + 1);
            Ok(())
        };
        let ready = |trigger: Trigger, approved: bool, running: Option<bool>, start: &dyn Fn(&Run) -> Result<(), String>| {
            let mut run = Run::for_test(&state, trigger);
            let ready = docker_ready(&mut run, &prune, approved, &|| running, start).unwrap();
            (ready, run.started_docker, run.entries)
        };
        let fail = |_: &Run| -> Result<(), String> { Err("timed out".into()) };

        // Never from a background pass or without an approval: the prune runs as before.
        for (trigger, approved) in [(Trigger::Daemon, true), (Trigger::Session, true), (Trigger::Manual, false)] {
            assert!(ready(trigger, approved, Some(false), &start_ok).0);
        }
        assert_eq!(starts.get(), 0);
        // Already running: nothing to start.
        assert!(ready(Trigger::Manual, true, Some(true), &start_ok).0);
        assert_eq!(starts.get(), 0);
        // Stopped: started once, and remembered so that the run stops it again.
        let (go, started, entries) = ready(Trigger::Manual, true, Some(false), &start_ok);
        assert!(go && started && entries.is_empty());
        assert_eq!(starts.get(), 1);
        // Gate cannot run: an unreadable process table starts nothing.
        let (go, _, entries) = ready(Trigger::Manual, true, None, &start_ok);
        assert!(!go && matches!(&entries[0].outcome, Outcome::Skipped { reason_text: Some(t), .. } if t.key == "journal.no_process_table"));
        // A start that fails skips the prune, with the reason journaled, and still counts as
        // started: Docker may come up after the client gave up, and the run then stops it.
        let (go, started, entries) = ready(Trigger::Manual, true, Some(false), &fail);
        assert!(!go && started);
        assert!(matches!(&entries[0].outcome, Outcome::Skipped { reason_text: Some(t), .. } if t.key == "journal.docker_not_started"));
        assert_eq!(starts.get(), 1);
        assert_eq!(journal::read_all(&state).unwrap().len(), 2);

        // The second prune of a run whose start failed is skipped without a second attempt.
        let mut run = Run::for_test(&state, Trigger::Manual);
        assert!(!docker_ready(&mut run, &prune, true, &|| Some(false), &fail).unwrap());
        assert!(!docker_ready(&mut run, &prune, true, &|| Some(false), &start_ok).unwrap());
        assert_eq!(starts.get(), 1);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn docker_is_not_started_for_a_prune_in_its_cooldown() {
        let root = scratch("docker-cooldown");
        let state = State { root: root.join("state") };
        let prune = Candidate { kind: Kind::VirtualDisk, label: "Docker unused images".into(), ..candidate(root.clone(), Verdict::Review) };
        let mut run = Run::for_test(&state, Trigger::Manual);
        run.recent.push(run.entry(&prune, prune.path.clone(), 0, Outcome::Done));
        let started = std::cell::Cell::new(false);
        let start = |_: &Run| {
            started.set(true);
            Ok(())
        };
        // Let through to run_cleaner, which journals the cooldown; Docker stays stopped.
        assert!(docker_ready(&mut run, &prune, true, &|| Some(false), &start).unwrap());
        assert!(!started.get() && !run.started_docker && run.entries.is_empty());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_stale_quarantine_outside_its_rule_moves_nothing() {
        let root = scratch("stale-no-rule");
        let state = State { root: root.join("state") };
        let config = scratch_config(&root);
        let elsewhere = root.join("documents");
        fs::create_dir_all(&elsewhere).unwrap();
        fs::write(elsewhere.join("thesis.docx"), [0u8; 10]).unwrap();
        // A report edited to point a known label at another folder.
        let c = stale_candidate("Puppeteer browsers", elsewhere.clone());
        let (_, entries) = apply(&state, &config, &[&c], Trigger::Manual, &approve("Puppeteer browsers")).unwrap();
        assert!(matches!(&entries[0].outcome, Outcome::Skipped { reason_text: Some(t), .. } if t.key == "journal.no_rule"));
        assert!(elsewhere.join("thesis.docx").exists());
        assert_eq!(journal::read_all(&state).unwrap().len(), 1);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn session_folders_are_quarantined_one_by_one_and_restored() {
        let root = scratch("sessions");
        let state = State { root: root.join("state") };
        let target = root.join("target");
        fs::create_dir_all(target.join("claude/s/ended")).unwrap();
        fs::write(target.join("claude/s/ended/a.bin"), [0u8; 20]).unwrap();

        let c = candidate(target.clone(), Verdict::Safe);
        let (run_id, entries) = apply(&state, &config(), &[&c], Trigger::Manual, &[]).unwrap();
        // The session's own folder moves, not `claude` around it.
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].path, target.join("claude/s/ended"));
        assert!(target.join("claude/s").is_dir() && !target.join("claude/s/ended").exists());
        let journal = journal::read_all(&state).unwrap();
        assert_eq!(journal.iter().map(|e| &e.outcome).collect::<Vec<_>>(), [&Outcome::Pending, &Outcome::Done]);
        assert_eq!(journal[1].path, target.join("claude/s/ended"));

        let restored = quarantine::restore(&state, &run_id).unwrap();
        assert!(restored.iter().all(|e| e.outcome == Outcome::Restored));
        assert_eq!(fs::read(target.join("claude/s/ended/a.bin")).unwrap().len(), 20);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn restores_from_an_intent_left_by_a_crash_and_reads_past_garbage() {
        let root = scratch("crash");
        let state = State { root: root.join("state") };
        let target = root.join("target");
        let held = state.quarantine_dir().join("42").join("0-lost.txt");
        fs::create_dir_all(&target).unwrap();
        fs::create_dir_all(held.parent().unwrap()).unwrap();
        fs::write(&held, b"moved, result never written").unwrap();

        // The process died after the rename: only the intent made it to disk, followed by a torn
        // line and one with invalid UTF-8.
        let c = candidate(target.clone(), Verdict::Safe);
        let run = Run { state: &state, id: "42".into(), trigger: Trigger::Daemon, recent: Vec::new(), entries: Vec::new(), budget: 0, tool_path: None, started_docker: false };
        let mut intent = run.entry(&c, target.join("lost.txt"), 27, Outcome::Pending);
        intent.quarantined_at = Some(held.clone());
        journal::append(&state, &intent).unwrap();
        let mut raw = fs::read(state.journal_path()).unwrap();
        raw.extend_from_slice(b"{\"at_ms\":1,\"run_id\":\"42\",\"pa\n\xff\xfe not json \xc3\n");
        fs::write(state.journal_path(), raw).unwrap();
        intent.run_id = "43".into();
        journal::append(&state, &intent).unwrap();
        assert_eq!(journal::read_all(&state).unwrap().len(), 2);

        let restored = quarantine::restore(&state, "42").unwrap();
        assert_eq!(restored.len(), 1);
        assert_eq!(restored[0].outcome, Outcome::Restored);
        assert_eq!(fs::read(target.join("lost.txt")).unwrap(), b"moved, result never written");
        assert!(!held.exists());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn second_instance_fails_fast_and_run_ids_never_repeat() {
        let root = scratch("lock");
        let state = State { root: root.join("state") };
        let target = root.join("target");
        fs::create_dir_all(&target).unwrap();
        fs::write(target.join("keep.txt"), b"x").unwrap();
        let c = candidate(target.clone(), Verdict::Safe);

        let mut lock = state.lock().unwrap();
        let error = apply(&state, &config(), &[&c], Trigger::Manual, &[]).unwrap_err();
        let lock_file = state.root.join("sweep.lock");
        let message = format!("another sweep instance is running (lock held on {}); try again when it is done", lock_file.display());
        assert_eq!(error.to_string(), message);
        // Recognised by its type, not its words, and through `?` from every entry point.
        assert!(crate::is_locked(&error) && error.kind() == io::ErrorKind::WouldBlock);
        assert!(!crate::is_locked(&io::Error::new(io::ErrorKind::WouldBlock, message)));
        assert!(state.lock().is_err());
        assert!(quarantine::restore(&state, "1").is_err_and(|e| crate::is_locked(&e)));
        assert!(quarantine::purge(&state, Duration::ZERO, Trigger::Manual).is_err_and(|e| crate::is_locked(&e)));
        assert!(target.join("keep.txt").exists());
        assert!(journal::read_all(&state).unwrap().is_empty());

        // Far more ids than milliseconds elapse while generating them.
        let ids: Vec<u64> = (0..200).map(|_| lock.next_run_id().unwrap().parse().unwrap()).collect();
        assert!(ids.windows(2).all(|pair| pair[0] < pair[1]));
        drop(lock);

        // The counter outlives the lock holder, so a new process cannot reuse an id either.
        let (run_id, _) = apply(&state, &config(), &[&c], Trigger::Manual, &[]).unwrap();
        assert!(run_id.parse::<u64>().unwrap() > ids[199]);
        fs::remove_dir_all(&root).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn junctions_among_stale_children_are_left_alone() {
        let root = scratch("junction");
        let state = State { root: root.join("state") };
        let (target, elsewhere) = (root.join("target"), root.join("elsewhere"));
        fs::create_dir_all(&target).unwrap();
        fs::create_dir_all(&elsewhere).unwrap();
        fs::write(elsewhere.join("precious.txt"), b"data").unwrap();
        fs::write(target.join("plain.txt"), b"x").unwrap();
        let link = target.join("link");
        // A junction needs no privilege, unlike a symlink.
        let made = std::process::Command::new("cmd").args(["/C", "mklink", "/J"]).arg(&link).arg(&elsewhere).output().unwrap();
        assert!(made.status.success(), "{}", String::from_utf8_lossy(&made.stderr));

        let c = candidate(target.clone(), Verdict::Safe);
        let (_, entries) = apply(&state, &config(), &[&c], Trigger::Manual, &[]).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].path, target.join("plain.txt"));
        assert!(link.join("precious.txt").exists());
        assert!(journal::read_all(&state).unwrap().iter().all(|e| e.path != link));

        // Removing a junction with `remove_dir` drops the link only, never its target.
        fs::remove_dir(&link).unwrap();
        assert!(elsewhere.join("precious.txt").exists());
        fs::remove_dir_all(&root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn symlinks_among_stale_children_are_left_alone() {
        let root = scratch("symlink");
        let state = State { root: root.join("state") };
        let (target, elsewhere) = (root.join("target"), root.join("elsewhere"));
        fs::create_dir_all(&target).unwrap();
        fs::create_dir_all(&elsewhere).unwrap();
        fs::write(elsewhere.join("precious.txt"), b"data").unwrap();
        fs::write(target.join("plain.txt"), b"x").unwrap();
        let (link, file_link) = (target.join("link"), target.join("file-link"));
        std::os::unix::fs::symlink(&elsewhere, &link).unwrap();
        std::os::unix::fs::symlink(elsewhere.join("precious.txt"), &file_link).unwrap();

        let c = candidate(target.clone(), Verdict::Safe);
        let (_, entries) = apply(&state, &config(), &[&c], Trigger::Manual, &[]).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].path, target.join("plain.txt"));
        assert!(link.join("precious.txt").exists());
        assert!(fs::symlink_metadata(&file_link).unwrap().file_type().is_symlink());
        assert!(journal::read_all(&state).unwrap().iter().all(|e| e.path != link && e.path != file_link));
        fs::remove_dir_all(&root).unwrap();
    }

    /// Writes an executable `#!/bin/sh` stand-in for a tool.
    #[cfg(unix)]
    fn standin(dir: &Path, name: &str, body: &str) -> PathBuf {
        let path = dir.join(name);
        tool::write_executable(&path, &format!("#!/bin/sh\n{body}"));
        path
    }

    /// Takes write permission away from a folder until dropped, so that nothing in it can be
    /// renamed or deleted: what an open file does on Windows. Root ignores permissions, and CI
    /// runners do not run tests as root.
    #[cfg(unix)]
    struct ReadOnly(PathBuf);

    #[cfg(unix)]
    impl ReadOnly {
        fn new(dir: &Path) -> Self {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(dir, fs::Permissions::from_mode(0o555)).unwrap();
            Self(dir.to_path_buf())
        }
    }

    #[cfg(unix)]
    impl Drop for ReadOnly {
        fn drop(&mut self) {
            use std::os::unix::fs::PermissionsExt;
            // Before the test removes its folder, which a read-only folder would make fail.
            let _ = fs::set_permissions(&self.0, fs::Permissions::from_mode(0o755));
        }
    }

    #[test]
    fn approval_covers_named_review_candidates_only() {
        let root = scratch("approve");
        let state = State { root: root.join("state") };
        let dir = |name: &str| {
            let dir = root.join(name);
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join("file.txt"), b"x").unwrap();
            dir
        };
        let named = Candidate { label: "Claude Code session history".into(), ..candidate(dir("named"), Verdict::Review) };
        let other = Candidate { label: "Other review".into(), ..candidate(dir("other"), Verdict::Review) };
        let kept = Candidate { label: "Session history (kept)".into(), ..candidate(dir("kept"), Verdict::Keep) };
        let manual = Candidate {
            label: "Session history (manual)".into(),
            action: Action::Manual { hint: "by hand".into() },
            ..candidate(dir("manual"), Verdict::Review)
        };
        let all = [named.clone(), other.clone(), kept.clone(), manual.clone()];

        let planned = plan(&all, &approve(" CLAUDE CODE SESSION HISTORY "));
        assert_eq!(planned.iter().map(|c| c.label.as_str()).collect::<Vec<_>>(), ["Claude Code session history"]);
        // A fragment of a label approves nothing, however many labels contain it.
        for fragment in ["", "e", "session history", "Claude Code session history (kept)"] {
            assert!(plan(&all, &approve(fragment)).is_empty(), "{fragment}");
        }

        // `apply` re-derives the approval itself: being handed a candidate is not enough.
        let everything: Vec<&Candidate> = all.iter().collect();
        let (_, entries) = apply(&state, &config(), &everything, Trigger::Manual, &approve("claude code session history")).unwrap();
        let outcome = |c: &Candidate| &entries.iter().find(|e| e.label == c.label).unwrap().outcome;
        assert_eq!(outcome(&named), &Outcome::Done);
        assert!(!named.path.join("file.txt").exists());
        for untouched in [&other, &kept, &manual] {
            assert!(matches!(outcome(untouched), Outcome::Skipped { .. }));
            assert!(untouched.path.join("file.txt").exists());
        }
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn cleaner_cooldown_and_repeated_results_do_not_grow_the_journal() {
        let root = scratch("cooldown");
        let state = State { root: root.join("state") };
        let cache = root.join("cache");
        fs::create_dir_all(&cache).unwrap();
        // The program does not exist anywhere, so no path through this test can run a real cleaner.
        let action = Action::RunCommand { program: "sweep-test-no-such-tool".into(), args: Vec::new() };
        let c = Candidate { kind: Kind::ToolCache, action, ..candidate(cache.clone(), Verdict::Safe) };

        let (_, entries) = apply(&state, &config(), &[&c], Trigger::Daemon, &[]).unwrap();
        assert!(matches!(&entries[0].outcome, Outcome::Skipped { reason, .. } if reason.contains("not found on PATH")));
        apply(&state, &config(), &[&c], Trigger::Daemon, &[]).unwrap();
        assert_eq!(journal::read_all(&state).unwrap().len(), 1);

        let run = Run { state: &state, id: "1".into(), trigger: Trigger::Daemon, recent: Vec::new(), entries: Vec::new(), budget: 0, tool_path: None, started_docker: false };
        journal::append(&state, &run.entry(&c, cache.clone(), 0, Outcome::Done)).unwrap();
        let (_, entries) = apply(&state, &config(), &[&c], Trigger::Daemon, &[]).unwrap();
        assert!(matches!(&entries[0].outcome, Outcome::Skipped { reason, .. } if reason.contains("24 h")));

        // A move that failed in the last 24 h is neither retried nor journaled again.
        let target = root.join("target");
        fs::create_dir_all(&target).unwrap();
        fs::write(target.join("locked.txt"), b"x").unwrap();
        let t = candidate(target.clone(), Verdict::Safe);
        journal::append(&state, &run.entry(&t, target.join("locked.txt"), 0, Outcome::Failed { error: "in use".into(), error_text: None })).unwrap();
        let before = journal::read_all(&state).unwrap().len();
        let (_, entries) = apply(&state, &config(), &[&t], Trigger::Daemon, &[]).unwrap();
        assert!(entries.is_empty());
        assert!(target.join("locked.txt").exists());
        assert_eq!(journal::read_all(&state).unwrap().len(), before);
        // A manual run does retry it.
        let (_, entries) = apply(&state, &config(), &[&t], Trigger::Manual, &[]).unwrap();
        assert_eq!(entries[0].outcome, Outcome::Done);
        fs::remove_dir_all(&root).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn a_name_that_cannot_be_journaled_is_never_moved() {
        use std::os::windows::ffi::OsStringExt;

        let root = scratch("unicode");
        let state = State { root: root.join("state") };
        let target = root.join("target");
        fs::create_dir_all(&target).unwrap();
        // A lone surrogate: a legal NTFS name that has no UTF-8 form.
        let odd = target.join(std::ffi::OsString::from_wide(&[0x61, 0xD800]));
        fs::write(&odd, b"x").unwrap();

        let c = candidate(target.clone(), Verdict::Safe);
        let (_, entries) = apply(&state, &config(), &[&c], Trigger::Manual, &[]).unwrap();
        assert!(matches!(&entries[0].outcome, Outcome::Skipped { reason, .. } if reason.contains("Unicode")));
        assert!(odd.exists());
        assert_eq!(journal::read_all(&state).unwrap().len(), 1);
        fs::remove_dir_all(&root).unwrap();
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_name_that_cannot_be_journaled_is_never_moved() {
        use std::os::unix::ffi::OsStrExt;

        let root = scratch("unicode");
        let state = State { root: root.join("state") };
        let target = root.join("target");
        fs::create_dir_all(&target).unwrap();
        // Bytes that are not UTF-8: a legal Linux name (APFS refuses it) with no UTF-8 form.
        let odd = target.join(std::ffi::OsStr::from_bytes(b"bad\xff"));
        fs::write(&odd, b"x").unwrap();

        let c = candidate(target.clone(), Verdict::Safe);
        let (_, entries) = apply(&state, &config(), &[&c], Trigger::Manual, &[]).unwrap();
        assert!(matches!(&entries[0].outcome, Outcome::Skipped { reason, .. } if reason.contains("Unicode")));
        assert!(odd.exists());
        assert_eq!(journal::read_all(&state).unwrap().len(), 1);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn budget_limits_what_one_run_moves() {
        let root = scratch("budget");
        let state = State { root: root.join("state") };
        let target = root.join("target");
        fs::create_dir_all(&target).unwrap();
        for name in ["a", "b", "c"] {
            fs::write(target.join(name), [0u8; 40]).unwrap();
        }
        let c = candidate(target.clone(), Verdict::Safe);
        let mut lock = state.lock().unwrap();
        let (_, entries) = apply_locked(&mut lock, &state, &config(), &[&c], Trigger::Daemon, &[], 100).unwrap();
        let skipped = |e: &&Entry| matches!(&e.outcome, Outcome::Skipped { reason, .. } if reason == OVER_BUDGET);
        assert_eq!(entries.iter().filter(|e| e.outcome == Outcome::Done).count(), 2);
        assert_eq!(entries.iter().filter(skipped).count(), 1);
        assert_eq!(fs::read_dir(&target).unwrap().count(), 1);

        // What did not fit is journaled once, not on every pass that still cannot afford it.
        let journaled = || journal::read_all(&state).unwrap().iter().filter(skipped).count();
        assert_eq!(journaled(), 1);
        let (_, entries) = apply_locked(&mut lock, &state, &config(), &[&c], Trigger::Daemon, &[], 10).unwrap();
        assert_eq!(entries.iter().filter(skipped).count(), 1);
        assert_eq!(journaled(), 1);
        fs::remove_dir_all(&root).unwrap();
    }

    fn git(dir: &Path, args: &[&str]) -> String {
        // No background maintenance: on macOS a detached `git maintenance` briefly sits in the
        // repository after a commit, and the liveness gate rightly reads that as the repo in use.
        let identity = [
            "-c", "user.name=sweep", "-c", "user.email=sweep@example.invalid", "-c", "commit.gpgsign=false",
            "-c", "maintenance.auto=false", "-c", "gc.auto=0",
        ];
        let out = std::process::Command::new("git").arg("-C").arg(dir).args(identity).args(args).output().unwrap();
        assert!(out.status.success(), "git {args:?} failed: {}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8_lossy(&out.stdout).trim().to_owned()
    }

    #[test]
    fn worktree_removal_rechecks_first_and_journals_how_to_recreate_it() {
        let root = scratch("worktree");
        let state = State { root: root.join("state") };
        let repo = root.join("repo");
        fs::create_dir_all(&repo).unwrap();
        git(&repo, &["init", "-q", "-b", "main"]);
        fs::write(repo.join(".gitignore"), ".env\n.claude/\n").unwrap();
        git(&repo, &["add", "-A"]);
        git(&repo, &["commit", "-q", "-m", "init"]);
        // An empty home has no session registry, so the developer's own sessions cannot interfere.
        let config = ScanConfig { home: root.join("home"), worktree_min_age: Duration::ZERO, ..config() };
        let add = |path: PathBuf, branch: &str, verdict| {
            git(&repo, &["worktree", "add", "-q", "-b", branch, &path.to_string_lossy()]);
            Candidate {
                kind: Kind::Worktree,
                label: format!("Worktree {branch} (repo)"),
                action: Action::GitWorktreeRemove { repo: repo.clone() },
                ..candidate(path, verdict)
            }
        };
        let run = |c: &Candidate, approve: &[String]| apply(&state, &config, &[c], Trigger::Manual, approve).unwrap().1.remove(0);
        let skipped_for = |entry: &Entry, text: &str| matches!(&entry.outcome, Outcome::Skipped { reason, .. } if reason.contains(text));

        // Safe at scan time, dirty by the time it is applied.
        let agent = add(repo.join(".claude/worktrees/agent"), "agent", Verdict::Safe);
        let sha = git(&agent.path, &["rev-parse", "HEAD"]);
        fs::write(agent.path.join("notes.txt"), "wip").unwrap();
        let entry = run(&agent, &[]);
        assert!(skipped_for(&entry, "no longer safe: 1 uncommitted"), "{:?}", entry.outcome);
        assert!(agent.path.join("notes.txt").exists());

        fs::remove_file(agent.path.join("notes.txt")).unwrap();
        let entry = run(&agent, &[]);
        assert_eq!(entry.outcome, Outcome::Done);
        assert_eq!(entry.note.as_deref(), Some(format!("branch agent at {sha}").as_str()));
        assert!(!agent.path.exists());
        assert_eq!(git(&repo, &["rev-parse", "--verify", "agent"]), sha);

        // A worktree the user made is `review`: removed only when its whole label is approved.
        let feature = add(root.join("feature"), "feature", Verdict::Review);
        assert!(skipped_for(&run(&feature, &[]), "verdict is not safe"));
        assert!(skipped_for(&run(&feature, &approve("feature")), "verdict is not safe"));
        // An ignored file appearing after the approval has no other copy: the approval no longer holds.
        fs::write(feature.path.join(".env"), "SECRET=1").unwrap();
        let entry = run(&feature, &approve(&feature.label));
        assert!(skipped_for(&entry, "no longer safe: Ignored files that cannot be regenerated: .env"), "{:?}", entry.outcome);
        assert!(feature.path.join(".env").exists());

        fs::remove_file(feature.path.join(".env")).unwrap();
        // `~/.claude` without a session registry: the session gate cannot run, and an approval
        // given for "not in an agent-managed folder" does not cover that.
        fs::create_dir_all(config.home.join(".claude")).unwrap();
        let entry = run(&feature, &approve(&feature.label));
        assert!(skipped_for(&entry, "no longer safe: Could not read the Claude Code session registry"), "{:?}", entry.outcome);
        assert!(feature.path.exists());
        let journal = journal::read_all(&state).unwrap();
        assert!(!journal.iter().any(|e| e.path == feature.path && e.outcome == Outcome::Pending));
        fs::remove_dir_all(config.home.join(".claude")).unwrap();

        let entry = run(&feature, &approve("WORKTREE FEATURE (REPO)"));
        assert_eq!(entry.outcome, Outcome::Done);
        assert!(entry.note.unwrap().starts_with("branch feature at "));
        assert!(!feature.path.exists());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_worktree_whose_head_cannot_be_read_is_not_removed() {
        let root = scratch("worktree-head");
        let state = State { root: root.join("state") };
        let repo = root.join("repo");
        fs::create_dir_all(&repo).unwrap();
        git(&repo, &["init", "-q", "-b", "main"]);
        fs::write(repo.join("README"), "x").unwrap();
        git(&repo, &["add", "-A"]);
        git(&repo, &["commit", "-q", "-m", "init"]);
        let path = root.join("broken");
        git(&repo, &["worktree", "add", "-q", "-b", "broken", &path.to_string_lossy()]);
        // Without its gitdir, nothing records which branch and commit would recreate it.
        fs::write(path.join(".git"), format!("gitdir: {}\n", root.join("nowhere").display())).unwrap();
        let c = Candidate {
            kind: Kind::Worktree,
            label: "Worktree broken (repo)".into(),
            action: Action::GitWorktreeRemove { repo: repo.clone() },
            ..candidate(path.clone(), Verdict::Review)
        };
        // An empty home has no session registry, so the developer's own sessions cannot interfere.
        let config = ScanConfig { home: root.join("home"), worktree_min_age: Duration::ZERO, ..config() };

        let (_, entries) = apply(&state, &config, &[&c], Trigger::Manual, &approve(&c.label)).unwrap();
        let no_head = Some(Text::new("journal.no_head"));
        assert_eq!(entries[0].outcome, Outcome::Skipped { reason: "could not read the branch and commit to journal".into(), reason_text: no_head });
        assert!(path.join("README").exists());
        assert!(journal::read_all(&state).unwrap().iter().all(|e| e.outcome != Outcome::Pending));
        fs::remove_dir_all(&root).unwrap();
    }

    /// Moves the modification time of `path`, and of everything below it, `age` into the past.
    fn backdate(path: &Path, age: Duration) {
        if path.is_dir() {
            fs::read_dir(path).unwrap().for_each(|entry| backdate(&entry.unwrap().path(), age));
        }
        let mut options = fs::OpenOptions::new();
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            // FILE_FLAG_BACKUP_SEMANTICS: Windows refuses to open a directory without it.
            options.write(true).custom_flags(0x0200_0000);
        }
        #[cfg(not(windows))]
        options.read(true);
        options.open(path).unwrap().set_modified(std::time::SystemTime::now() - age).unwrap();
    }

    /// Every entry below `dir` with its content, to compare a directory across a round trip.
    fn tree(dir: &Path) -> Vec<(PathBuf, Option<Vec<u8>>)> {
        fn walk(dir: &Path, base: &Path, into: &mut Vec<(PathBuf, Option<Vec<u8>>)>) {
            for entry in fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                let content = if path.is_dir() { None } else { Some(fs::read(&path).unwrap()) };
                into.push((path.strip_prefix(base).unwrap().to_path_buf(), content));
                if path.is_dir() {
                    walk(&path, base, into);
                }
            }
        }
        let mut found = Vec::new();
        walk(dir, dir, &mut found);
        found.sort();
        found
    }

    /// A committed repository under `root` whose ignored `node_modules` was last written two days
    /// ago, with the candidate the scan reports for it. `root` is the only repository root and
    /// its empty home has no session registry, so the developer's own sessions cannot interfere.
    fn stale_build(root: &Path) -> (ScanConfig, Candidate) {
        let repo = root.join("repo");
        fs::create_dir_all(repo.join("node_modules/pkg/lib")).unwrap();
        fs::write(repo.join(".gitignore"), "node_modules/\n").unwrap();
        fs::write(repo.join("package.json"), "{}").unwrap();
        git(&repo, &["init", "-q", "-b", "main"]);
        git(&repo, &["add", "-A"]);
        git(&repo, &["commit", "-q", "-m", "init"]);
        fs::write(repo.join("node_modules/pkg/index.js"), b"module.exports = 1;\n").unwrap();
        fs::write(repo.join("node_modules/pkg/lib/data.bin"), [7u8; 300]).unwrap();
        backdate(&repo.join("node_modules"), Duration::from_secs(2 * 86_400));
        let config = ScanConfig { home: root.join("home"), repo_roots: vec![root.to_path_buf()], build_min_age: Duration::ZERO, ..config() };
        let mut found = builds::scan(&config, &Liveness::capture(&config.home));
        assert_eq!(found.len(), 1, "{found:?}");
        (config, found.remove(0))
    }

    #[test]
    fn an_approved_build_artifact_is_quarantined_whole_and_restored_identical() {
        let root = scratch("build-flow");
        let state = State { root: root.join("state") };
        let (config, c) = stale_build(&root);
        assert_eq!((c.verdict, &c.action, c.label.as_str()), (Verdict::Review, &Action::QuarantinePath, "node_modules (repo)"));
        let before = tree(&c.path);

        // Not named, or named by a fragment of its label: never moved.
        for approve in [Vec::new(), approve("node_modules")] {
            assert!(plan(std::slice::from_ref(&c), &approve).is_empty());
            let (_, entries) = apply(&state, &config, &[&c], Trigger::Manual, &approve).unwrap();
            assert!(matches!(&entries[0].outcome, Outcome::Skipped { reason, .. } if reason.starts_with("verdict is not safe")));
            assert_eq!(tree(&c.path), before);
        }
        assert!(!state.quarantine_dir().exists());

        let (run_id, entries) = apply(&state, &config, &[&c], Trigger::Manual, &approve("NODE_MODULES (REPO)")).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!((&entries[0].outcome, entries[0].bytes, entries[0].action.as_str()), (&Outcome::Done, c.bytes, "quarantine"));
        let held = entries[0].quarantined_at.clone().unwrap();
        assert!(held.starts_with(state.quarantine_dir().join(&run_id)));
        assert!(!c.path.exists());
        assert_eq!(tree(&held), before);
        // Write-ahead: the intent comes first and names both ends of the rename.
        let moves: Vec<Entry> = journal::read_all(&state).unwrap().into_iter().filter(|e| e.run_id == run_id).collect();
        assert_eq!(moves.iter().map(|e| &e.outcome).collect::<Vec<_>>(), [&Outcome::Pending, &Outcome::Done]);
        assert_eq!((&moves[0].path, moves[0].quarantined_at.as_ref()), (&c.path, Some(&held)));

        let restored = quarantine::restore(&state, &run_id).unwrap();
        assert_eq!(restored.iter().map(|e| &e.outcome).collect::<Vec<_>>(), [&Outcome::Restored]);
        assert_eq!(tree(&c.path), before);
        assert!(!held.exists());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn naming_the_label_of_a_keep_or_manual_candidate_moves_nothing() {
        let root = scratch("build-label");
        let state = State { root: root.join("state") };
        let (config, c) = stale_build(&root);
        let kept = Candidate { verdict: Verdict::Keep, ..c.clone() };
        let manual = Candidate { action: Action::Manual { hint: "by hand".into() }, ..c.clone() };
        // No rule reports this one; even so, a verdict alone must never move a directory.
        let safe = Candidate { verdict: Verdict::Safe, ..c.clone() };
        assert!(plan(&[kept.clone(), manual.clone()], &approve(&c.label)).is_empty());
        for (candidate, approve) in [(&kept, approve(&c.label)), (&manual, approve(&c.label)), (&safe, Vec::new()), (&safe, approve(&c.label))] {
            let (_, entries) = apply(&state, &config, &[candidate], Trigger::Manual, &approve).unwrap();
            assert!(matches!(entries[0].outcome, Outcome::Skipped { .. }), "{:?}", entries[0]);
            assert!(c.path.join("pkg/index.js").exists());
        }
        assert!(!state.quarantine_dir().exists());
        assert!(journal::read_all(&state).unwrap().iter().all(|e| e.outcome != Outcome::Pending));
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_build_artifact_is_rechecked_and_budgeted_before_it_moves() {
        let root = scratch("build-recheck");
        let state = State { root: root.join("state") };
        let (config, c) = stale_build(&root);
        let approved = approve(&c.label);
        let before = tree(&c.path);

        let mut lock = state.lock().unwrap();
        let (_, entries) = apply_locked(&mut lock, &state, &config, &[&c], Trigger::Manual, &approved, c.bytes - 1).unwrap();
        assert_eq!(entries[0].outcome, Outcome::Skipped { reason: OVER_BUDGET.into(), reason_text: Some(Text::new("journal.over_budget")) });
        drop(lock);

        // A session opened in the repository after the scan: the approval no longer holds.
        let sessions = config.home.join(".claude/sessions");
        fs::create_dir_all(&sessions).unwrap();
        let session = serde_json::json!({ "pid": std::process::id(), "cwd": root.join("repo") });
        fs::write(sessions.join("1.json"), session.to_string()).unwrap();
        let (_, entries) = apply(&state, &config, &[&c], Trigger::Manual, &approved).unwrap();
        assert!(matches!(&entries[0].outcome, Outcome::Skipped { reason, .. } if reason.starts_with("no longer eligible: Repository in use")), "{:?}", entries[0]);
        // A registry that cannot be read is a `review`, which is not a pass either.
        fs::write(sessions.join("1.json"), "{").unwrap();
        let (_, entries) = apply(&state, &config, &[&c], Trigger::Manual, &approved).unwrap();
        assert!(matches!(&entries[0].outcome, Outcome::Skipped { reason, .. } if reason.contains("session registry")), "{:?}", entries[0]);
        fs::remove_dir_all(config.home.join(".claude")).unwrap();

        // Git stopped ignoring it.
        fs::write(root.join("repo/.gitignore"), "").unwrap();
        let (_, entries) = apply(&state, &config, &[&c], Trigger::Manual, &approved).unwrap();
        assert!(matches!(&entries[0].outcome, Outcome::Skipped { reason, .. } if reason.contains("ignored")), "{:?}", entries[0]);

        assert_eq!(tree(&c.path), before);
        assert!(!state.quarantine_dir().exists());
        fs::remove_dir_all(&root).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn a_build_artifact_that_cannot_be_renamed_stays_in_place() {
        use std::os::windows::fs::OpenOptionsExt;

        let root = scratch("build-locked");
        let state = State { root: root.join("state") };
        let (config, c) = stale_build(&root);
        let before = tree(&c.path);
        // Opened without sharing: Windows refuses to rename a directory holding such a file.
        let held = fs::OpenOptions::new().read(true).share_mode(0).open(c.path.join("pkg/index.js")).unwrap();

        let (run_id, entries) = apply(&state, &config, &[&c], Trigger::Manual, &approve(&c.label)).unwrap();
        assert!(matches!(entries[0].outcome, Outcome::Failed { .. }), "{:?}", entries[0]);
        assert_eq!((entries[0].bytes, &entries[0].quarantined_at), (0, &None));
        // The intent was journaled, so the failure is on record next to it.
        assert_eq!(journal::read_all(&state).unwrap().len(), 2);
        assert!(quarantine::restore(&state, &run_id).unwrap().is_empty());
        drop(held);
        assert_eq!(tree(&c.path), before);

        let (_, entries) = apply(&state, &config, &[&c], Trigger::Manual, &approve(&c.label)).unwrap();
        assert_eq!(entries[0].outcome, Outcome::Done);
        fs::remove_dir_all(&root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_build_artifact_that_cannot_be_renamed_stays_in_place() {
        let root = scratch("build-locked");
        let state = State { root: root.join("state") };
        let (config, c) = stale_build(&root);
        let before = tree(&c.path);
        // Renaming an entry needs write permission on the folder that holds it.
        let held = ReadOnly::new(c.path.parent().unwrap());

        let (run_id, entries) = apply(&state, &config, &[&c], Trigger::Manual, &approve(&c.label)).unwrap();
        assert!(matches!(entries[0].outcome, Outcome::Failed { .. }), "{:?}", entries[0]);
        assert_eq!((entries[0].bytes, &entries[0].quarantined_at), (0, &None));
        // The intent was journaled, so the failure is on record next to it.
        assert_eq!(journal::read_all(&state).unwrap().len(), 2);
        assert!(quarantine::restore(&state, &run_id).unwrap().is_empty());
        drop(held);
        assert_eq!(tree(&c.path), before);

        let (_, entries) = apply(&state, &config, &[&c], Trigger::Manual, &approve(&c.label)).unwrap();
        assert_eq!(entries[0].outcome, Outcome::Done);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn restore_says_so_when_the_repository_is_gone() {
        let root = scratch("build-orphan");
        let state = State { root: root.join("state") };
        let (config, c) = stale_build(&root);
        let (run_id, entries) = apply(&state, &config, &[&c], Trigger::Manual, &approve(&c.label)).unwrap();
        let held = entries[0].quarantined_at.clone().unwrap();
        fs::remove_dir_all(root.join("repo")).unwrap();

        let restored = quarantine::restore(&state, &run_id).unwrap();
        assert!(matches!(&restored[0].outcome, Outcome::Failed { error, .. } if error.contains("no longer exists")), "{:?}", restored[0]);
        assert!(held.join("pkg/index.js").exists());
        assert!(!root.join("repo").exists());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn restore_leaves_an_item_whose_original_path_is_taken_again() {
        let root = scratch("restore-occupied");
        let state = State { root: root.join("state") };
        let target = root.join("target");
        fs::create_dir_all(&target).unwrap();
        fs::write(target.join("a.txt"), b"old").unwrap();
        let (run_id, entries) = apply(&state, &config(), &[&candidate(target.clone(), Verdict::Safe)], Trigger::Manual, &[]).unwrap();
        let held = entries[0].quarantined_at.clone().unwrap();
        fs::write(target.join("a.txt"), b"new").unwrap();

        let restored = quarantine::restore(&state, &run_id).unwrap();
        assert_eq!(restored.len(), 1);
        let exists_again = Outcome::Skipped { reason: "original path exists again".into(), reason_text: Some(Text::new("journal.path_exists")) };
        assert_eq!(restored[0].outcome, exists_again);
        assert_eq!(fs::read(target.join("a.txt")).unwrap(), b"new");
        assert_eq!(fs::read(&held).unwrap(), b"old");
        // Nothing was attempted, so no restore intent precedes the skip.
        let journal: Vec<(String, Outcome)> =
            journal::read_all(&state).unwrap().into_iter().filter(|e| e.run_id == run_id).map(|e| (e.action, e.outcome)).collect();
        let quarantine = |outcome| ("quarantine".to_owned(), outcome);
        let skipped = ("restore".to_owned(), exists_again);
        assert_eq!(journal, [quarantine(Outcome::Pending), quarantine(Outcome::Done), skipped]);
        fs::remove_dir_all(&root).unwrap();
    }

    /// The intent `delete_run` writes before deleting the run folder.
    fn purge_entry(state: &State, run_id: &str, outcome: Outcome) -> Entry {
        Entry {
            at_ms: now_millis(),
            run_id: run_id.into(),
            trigger: Trigger::Daemon,
            label: "Quarantine run".into(),
            path: state.quarantine_dir().join(run_id),
            action: "purge".into(),
            bytes: 100,
            outcome,
            quarantined_at: None,
            note: None,
        }
    }

    #[test]
    fn restore_leaves_a_run_whose_purge_was_interrupted_in_quarantine() {
        let root = scratch("restore-purge-crash");
        let state = State { root: root.join("state") };
        let target = root.join("target");
        fs::create_dir_all(target.join("old-dir")).unwrap();
        fs::write(target.join("old-dir/a.bin"), [0u8; 64]).unwrap();
        fs::write(target.join("old-dir/b.bin"), [0u8; 36]).unwrap();
        let (run_id, entries) = apply(&state, &config(), &[&candidate(target.clone(), Verdict::Safe)], Trigger::Manual, &[]).unwrap();
        let held = entries[0].quarantined_at.clone().unwrap();
        // The purge died after deleting one file of the item.
        journal::append(&state, &purge_entry(&state, &run_id, Outcome::Pending)).unwrap();
        fs::remove_file(held.join("a.bin")).unwrap();

        let interrupted = |e: &Entry| {
            e.action == "restore"
                && matches!(&e.outcome, Outcome::Skipped { reason, .. } if reason == "a purge of this run was interrupted, so this item may be incomplete; it stays in quarantine")
        };
        let restored = quarantine::restore(&state, &run_id).unwrap();
        assert_eq!(restored.len(), 1);
        assert!(interrupted(&restored[0]), "{:?}", restored[0]);
        assert_eq!(restored[0].quarantined_at.as_ref(), Some(&held));
        assert!(!target.join("old-dir").exists());
        assert!(held.join("b.bin").exists());

        // A purge that ended in a failure leaves the run just as uncertain.
        journal::append(&state, &purge_entry(&state, &run_id, Outcome::Failed { error: "in use".into(), error_text: None })).unwrap();
        assert!(interrupted(&quarantine::restore(&state, &run_id).unwrap()[0]));
        assert!(!target.join("old-dir").exists());

        // Every restore was a skip, never preceded by a restore intent.
        let restores: Vec<Entry> = journal::read_all(&state).unwrap().into_iter().filter(|e| e.action == "restore").collect();
        assert_eq!(restores.len(), 2);
        assert!(restores.iter().all(interrupted));
        fs::remove_dir_all(&root).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn a_failed_purge_reports_what_it_freed_and_its_run_is_not_restored() {
        use std::os::windows::fs::OpenOptionsExt;

        let root = scratch("restore-purge-failed");
        let state = State { root: root.join("state") };
        let target = root.join("target");
        fs::create_dir_all(target.join("old-dir")).unwrap();
        fs::write(target.join("old-dir/a.bin"), [0u8; 64]).unwrap();
        fs::write(target.join("old-dir/z.bin"), [0u8; 36]).unwrap();
        let (run_id, entries) = apply(&state, &config(), &[&candidate(target.clone(), Verdict::Safe)], Trigger::Manual, &[]).unwrap();
        let held = entries[0].quarantined_at.clone().unwrap();
        let run_dir = state.quarantine_dir().join(&run_id);
        // Opened without sharing, so this file cannot be deleted while the handle lives.
        let handle = fs::OpenOptions::new().read(true).share_mode(0).open(held.join("z.bin")).unwrap();

        let before = dir_size(&run_dir);
        let purged = quarantine::purge_run(&state, &run_id, Trigger::Manual).unwrap();
        assert!(matches!(purged[0].outcome, Outcome::Failed { .. }), "{:?}", purged[0]);
        assert_eq!(purged[0].bytes, before - dir_size(&run_dir));
        assert!(purged[0].bytes < before);
        drop(handle);

        let restored = quarantine::restore(&state, &run_id).unwrap();
        assert!(matches!(&restored[0].outcome, Outcome::Skipped { reason, .. } if reason.contains("purge of this run was interrupted")));
        assert!(!target.join("old-dir").exists());
        assert!(held.join("z.bin").exists());
        fs::remove_dir_all(&root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_failed_purge_reports_what_it_freed_and_its_run_is_not_restored() {
        let root = scratch("restore-purge-failed");
        let state = State { root: root.join("state") };
        let target = root.join("target");
        fs::create_dir_all(target.join("old-dir/locked")).unwrap();
        fs::write(target.join("old-dir/a.bin"), [0u8; 64]).unwrap();
        fs::write(target.join("old-dir/locked/z.bin"), [0u8; 36]).unwrap();
        let (run_id, entries) = apply(&state, &config(), &[&candidate(target.clone(), Verdict::Safe)], Trigger::Manual, &[]).unwrap();
        let held = entries[0].quarantined_at.clone().unwrap();
        let run_dir = state.quarantine_dir().join(&run_id);
        // Nothing in a read-only folder can be deleted, while `a.bin` next to it can.
        let guard = ReadOnly::new(&held.join("locked"));

        let before = dir_size(&run_dir);
        let purged = quarantine::purge_run(&state, &run_id, Trigger::Manual).unwrap();
        assert!(matches!(purged[0].outcome, Outcome::Failed { .. }), "{:?}", purged[0]);
        assert_eq!(purged[0].bytes, before - dir_size(&run_dir));
        assert!(purged[0].bytes < before);
        drop(guard);

        let restored = quarantine::restore(&state, &run_id).unwrap();
        assert!(matches!(&restored[0].outcome, Outcome::Skipped { reason, .. } if reason.contains("purge of this run was interrupted")));
        assert!(!target.join("old-dir").exists());
        assert!(held.join("locked/z.bin").exists());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn purge_run_deletes_that_run_and_nothing_else() {
        let root = scratch("purge-run");
        let state = State { root: root.join("state") };
        let item = |run: &str| state.quarantine_dir().join(run).join("0-node_modules/pkg/data.bin");
        for run in ["1000", "2000"] {
            fs::create_dir_all(item(run).parent().unwrap()).unwrap();
            fs::write(item(run), [0u8; 10]).unwrap();
        }
        fs::write(state.root.join("outside.txt"), b"x").unwrap();

        // Only a run id may name the folder handed to a recursive delete.
        for not_an_id in ["", "..", "../outside.txt", "1000/..", "1000\\..", "-1", "abc", " 1000"] {
            let error = quarantine::purge_run(&state, not_an_id, Trigger::Manual).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::InvalidInput, "{not_an_id:?}");
        }
        assert_eq!(quarantine::purge_run(&state, "3000", Trigger::Manual).unwrap_err().kind(), io::ErrorKind::NotFound);
        assert!(journal::read_all(&state).unwrap().is_empty());

        let purged = quarantine::purge_run(&state, "1000", Trigger::Manual).unwrap();
        assert_eq!(purged.len(), 1);
        assert_eq!((&purged[0].outcome, purged[0].bytes, purged[0].run_id.as_str()), (&Outcome::Purged, 10, "1000"));
        assert!(!state.quarantine_dir().join("1000").exists());
        assert!(item("2000").exists());
        assert!(state.root.join("outside.txt").exists());
        let journal = journal::read_all(&state).unwrap();
        assert_eq!(journal.iter().map(|e| &e.outcome).collect::<Vec<_>>(), [&Outcome::Pending, &Outcome::Purged]);
        assert!(journal.iter().all(|e| e.action == "purge" && e.path == state.quarantine_dir().join("1000")));

        let lock = state.lock().unwrap();
        assert!(quarantine::purge_run(&state, "2000", Trigger::Manual).is_err());
        assert!(item("2000").exists());
        drop(lock);
        fs::remove_dir_all(&root).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn purging_a_run_removes_the_junctions_inside_it_but_not_their_targets() {
        let root = scratch("purge-junction");
        let state = State { root: root.join("state") };
        // Joined one name at a time: `mklink` reads a forward slash as the start of an option.
        let (item, elsewhere) = (state.quarantine_dir().join("1000").join("0-node_modules"), root.join("elsewhere"));
        fs::create_dir_all(&item).unwrap();
        fs::create_dir_all(&elsewhere).unwrap();
        fs::write(elsewhere.join("precious.txt"), b"data").unwrap();
        // What a pnpm-style `node_modules` is full of. A junction needs no privilege, unlike a symlink.
        let made = std::process::Command::new("cmd").args(["/C", "mklink", "/J"]).arg(item.join("pkg")).arg(&elsewhere).output().unwrap();
        assert!(made.status.success(), "{}", String::from_utf8_lossy(&made.stderr));
        assert!(item.join("pkg/precious.txt").exists());

        let purged = quarantine::purge_run(&state, "1000", Trigger::Manual).unwrap();
        assert_eq!(purged[0].outcome, Outcome::Purged);
        assert!(!state.quarantine_dir().join("1000").exists());
        assert_eq!(fs::read(elsewhere.join("precious.txt")).unwrap(), b"data");
        fs::remove_dir_all(&root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn purging_a_run_removes_the_symlinks_inside_it_but_not_their_targets() {
        let root = scratch("purge-symlink");
        let state = State { root: root.join("state") };
        let (item, elsewhere) = (state.quarantine_dir().join("1000").join("0-node_modules"), root.join("elsewhere"));
        fs::create_dir_all(&item).unwrap();
        fs::create_dir_all(&elsewhere).unwrap();
        fs::write(elsewhere.join("precious.txt"), b"data").unwrap();
        // What a pnpm-style `node_modules` is full of.
        std::os::unix::fs::symlink(&elsewhere, item.join("pkg")).unwrap();
        std::os::unix::fs::symlink(elsewhere.join("precious.txt"), item.join("file")).unwrap();
        assert!(item.join("pkg/precious.txt").exists());

        let purged = quarantine::purge_run(&state, "1000", Trigger::Manual).unwrap();
        assert_eq!(purged[0].outcome, Outcome::Purged);
        assert!(!state.quarantine_dir().join("1000").exists());
        assert_eq!(fs::read(elsewhere.join("precious.txt")).unwrap(), b"data");
        fs::remove_dir_all(&root).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn a_cleaner_is_not_started_while_its_tool_runs() {
        let root = scratch("running");
        let state = State { root: root.join("state") };
        let (bin, live, cache) = (root.join("bin"), root.join("live"), root.join("cache"));
        for dir in [&bin, &live, &cache, &state.root] {
            fs::create_dir_all(dir).unwrap();
        }
        // A name no real tool has: the "cleaner" and the "running tool" are both scripts of this test.
        let program = format!("sweep-standin-{}", std::process::id());
        let marker = root.join("cleaned.txt");
        fs::write(bin.join(format!("{program}.cmd")), format!("@echo ran > \"{}\"\r\n", marker.display())).unwrap();
        fs::write(live.join(format!("{program}.cmd")), "@ping -n 30 127.0.0.1 > nul\r\n").unwrap();
        let action = Action::RunCommand { program: program.clone(), args: Vec::new() };
        let c = Candidate { kind: Kind::ToolCache, action, ..candidate(cache, Verdict::Safe) };
        let clean = || {
            let tool_path = Some(bin.clone().into_os_string());
            let mut run =
                Run { state: &state, id: "1".into(), trigger: Trigger::Manual, recent: Vec::new(), entries: Vec::new(), budget: 0, tool_path, started_docker: false };
            run_cleaner(&mut run, &c, &program, &[]).unwrap();
            run.entries.remove(0).outcome
        };
        let wait_until = |running: bool| {
            let deadline = std::time::Instant::now() + Duration::from_secs(20);
            while tool::is_running(&program) != Some(running) {
                assert!(std::time::Instant::now() < deadline, "stand-in never became running={running}");
                std::thread::sleep(Duration::from_millis(100));
            }
        };

        let mut standin = std::process::Command::new("cmd").arg("/C").arg(live.join(format!("{program}.cmd"))).spawn().unwrap();
        wait_until(true);
        let outcome = clean();
        tool::kill_tree(&mut standin);
        let running = Some(Text::new("journal.tool_running").with("tool", &program));
        assert_eq!(outcome, Outcome::Skipped { reason: format!("{program} is running"), reason_text: running });
        assert!(!marker.exists());

        // Same candidate once the tool is gone, with a budget of zero: the cap never blocks a cleaner.
        wait_until(false);
        assert_eq!(clean(), Outcome::Done);
        assert!(marker.exists());
        fs::remove_dir_all(&root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_cleaner_is_not_started_while_its_tool_runs() {
        use std::os::unix::process::CommandExt;

        let root = scratch("running");
        let state = State { root: root.join("state") };
        let (bin, live, cache) = (root.join("bin"), root.join("live"), root.join("cache"));
        for dir in [&bin, &live, &cache, &state.root] {
            fs::create_dir_all(dir).unwrap();
        }
        // A name no real tool has: the "cleaner" and the "running tool" are both scripts of this test.
        let program = format!("sweep-standin-{}", std::process::id());
        let marker = root.join("cleaned.txt");
        standin(&bin, &program, &format!("echo ran > '{}'\n", marker.display()));
        // Not `exec sleep`: the shell must stay, since it is the process that carries the script's
        // path in its command line (Linux cuts the process name to 15 characters, macOS says `sh`).
        let script = standin(&live, &program, "sleep 30\nexit 0\n");
        let action = Action::RunCommand { program: program.clone(), args: Vec::new() };
        let c = Candidate { kind: Kind::ToolCache, action, ..candidate(cache, Verdict::Safe) };
        let clean = || {
            let tool_path = Some(bin.clone().into_os_string());
            let mut run =
                Run { state: &state, id: "1".into(), trigger: Trigger::Manual, recent: Vec::new(), entries: Vec::new(), budget: 0, tool_path, started_docker: false };
            run_cleaner(&mut run, &c, &program, &[]).unwrap();
            run.entries.remove(0).outcome
        };
        let wait_until = |running: bool| {
            let deadline = std::time::Instant::now() + Duration::from_secs(20);
            while tool::is_running(&program) != Some(running) {
                assert!(std::time::Instant::now() < deadline, "stand-in never became running={running}");
                std::thread::sleep(Duration::from_millis(100));
            }
        };

        // Through `sh`, as the kernel would run it, and in a group of its own so that `kill_tree`
        // ends its `sleep` too.
        let mut tool_process = std::process::Command::new("/bin/sh").arg(&script).process_group(0).spawn().unwrap();
        wait_until(true);
        let outcome = clean();
        let alive = tool_process.try_wait();
        let seen = tool::is_running(&program);
        tool::kill_tree(&mut tool_process);
        let running = Some(Text::new("journal.tool_running").with("tool", &program));
        assert_eq!(outcome, Outcome::Skipped { reason: format!("{program} is running"), reason_text: running },
            "the stand-in was alive: {alive:?}, seen running afterwards: {seen:?}");
        assert!(!marker.exists());

        // Same candidate once the tool is gone, with a budget of zero: the cap never blocks a cleaner.
        wait_until(false);
        assert_eq!(clean(), Outcome::Done);
        assert!(marker.exists());
        fs::remove_dir_all(&root).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn cleaners_sharing_a_path_each_run_once_and_journal_what_the_tool_said() {
        let root = scratch("shared-path");
        let state = State { root: root.join("state") };
        let (bin, disk) = (root.join("bin"), root.join("disk"));
        for dir in [&bin, &disk, &state.root] {
            fs::create_dir_all(dir).unwrap();
        }
        fs::write(disk.join("data.vhdx"), [0u8; 64]).unwrap();
        // A name no real tool has: the "cleaner" is a script of this test.
        let program = format!("sweep-standin-shared-{}", std::process::id());
        fs::write(bin.join(format!("{program}.cmd")), "@echo deleted: sha256:0\r\n@echo Total reclaimed space: 5GB\r\n").unwrap();
        let cleaner = |label: &str| {
            let action = Action::RunCommand { program: program.clone(), args: Vec::new() };
            Candidate { kind: Kind::VirtualDisk, label: label.into(), action, ..candidate(disk.clone(), Verdict::Review) }
        };
        let clean = |c: &Candidate| {
            let (recent, tool_path) = (journal::read_all(&state).unwrap(), Some(bin.clone().into_os_string()));
            let mut run = Run { state: &state, id: "1".into(), trigger: Trigger::Manual, recent, entries: Vec::new(), budget: 0, tool_path, started_docker: false };
            run_cleaner(&mut run, c, &program, &[]).unwrap();
            run.entries.remove(0)
        };
        let (images, cache) = (cleaner("images"), cleaner("build cache"));

        // The file did not shrink: the tool's figure is a note, the measured one stays zero.
        let done = clean(&images);
        let said = format!("{program}: Total reclaimed space: 5GB");
        assert_eq!((&done.outcome, done.bytes, done.note.as_deref()), (&Outcome::Done, 0, Some(said.as_str())));
        // Same path, another label: its own cooldown.
        assert_eq!(clean(&cache).outcome, Outcome::Done);
        assert!(matches!(clean(&images).outcome, Outcome::Skipped { reason, .. } if reason.contains("24 h")));

        let journaled = journal::read_all(&state).unwrap();
        let noted: Vec<&str> = journaled.iter().filter(|e| e.outcome == Outcome::Done).map(|e| e.label.as_str()).collect();
        assert_eq!(noted, ["images", "build cache"]);
        assert!(journaled.iter().filter(|e| e.outcome == Outcome::Done).all(|e| e.note.as_deref() == Some(said.as_str())));
        fs::remove_dir_all(&root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn cleaners_sharing_a_path_each_run_once_and_journal_what_the_tool_said() {
        let root = scratch("shared-path");
        let state = State { root: root.join("state") };
        let (bin, disk) = (root.join("bin"), root.join("disk"));
        for dir in [&bin, &disk, &state.root] {
            fs::create_dir_all(dir).unwrap();
        }
        fs::write(disk.join("data.raw"), [0u8; 64]).unwrap();
        // A name no real tool has: the "cleaner" is a script of this test.
        let program = format!("sweep-standin-shared-{}", std::process::id());
        standin(&bin, &program, "echo deleted: sha256:0\necho Total reclaimed space: 5GB\n");
        let cleaner = |label: &str| {
            let action = Action::RunCommand { program: program.clone(), args: Vec::new() };
            Candidate { kind: Kind::VirtualDisk, label: label.into(), action, ..candidate(disk.clone(), Verdict::Review) }
        };
        let clean = |c: &Candidate| {
            let (recent, tool_path) = (journal::read_all(&state).unwrap(), Some(bin.clone().into_os_string()));
            let mut run = Run { state: &state, id: "1".into(), trigger: Trigger::Manual, recent, entries: Vec::new(), budget: 0, tool_path, started_docker: false };
            run_cleaner(&mut run, c, &program, &[]).unwrap();
            run.entries.remove(0)
        };
        let (images, cache) = (cleaner("images"), cleaner("build cache"));

        // The file did not shrink: the tool's figure is a note, the measured one stays zero.
        let done = clean(&images);
        let said = format!("{program}: Total reclaimed space: 5GB");
        assert_eq!((&done.outcome, done.bytes, done.note.as_deref()), (&Outcome::Done, 0, Some(said.as_str())));
        // Same path, another label: its own cooldown.
        assert_eq!(clean(&cache).outcome, Outcome::Done);
        assert!(matches!(clean(&images).outcome, Outcome::Skipped { reason, .. } if reason.contains("24 h")));

        let journaled = journal::read_all(&state).unwrap();
        let noted: Vec<&str> = journaled.iter().filter(|e| e.outcome == Outcome::Done).map(|e| e.label.as_str()).collect();
        assert_eq!(noted, ["images", "build cache"]);
        assert!(journaled.iter().filter(|e| e.outcome == Outcome::Done).all(|e| e.note.as_deref() == Some(said.as_str())));
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn pip_falls_back_to_pip3_and_nothing_else_does() {
        let root = scratch("pip3");
        let state = State { root: root.join("state") };
        let bin = root.join("bin");
        fs::create_dir_all(&bin).unwrap();
        let place = |name: &str| {
            #[cfg(windows)]
            fs::write(bin.join(format!("{name}.cmd")), "@exit /b 0\r\n").unwrap();
            #[cfg(unix)]
            standin(&bin, name, "exit 0\n");
        };
        let stem = |found: Option<PathBuf>| found.map(|p| p.file_stem().unwrap().to_string_lossy().to_lowercase());
        let run = Run { tool_path: Some(bin.clone().into_os_string()), ..Run::for_test(&state, Trigger::Manual) };

        assert_eq!(stem(cleaner_executable(&run, "pip")), None);
        place("pip3");
        place("npm3");
        assert_eq!(stem(cleaner_executable(&run, "pip")).as_deref(), Some("pip3"));
        assert_eq!(stem(cleaner_executable(&run, "npm")), None);
        // `pip` itself, when there is one, keeps priority.
        place("pip");
        assert_eq!(stem(cleaner_executable(&run, "pip")).as_deref(), Some("pip"));
        fs::remove_dir_all(&root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_cleaner_finds_its_interpreter_on_the_path_it_was_found_on() {
        let root = scratch("interpreter");
        let state = State { root: root.join("state") };
        let (bin, tools, cache) = (root.join("bin"), root.join("tools"), root.join("cache"));
        for dir in [&bin, &tools, &cache, &state.root] {
            fs::create_dir_all(dir).unwrap();
        }
        // What `npm` is under Homebrew: a script whose interpreter is only on the run's search path.
        let program = format!("sweep-standin-env-{}", std::process::id());
        let interpreter = format!("sweep-interpreter-{}", std::process::id());
        standin(&tools, &interpreter, "echo cleaned by the interpreter\n");
        tool::write_executable(&bin.join(&program), &format!("#!/usr/bin/env {interpreter}\n"));
        let action = Action::RunCommand { program: program.clone(), args: Vec::new() };
        let c = Candidate { kind: Kind::ToolCache, action, ..candidate(cache, Verdict::Safe) };
        let tool_path = std::env::join_paths([bin.clone(), tools.clone(), PathBuf::from("/usr/bin"), PathBuf::from("/bin")]).unwrap();
        let mut run = Run { tool_path: Some(tool_path), ..Run::for_test(&state, Trigger::Manual) };

        run_cleaner(&mut run, &c, &program, &[]).unwrap();
        let said = format!("{program}: cleaned by the interpreter");
        let journaled = journal::read_all(&state).unwrap();
        let last = journaled.last().unwrap();
        assert_eq!((&last.outcome, last.note.as_deref()), (&Outcome::Done, Some(said.as_str())));
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_disk_is_never_compacted_by_a_background_run_or_without_approval() {
        let root = scratch("compact-gates");
        let state = State { root: root.join("state") };
        let action = Action::CompactDisk;
        let c = Candidate { kind: Kind::VirtualDisk, label: "Docker data disk".into(), action, ..candidate(root.join("disk"), Verdict::Review) };
        // No rule reports this one; even so, a verdict alone must never stop Docker.
        let safe = Candidate { verdict: Verdict::Safe, ..c.clone() };
        let named = approve("Docker data disk");
        // Every case stops before the machine is asked anything: none may reach Docker or a prompt.
        for (candidate, trigger, approve, reason) in [
            (&c, Trigger::Daemon, &named[..], "started by hand"),
            (&safe, Trigger::Daemon, &named[..], "started by hand"),
            (&safe, Trigger::Manual, &[][..], "started by hand"),
            (&c, Trigger::Manual, &[][..], "verdict is not safe"),
        ] {
            let (_, entries) = apply(&state, &config(), &[candidate], trigger, approve).unwrap();
            assert!(matches!(&entries[0].outcome, Outcome::Skipped { reason: r, .. } if r.contains(reason)), "{:?}", entries[0]);
        }
        // Listed first, handled last: a prune of the same run must come before the compaction.
        let other = candidate(root.join("other"), Verdict::Review);
        let (_, entries) = apply(&state, &config(), &[&c, &other], Trigger::Daemon, &named).unwrap();
        assert_eq!(entries.iter().map(|e| e.label.as_str()).collect::<Vec<_>>(), [other.label.as_str(), "Docker data disk"]);
        assert!(journal::read_all(&state).unwrap().iter().all(|e| matches!(e.outcome, Outcome::Skipped { .. })));
        fs::remove_dir_all(&root).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn a_purge_that_keeps_failing_is_journaled_once_a_day() {
        use std::os::windows::fs::OpenOptionsExt;

        let root = scratch("purge-fail");
        let state = State { root: root.join("state") };
        let run_dir = state.quarantine_dir().join("1000");
        fs::create_dir_all(&run_dir).unwrap();
        fs::write(run_dir.join("held.bin"), b"x").unwrap();
        // Opened without sharing, so the file cannot be deleted while the handle lives.
        let held = fs::OpenOptions::new().read(true).share_mode(0).open(run_dir.join("held.bin")).unwrap();

        let failed = quarantine::purge(&state, Duration::ZERO, Trigger::Daemon).unwrap();
        assert!(matches!(failed[0].outcome, Outcome::Failed { .. }));
        assert_eq!(journal::read_all(&state).unwrap().len(), 2);
        assert!(quarantine::purge(&state, Duration::ZERO, Trigger::Daemon).unwrap().is_empty());
        assert_eq!(journal::read_all(&state).unwrap().len(), 2);

        // A person asking gets a fresh attempt, and it succeeds once the file is released.
        drop(held);
        let purged = quarantine::purge(&state, Duration::ZERO, Trigger::Manual).unwrap();
        assert_eq!(purged[0].outcome, Outcome::Purged);
        fs::remove_dir_all(&root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_purge_that_keeps_failing_is_journaled_once_a_day() {
        let root = scratch("purge-fail");
        let state = State { root: root.join("state") };
        let run_dir = state.quarantine_dir().join("1000");
        fs::create_dir_all(&run_dir).unwrap();
        fs::write(run_dir.join("held.bin"), b"x").unwrap();
        // A read-only folder: the file in it cannot be deleted while this lives.
        let held = ReadOnly::new(&run_dir);

        let failed = quarantine::purge(&state, Duration::ZERO, Trigger::Daemon).unwrap();
        assert!(matches!(failed[0].outcome, Outcome::Failed { .. }));
        assert_eq!(journal::read_all(&state).unwrap().len(), 2);
        assert!(quarantine::purge(&state, Duration::ZERO, Trigger::Daemon).unwrap().is_empty());
        assert_eq!(journal::read_all(&state).unwrap().len(), 2);

        // A person asking gets a fresh attempt, and it succeeds once the folder is writable again.
        drop(held);
        let purged = quarantine::purge(&state, Duration::ZERO, Trigger::Manual).unwrap();
        assert_eq!(purged[0].outcome, Outcome::Purged);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn never_touches_a_candidate_that_is_not_safe() {
        let root = scratch("unsafe");
        let state = State { root: root.join("state") };
        let target = root.join("target");
        fs::create_dir_all(&target).unwrap();
        fs::write(target.join("keep.txt"), b"x").unwrap();

        let c = candidate(target.clone(), Verdict::Review);
        assert!(plan(std::slice::from_ref(&c), &[]).is_empty());
        let (_, entries) = apply(&state, &config(), &[&c], Trigger::Manual, &[]).unwrap();
        assert!(matches!(entries[0].outcome, Outcome::Skipped { .. }));
        assert!(target.join("keep.txt").exists());
        fs::remove_dir_all(&root).unwrap();
    }
}
