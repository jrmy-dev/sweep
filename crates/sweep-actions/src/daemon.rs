use std::io;
use std::path::Path;

use serde::{Deserialize, Serialize};
use sweep_core::{Candidate, ScanConfig, Verdict, disk, now_millis};

use crate::config::{Config, GB};
use crate::journal::{Outcome, Trigger};
use crate::{Lock, State, cache, clean, quarantine};

/// Rule name that enables every agent worktree with a `safe` verdict.
pub const WORKTREE_RULE: &str = "Agent worktrees";

/// What one pass found and did, returned to whoever ran it.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Status {
    pub at_ms: u64,
    pub free_bytes: Option<u64>,
    pub low_space_alert: bool,
    pub safe_bytes: u64,
    pub review_bytes: u64,
    /// Items this pass actually cleaned; skipped and failed ones are not counted.
    pub cleaned_items: usize,
    /// Moved to quarantine by this pass: still on disk until purged.
    #[serde(default)]
    pub quarantined_bytes: u64,
    /// Really released by this pass: tool cleaners, worktree removals and quarantine purges.
    #[serde(default)]
    pub freed_bytes: u64,
    pub purged_runs: usize,
}

/// What the daemon may clean on its own: `safe` candidates of the rules the user opted into.
fn auto_plan<'a>(candidates: &'a [Candidate], config: &Config) -> Vec<&'a Candidate> {
    if !config.auto_clean {
        return Vec::new();
    }
    let mut plan = clean::plan(candidates, &[]);
    // Worktree labels differ per worktree, so they are opted in as a class under one rule name.
    plan.retain(|c| {
        config.auto_clean_rules.contains(&c.label)
            || (c.kind == sweep_core::Kind::Worktree && config.auto_clean_rules.iter().any(|r| r == WORKTREE_RULE))
    });
    plan
}

/// One pass of the background loop: scan, optionally clean what is safe, expire the quarantine.
pub fn tick(state: &State, scan_config: &ScanConfig, config: &Config) -> io::Result<Status> {
    let mut lock = state.lock()?;
    let report = sweep_core::scan(scan_config);
    // On a full disk this write fails, and that is when expiring the quarantine matters most:
    // the error is reported only once the rest of the pass has run.
    let saved = cache::save(state, &report);
    let status = act(&mut lock, state, scan_config, config, &report.candidates, &disk::free_bytes);
    saved?;
    status
}

/// Everything a pass does after the scan. `free_bytes` is a parameter so that tests can simulate
/// a full disk.
fn act(
    lock: &mut Lock,
    state: &State,
    scan_config: &ScanConfig,
    config: &Config,
    candidates: &[Candidate],
    free_bytes: &dyn Fn(&Path) -> Option<u64>,
) -> io::Result<Status> {
    let sum = |v: Verdict| candidates.iter().filter(|c| c.verdict == v).map(|c| c.bytes).sum();

    let plan = auto_plan(candidates, config);
    let cleaned = if plan.is_empty() {
        Ok(Vec::new())
    } else {
        let budget = config.max_auto_bytes_per_tick_gb.saturating_mul(GB);
        clean::apply_locked(lock, state, scan_config, &plan, Trigger::Daemon, &[], budget).map(|(_, entries)| entries)
    };

    // Runs even if cleaning failed: the age-based expiry does not depend on `auto_clean` either.
    let mut purged = quarantine::purge_locked(lock, state, quarantine::retention(config, false), Trigger::Daemon, || true)?;
    // Quarantined items still occupy their volume, so under pressure the oldest runs are released
    // early, one at a time and only until the threshold is met. Deleting sooner than the user was
    // told is part of cleaning automatically, hence only with `auto_clean`.
    if config.auto_clean {
        let quarantine_dir = state.quarantine_dir();
        let threshold = config.force_free_gb.saturating_mul(GB);
        let under_pressure = || free_bytes(&quarantine_dir).is_some_and(|free| free < threshold);
        purged.extend(quarantine::purge_locked(lock, state, quarantine::retention(config, true), Trigger::Daemon, under_pressure)?);
    }
    let cleaned = cleaned?;
    let done = || cleaned.iter().filter(|e| e.outcome == Outcome::Done);
    let purged = || purged.iter().filter(|e| e.outcome == Outcome::Purged);

    // The report was saved before cleaning: what this pass removed must not stay listed.
    cache::record_run(state, &cleaned)?;
    let free = free_bytes(&scan_config.home);
    Ok(Status {
        at_ms: now_millis(),
        free_bytes: free,
        low_space_alert: free.is_some_and(|f| f < config.alert_free_gb.saturating_mul(GB)),
        safe_bytes: sum(Verdict::Safe),
        review_bytes: sum(Verdict::Review),
        cleaned_items: done().count(),
        quarantined_bytes: done().filter(|e| e.quarantined_at.is_some()).map(|e| e.bytes).sum(),
        freed_bytes: done().filter(|e| e.quarantined_at.is_none()).chain(purged()).map(|e| e.bytes).sum(),
        purged_runs: purged().count(),
    })
}

#[cfg(test)]
mod tests {
    use sweep_core::{Action, Kind};

