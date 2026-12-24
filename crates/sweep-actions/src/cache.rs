use std::fs;
use std::io;
use std::path::Path;
use std::time::Duration;

use sweep_core::{Action, Candidate, Kind, ScanConfig, ScanReport, now_millis, size};

use crate::State;
use crate::journal::{Entry, Outcome};

/// A full scan walks millions of files, so the last report is reused while it is younger than
/// `max_age`; the first caller to find it older pays for a new scan.
pub fn scan_cached(state: &State, config: &ScanConfig, max_age: Duration) -> io::Result<ScanReport> {
    if let Some(report) = load(state)
        && now_millis().saturating_sub(report.scanned_at_ms) <= max_age.as_millis() as u64
    {
        return Ok(report);
    }
    let report = sweep_core::scan(config);
    save(state, &report)?;
    Ok(report)
}

pub fn load(state: &State) -> Option<ScanReport> {
    serde_json::from_str(&fs::read_to_string(state.root.join("last-scan.json")).ok()?).ok()
}

pub fn save(state: &State, report: &ScanReport) -> io::Result<()> {
    fs::create_dir_all(&state.root)?;
    // Write-then-rename so a reader never sees a half-written report.
    let tmp = state.root.join("last-scan.json.tmp");
    fs::write(&tmp, serde_json::to_vec(report).map_err(io::Error::other)?)?;
    fs::rename(tmp, state.root.join("last-scan.json"))
}

/// Saves `report` as it stands after a run acted on its candidates. Only what was acted on
/// changed, so those rows are measured again instead of walking the whole disk a second time.
pub fn save_after_run(state: &State, report: &mut ScanReport, entries: &[Entry]) -> io::Result<()> {
    let acted: Vec<(&str, u64)> = entries.iter().filter(|e| e.outcome == Outcome::Done).map(|e| (e.label.as_str(), e.bytes)).collect();
    after_clean(&mut report.candidates, &acted, size::dir_size);
    save(state, report)
}

/// Brings the saved report up to date with a run that did not start from it (an automatic pass,
/// a session end), so `scan` and the MCP server stop listing what is gone until the next scan.
pub fn record_run(state: &State, entries: &[Entry]) -> io::Result<()> {
    if !entries.iter().any(|e| e.outcome == Outcome::Done) {
        return Ok(());
    }
    let Some(mut report) = load(state) else { return Ok(()) };
    save_after_run(state, &mut report, entries)
}

