//! Build artifacts left behind in repositories nobody has worked in for a while.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, SystemTime};

use rayon::prelude::*;

use crate::candidate::{Action, Candidate, Kind, Verdict};
use crate::sessions::{ProcessSnapshot, live_session_cwds};
use crate::rules::git::{comparable_session_cwds, git, git_command, is_inside, normalize, repositories};
use crate::size::{dir_size, is_older};
use crate::ScanConfig;

/// Marker files of a project type and the directories its build or install recreates.
/// `dist` is deliberately absent: it is sometimes committed output.
const ARTIFACTS: [(&[&str], &[&str]); 4] = [
    (&["Cargo.toml"], &["target"]),
    (&["package.json"], &["node_modules", ".next", ".turbo"]),
    (&["pyproject.toml", "requirements.txt"], &[".venv", "__pycache__", ".pytest_cache", ".ruff_cache", ".mypy_cache"]),
    (&["build.gradle", "build.gradle.kts"], &["build", ".gradle"]),
];

pub fn scan(config: &ScanConfig) -> Vec<Candidate> {
    let repos = repositories(config);

    // An unreadable registry cannot prove a repository unused, so nothing is reported at all.
    let Some(session_cwds) = ProcessSnapshot::capture().and_then(|p| live_session_cwds(&config.home, &p)) else {
        return Vec::new();
    };
    let session_cwds = comparable_session_cwds(&session_cwds);

    repos.par_iter().flat_map(|repo| scan_repo(repo, config.build_min_age, &session_cwds)).collect()
}

fn scan_repo(repo: &Path, min_age: Duration, session_cwds: &[String]) -> Vec<Candidate> {
    let repo_path = normalize(repo);
    if session_cwds.iter().any(|cwd| is_inside(cwd, &repo_path) || is_inside(&repo_path, cwd)) {
        return Vec::new();
    }
    if !is_inactive(repo, min_age) {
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
                kind: Kind::ToolCache,
                label: format!("{} ({owner})", dir.file_name().unwrap_or_default().to_string_lossy()),
                bytes: dir_size(&dir),
                exact: true,
                verdict: Verdict::Review,
                reason: format!("Ignored by git, in a repository with no commit or git activity for {days} days"),
                action: Action::Manual {
                    hint: format!("Delete {}; the next build or install recreates it", dir.display()),
                },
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
        // `file_type` does not follow links, so a junction can never lead outside the repository.
        (!skipped && entry.file_type().is_ok_and(|t| t.is_dir())).then(|| entry.path())
    });
    std::iter::once(repo.to_path_buf()).chain(nested).collect()
}

fn artifact_dirs(project: &Path) -> Vec<PathBuf> {
    let existing = |names: &[&str]| names.iter().map(|n| project.join(n)).filter(|p| p.is_dir()).collect::<Vec<_>>();
    let mut found: Vec<PathBuf> = ARTIFACTS
        .iter()
        .filter(|(markers, _)| markers.iter().any(|m| project.join(m).is_file()))
        .flat_map(|(_, dirs)| existing(dirs))
        .collect();
    let has_csproj = fs::read_dir(project)
        .is_ok_and(|entries| entries.flatten().any(|e| e.path().extension().is_some_and(|ext| ext == "csproj")));
    // `bin` alone is a common name for hand-written scripts; only the pair is a .NET build output.
    let dotnet = existing(&["bin", "obj"]);
    if has_csproj && dotnet.len() == 2 {
        found.extend(dotnet);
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

    struct Fixture(PathBuf);

    impl Fixture {
        /// A committed repository ignoring `node_modules/` only, with a Node project at the
        /// root, a Rust project in `api/` and build output for both.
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
            }
            fixture
        }

        fn repo(&self) -> PathBuf {
            self.0.join("repo")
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
            .status()
            .unwrap();
        assert!(status.success(), "git {args:?} failed");
    }

    #[test]
    fn ignored_artifacts_of_an_inactive_repo_are_reported() {
        let fx = Fixture::new("inactive");
        let found = scan_repo(&fx.repo(), OLD, &[]);
        // `api/target` is not ignored and `dist` is never considered.
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].label, "node_modules (repo)");
        assert_eq!(found[0].path, fx.repo().join("node_modules"));
        assert_eq!(found[0].bytes, 10);
        assert_eq!(found[0].verdict, Verdict::Review);
        assert!(matches!(found[0].action, Action::Manual { .. }));
    }

    #[test]
    fn nested_project_is_labelled_with_its_folder() {
        let fx = Fixture::new("nested");
        fs::write(fx.repo().join(".git/info/exclude"), "target/\n").unwrap();
        let labels: Vec<String> = scan_repo(&fx.repo(), OLD, &[]).into_iter().map(|c| c.label).collect();
        assert!(labels.contains(&"target (repo/api)".to_owned()), "{labels:?}");
    }

    #[test]
    fn active_repo_is_left_alone() {
        let fx = Fixture::new("active");
        assert!(scan_repo(&fx.repo(), RECENT, &[]).is_empty());
    }

    #[test]
    fn repo_with_a_live_session_is_left_alone() {
        let fx = Fixture::new("session");
        let inside = [normalize(&fx.repo().join("api"))];
        assert!(scan_repo(&fx.repo(), OLD, &inside).is_empty());
        let elsewhere = [normalize(&fx.0.join("other"))];
        assert_eq!(scan_repo(&fx.repo(), OLD, &elsewhere).len(), 1);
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
}