    use super::*;

    #[test]
    fn daemon_cleans_only_safe_candidates_of_opted_in_rules() {
        let candidate = |label: &str, verdict| Candidate {
            kind: Kind::Temp,
            label: label.into(),
            path: "unused".into(),
            bytes: 1,
            exact: true,
            verdict,
            reason: String::new(),
            action: Action::QuarantineStaleChildren { min_age_secs: 0 },
            reason_text: None,
            hint_text: None,
        };
        let found = [candidate("Temp files", Verdict::Safe), candidate("npm cache", Verdict::Safe), candidate("History", Verdict::Review)];
        let labels = |config: &Config| auto_plan(&found, config).iter().map(|c| c.label.clone()).collect::<Vec<_>>();

        let mut config = Config { auto_clean: true, ..Config::default() };
        assert!(labels(&config).is_empty());
        config.auto_clean_rules = vec!["Temp files".into(), "History".into()];
        assert_eq!(labels(&config), ["Temp files"]);
        config.auto_clean = false;
        assert!(labels(&config).is_empty());
    }

    #[test]
    fn worktree_rule_opts_in_every_safe_worktree_and_nothing_else() {
        let candidate = |kind, label: &str, verdict| Candidate {
            kind,
            label: label.into(),
            path: "unused".into(),
            bytes: 1,
            exact: true,
            verdict,
            reason: String::new(),
            action: Action::GitWorktreeRemove { repo: "unused".into() },
            reason_text: None,
            hint_text: None,
        };
        let found = [
            candidate(Kind::Worktree, "Worktree a (repo)", Verdict::Safe),
            candidate(Kind::Worktree, "Worktree b (repo)", Verdict::Review),
            candidate(Kind::Temp, "Temp files", Verdict::Safe),
        ];
        let labels = |config: &Config| auto_plan(&found, config).iter().map(|c| c.label.clone()).collect::<Vec<_>>();

        let mut config = Config { auto_clean: true, auto_clean_rules: vec![WORKTREE_RULE.into()], ..Config::default() };
        assert_eq!(labels(&config), ["Worktree a (repo)"]);
        config.auto_clean_rules = vec!["Temp files".into()];
        assert_eq!(labels(&config), ["Temp files"]);
    }

    #[test]
    fn pressure_purges_oldest_runs_only_as_far_as_needed_and_only_with_auto_clean() {
        use std::cell::Cell;
        use std::fs;

        let root = std::env::temp_dir().join(format!("sweep-daemon-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let state = State { root: root.clone() };
        let scan_config = ScanConfig::from_env().unwrap();
        let mut lock = state.lock().unwrap();
        let hour = 3600 * 1000;
        let now = now_millis();
        let run_dir = |age_ms: u64| state.quarantine_dir().join((now - age_ms).to_string());
        let ages = [9 * 24 * hour, 3 * hour, 2 * hour, hour / 6];
        let fill = || {
            for age in ages {
                fs::create_dir_all(run_dir(age)).unwrap();
                fs::write(run_dir(age).join("item.bin"), [0u8; 10]).unwrap();
            }
        };
        let left = || ages.map(|age| run_dir(age).exists());
        let full = |_: &Path| Some(0);
        let mut config = Config { auto_clean: false, quarantine_days: 7, force_free_gb: 25, ..Config::default() };

        // Without `auto_clean` pressure changes nothing: only the run past `quarantine_days` goes.
        fill();
        let status = act(&mut lock, &state, &scan_config, &config, &[], &full).unwrap();
        assert_eq!(left(), [false, true, true, true]);
        assert_eq!((status.purged_runs, status.freed_bytes, status.free_bytes), (1, 10, Some(0)));

        // With it, everything older than the one-hour floor goes while the disk stays full; what is
        // left cannot be purged, so the next pass does nothing more.
        config.auto_clean = true;
        fill();
        assert_eq!(act(&mut lock, &state, &scan_config, &config, &[], &full).unwrap().purged_runs, 3);
        assert_eq!(left(), [false, false, false, true]);
        assert_eq!(act(&mut lock, &state, &scan_config, &config, &[], &full).unwrap().purged_runs, 0);

        // The probe is asked about the quarantine's volume, and purging stops once it has room.
        fill();
        let asked = Cell::new(0);
        let freed_after_one = |path: &Path| {
            if path != state.quarantine_dir() {
                return Some(u64::MAX);
            }
            asked.set(asked.get() + 1);
            Some(if asked.get() > 1 { u64::MAX } else { 0 })
        };
        assert_eq!(act(&mut lock, &state, &scan_config, &config, &[], &freed_after_one).unwrap().purged_runs, 2);
        assert_eq!(left(), [false, false, true, true]);

        assert_eq!(quarantine::expiry_ms(1000, &config, false), 1000 + 7 * 24 * hour);
        assert_eq!(quarantine::expiry_ms(1000, &config, true), 1000 + hour);
        config.auto_clean = false;
        assert_eq!(quarantine::expiry_ms(1000, &config, true), 1000 + 7 * 24 * hour);
        drop(lock);
        fs::remove_dir_all(&root).unwrap();
    }
}
