//! Removal of the worktree a Claude Code session worked in, once that session has ended.
//! It goes through the same gates, recheck and journal as any other clean: the hook only
//! decides when to look, never what is safe.

use std::io;
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

use sweep_core::rules::worktrees;
use sweep_core::{Candidate, ScanConfig, Verdict};

use crate::cache;
use crate::clean::apply_locked;
use crate::journal::{Entry, Trigger};
use crate::State;

/// How long the session's processes get to exit and release the worktree.
const WAIT: Duration = Duration::from_secs(120);
const POLL: Duration = Duration::from_secs(3);

/// Whether a `SessionEnd` reason means the session process is going away. `clear` and `resume`
/// keep it running in the same folder. `other` covers any end Claude Code does not name, which
/// may be a host stopping a session it will resume later, so it is treated like an unknown reason.
pub fn ends_session(reason: &str) -> bool {
    matches!(reason, "prompt_input_exit" | "logout")
}

/// Removes the linked worktree holding `dir` once every gate passes, waiting a bounded time for
/// the ended session and its hook to leave it. Returns what was journaled; nothing when `dir`
/// is not inside a linked worktree of a repository under the configured roots.
pub fn reap(state: &State, config: &ScanConfig, dir: &Path) -> io::Result<Vec<Entry>> {
    let mut config = config.clone();
    // The age gate stands in, during scans, for "nobody is coming back to it". Here the session
    // that worked in it has just ended, which is the stronger signal; every other gate still runs.
    config.worktree_min_age = Duration::ZERO;
    reap_with(state, &config, || worktrees::containing(&config, dir), WAIT, POLL)
}

