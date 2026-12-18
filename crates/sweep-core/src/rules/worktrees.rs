use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use rayon::prelude::*;

use crate::candidate::{Action, Candidate, Kind, Verdict};
use crate::sessions::Liveness;
use crate::rules::builds::artifact_names;
use crate::rules::git::{git, normalize, repositories};
use crate::size::{dir_size, is_older, is_tree_older};
use crate::ScanConfig;

/// Ignored directories that a build or install recreates; losing them costs time, not work.
const REGENERABLE_DIRS: [&str; 13] = [
    "node_modules",
    "target",
    "dist",
    "build",
    ".next",
    ".turbo",
    ".venv",
    "__pycache__",
    ".pytest_cache",
    ".ruff_cache",
    ".mypy_cache",
    "coverage",
    ".gradle",
];

/// Presence of any of these in a worktree's git dir means an operation is half done.
const IN_PROGRESS_MARKERS: [&str; 6] =
    ["rebase-merge", "rebase-apply", "MERGE_HEAD", "CHERRY_PICK_HEAD", "REVERT_HEAD", "BISECT_LOG"];

/// `liveness` must have been captured before any rule started a git child process, which
/// would otherwise show up in it as a process working in the repository.
pub fn scan(config: &ScanConfig, liveness: &Liveness) -> Vec<Candidate> {
    repositories(config)
        .par_iter()
        .flat_map(|repo| linked_worktrees(repo).into_par_iter().map(move |wt| (repo, wt)))
        .map(|(repo, wt)| assess(repo, wt, liveness, config.worktree_min_age))
        .collect()
}

/// Re-runs every gate on one worktree, right before it is removed: sessions start and files
/// change between the scan and the action, so the scan's verdict cannot be trusted by then.
pub fn recheck(repo: &Path, worktree: &Path, config: &ScanConfig) -> (Verdict, String) {
    let target = normalize(worktree);
    let Some(wt) = linked_worktrees(repo).into_iter().find(|wt| normalize(&wt.path) == target) else {
        return (Verdict::Review, "No longer a linked worktree of this repository".into());
    };
    match verdict(repo, &wt, &Liveness::capture(&config.home), config.worktree_min_age) {
        // Reported as `keep` here so that no approval given at scan time can cover it.
        (_, reason, Some(_)) => (Verdict::Keep, reason),
        (verdict, reason, None) => (verdict, reason),
    }
}

struct Worktree {
    path: PathBuf,
    locked: bool,
}

/// Branch and commit of a worktree, recorded before it is removed so it can be recreated.
pub fn describe_head(worktree: &Path) -> Option<String> {
    let sha = git(worktree, &["rev-parse", "HEAD"])?;
    Some(match git(worktree, &["symbolic-ref", "--quiet", "--short", "HEAD"]) {
        Some(branch) => format!("branch {} at {}", branch.trim(), sha.trim()),
        None => format!("detached HEAD at {}", sha.trim()),
    })
}

fn linked_worktrees(repo: &Path) -> Vec<Worktree> {
    let Some(out) = git(repo, &["worktree", "list", "--porcelain"]) else { return Vec::new() };
    parse_worktree_list(&out)
}

/// The first block of `git worktree list --porcelain` is the main worktree, which is never a candidate.
fn parse_worktree_list(porcelain: &str) -> Vec<Worktree> {
    porcelain
        .split("\n\n")
        .skip(1)
        .filter_map(|block| {
            let path = block.lines().find_map(|l| l.strip_prefix("worktree "))?;
            let locked = block.lines().any(|l| l == "locked" || l.starts_with("locked "));
            Some(Worktree { path: PathBuf::from(path.trim()), locked })
        })
        .collect()
}

fn assess(repo: &Path, wt: Worktree, liveness: &Liveness, min_age: Duration) -> Candidate {
    let (verdict, reason, by_hand) = verdict(repo, &wt, liveness, min_age);
    let action = match by_hand {
        None => Action::GitWorktreeRemove { repo: repo.to_path_buf() },
        Some(hint) => Action::Manual { hint },
    };
    Candidate {
        kind: Kind::Worktree,
        label: format!(
            "Worktree {} ({})",
            wt.path.file_name().unwrap_or_default().to_string_lossy(),
            repo.file_name().unwrap_or_default().to_string_lossy()
        ),
        bytes: dir_size(&wt.path),
        exact: true,
        verdict,
        reason,
        action,
        path: wt.path,
    }
}