/// Brings a report up to date with a run, given the label and bytes of each item it acted on. By
/// label rather than by path: Docker's rows share the one disk they all work in.
pub fn after_clean(candidates: &mut Vec<Candidate>, acted: &[(&str, u64)], measure: impl Fn(&Path) -> u64) {
    let was_acted = |label: &str| acted.iter().any(|(l, _)| *l == label);
    let mut pruned = Vec::new();
    candidates.retain_mut(|c| {
        if !was_acted(&c.label) {
            return true;
        }
        match c.action {
            // The size of the disk says nothing about what is left to prune inside it.
            Action::RunCommand { .. } if c.kind == Kind::VirtualDisk => {
                pruned.push((c.path.clone(), c.bytes));
                false
            }
            // A cleaned cache and a compacted disk are still there, smaller.
            Action::RunCommand { .. } | Action::CompactDisk => {
                c.bytes = measure(&c.path);
                c.bytes > 0
            }
            // Children over the budget or that failed to move are still there, still stale.
            Action::QuarantineStaleChildren { .. } => {
                let moved: u64 = acted.iter().filter(|(l, _)| *l == c.label).map(|(_, bytes)| bytes).sum();
                c.bytes = c.bytes.saturating_sub(moved);
                c.bytes > 0
            }
            // Quarantined items and removed worktrees are gone from their original place.
            _ => false,
        }
    });
    // What a prune freed inside a disk is now for compacting that disk to hand back, unless
    // this very run compacted it: it was measured after the fact above.
    for (path, bytes) in pruned {
        let waiting = |c: &&mut Candidate| c.path == path && c.action == Action::CompactDisk && !was_acted(&c.label);
        if let Some(disk) = candidates.iter_mut().find(waiting) {
            disk.bytes += bytes;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use sweep_core::Verdict;

    use super::*;
    use crate::journal::Trigger;

    fn candidate(label: &str, kind: Kind, path: &str, bytes: u64, action: Action) -> Candidate {
        Candidate { kind, label: label.into(), path: path.into(), bytes, exact: true, verdict: Verdict::Review, reason: String::new(), action, reason_text: None, hint_text: None }
    }

    #[test]
    fn a_report_follows_what_a_run_acted_on() {
        let cleaner = |label: &str, kind, path: &str, bytes| {
            candidate(label, kind, path, bytes, Action::RunCommand { program: "tool".into(), args: Vec::new() })
        };
        let mut found = vec![
            cleaner("Docker unused images", Kind::VirtualDisk, "disk", 600),
            cleaner("Docker build cache", Kind::VirtualDisk, "disk", 100),
            candidate("Docker data disk", Kind::VirtualDisk, "disk", 300, Action::CompactDisk),
            cleaner("uv cache", Kind::ToolCache, "uv", 50),
            cleaner("npm cache", Kind::ToolCache, "npm", 40),
            candidate("target (repo)", Kind::BuildArtifacts, "repo/target", 1, Action::QuarantinePath),
            candidate("Temp files", Kind::Temp, "temp", 80, Action::QuarantineStaleChildren { min_age_secs: 0 }),
            candidate("Other temp", Kind::Temp, "other", 30, Action::QuarantineStaleChildren { min_age_secs: 0 }),
        ];
        let left = |path: &Path| if path.ends_with("uv") { 20 } else { 0 };
        let acted = [
            ("Docker unused images", 0),
            ("uv cache", 0),
            ("npm cache", 0),
            ("target (repo)", 1),
            ("Temp files", 30),
            ("Temp files", 20),
            ("Other temp", 30),
        ];
        after_clean(&mut found, &acted, left);
        let rows: Vec<(&str, u64)> = found.iter().map(|c| (c.label.as_str(), c.bytes)).collect();
        // The pruned images became space to compact; the row beside them on the same disk stays.
        // Stale children that did not move are still listed; a row whose children all moved is not.
        assert_eq!(rows, [("Docker build cache", 100), ("Docker data disk", 900), ("uv cache", 20), ("Temp files", 30)]);

        // Pruned and compacted in one run: the disk is measured again, and nothing is added to it.
        after_clean(&mut found, &[("Docker build cache", 0), ("Docker data disk", 0)], |_| 250);
        let rows: Vec<(&str, u64)> = found.iter().map(|c| (c.label.as_str(), c.bytes)).collect();
        assert_eq!(rows, [("Docker data disk", 250), ("uv cache", 20), ("Temp files", 30)]);
    }

    #[test]
    fn a_run_drops_what_it_removed_from_the_saved_report() {
        let root: PathBuf = std::env::temp_dir().join(format!("sweep-cache-record-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let state = State { root: root.clone() };
        let worktree = |label: &str| candidate(label, Kind::Worktree, label, 10, Action::GitWorktreeRemove { repo: "repo".into() });
        let temp = candidate("Temp files", Kind::Temp, "temp", 50, Action::QuarantineStaleChildren { min_age_secs: 0 });
        let report = ScanReport { candidates: vec![worktree("gone"), worktree("kept"), temp], elapsed_ms: 1, scanned_at_ms: 1 };

        let entry = |label: &str, outcome| Entry {
            at_ms: 1,
            run_id: "1".into(),
            trigger: Trigger::Session,
            label: label.into(),
            path: label.into(),
            action: "git_worktree_remove".into(),
            bytes: 10,
            outcome,
            quarantined_at: None,
            note: None,
        };
        let skipped = Outcome::Skipped { reason: "in use".into(), reason_text: None };
        // No report saved yet: nothing to bring up to date, and nothing is written.
        record_run(&state, &[entry("gone", Outcome::Done)]).unwrap();
        assert!(load(&state).is_none());

        save(&state, &report).unwrap();
        // Two of the stale children moved, 10 bytes each; the one over the budget is still there.
        let over_budget = Outcome::Skipped { reason: "over budget".into(), reason_text: None };
        let temp = |outcome| entry("Temp files", outcome);
        let entries = [entry("gone", Outcome::Done), entry("kept", skipped), temp(Outcome::Done), temp(Outcome::Done), temp(over_budget)];
        record_run(&state, &entries).unwrap();
        let rows: Vec<(String, u64)> = load(&state).unwrap().candidates.into_iter().map(|c| (c.label, c.bytes)).collect();
        assert_eq!(rows, [("kept".to_owned(), 10), ("Temp files".to_owned(), 30)]);
        fs::remove_dir_all(root).unwrap();
    }
}
