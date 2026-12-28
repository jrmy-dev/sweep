use std::collections::HashSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use sweep_core::Candidate;
use sweep_core::candidate::Text;
use sweep_core::size::{dir_size, is_reparse_point, stale_units};

use crate::clean::{OVER_BUDGET, RETRY_AFTER_MS, Run};
use crate::config::Config;
use crate::journal::{self, Entry, Outcome, Trigger};
use crate::{Lock, State, now_millis};

/// Under disk pressure the daemon may purge early, but never what was quarantined in the last
/// hour: that keeps the pass that just ran restorable.
const PRESSURE_UNDO_FLOOR: Duration = Duration::from_secs(3600);

/// How long a quarantined run stays restorable. `under_pressure` means free space on the
/// quarantine volume is below `force_free_gb`; it only shortens the delay when `auto_clean` is on.
pub fn retention(config: &Config, under_pressure: bool) -> Duration {
    let normal = Duration::from_secs(config.quarantine_days.saturating_mul(86_400));
    if under_pressure && config.auto_clean { PRESSURE_UNDO_FLOOR.min(normal) } else { normal }
}

/// When the daemon may purge the run created at `created_ms` (run ids are creation timestamps),
/// so a reader can show an undo deadline that matches what the daemon will really do.
pub fn expiry_ms(created_ms: u64, config: &Config, under_pressure: bool) -> u64 {
    created_ms.saturating_add(retention(config, under_pressure).as_millis() as u64)
}

/// Moves the top-level entries of the candidate older than `min_age` into this run's quarantine folder.
/// A rename keeps the data on disk: space is only freed when the quarantine is purged.
pub(crate) fn move_stale_children(run: &mut Run, candidate: &Candidate, min_age: Duration) -> io::Result<()> {
    if let Err(e) = fs::read_dir(&candidate.path) {
        let entry = run.entry(candidate, candidate.path.clone(), 0, Outcome::failed(&e));
        return run.record(entry);
    }
    // The same entries the scan measured, per-session folders included.
    move_items(run, candidate, stale_units(&candidate.path, min_age))
}

/// Moves each of `items`, which the caller chose as the scan did, into this run's quarantine folder.
pub(crate) fn move_items(run: &mut Run, candidate: &Candidate, items: Vec<PathBuf>) -> io::Result<()> {
    for (index, original) in items.into_iter().enumerate() {
        let Ok(meta) = fs::symlink_metadata(&original) else { continue };
        // The size computation never counts links, so moving one would act on something the user
        // was not shown; it would also break whatever resolves through the link.
        if meta.file_type().is_symlink() || is_reparse_point(&meta) {
            continue;
        }
        // The journal is JSON: a name that is not valid Unicode cannot be written back exactly,
        // and an item that cannot be journaled could never be restored.
        let Some(name) = original.file_name().and_then(|n| n.to_str()).map(str::to_owned) else {
            let reason = "name is not valid Unicode, so the move could not be journaled".into();
            let lossy = PathBuf::from(original.to_string_lossy().into_owned());
            let entry = run.entry(candidate, lossy, 0, Outcome::Skipped { reason, reason_text: Some(Text::new("journal.name_not_unicode")) });
            run.record(entry)?;
            continue;
        };
        let bytes = if meta.is_dir() { dir_size(&original) } else { meta.len() };
        // A file held open fails on every pass; retrying it each tick would grow the journal forever.
        if run.failed_recently(&original) {
            continue;
        }
        if bytes > run.budget {
            let over_budget = Outcome::Skipped { reason: OVER_BUDGET.into(), reason_text: Some(Text::new("journal.over_budget")) };
            let entry = run.entry(candidate, original, 0, over_budget);
            run.record(entry)?;
            continue;
        }
        move_into(run, candidate, original, &format!("{index}-{name}"), bytes)?;
    }
    Ok(())
}

/// Renames `original` into this run's quarantine folder, journaling the intent before the disk is
/// touched and the result after. The caller has checked that `bytes` fits the budget.
pub(crate) fn move_into(run: &mut Run, candidate: &Candidate, original: PathBuf, name: &str, bytes: u64) -> io::Result<()> {
    let run_dir = run.state.quarantine_dir().join(&run.id);
    // The entry count makes the name unique across candidates of one run, which share this folder.
    let dest = run_dir.join(format!("{}-{name}", run.entries.len()));
    let mut entry = run.entry(candidate, original.clone(), bytes, Outcome::Pending);
    entry.quarantined_at = Some(dest.clone());
    journal::append(run.state, &entry)?;
    // Locked files and cross-volume moves fail here; the item simply stays where it was.
    match fs::create_dir_all(&run_dir).and_then(|()| fs::rename(&original, &dest)) {
        Ok(()) => {
            run.budget -= bytes;
            entry.outcome = Outcome::Done;
        }
        Err(e) => {
            let outcome = move_failed(&e, &run.state.quarantine_dir());
            entry = Entry { bytes: 0, quarantined_at: None, outcome, ..entry };
        }
    }
    run.record(entry)
}