/// `Safe` requires every gate to pass. A gate that cannot run yields `Review`.
/// The last element is set when sweep must never remove the worktree itself, approved or not:
/// `git worktree remove` deletes ignored files, and those have no other copy and no undo.
/// It says what the user has to look at before removing the worktree by hand.
fn verdict(repo: &Path, wt: &Worktree, liveness: &Liveness, min_age: Duration) -> (Verdict, String, Option<String>) {
    // `all` lists every untracked file instead of one line per directory; `matching` keeps an
    // ignored directory such as `node_modules/` as a single line despite that.
    let status = git(&wt.path, &["status", "--porcelain", "--untracked-files=all", "--ignored=matching"]);
    let (ignored, dirty): (Vec<&str>, Vec<&str>) =
        status.iter().flat_map(|s| s.lines()).filter(|l| !l.is_empty()).partition(|l| l.starts_with("!! "));
    // Ignored files exist nowhere else: a `.env` or a local database is lost for good.
    let precious: Vec<&str> = ignored.iter().map(|l| l[3..].trim_matches('"')).filter(|p| !is_regenerable(&wt.path, p)).collect();
    let (verdict, reason) = gates(repo, wt, liveness, min_age, status.is_some(), &dirty, &precious);
    let by_hand = if status.is_none() {
        Some("Git status could not be read, so the ignored files a removal would delete are unknown".to_owned())
    } else if precious.is_empty() {
        None
    } else {
        let shown = precious.iter().take(20).copied().collect::<Vec<_>>().join(", ");
        let more = if precious.len() > 20 { format!(" and {} more", precious.len() - 20) } else { String::new() };
        Some(format!(
            "Removing this worktree deletes ignored files that exist nowhere else: {shown}{more}. Save what you need, then run: git worktree remove \"{}\"",
            wt.path.display()
        ))
    };
    (verdict, reason, by_hand)
}

fn gates(
    repo: &Path,
    wt: &Worktree,
    liveness: &Liveness,
    min_age: Duration,
    status_read: bool,
    dirty: &[&str],
    precious: &[&str],
) -> (Verdict, String) {
    if wt.locked {
        return (Verdict::Keep, "Locked by git, likely in use by a session".into());
    }
    if let Some(reason) = liveness.user_within(&normalize(&wt.path), &normalize(repo)) {
        return (Verdict::Keep, reason);
    }

    // Any failure to read git state means we cannot prove the worktree is disposable.
    let Some(git_dir) = git(&wt.path, &["rev-parse", "--absolute-git-dir"]).map(|s| PathBuf::from(s.trim())) else {
        return (Verdict::Review, "Could not locate the worktree git directory".into());
    };
    if let Some(marker) = IN_PROGRESS_MARKERS.iter().find(|m| git_dir.join(m).exists()) {
        return (Verdict::Keep, format!("Git operation in progress ({marker})"));
    }
    if !status_read {
        return (Verdict::Review, "Could not read git status".into());
    }
    if !dirty.is_empty() {
        return (Verdict::Keep, format!("{} uncommitted or untracked file(s)", dirty.len()));
    }
    let Some(unpushed) = unpushed_commits(&wt.path) else {
        return (Verdict::Review, "Could not compare commits with other branches".into());
    };
    if unpushed > 0 {
        return (Verdict::Keep, format!("{unpushed} commit(s) not on any remote or other branch"));
    }

    if !precious.is_empty() {
        let shown = precious.iter().take(3).copied().collect::<Vec<_>>().join(", ");
        let more = if precious.len() > 3 { format!(" and {} more", precious.len() - 3) } else { String::new() };
        return (Verdict::Review, format!("Ignored files that cannot be regenerated: {shown}{more}"));
    }
    if let Some(reason) = liveness.unreadable() {
        return (Verdict::Review, reason.into());
    }
    // A worktree outside an agent-managed directory was most likely created by the user on purpose.
    if !is_agent_managed(&wt.path) {
        return (Verdict::Review, "Clean and preserved, but not in an agent-managed folder".into());
    }
    if !is_idle(&wt.path, &git_dir, min_age) {
        return (Verdict::Review, "Clean and preserved, but recently active".into());
    }
    (Verdict::Safe, "Agent worktree: clean, commits preserved elsewhere, unused and idle past the minimum age".into())
}

