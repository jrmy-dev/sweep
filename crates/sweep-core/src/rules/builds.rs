//! Build artifacts left behind in repositories nobody has worked in for a while.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, SystemTime};

use rayon::prelude::*;

use crate::candidate::{Action, Candidate, Kind, Text, Verdict};
use crate::sessions::Liveness;
use crate::rules::git::{git, git_command, liveness_key, repositories};
use crate::size::{dir_size, is_older, is_reparse_point, is_tree_older};
use crate::ScanConfig;

/// Marker files of a project type and the directories its build or install recreates.
/// `dist` is deliberately absent: it is sometimes committed output.
const ARTIFACTS: [(&[&str], &[&str]); 4] = [
    (&["Cargo.toml"], &["target"]),
    (&["package.json"], &["node_modules", ".next", ".turbo"]),
    (&["pyproject.toml", "requirements.txt"], &[".venv", "__pycache__", ".pytest_cache", ".ruff_cache", ".mypy_cache"]),
    (&["build.gradle", "build.gradle.kts"], &["build", ".gradle"]),
];

/// A write inside a build directory this recently may come from a build that is still running,
/// which git activity says nothing about.
const BUILD_QUIET: Duration = Duration::from_secs(24 * 3600);

/// `liveness` must have been captured before any rule started a git child process, which
/// would otherwise show up in it as a process working in the repository.
pub fn scan(config: &ScanConfig, liveness: &Liveness) -> Vec<Candidate> {
    repositories(config).par_iter().flat_map(|repo| scan_repo(repo, config.build_min_age, liveness)).collect()
}

/// Re-runs every gate on one build directory, right before it is moved: builds and sessions
/// start between the scan and the action. Only `Safe` means that every gate passed; the
/// candidate itself stays `review`, because a person approves each one.
pub fn recheck(artifact: &Path, config: &ScanConfig) -> (Verdict, String) {
    // `symlink_metadata` does not follow links: a junction must be seen as one, not as its target.
    let meta = match fs::symlink_metadata(artifact) {
        Ok(meta) if meta.is_dir() && !is_reparse_point(&meta) => meta,
        Ok(_) => return (Verdict::Keep, "No longer a plain directory; links are never moved".into()),
        Err(e) => return (Verdict::Keep, format!("The directory could not be read: {e}")),
    };
    // The innermost one: a repository nested in another is judged on its own activity.
    let repo = repositories(config).into_iter().filter(|repo| artifact.starts_with(repo)).max_by_key(|repo| repo.components().count());
    let Some(repo) = repo else {
        return (Verdict::Keep, "Not inside a repository found under the configured roots".into());
    };
    // The .NET pair rule is left out on purpose: once `bin` is in quarantine, `obj` is alone.
    let named = |project: &Path| artifact.file_name().and_then(|n| n.to_str()).is_some_and(|n| artifact_names(project).contains(&n));
    if !artifact.parent().is_some_and(|project| project_dirs(&repo).iter().any(|p| p == project) && named(project)) {
        return (Verdict::Keep, "Not a build or dependency folder of a project in this repository".into());
    }
    // The slow walk comes first, so that the gates most likely to change are checked last.
    if !is_tree_older(artifact, &meta, SystemTime::now(), BUILD_QUIET) {
        return (Verdict::Keep, "Something inside was modified in the last 24 hours; a build may be running".into());
    }
    if ignored(&repo, vec![artifact.to_path_buf()]).is_empty() {
        return (Verdict::Keep, "Git does not report it as ignored".into());
    }
    if !is_inactive(&repo, config.build_min_age) {
        return (Verdict::Keep, "The repository has recent git activity, or its git state could not be read".into());
    }
    if let Some(blocked) = in_use(&repo, &Liveness::capture(&config.home)) {
        return blocked;
    }
    (Verdict::Safe, "Still ignored by git, in a repository that is inactive and unused".into())
}