/// The OS words a move across volumes as a bare "cross-device link". sweep never copies and
/// deletes in place of a rename, so the item stays, and the journal says why in plain words.
fn move_failed(error: &io::Error, quarantine: &Path) -> Outcome {
    let mut outcome = Outcome::failed(error);
    if error.kind() == io::ErrorKind::CrossesDevices
        && let Outcome::Failed { error, .. } = &mut outcome
    {
        *error = format!("on a different disk than the quarantine folder ({}); it stays where it was", quarantine.display());
    }
    outcome
}

/// Puts back everything a run quarantined. Items whose original path is occupied again, and every
/// item of a run whose purge failed or never finished, are left in quarantine and returned as
/// `Skipped`: only the `Restored` entries were put back.
pub fn restore(state: &State, run_id: &str) -> io::Result<Vec<Entry>> {
    let _lock = state.lock()?;
    let history = journal::read_all(state)?;
    // A purge that failed or died midway may have deleted part of an item; putting it back would
    // hand the user a half-deleted tree in its original place as if it were whole.
    let purge_interrupted = history
        .iter()
        .rfind(|e| e.run_id == run_id && e.action == "purge")
        .is_some_and(|e| matches!(e.outcome, Outcome::Pending | Outcome::Failed { .. }));
    let mut seen = HashSet::new();
    let mut restored = Vec::new();
    // A pending entry counts: the process may have died after the move and before writing the result.
    let moved = |e: &Entry| e.run_id == run_id && matches!(e.outcome, Outcome::Done | Outcome::Pending);
    for past in history.into_iter().filter(moved) {
        let Some(held) = past.quarantined_at.clone() else { continue };
        if !seen.insert(held.clone()) || !held.exists() {
            continue;
        }
        let mut entry = Entry { at_ms: now_millis(), trigger: Trigger::Manual, action: "restore".into(), ..past };
        if purge_interrupted {
            let reason = "a purge of this run was interrupted, so this item may be incomplete; it stays in quarantine".into();
            entry.outcome = Outcome::Skipped { reason, reason_text: Some(Text::new("journal.purge_interrupted")) };
        } else if entry.path.exists() {
            let reason_text = Some(Text::new("journal.path_exists"));
            entry.outcome = Outcome::Skipped { reason: "original path exists again".into(), reason_text };
        } else if let Some(parent) = entry.path.parent().filter(|parent| !parent.is_dir()) {
            // Not recreated: that would bring back, say, a `node_modules` without its repository.
            let error = format!("the folder it came from no longer exists ({}); the item stays in quarantine", parent.display());
            let error_text = Some(Text::new("journal.parent_missing").with("path", parent.display()));
            entry.outcome = Outcome::Failed { error, error_text };
        } else {
            entry.outcome = Outcome::Pending;
            journal::append(state, &entry)?;
            entry.outcome = match fs::rename(&held, &entry.path) {
                Ok(()) => Outcome::Restored,
                Err(e) => Outcome::failed(&e),
            };
            entry.at_ms = now_millis();
        }
        journal::append(state, &entry)?;
        restored.push(entry);
    }
    Ok(restored)
}

/// Permanently deletes quarantine runs older than `max_age`. This is the only step that frees space
/// for quarantined items, and the only irreversible one.
pub fn purge(state: &State, max_age: Duration, trigger: Trigger) -> io::Result<Vec<Entry>> {
    purge_while(state, max_age, trigger, || true)
}