/// Deeper in the tree, `data/build/` or `docs/dist/` are too often real content that merely
/// shares a build directory's name: there a directory only counts when the folder holding it
/// has the project file whose build or install recreates it, as in a monorepo package.
fn is_regenerable(worktree: &Path, ignored_path: &str) -> bool {
    let path = ignored_path.trim_end_matches('/');
    path.split('/').next().is_some_and(|first| REGENERABLE_DIRS.contains(&first))
        || path.rsplit_once('/').is_some_and(|(project, name)| {
            REGENERABLE_DIRS.contains(&name) && artifact_names(&worktree.join(project)).contains(&name)
        })
}

/// Checkouts, commits and staging touch the git dir without touching the worktree, so both are
/// checked. `index` and `logs/HEAD` may legitimately be absent; anything else unreadable counts
/// as active. The worktree is walked last and only until the first fresh entry: an edit deep in
/// the tree leaves every directory above it looking old.
fn is_idle(worktree: &Path, git_dir: &Path, min_age: Duration) -> bool {
    let now = SystemTime::now();
    let paths = [
        (git_dir.join("HEAD"), true),
        (git_dir.join("index"), false),
        (git_dir.join("logs/HEAD"), false),
    ];
    paths.iter().all(|(path, required)| match fs::metadata(path) {
        Ok(meta) => is_older(&meta, now, min_age),
        Err(e) => !required && e.kind() == std::io::ErrorKind::NotFound,
    }) && fs::metadata(worktree).is_ok_and(|meta| is_tree_older(worktree, &meta, now, min_age))
}

fn is_agent_managed(path: &Path) -> bool {
    let normalized = path.to_string_lossy().replace('\\', "/").to_lowercase();
    ["/.claude/worktrees/", "/.claude-worktrees/", "/opencode/worktree/", "/.codex/worktrees/", "/.cursor/worktrees/"]
        .iter()
        .any(|marker| normalized.contains(marker))
}

/// Commits on HEAD that exist on no remote and on no local branch other than the current one.
fn unpushed_commits(worktree: &Path) -> Option<u64> {
    let current = git(worktree, &["symbolic-ref", "--quiet", "HEAD"]).map(|s| s.trim().to_owned());
    let refs = git(worktree, &["for-each-ref", "--format=%(refname)", "refs/heads", "refs/remotes"])?;
    let mut args: Vec<String> = vec!["rev-list".into(), "--count".into(), "HEAD".into(), "--not".into()];
    args.extend(refs.lines().filter(|r| Some(*r) != current.as_deref()).map(str::to_owned));
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    git(worktree, &args)?.trim().parse().ok()
}

#[cfg(test)]
mod tests {
    use std::process::Command;

    use super::*;

    const OLD: Duration = Duration::ZERO;
    const RECENT: Duration = Duration::from_secs(86_400);

    /// A throwaway repository under the system temp dir, removed on drop.
    struct Fixture {
        root: PathBuf,
    }

    impl Fixture {
        fn new(name: &str) -> Self {
            let root = std::env::temp_dir().join(format!("sweep-worktrees-{}-{name}", std::process::id()));
            // `create_dir` fails on an existing directory, so cleanup can never hit foreign data.
            fs::create_dir(&root).unwrap();
            let fixture = Self { root };
            let repo = fixture.repo();
            fs::create_dir(&repo).unwrap();
            run(&repo, &["init", "-q", "-b", "main"]);
            fs::write(repo.join(".gitignore"), ".env\nnode_modules/\n.claude/\n").unwrap();
            fixture.commit(&repo, "init");
            fixture
        }

        fn repo(&self) -> PathBuf {
            self.root.join("repo")
        }

        fn commit(&self, dir: &Path, message: &str) {
            run(dir, &["add", "-A"]);
            run(dir, &["commit", "-q", "-m", message]);
        }