/// Why the repository must be left alone, going by who is working in it. A signal that could
/// not be read blocks as well: it cannot prove the repository unused. A session in a folder
/// above the repository does not block: the other gates see it as soon as it builds here.
fn in_use(repo: &Path, liveness: &Liveness) -> Option<(Verdict, String)> {
    if let Some((reason, _)) = liveness.user_inside(&liveness_key(repo)) {
        return Some((Verdict::Keep, format!("Repository in use: {reason}")));
    }
    liveness.unreadable().map(|(reason, _)| (Verdict::Review, reason.into()))
}

fn scan_repo(repo: &Path, min_age: Duration, liveness: &Liveness) -> Vec<Candidate> {
    if in_use(repo, liveness).is_some() || !is_inactive(repo, min_age) {
        return Vec::new();
    }
    let repo_name = repo.file_name().unwrap_or_default().to_string_lossy();
    let days = min_age.as_secs() / 86_400;
    let artifacts = project_dirs(repo).iter().flat_map(|project| artifact_dirs(project)).collect();
    ignored(repo, artifacts)
        .into_par_iter()
        .map(|dir| {
            let relative = dir.strip_prefix(repo).unwrap_or(&dir).parent().unwrap_or(Path::new(""));
            let owner = Path::new(&*repo_name).join(relative).to_string_lossy().replace('\\', "/");
            let owner = owner.trim_end_matches('/');
            Candidate {
                kind: Kind::BuildArtifacts,
                label: format!("{} ({owner})", dir.file_name().unwrap_or_default().to_string_lossy()),
                bytes: dir_size(&dir),
                exact: true,
                verdict: Verdict::Review,
                reason: format!(
                    "Ignored by git, in a repository with no commit or git activity for {days} days; the next build or install recreates it"
                ),
                reason_text: Some(Text::new("reason.build_ignored").with("count", days)),
                hint_text: None,
                action: Action::QuarantinePath,
                path: dir,
            }
        })
        .collect()
}

/// The repository root plus its direct sub-directories, which covers simple monorepos.
fn project_dirs(repo: &Path) -> Vec<PathBuf> {
    let nested = fs::read_dir(repo).into_iter().flatten().flatten().filter_map(|entry| {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        // Hidden and artifact directories hold third-party projects, never the user's own.
        let skipped = name.starts_with('.') || ARTIFACTS.iter().any(|(_, dirs)| dirs.contains(&&*name));
        // A sub-directory with its own `.git` is a submodule, a nested repository or a linked
        // worktree: its activity is not this repository's, so its output is not judged here.
        let shares_git = entry.path().join(".git").try_exists().is_ok_and(|found| !found);
        // `file_type` does not follow links, so a junction can never lead outside the repository.
        (!skipped && shares_git && entry.file_type().is_ok_and(|t| t.is_dir())).then(|| entry.path())
    });
    std::iter::once(repo.to_path_buf()).chain(nested).collect()
}

/// Directory names that a build or install recreates in `project`, going by its marker files.
pub(crate) fn artifact_names(project: &Path) -> Vec<&'static str> {
    let mut names: Vec<&str> = ARTIFACTS
        .iter()
        .filter(|(markers, _)| markers.iter().any(|m| project.join(m).is_file()))
        .flat_map(|(_, dirs)| dirs.iter().copied())
        .collect();
    let has_csproj = fs::read_dir(project)
        .is_ok_and(|entries| entries.flatten().any(|e| e.path().extension().is_some_and(|ext| ext == "csproj")));
    if has_csproj {
        names.extend(["bin", "obj"]);
    }
    names
}

fn artifact_dirs(project: &Path) -> Vec<PathBuf> {
    // Not followed: a junction named `node_modules` leads to a directory that belongs elsewhere,
    // and it would be measured, then moved, as if it were this project's.
    let plain = |dir: &PathBuf| fs::symlink_metadata(dir).is_ok_and(|meta| meta.is_dir() && !is_reparse_point(&meta));
    let mut found: Vec<PathBuf> = artifact_names(project).iter().map(|name| project.join(name)).filter(plain).collect();
    // `bin` alone is a common name for hand-written scripts; only the pair is a .NET build output.
    let has = |name: &str| found.iter().any(|dir| dir.ends_with(name));
    if has("bin") != has("obj") {
        found.retain(|dir| !dir.ends_with("bin") && !dir.ends_with("obj"));
    }
    found
}

