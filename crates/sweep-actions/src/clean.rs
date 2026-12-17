use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use sweep_core::rules::git::git_command;
use sweep_core::rules::worktrees;
use sweep_core::size::dir_size;
use sweep_core::{Action, Candidate, ScanConfig, Verdict};

use crate::journal::{self, Entry, Outcome, Trigger};
use crate::{Lock, State, now_millis, quarantine, tool};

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
    let tool_path = std::env::var_os("PATH");
    let mut run = Run { state, id: lock.next_run_id()?, trigger, recent, entries: Vec::new(), budget, tool_path };
    for candidate in candidates {
        let approved = is_approved(candidate, approve);
        if candidate.verdict == Verdict::Safe || approved {
            execute(&mut run, config, candidate, approved)?;
        } else {
            run.skip(candidate, "verdict is not safe".into())?;
        }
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
}

impl Run<'_> {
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
            && self.recent.iter().any(|e| e.path == entry.path && e.action == entry.action && e.outcome == entry.outcome);
        if !repeated {
            journal::append(self.state, &entry)?;
        }
        self.entries.push(entry);
        Ok(())
    }

    fn skip(&mut self, candidate: &Candidate, reason: String) -> io::Result<()> {
        let entry = self.entry(candidate, candidate.path.clone(), 0, Outcome::Skipped { reason });
        self.record(entry)
    }

    fn recently(&self, path: &Path, outcome: impl Fn(&Outcome) -> bool) -> bool {
        self.recent.iter().any(|e| e.path == path && e.action != "restore" && outcome(&e.outcome))
    }

    /// Automatic runs leave alone what failed in the last 24 h. A manual run retries: the user
    /// may just have closed whatever held the file, and expects an answer either way.
    pub fn failed_recently(&self, path: &Path) -> bool {
        self.trigger != Trigger::Manual && self.recently(path, |o| matches!(o, Outcome::Failed { .. }))
    }
}

fn execute(run: &mut Run, config: &ScanConfig, candidate: &Candidate, approved: bool) -> io::Result<()> {
    match &candidate.action {
        Action::QuarantineStaleChildren { min_age_secs } => {
            quarantine::move_stale_children(run, candidate, Duration::from_secs(*min_age_secs))
        }
        Action::RunCommand { program, args } => run_cleaner(run, candidate, program, args),
        Action::GitWorktreeRemove { repo } => remove_worktree(run, config, candidate, repo, approved),
        Action::Manual { hint } => run.skip(candidate, hint.clone()),
    }
}

fn run_cleaner(run: &mut Run, candidate: &Candidate, program: &str, args: &[String]) -> io::Result<()> {
    // A started run counts even if it failed or never reported back: the tool did its work or cannot.
    if run.recently(&candidate.path, |o| matches!(o, Outcome::Pending | Outcome::Done | Outcome::Failed { .. })) {
        return run.skip(candidate, "this cleaner already ran in the last 24 h".into());
    }
    let Some(executable) = run.tool_path.as_deref().and_then(|path| tool::resolve_on(program, path)) else {
        return run.skip(candidate, format!("{program} was not found on PATH"));
    };
    // The budget does not gate a cleaner: a prune is all or nothing and frees only what nothing
    // references, so comparing the whole cache with the cap would leave a large one growing forever.
    // Measured before the check below, not after: sizing a cache takes minutes, time in which
    // the tool could start.
    let before = dir_size(&candidate.path);
    match tool::is_running(program) {
        Some(false) => {}
        Some(true) => return run.skip(candidate, format!("{program} is running")),
        None => return run.skip(candidate, "could not read the process table".into()),
    }
    let mut entry = run.entry(candidate, candidate.path.clone(), 0, Outcome::Pending);
    journal::append(run.state, &entry)?;
    entry.outcome = match tool::run(&executable, args, &run.state.root, tool::TIMEOUT) {
        Ok(()) => Outcome::Done,
        Err(error) => Outcome::Failed { error },
    };
    // Measured rather than trusted: a prune frees only what nothing references.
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
        return run.skip(candidate, OVER_BUDGET.into());
    }
    // The checkout cannot be restored, only recreated, and that needs the branch and commit.
    let Some(head) = worktrees::describe_head(&candidate.path) else {
        return run.skip(candidate, "could not read the branch and commit to journal".into());
    };
    let (verdict, reason) = worktrees::recheck(repo, &candidate.path, config);
    // An approval covers what the user saw: `review`. A worktree that turned `keep` since is spared.
    if verdict != Verdict::Safe && !(approved && verdict == Verdict::Review) {
        return run.skip(candidate, format!("no longer safe: {reason}"));
    }
    let mut entry = run.entry(candidate, candidate.path.clone(), bytes, Outcome::Pending);
    entry.note = Some(head);
    journal::append(run.state, &entry)?;
    // No `--force`: git itself refuses if anything uncommitted appeared since the recheck.
    // The branch is left in place, so the work stays reachable.
    let out = git_command(repo).args(["worktree", "remove"]).arg(&candidate.path).output();
    entry.outcome = match out {
        Ok(out) if out.status.success() => Outcome::Done,
        Ok(out) => Outcome::Failed { error: String::from_utf8_lossy(&out.stderr).trim().to_owned() },
        Err(e) => Outcome::Failed { error: e.to_string() },
    };
    if entry.outcome == Outcome::Done {
        run.budget = run.budget.saturating_sub(entry.bytes);
    } else {
        entry.bytes = 0;
    }
    run.record(entry)
}