        fn worktree(&self, relative: &str) -> Worktree {
            let path = self.repo().join(relative);
            let branch = path.file_name().unwrap().to_string_lossy().into_owned();
            run(&self.repo(), &["worktree", "add", "-q", "-b", &branch, &path.to_string_lossy()]);
            Worktree { path, locked: false }
        }

        fn agent_worktree(&self) -> Worktree {
            self.worktree(".claude/worktrees/agent")
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    fn run(dir: &Path, args: &[&str]) {
        let status = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(["-c", "user.name=sweep", "-c", "user.email=sweep@example.invalid", "-c", "commit.gpgsign=false", "-c", "core.autocrlf=false"])
            .args(args)
            .status()
            .unwrap();
        assert!(status.success(), "git {args:?} failed");
    }

    /// Tests never read the real registry or process table: a session of the
    /// developer running them must not change the outcome.
    fn nobody() -> Liveness {
        Liveness { session_cwds: Some(Vec::new()), process_cwds: Some(Vec::new()) }
    }

    #[test]
    fn parses_porcelain_and_skips_main_worktree() {
        let out = "worktree C:/r\nHEAD abc\nbranch refs/heads/main\n\nworktree C:/r/.claude/worktrees/a\nHEAD def\nbranch refs/heads/a\n\nworktree C:/r/.claude/worktrees/b\nHEAD 123\ndetached\nlocked claude session\n";
        let wts = parse_worktree_list(out);
        assert_eq!(wts.len(), 2);
        assert_eq!(wts[0].path, PathBuf::from("C:/r/.claude/worktrees/a"));
        assert!(!wts[0].locked);
        assert!(wts[1].locked);
    }

    #[test]
    fn regenerable_dirs_need_a_project_file_below_the_top_level() {
        let fx = Fixture::new("regenerable");
        let wt = fx.repo();
        fs::create_dir_all(wt.join("packages/app")).unwrap();
        fs::write(wt.join("packages/app/package.json"), "{}").unwrap();
        fs::create_dir_all(wt.join("crates/core")).unwrap();
        fs::write(wt.join("crates/core/Cargo.toml"), "").unwrap();

        assert!(is_regenerable(&wt, "node_modules/"));
        assert!(is_regenerable(&wt, "target/debug/app.exe"));
        assert!(is_regenerable(&wt, "packages/app/node_modules/"));
        assert!(is_regenerable(&wt, "crates/core/target/"));
        // No Cargo.toml next to it, and `dist` is never assumed to be build output that deep.
        assert!(!is_regenerable(&wt, "packages/app/target/"));
        assert!(!is_regenerable(&wt, "docs/dist/"));
        assert!(!is_regenerable(&wt, "data/node_modules/"));
        assert!(!is_regenerable(&wt, ".env"));
        assert!(!is_regenerable(&wt, "packages/app/.env"));
        assert!(!is_regenerable(&wt, "targets/data.db"));
    }

    #[test]
    fn nested_untracked_and_nested_ignored_files_are_seen() {
        let fx = Fixture::new("nested");
        let wt = fx.agent_worktree();
        fs::create_dir_all(wt.path.join("packages/app/node_modules")).unwrap();
        fs::write(wt.path.join("packages/app/node_modules/dep.js"), "x").unwrap();
        let (verdict, reason, _) = verdict(&fx.repo(), &wt, &nobody(), OLD);
        assert_eq!(verdict, Verdict::Review);
        assert!(reason.contains("packages/app/node_modules"), "{reason}");

        // Once the package that installs it is committed, the folder is only a reinstall away.
        fs::write(wt.path.join("packages/app/package.json"), "{}").unwrap();
        fx.commit(&wt.path, "package");
        run(&wt.path, &["branch", "kept"]);
        let (verdict, reason, by_hand) = super::verdict(&fx.repo(), &wt, &nobody(), OLD);
        assert_eq!((verdict, by_hand), (Verdict::Safe, None), "{reason}");

        fs::create_dir_all(wt.path.join("notes/deep")).unwrap();
        fs::write(wt.path.join("notes/deep/a.txt"), "wip").unwrap();
        fs::write(wt.path.join("notes/deep/b.txt"), "wip").unwrap();
        let (verdict, reason, _) = super::verdict(&fx.repo(), &wt, &nobody(), OLD);
        assert_eq!(verdict, Verdict::Keep);
        assert!(reason.starts_with("2 "), "{reason}");
    }

    #[test]
    fn repository_configured_programs_are_not_run() {
        let fx = Fixture::new("fsmonitor");
        let wt = fx.agent_worktree();
        let marker = fx.root.join("ran.txt");
        let script = fx.root.join("monitor.sh");
        fs::write(&script, format!("#!/bin/sh\necho ran > '{}'\n", marker.to_string_lossy().replace('\\', "/"))).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
        }
        run(&fx.repo(), &["config", "core.fsmonitor", &script.to_string_lossy().replace('\\', "/")]);

        // Proves the fixture is live: plain git does run the configured program.
        let plain = Command::new("git").arg("-C").arg(&wt.path).args(["status", "--porcelain"]).output().unwrap();
        assert!(plain.status.success());
        assert!(marker.exists(), "fixture fsmonitor program did not run");
        fs::remove_file(&marker).unwrap();

        assert_eq!(verdict(&fx.repo(), &wt, &nobody(), OLD).0, Verdict::Safe);
        assert!(describe_head(&wt.path).unwrap().starts_with("branch agent at "));
        assert!(!marker.exists());
    }