fn reap_with(
    state: &State,
    config: &ScanConfig,
    mut assess: impl FnMut() -> Option<Candidate>,
    wait: Duration,
    poll: Duration,
) -> io::Result<Vec<Entry>> {
    let deadline = Instant::now() + wait;
    // The ending session, and the shell running this hook, still have their working directory
    // inside at first: the verdict is `keep` until they are gone.
    let candidate = loop {
        let Some(candidate) = assess() else { return Ok(Vec::new()) };
        if candidate.verdict == Verdict::Safe || Instant::now() >= deadline {
            break candidate;
        }
        thread::sleep(poll);
    };
    let mut lock = loop {
        match state.lock() {
            Ok(lock) => break lock,
            // A daemon pass holds it for a while; past the wait, the next scan will see the worktree.
            Err(e) if e.kind() == io::ErrorKind::WouldBlock && Instant::now() < deadline + wait => thread::sleep(poll),
            Err(e) => return Err(e),
        }
    };
    // Not `safe` by the deadline: journaled as a skip with the reason, so the user sees why it stayed.
    let (_, entries) = apply_locked(&mut lock, state, config, &[&candidate], Trigger::Session, &[], u64::MAX)?;
    cache::record_run(state, &entries)?;
    Ok(entries)
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;

    use sweep_core::{Action, Kind};

    use super::*;
    use crate::journal::{self, Outcome};

    struct Scratch(PathBuf);

    impl Scratch {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("sweep-session-end-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn git(dir: &Path, args: &[&str]) -> String {
        let identity = ["-c", "user.name=sweep", "-c", "user.email=sweep@example.invalid", "-c", "commit.gpgsign=false"];
        let out = std::process::Command::new("git").arg("-C").arg(dir).args(identity).args(args).output().unwrap();
        assert!(out.status.success(), "git {args:?} failed: {}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8_lossy(&out.stdout).trim().to_owned()
    }

    /// A repository under `root` with one fresh agent worktree, and a config whose only
    /// repository root is `root` and whose home has no session registry.
    fn fixture(root: &Path) -> (State, ScanConfig, PathBuf, PathBuf) {
        let repo = root.join("repo");
        fs::create_dir_all(&repo).unwrap();
        git(&repo, &["init", "-q", "-b", "main"]);
        fs::write(repo.join(".gitignore"), ".claude/\n").unwrap();
        git(&repo, &["add", "-A"]);
        git(&repo, &["commit", "-q", "-m", "init"]);
        let worktree = repo.join(".claude/worktrees/agent");
        git(&repo, &["worktree", "add", "-q", "-b", "agent", &worktree.to_string_lossy()]);
        let config = ScanConfig {
            home: root.join("home"),
            repo_roots: vec![root.to_path_buf()],
            ..ScanConfig::from_env().unwrap()
        };
        (State { root: root.join("state") }, config, repo, worktree)
    }

    #[test]
    fn reasons_that_keep_the_session_running_are_refused() {
        assert!(ends_session("prompt_input_exit") && ends_session("logout"));
        for reason in ["clear", "resume", "other", "bypass_permissions_disabled", "", "PROMPT_INPUT_EXIT"] {
            assert!(!ends_session(reason), "{reason}");
        }
    }

    #[test]
    fn removes_a_fresh_clean_worktree_and_journals_it() {
        let scratch = Scratch::new("removes");
        let (state, config, repo, worktree) = fixture(&scratch.0);
        let sha = git(&worktree, &["rev-parse", "HEAD"]);

        // From a folder below the worktree root, as a session that moved into `src/` would report.
        fs::create_dir_all(worktree.join("src")).unwrap();
        let entries = reap(&state, &config, &worktree.join("src")).unwrap();
        assert_eq!(entries.len(), 1);
        assert!(!worktree.exists());
        assert_eq!(git(&repo, &["rev-parse", "--verify", "agent"]), sha);

        let journal = journal::read_all(&state).unwrap();
        let outcomes: Vec<&Outcome> = journal.iter().map(|e| &e.outcome).collect();
        assert_eq!(outcomes, [&Outcome::Pending, &Outcome::Done]);
        assert!(journal.iter().all(|e| e.trigger == Trigger::Session && e.action == "git_worktree_remove"));
        assert_eq!(journal[1].note.as_deref(), Some(format!("branch agent at {sha}").as_str()));
    }

    #[test]
    fn a_dirty_worktree_stays_and_the_skip_says_why() {
        let scratch = Scratch::new("dirty");
        let (state, config, _, worktree) = fixture(&scratch.0);
        fs::write(worktree.join("notes.txt"), "wip").unwrap();

        let entries = reap_with(&state, &config, || worktrees::containing(&config, &worktree), Duration::ZERO, Duration::ZERO).unwrap();
        assert!(worktree.join("notes.txt").exists());
        let journal = journal::read_all(&state).unwrap();
        assert_eq!((journal.len(), &journal[0].outcome), (1, &entries[0].outcome));
        assert!(
            matches!(&journal[0].outcome, Outcome::Skipped { reason, .. } if reason.contains("1 uncommitted")),
            "{:?}",
            journal[0].outcome
        );
        // The app translates both the wrapper and the scan's own reason inside it.
        let Outcome::Skipped { reason_text: Some(text), .. } = &journal[0].outcome else { panic!("{:?}", journal[0].outcome) };
        let param = |name: &str| text.params.get(name).map(String::as_str);
        assert_eq!((text.key.as_str(), param("reason_key"), param("count")), ("journal.not_safe", Some("reason.wt_dirty"), Some("1")));
        assert!(param("reason").is_some_and(|reason| reason.contains("1 uncommitted")));
        assert_eq!(journal[0].trigger, Trigger::Session);
    }

    #[test]
    fn folders_outside_a_linked_worktree_change_nothing() {
        let scratch = Scratch::new("outside");
        let (state, config, repo, worktree) = fixture(&scratch.0);
        for dir in [repo.clone(), scratch.0.clone(), scratch.0.join("missing")] {
            assert!(reap(&state, &config, &dir).unwrap().is_empty(), "{}", dir.display());
        }
        assert!(worktree.exists());
        assert!(journal::read_all(&state).unwrap().is_empty());
    }

    #[test]
    fn waits_while_the_worktree_is_in_use_then_gives_up_with_a_skip() {
        let scratch = Scratch::new("busy");
        let (state, config, repo, worktree) = fixture(&scratch.0);
        let mut polls = 0;
        // Stands in for the ending session, still running inside on every poll.
        let busy = || {
            polls += 1;
            Some(Candidate {
                kind: Kind::Worktree,
                label: "Worktree agent (repo)".into(),
                path: worktree.clone(),
                bytes: 0,
                exact: true,
                verdict: Verdict::Keep,
                reason: "A live Claude Code session is running in it".into(),
                action: Action::GitWorktreeRemove { repo: repo.clone() },
                reason_text: None,
                hint_text: None,
            })
        };
        let entries = reap_with(&state, &config, busy, Duration::from_millis(50), Duration::from_millis(10)).unwrap();
        assert!(polls > 1);
        assert!(worktree.exists());
        assert!(matches!(&entries[0].outcome, Outcome::Skipped { reason, .. } if reason.contains("live Claude Code session")));
        assert_eq!(journal::read_all(&state).unwrap()[0].outcome, entries[0].outcome);
    }
}