fn action_name(action: &Action) -> &'static str {
    match action {
        Action::RunCommand { .. } => "run_tool_cleaner",
        Action::GitWorktreeRemove { .. } => "git_worktree_remove",
        Action::QuarantineStaleChildren { .. } => "quarantine",
        Action::Manual { .. } => "manual",
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::{Path, PathBuf};

    use sweep_core::Kind;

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
        let run = Run { state: &state, id: "42".into(), trigger: Trigger::Daemon, recent: Vec::new(), entries: Vec::new(), budget: 0, tool_path: None };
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
        assert!(error.to_string().contains("another sweep instance is running"), "{error}");
        assert!(state.lock().is_err());
        assert!(quarantine::restore(&state, "1").is_err());
        assert!(quarantine::purge(&state, Duration::ZERO, Trigger::Manual).is_err());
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
        assert!(matches!(&entries[0].outcome, Outcome::Skipped { reason } if reason.contains("not found on PATH")));
        apply(&state, &config(), &[&c], Trigger::Daemon, &[]).unwrap();
        assert_eq!(journal::read_all(&state).unwrap().len(), 1);

        let run = Run { state: &state, id: "1".into(), trigger: Trigger::Daemon, recent: Vec::new(), entries: Vec::new(), budget: 0, tool_path: None };
        journal::append(&state, &run.entry(&c, cache.clone(), 0, Outcome::Done)).unwrap();
        let (_, entries) = apply(&state, &config(), &[&c], Trigger::Daemon, &[]).unwrap();
        assert!(matches!(&entries[0].outcome, Outcome::Skipped { reason } if reason.contains("24 h")));

        // A move that failed in the last 24 h is neither retried nor journaled again.
        let target = root.join("target");
        fs::create_dir_all(&target).unwrap();
        fs::write(target.join("locked.txt"), b"x").unwrap();
        let t = candidate(target.clone(), Verdict::Safe);
        journal::append(&state, &run.entry(&t, target.join("locked.txt"), 0, Outcome::Failed { error: "in use".into() })).unwrap();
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
        assert!(matches!(&entries[0].outcome, Outcome::Skipped { reason } if reason.contains("Unicode")));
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
        let skipped = |e: &&Entry| matches!(&e.outcome, Outcome::Skipped { reason } if reason == OVER_BUDGET);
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
        let identity = ["-c", "user.name=sweep", "-c", "user.email=sweep@example.invalid", "-c", "commit.gpgsign=false"];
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
        let skipped_for = |entry: &Entry, text: &str| matches!(&entry.outcome, Outcome::Skipped { reason } if reason.contains(text));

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
        let entry = run(&feature, &approve("WORKTREE FEATURE (REPO)"));
        assert_eq!(entry.outcome, Outcome::Done);
        assert!(entry.note.unwrap().starts_with("branch feature at "));
        assert!(!feature.path.exists());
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
                Run { state: &state, id: "1".into(), trigger: Trigger::Manual, recent: Vec::new(), entries: Vec::new(), budget: 0, tool_path };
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
        assert_eq!(outcome, Outcome::Skipped { reason: format!("{program} is running") });
        assert!(!marker.exists());

        // Same candidate once the tool is gone, with a budget of zero: the cap never blocks a cleaner.
        wait_until(false);
        assert_eq!(clean(), Outcome::Done);
        assert!(marker.exists());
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