    #[test]
    fn clean_old_agent_worktree_is_safe() {
        let fx = Fixture::new("safe");
        let wt = fx.agent_worktree();
        fs::create_dir(wt.path.join("node_modules")).unwrap();
        fs::write(wt.path.join("node_modules/dep.js"), "x").unwrap();
        let git_dir = git(&wt.path, &["rev-parse", "--absolute-git-dir"]).unwrap();
        let index = Path::new(git_dir.trim()).join("index");
        // Make the cached stat data stale so that a plain `git status` would rewrite the index.
        fs::write(wt.path.join(".gitignore"), fs::read(wt.path.join(".gitignore")).unwrap()).unwrap();
        let before = fs::metadata(&index).unwrap().modified().unwrap();
        std::thread::sleep(Duration::from_millis(50));
        assert_eq!(verdict(&fx.repo(), &wt, &nobody(), OLD).0, Verdict::Safe);
        assert_eq!(fs::metadata(&index).unwrap().modified().unwrap(), before);
    }

    #[test]
    fn clean_recent_agent_worktree_is_review() {
        let fx = Fixture::new("recent");
        let wt = fx.agent_worktree();
        assert_eq!(verdict(&fx.repo(), &wt, &nobody(), RECENT).0, Verdict::Review);
    }

    #[test]
    fn clean_old_user_worktree_is_review() {
        let fx = Fixture::new("user");
        let wt = fx.worktree("../feature");
        assert_eq!(verdict(&fx.repo(), &wt, &nobody(), OLD).0, Verdict::Review);
    }

    #[test]
    fn dirty_worktree_is_keep() {
        let fx = Fixture::new("dirty");
        let wt = fx.agent_worktree();
        fs::write(wt.path.join("notes.txt"), "wip").unwrap();
        assert_eq!(verdict(&fx.repo(), &wt, &nobody(), OLD).0, Verdict::Keep);
    }

    #[test]
    fn ignored_env_file_is_review_and_named() {
        let fx = Fixture::new("ignored");
        let wt = fx.agent_worktree();
        fs::write(wt.path.join(".env"), "SECRET=1").unwrap();
        let (verdict, reason, by_hand) = verdict(&fx.repo(), &wt, &nobody(), OLD);
        assert_eq!(verdict, Verdict::Review);
        assert!(reason.contains(".env"), "{reason}");
        assert!(by_hand.is_some());
        // Nothing sweep can execute, so no approval can delete the file. The hint is about the
        // ignored file even when the verdict is decided by something else.
        fs::write(wt.path.join("notes.txt"), "wip").unwrap();
        let candidate = assess(&fx.repo(), wt, &nobody(), OLD);
        assert_eq!(candidate.verdict, Verdict::Keep);
        assert!(candidate.reason.contains("uncommitted"), "{}", candidate.reason);
        assert!(matches!(&candidate.action, Action::Manual { hint } if hint.contains(".env")), "{:?}", candidate.action);
    }