/// Permanently deletes one run now, whatever its age: how a person frees its space without
/// waiting for it to expire.
pub fn purge_run(state: &State, run_id: &str, trigger: Trigger) -> io::Result<Vec<Entry>> {
    let _lock = state.lock()?;
    // Run ids are creation timestamps. Anything else, `..` included, must never name the folder
    // handed to a recursive delete.
    let invalid = |_| io::Error::new(io::ErrorKind::InvalidInput, format!("not a run id: {run_id}"));
    let created_ms: u64 = run_id.parse().map_err(invalid)?;
    let path = state.quarantine_dir().join(created_ms.to_string());
    if !path.is_dir() {
        return Err(io::Error::new(io::ErrorKind::NotFound, format!("no quarantine run {created_ms}")));
    }
    Ok(vec![delete_run(state, created_ms, path, trigger)?])
}

/// Like `purge`, oldest run first, stopping as soon as `needed` returns false.
/// Used under disk pressure so the undo window shrinks only as far as necessary.
pub fn purge_while(state: &State, max_age: Duration, trigger: Trigger, needed: impl Fn() -> bool) -> io::Result<Vec<Entry>> {
    purge_locked(&state.lock()?, state, max_age, trigger, needed)
}

/// The caller already holds the lock: taking it twice in one process would fail.
pub(crate) fn purge_locked(
    _lock: &Lock,
    state: &State,
    max_age: Duration,
    trigger: Trigger,
    needed: impl Fn() -> bool,
) -> io::Result<Vec<Entry>> {
    let now = now_millis();
    let cutoff = now.saturating_sub(max_age.as_millis() as u64);
    let mut purged = Vec::new();
    let runs = match fs::read_dir(state.quarantine_dir()) {
        Ok(runs) => runs,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(purged),
        Err(e) => return Err(e),
    };
    // Run ids are creation timestamps; anything else in this folder is not ours to delete.
    let mut runs: Vec<(u64, PathBuf)> =
        runs.flatten().filter_map(|r| Some((r.file_name().to_string_lossy().parse().ok()?, r.path()))).collect();
    runs.sort();
    // A run that cannot be deleted (a file in it is held open) fails the same way on every tick;
    // retrying each time would grow the journal forever. A manual purge does retry.
    let failed_recently: HashSet<PathBuf> = if trigger == Trigger::Manual {
        HashSet::new()
    } else {
        let recent = |e: &Entry| e.at_ms >= now.saturating_sub(RETRY_AFTER_MS);
        let failed = |e: &Entry| e.action == "purge" && matches!(e.outcome, Outcome::Failed { .. });
        journal::read_all(state)?.into_iter().filter(|e| recent(e) && failed(e)).map(|e| e.path).collect()
    };
    for (created_ms, path) in runs {
        if created_ms > cutoff {
            break;
        }
        if failed_recently.contains(&path) {
            continue;
        }
        if !needed() {
            break;
        }
        purged.push(delete_run(state, created_ms, path, trigger)?);
    }
    Ok(purged)
}

/// Deletes one run folder for good, journaling the intent before and the result after.
fn delete_run(state: &State, created_ms: u64, path: PathBuf, trigger: Trigger) -> io::Result<Entry> {
    let mut entry = Entry {
        at_ms: now_millis(),
        run_id: created_ms.to_string(),
        trigger,
        label: "Quarantine run".into(),
        bytes: dir_size(&path),
        path,
        action: "purge".into(),
        outcome: Outcome::Pending,
        quarantined_at: None,
        note: None,
    };
    journal::append(state, &entry)?;
    entry.outcome = match fs::remove_dir_all(&entry.path) {
        Ok(()) => Outcome::Purged,
        Err(e) => {
            // Some of the run may be gone already: report what was freed, not what was meant to be.
            entry.bytes = entry.bytes.saturating_sub(dir_size(&entry.path));
            Outcome::failed(&e)
        }
    };
    entry.at_ms = now_millis();
    journal::append(state, &entry)?;
    Ok(entry)
}

#[cfg(test)]
mod tests {
    use super::*;

    // A real move across volumes needs a second file system, which a temporary folder cannot
    // provide; the journaling around the move is covered by the tests of `clean`.
    #[test]
    fn a_move_across_volumes_is_explained_and_keeps_its_translation() {
        let quarantine = std::env::temp_dir().join("sweep-state").join("quarantine");
        let crossed = move_failed(&io::Error::from(io::ErrorKind::CrossesDevices), &quarantine);
        let error = format!("on a different disk than the quarantine folder ({}); it stays where it was", quarantine.display());
        assert_eq!(crossed, Outcome::Failed { error, error_text: Some(Text::new("journal.other_volume")) });

        let denied = io::Error::from(io::ErrorKind::PermissionDenied);
        assert_eq!(move_failed(&denied, &quarantine), Outcome::failed(&denied));
    }
}
