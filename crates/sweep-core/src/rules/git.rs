//! Git invocation and path comparison shared by the rules that inspect repositories.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::ScanConfig;

/// Direct children of the configured roots that are repositories.
/// A linked worktree has a `.git` file, a real repository a `.git` directory.
pub(crate) fn repositories(config: &ScanConfig) -> Vec<PathBuf> {
    config
        .repo_roots
        .iter()
        .filter_map(|root| fs::read_dir(root).ok())
        .flat_map(|entries| entries.flatten().map(|e| e.path()))
        .filter(|p| p.join(".git").is_dir())
        .collect()
}

/// `git -C dir`, set up so that inspecting a repository cannot run code that repository chose:
/// `core.fsmonitor` may name a program that `git status` executes, and hooks live in the repository.
pub fn git_command(dir: &Path) -> Command {
    let mut command = crate::process::command("git");
    command
        // Without this, `git status` rewrites the index to refresh it: a write in a
        // read-only tool, and one that would make every worktree look recently active.
        .env("GIT_OPTIONAL_LOCKS", "0")
        .arg("-C")
        .arg(dir)
        .args(["-c", "core.fsmonitor=false", "-c"])
        .arg(if cfg!(windows) { "core.hooksPath=NUL" } else { "core.hooksPath=/dev/null" });
    command
}

pub(crate) fn git(dir: &Path, args: &[&str]) -> Option<String> {
    let out = git_command(dir).args(args).output().ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Comparable form of a path: git prints `C:/x`, Windows APIs `C:\X` or `\\?\C:\x`.
/// Lowercasing can only produce extra matches, which err towards keeping.
///
/// A path that no longer exists (a session whose folder was deleted) cannot be canonicalized as
/// a whole, so its longest existing ancestor is resolved and the rest appended: otherwise a
/// short 8.3 name or a junction in that ancestor would make it miss the directory it is inside.
pub(crate) fn normalize(path: &Path) -> String {
    let existing = path.ancestors().find_map(|a| fs::canonicalize(a).ok().map(|resolved| (a, resolved)));
    let resolved = match existing {
        Some((ancestor, resolved)) => resolved.join(path.strip_prefix(ancestor).unwrap_or(Path::new(""))),
        None => path.to_path_buf(),
    };
    let unified = resolved.to_string_lossy().replace('\\', "/").to_lowercase();
    unified.strip_prefix("//?/").unwrap_or(&unified).trim_end_matches('/').to_owned()
}

/// A session started inside WSL records its cwd as `/mnt/<drive>/...`, which would never match
/// the Windows path of the directory it is sitting in.
pub(crate) fn from_wsl(path: &Path) -> PathBuf {
    let text = path.to_string_lossy();
    if cfg!(windows)
        && let Some(rest) = text.strip_prefix("/mnt/")
        && let (drive, tail) = rest.split_once('/').unwrap_or((rest, ""))
        && drive.len() == 1
        && drive.chars().all(|c| c.is_ascii_alphabetic())
    {
        return PathBuf::from(format!("{drive}:/{tail}"));
    }
    path.to_path_buf()
}

/// Session working directories in the form `is_inside` compares.
pub(crate) fn comparable_session_cwds(cwds: &[PathBuf]) -> Vec<String> {
    cwds.iter().map(|cwd| normalize(&from_wsl(cwd))).collect()
}

pub(crate) fn is_inside(path: &str, dir: &str) -> bool {
    path.strip_prefix(dir).is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_resolves_the_existing_part_of_a_missing_path() {
        let dir = std::env::temp_dir().join(format!("sweep-normalize-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // The temp dir may be spelled with a short 8.3 name or reached through a link; a child
        // that does not exist must still compare as inside its resolved parent.
        let missing = normalize(&dir.join("gone").join("deeper"));
        assert_eq!(missing, format!("{}/gone/deeper", normalize(&dir)));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn inside_respects_component_boundaries() {
        assert!(is_inside("c:/r/wt", "c:/r/wt"));
        assert!(is_inside("c:/r/wt/src", "c:/r/wt"));
        assert!(!is_inside("c:/r/wt-2", "c:/r/wt"));
        assert!(!is_inside("c:/r", "c:/r/wt"));
    }

    #[cfg(windows)]
    #[test]
    fn wsl_session_paths_become_windows_paths() {
        assert_eq!(from_wsl(Path::new("/mnt/c/Users/me/repo")), PathBuf::from("c:/Users/me/repo"));
        assert_eq!(from_wsl(Path::new("/mnt/d")), PathBuf::from("d:/"));
        assert_eq!(from_wsl(Path::new("/mnt/data/repo")), PathBuf::from("/mnt/data/repo"));
        assert_eq!(from_wsl(Path::new("C:/Users/me")), PathBuf::from("C:/Users/me"));
        assert_eq!(comparable_session_cwds(&[PathBuf::from("/mnt/c/R/wt/src")]), ["c:/r/wt/src"]);
    }

    #[test]
    fn repository_hooks_are_not_run() {
        let root = std::env::temp_dir().join(format!("sweep-git-{}-hooks", std::process::id()));
        // `create_dir` fails on an existing directory, so cleanup can never hit foreign data.
        fs::create_dir(&root).unwrap();
        let repo = root.join("repo");
        fs::create_dir(&repo).unwrap();
        let plain = |args: &[&str]| {
            let identity = ["-c", "user.name=sweep", "-c", "user.email=sweep@example.invalid", "-c", "commit.gpgsign=false"];
            let status = Command::new("git").arg("-C").arg(&repo).args(identity).args(args).status().unwrap();
            assert!(status.success(), "git {args:?} failed");
        };
        plain(&["init", "-q", "-b", "main"]);
        plain(&["commit", "-q", "--allow-empty", "-m", "init"]);
        let marker = root.join("ran.txt");
        let hook = repo.join(".git/hooks/post-checkout");
        fs::write(&hook, format!("#!/bin/sh\necho ran > '{}'\n", marker.to_string_lossy().replace('\\', "/"))).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
        }

        // Proves the fixture is live: plain git does run the hook.
        plain(&["worktree", "add", "-q", "-b", "one", &root.join("one").to_string_lossy()]);
        assert!(marker.exists(), "fixture hook did not run");
        fs::remove_file(&marker).unwrap();

        let out = git_command(&repo).args(["worktree", "add", "-q", "-b", "two"]).arg(root.join("two")).output().unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        assert!(!marker.exists());
        fs::remove_dir_all(&root).unwrap();
    }
}