    #[test]
    fn unpushed_commit_is_keep() {
        let fx = Fixture::new("unpushed");
        let wt = fx.agent_worktree();
        fs::write(wt.path.join("feature.txt"), "work").unwrap();
        fx.commit(&wt.path, "feature");
        assert_eq!(verdict(&fx.repo(), &wt, &nobody(), OLD).0, Verdict::Keep);
    }

    #[test]
    fn merge_in_progress_is_keep() {
        let fx = Fixture::new("merging");
        let wt = fx.agent_worktree();
        let git_dir = git(&wt.path, &["rev-parse", "--absolute-git-dir"]).unwrap();
        fs::write(Path::new(git_dir.trim()).join("MERGE_HEAD"), "").unwrap();
        let (verdict, reason, _) = verdict(&fx.repo(), &wt, &nobody(), OLD);
        assert_eq!(verdict, Verdict::Keep);
        assert!(reason.contains("MERGE_HEAD"), "{reason}");
    }

    #[test]
    fn live_session_or_process_is_keep() {
        let fx = Fixture::new("claimed");
        let wt = fx.agent_worktree();
        let inside = vec![normalize(&wt.path.join("src"))];
        let parent = vec![normalize(&fx.repo())];
        let between = vec![normalize(&fx.repo().join(".claude"))];
        let sibling = vec![normalize(&fx.repo().join(".claude/worktrees/agent-2"))];
        // A session in the folder holding the repository, like one opened in the home folder.
        let above = vec![normalize(&fx.root)];

        for cwds in [inside.clone(), parent.clone(), between] {
            let liveness = Liveness { session_cwds: Some(cwds), ..nobody() };
            assert_eq!(verdict(&fx.repo(), &wt, &liveness, OLD).0, Verdict::Keep);
        }
        let liveness = Liveness { session_cwds: Some(above), ..nobody() };
        assert_eq!(verdict(&fx.repo(), &wt, &liveness, OLD).0, Verdict::Safe);
        let liveness = Liveness { process_cwds: Some(inside), ..nobody() };
        assert_eq!(verdict(&fx.repo(), &wt, &liveness, OLD).0, Verdict::Keep);

        // A process sitting in the main repo is not inside the worktree.
        let liveness = Liveness { session_cwds: Some(sibling), process_cwds: Some(parent) };
        assert_eq!(verdict(&fx.repo(), &wt, &liveness, OLD).0, Verdict::Safe);
    }

    #[test]
    fn live_session_above_a_worktree_kept_outside_its_repo_is_keep() {
        let fx = Fixture::new("outside");
        let wt = fx.worktree("../.claude-worktrees/repo/agent");
        assert_eq!(verdict(&fx.repo(), &wt, &nobody(), OLD).0, Verdict::Safe);
        let holder = vec![normalize(&fx.root.join(".claude-worktrees/repo"))];
        let liveness = Liveness { session_cwds: Some(holder), ..nobody() };
        assert_eq!(verdict(&fx.repo(), &wt, &liveness, OLD).0, Verdict::Keep);
    }

    #[test]
    fn unknown_liveness_is_never_safe() {
        let fx = Fixture::new("unknown");
        let wt = fx.agent_worktree();
        let liveness = Liveness { session_cwds: None, ..nobody() };
        assert_eq!(verdict(&fx.repo(), &wt, &liveness, OLD).0, Verdict::Review);
        let liveness = Liveness { process_cwds: None, ..nobody() };
        assert_eq!(verdict(&fx.repo(), &wt, &liveness, OLD).0, Verdict::Review);
    }

    #[test]
    fn scan_finds_linked_worktrees_without_modifying_them() {
        let fx = Fixture::new("scan");
        let wt = fx.agent_worktree();
        // Only the worktree rule runs here, so the remaining fields keep their defaults;
        // this also keeps the test compiling when `ScanConfig` gains fields.
        let config = ScanConfig {
            home: fx.root.join("home"),
            repo_roots: vec![fx.root.clone()],
            worktree_min_age: RECENT,
            ..ScanConfig::from_env().unwrap()
        };
        let found = scan(&config, &Liveness::capture(&config.home));
        assert_eq!(found.len(), 1);
        assert_eq!(normalize(&found[0].path), normalize(&wt.path));
        assert_eq!(found[0].verdict, Verdict::Review);
        assert!(wt.path.join(".gitignore").exists());
    }
}