/// Which of `dirs` git ignores, asked in one process per repository rather than one per directory.
/// Any failure reports nothing as ignored, so the directories are left alone.
fn ignored(repo: &Path, dirs: Vec<PathBuf>) -> Vec<PathBuf> {
    // Relative, with forward slashes: git echoes each matching path back exactly as it was given.
    let relative = |dir: &PathBuf| Some(dir.strip_prefix(repo).ok()?.to_str()?.replace('\\', "/"));
    let asked: Vec<(String, PathBuf)> = dirs.into_iter().filter_map(|dir| Some((relative(&dir)?, dir))).collect();
    if asked.is_empty() {
        return Vec::new();
    }
    let input: String = asked.iter().flat_map(|(name, _)| [name.as_str(), "\0"]).collect();
    let spawned = git_command(repo)
        .args(["check-ignore", "--stdin", "-z"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn();
    let Ok(mut child) = spawned else { return Vec::new() };
    let Some(mut stdin) = child.stdin.take() else { return Vec::new() };
    // Written from another thread and closed there: git answers while it reads, and neither
    // side may block on a full pipe.
    let out = std::thread::scope(|scope| {
        scope.spawn(move || stdin.write_all(input.as_bytes()));
        child.wait_with_output()
    });
    // Exit code 1 means nothing is ignored, 128 an error.
    let Some(out) = out.ok().filter(|out| out.status.code() == Some(0)) else { return Vec::new() };
    let echoed = String::from_utf8_lossy(&out.stdout);
    let echoed: Vec<&str> = echoed.split('\0').collect();
    asked.into_iter().filter(|(name, _)| echoed.contains(&name.as_str())).map(|(_, dir)| dir).collect()
}

/// Anything that cannot be read counts as activity.
fn is_inactive(repo: &Path, min_age: Duration) -> bool {
    let now = SystemTime::now();
    let git_dir = repo.join(".git");
    let idle = |file: &str, required: bool| match fs::metadata(git_dir.join(file)) {
        Ok(meta) => is_older(&meta, now, min_age),
        Err(e) => !required && e.kind() == std::io::ErrorKind::NotFound,
    };
    if !idle("HEAD", true) || !idle("index", false) {
        return false;
    }
    // `--all` also sees commits made in linked worktrees, which never touch the main HEAD or index.
    let Some(last_commit) = git(repo, &["log", "-1", "--all", "--format=%ct"]).and_then(|out| out.trim().parse::<u64>().ok())
    else {
        return false;
    };
    let now_secs = now.duration_since(SystemTime::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    now_secs.saturating_sub(last_commit) >= min_age.as_secs()
}

#[cfg(test)]
mod tests {
    use std::process::Command;

    use super::*;

    const OLD: Duration = Duration::ZERO;
    const RECENT: Duration = Duration::from_secs(86_400);
    const DAY: Duration = Duration::from_secs(86_400);

    struct Fixture(PathBuf);

    impl Fixture {
        /// A committed repository ignoring `node_modules/` only, with a Node project at the
        /// root, a Rust project in `api/` and build output for both, last written two days ago.
        fn new(name: &str) -> Self {
            let root = std::env::temp_dir().join(format!("sweep-builds-{}-{name}", std::process::id()));
            // `create_dir` fails on an existing directory, so cleanup can never hit foreign data.
            fs::create_dir(&root).unwrap();
            let fixture = Self(root);
            let repo = fixture.repo();
            fs::create_dir_all(repo.join("api")).unwrap();
            fs::write(repo.join(".gitignore"), "node_modules/\n").unwrap();
            fs::write(repo.join("package.json"), "{}").unwrap();
            fs::write(repo.join("api/Cargo.toml"), "").unwrap();
            run(&repo, &["init", "-q", "-b", "main"]);
            run(&repo, &["add", "-A"]);
            run(&repo, &["commit", "-q", "-m", "init"]);
            for dir in ["node_modules", "dist", "api/target"] {
                fs::create_dir(repo.join(dir)).unwrap();
                fs::write(repo.join(dir).join("out.bin"), [0u8; 10]).unwrap();
                backdate(&repo.join(dir), 2 * DAY);
            }
            fixture
        }

        fn repo(&self) -> PathBuf {
            self.0.join("repo")
        }

        /// The fixture is the only repository root, and its empty home has no session registry:
        /// a session of the developer running the tests cannot change the outcome.
        fn config(&self, build_min_age: Duration) -> ScanConfig {
            ScanConfig {
                home: self.0.join("home"),
                repo_roots: vec![self.0.clone()],
                build_min_age,
                ..ScanConfig::from_env().unwrap()
            }
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn run(dir: &Path, args: &[&str]) {
        let status = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(["-c", "user.name=sweep", "-c", "user.email=sweep@example.invalid", "-c", "commit.gpgsign=false"])
            .args(args)
            // Commits are dated long ago, so that a test can age the rest of the git state.
            .env("GIT_COMMITTER_DATE", "2001-01-01T00:00:00+0000")
            .status()
            .unwrap();
        assert!(status.success(), "git {args:?} failed");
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
        options.open(path).unwrap().set_modified(SystemTime::now() - age).unwrap();
    }

    /// Tests of the scan never read the real registry or process table.
    fn nobody() -> Liveness {
        Liveness { session_cwds: Some(Vec::new()), process_cwds: Some(Vec::new()) }
    }

    fn blocked_by(artifact: &Path, config: &ScanConfig, text: &str) {
        let (verdict, reason) = recheck(artifact, config);
        assert_ne!(verdict, Verdict::Safe, "{reason}");
        assert!(reason.contains(text), "{reason}");
    }

    #[test]
    fn ignored_artifacts_of_an_inactive_repo_are_reported() {
        let fx = Fixture::new("inactive");
        let found = scan_repo(&fx.repo(), OLD, &nobody());
        // `api/target` is not ignored and `dist` is never considered.
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].label, "node_modules (repo)");
        assert_eq!(found[0].path, fx.repo().join("node_modules"));
        assert_eq!(found[0].bytes, 10);
        // Movable, but only once a person has approved it.
        assert_eq!((found[0].kind, found[0].verdict), (Kind::BuildArtifacts, Verdict::Review));
        assert_eq!(found[0].action, Action::QuarantinePath);
        assert_eq!(serde_json::to_string(&found[0].action).unwrap(), r#"{"type":"quarantine_path"}"#);
    }

    #[test]
    fn nested_project_is_labelled_with_its_folder() {
        let fx = Fixture::new("nested");
        fs::write(fx.repo().join(".git/info/exclude"), "target/\n").unwrap();
        let labels: Vec<String> = scan_repo(&fx.repo(), OLD, &nobody()).into_iter().map(|c| c.label).collect();
        assert!(labels.contains(&"target (repo/api)".to_owned()), "{labels:?}");

        // With a `.git` of its own, `api` is another checkout whose activity this repository cannot see.
        fs::write(fx.repo().join("api/.git"), "gitdir: elsewhere").unwrap();
        let labels: Vec<String> = scan_repo(&fx.repo(), OLD, &nobody()).into_iter().map(|c| c.label).collect();
        assert_eq!(labels, ["node_modules (repo)"]);
        blocked_by(&fx.repo().join("api/target"), &fx.config(OLD), "Not a build or dependency folder");
    }

    #[test]
    fn active_repo_is_left_alone() {
        let fx = Fixture::new("active");
        assert!(scan_repo(&fx.repo(), RECENT, &nobody()).is_empty());
    }

    #[test]
    fn repo_in_use_or_of_unknown_use_is_left_alone() {
        let fx = Fixture::new("session");
        let inside = vec![liveness_key(&fx.repo().join("api"))];
        // A sibling folder, and the folder holding the repository, as a session in the home folder would be.
        let elsewhere = vec![liveness_key(&fx.0.join("other")), liveness_key(&fx.0)];
        let found = |liveness: Liveness| scan_repo(&fx.repo(), OLD, &liveness).len();
        assert_eq!(found(Liveness { session_cwds: Some(inside.clone()), ..nobody() }), 0);
        assert_eq!(found(Liveness { process_cwds: Some(inside), ..nobody() }), 0);
        assert_eq!(found(Liveness { session_cwds: Some(elsewhere.clone()), process_cwds: Some(elsewhere) }), 1);
        // A signal that could not be read proves nothing.
        assert_eq!(found(Liveness { session_cwds: None, ..nobody() }), 0);
        assert_eq!(found(Liveness { process_cwds: None, ..nobody() }), 0);
    }

    #[test]
    fn dotnet_output_needs_both_bin_and_obj() {
        let fx = Fixture::new("dotnet");
        let project = fx.0.join("app");
        fs::create_dir_all(project.join("bin")).unwrap();
        fs::write(project.join("app.csproj"), "").unwrap();
        assert!(artifact_dirs(&project).is_empty());
        fs::create_dir(project.join("obj")).unwrap();
        assert_eq!(artifact_dirs(&project).len(), 2);
    }

    #[test]
    fn recheck_blocks_once_git_no_longer_ignores_the_artifact() {
        let fx = Fixture::new("unignored");
        let (config, artifact) = (fx.config(OLD), fx.repo().join("node_modules"));
        assert_eq!(recheck(&artifact, &config).0, Verdict::Safe);

        // A file added by force is tracked work, whatever the ignore rules say about its folder.
        run(&fx.repo(), &["add", "-f", "node_modules/out.bin"]);
        blocked_by(&artifact, &config, "ignored");
        run(&fx.repo(), &["rm", "-q", "--cached", "node_modules/out.bin"]);
        assert_eq!(recheck(&artifact, &config).0, Verdict::Safe);

        fs::write(fx.repo().join(".gitignore"), "").unwrap();
        blocked_by(&artifact, &config, "ignored");
        assert!(artifact.join("out.bin").exists());
    }

    #[test]
    fn recheck_blocks_once_the_repository_is_active_again() {
        let fx = Fixture::new("reactivated");
        let (config, artifact) = (fx.config(30 * DAY), fx.repo().join("node_modules"));
        blocked_by(&artifact, &config, "recent git activity");
        for file in ["HEAD", "index"] {
            backdate(&fx.repo().join(".git").join(file), 40 * DAY);
        }
        assert_eq!(recheck(&artifact, &config).0, Verdict::Safe);

        // Staging a file rewrites the index, which is how work shows before any commit.
        fs::write(fx.repo().join("notes.txt"), "wip").unwrap();
        run(&fx.repo(), &["add", "notes.txt"]);
        blocked_by(&artifact, &config, "recent git activity");
    }

    #[test]
    fn repository_without_a_commit_is_left_alone() {
        let fx = Fixture::new("uncommitted");
        let (config, artifact) = (fx.config(OLD), fx.repo().join("node_modules"));
        assert_eq!(recheck(&artifact, &config).0, Verdict::Safe);

        // Same files, same ignore rules, but no commit for `git log` to date the activity by.
        fs::remove_dir_all(fx.repo().join(".git")).unwrap();
        run(&fx.repo(), &["init", "-q", "-b", "main"]);
        assert!(scan_repo(&fx.repo(), OLD, &nobody()).is_empty());
        blocked_by(&artifact, &config, "could not be read");
    }

    #[test]
    fn recheck_blocks_while_a_session_sits_in_the_repository() {
        let fx = Fixture::new("claimed");
        let (config, artifact) = (fx.config(OLD), fx.repo().join("node_modules"));
        assert_eq!(recheck(&artifact, &config).0, Verdict::Safe);

        // This test process stands in for the session: its pid is live, its recorded cwd is in the repository.
        let sessions = config.home.join(".claude/sessions");
        fs::create_dir_all(&sessions).unwrap();
        let session = serde_json::json!({ "pid": std::process::id(), "cwd": fx.repo().join("api") });
        fs::write(sessions.join("1.json"), session.to_string()).unwrap();
        blocked_by(&artifact, &config, "A live Claude Code session is running in");

        // A registry that cannot be understood is not an empty one.
        fs::write(sessions.join("1.json"), "{").unwrap();
        let (verdict, reason) = recheck(&artifact, &config);
        assert_eq!(verdict, Verdict::Review, "{reason}");
    }

    #[test]
    fn recheck_refuses_what_the_scan_would_not_propose() {
        let fx = Fixture::new("refused");
        let config = fx.config(OLD);
        let repo = fx.repo();
        fs::write(repo.join(".gitignore"), "node_modules/\ndist/\ndata/\n").unwrap();
        fs::create_dir(repo.join("data")).unwrap();
        backdate(&repo.join("data"), 2 * DAY);

        // Ignored, but not something a build recreates.
        blocked_by(&repo.join("dist"), &config, "Not a build or dependency folder");
        blocked_by(&repo.join("data"), &config, "Not a build or dependency folder");
        blocked_by(&repo.join("api/target"), &config, "ignored");
        blocked_by(&repo.join("api/gone"), &config, "could not be read");
        blocked_by(&repo.join("package.json"), &config, "plain directory");
        let elsewhere = ScanConfig { repo_roots: vec![fx.0.join("home")], ..fx.config(OLD) };
        blocked_by(&repo.join("node_modules"), &elsewhere, "configured roots");

        assert_eq!(recheck(&repo.join("node_modules"), &config).0, Verdict::Safe);
        fs::create_dir(repo.join("node_modules/.cache")).unwrap();
        blocked_by(&repo.join("node_modules"), &config, "24 hours");
    }

    #[test]
    fn half_of_a_dotnet_pair_still_passes_the_recheck() {
        let fx = Fixture::new("dotnet-half");
        let (config, repo) = (fx.config(OLD), fx.repo());
        fs::write(repo.join(".gitignore"), "bin/\nobj/\n").unwrap();
        fs::write(repo.join("app.csproj"), "").unwrap();
        for dir in ["bin", "obj"] {
            fs::create_dir(repo.join(dir)).unwrap();
            backdate(&repo.join(dir), 2 * DAY);
        }
        assert_eq!(scan_repo(&repo, OLD, &nobody()).len(), 2);
        // What a clean does to the first of the two.
        fs::remove_dir(repo.join("bin")).unwrap();
        assert!(scan_repo(&repo, OLD, &nobody()).is_empty());
        assert_eq!(recheck(&repo.join("obj"), &config).0, Verdict::Safe);
    }

    #[cfg(windows)]
    #[test]
    fn a_junction_is_neither_proposed_nor_passed() {
        let fx = Fixture::new("junction");
        let (config, repo) = (fx.config(OLD), fx.repo());
        let elsewhere = fx.0.join("elsewhere");
        fs::create_dir(&elsewhere).unwrap();
        fs::write(elsewhere.join("precious.txt"), b"data").unwrap();
        backdate(&elsewhere, 2 * DAY);
        fs::remove_dir_all(repo.join("node_modules")).unwrap();
        // A junction needs no privilege, unlike a symlink.
        let made = Command::new("cmd").args(["/C", "mklink", "/J"]).arg(repo.join("node_modules")).arg(&elsewhere).output().unwrap();
        assert!(made.status.success(), "{}", String::from_utf8_lossy(&made.stderr));

        assert!(scan_repo(&repo, OLD, &nobody()).is_empty());
        blocked_by(&repo.join("node_modules"), &config, "links are never moved");
        // Removing a junction with `remove_dir` drops the link only, never its target.
        fs::remove_dir(repo.join("node_modules")).unwrap();
        assert!(elsewhere.join("precious.txt").exists());
    }

    #[cfg(unix)]
    #[test]
    fn a_symlink_is_neither_proposed_nor_passed() {
        let fx = Fixture::new("symlink");
        let (config, repo) = (fx.config(OLD), fx.repo());
        let elsewhere = fx.0.join("elsewhere");
        fs::create_dir(&elsewhere).unwrap();
        fs::write(elsewhere.join("precious.txt"), b"data").unwrap();
        backdate(&elsewhere, 2 * DAY);
        fs::remove_dir_all(repo.join("node_modules")).unwrap();
        std::os::unix::fs::symlink(&elsewhere, repo.join("node_modules")).unwrap();

        assert!(scan_repo(&repo, OLD, &nobody()).is_empty());
        blocked_by(&repo.join("node_modules"), &config, "links are never moved");
        // A symlink is a file to `remove_file`, which drops the link only, never its target.
        fs::remove_file(repo.join("node_modules")).unwrap();
        assert!(elsewhere.join("precious.txt").exists());
    }
}

#[cfg(test)]
mod diag {
    use super::*;

    #[test]
    fn diag_stale_build_gates() {
        let root = std::env::temp_dir().join(format!("sweep-diag-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let repo = root.join("repo");
        fs::create_dir_all(repo.join("node_modules/pkg")).unwrap();
        fs::write(repo.join(".gitignore"), "node_modules/\n").unwrap();
        fs::write(repo.join("package.json"), "{}").unwrap();
        for args in [&["init", "-q", "-b", "main"][..], &["add", "-A"], &["commit", "-q", "-m", "init"]] {
            let st = std::process::Command::new("git").arg("-C").arg(&repo)
                .args(["-c", "user.name=s", "-c", "user.email=s@example.invalid", "-c", "commit.gpgsign=false", "-c", "maintenance.auto=false", "-c", "gc.auto=0"])
                .args(args).status().unwrap();
            assert!(st.success());
        }
        fs::write(repo.join("node_modules/pkg/index.js"), "x").unwrap();
        let home = root.join("home");
        let config = ScanConfig { home: home.clone(), repo_roots: vec![root.clone()], build_min_age: Duration::ZERO, ..ScanConfig::from_env().unwrap() };
        let liveness = Liveness::capture(&home);
        let now = SystemTime::now();
        let head = fs::metadata(repo.join(".git/HEAD")).unwrap().modified().unwrap();
        let index = fs::metadata(repo.join(".git/index")).unwrap().modified().unwrap();
        eprintln!("DIAG repos={:?}", repositories(&config));
        eprintln!("DIAG key={} in_use={:?} unreadable={:?}", liveness_key(&repo), in_use(&repo, &liveness), liveness.unreadable().map(|u| u.0));
        let inside: Vec<_> = liveness.process_cwds.iter().flatten().filter(|c| c.contains("sweep-diag")).collect();
        eprintln!("DIAG cwds_inside={inside:?} sessions={:?}", liveness.session_cwds);
        eprintln!("DIAG now={now:?} head={head:?} index={index:?} head_ahead={} index_ahead={}", head > now, index > now);
        eprintln!("DIAG inactive={} log={:?}", is_inactive(&repo, Duration::ZERO), git(&repo, &["log", "-1", "--all", "--format=%ct"]));
        let arts: Vec<_> = project_dirs(&repo).iter().flat_map(|p| artifact_dirs(p)).collect();
        eprintln!("DIAG artifacts={arts:?} ignored={:?}", ignored(&repo, arts.clone()));
        eprintln!("DIAG scan={:?}", scan(&config, &liveness).len());
        let mut sys = sysinfo::System::new().unwrap();
        sys.refresh_processes_specifics(sysinfo::ProcessesToUpdate::All, true, sysinfo::ProcessRefreshKind::nothing().with_cwd(sysinfo::UpdateKind::Always).with_cmd(sysinfo::UpdateKind::Always).with_exe(sysinfo::UpdateKind::Always));
        for (pid, p) in sys.processes() {
            if p.cwd().is_some_and(|c| c.to_string_lossy().contains("sweep-diag")) {
                eprintln!("DIAG proc pid={pid} parent={:?} exe={:?} cmd={:?}", p.parent(), p.exe(), p.cmd());
            }
        }
        let cfg = std::process::Command::new("git").args(["config", "--show-origin", "--list"]).output().unwrap();
        for l in String::from_utf8_lossy(&cfg.stdout).lines().filter(|l| l.contains("fsmonitor") || l.contains("maintenance") || l.contains("gc.")) { eprintln!("DIAG cfg {l}"); }
        let _ = fs::remove_dir_all(&root);
        if cfg!(target_os = "macos") { panic!("DIAG done"); }
    }
}
