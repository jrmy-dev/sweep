//! Read-only detection of reclaimable disk space. Nothing in this crate deletes anything:
//! acting on a candidate is the job of `sweep-actions`.

pub mod candidate;
pub mod disk;
pub mod process;
pub mod processes;
pub mod rules;
pub mod sessions;
pub mod size;

use std::path::PathBuf;
use std::time::{Duration, Instant};

pub use candidate::{Action, Candidate, Kind, Verdict};

#[derive(Debug, Clone)]
pub struct ScanConfig {
    pub home: PathBuf,
    pub local_app_data: PathBuf,
    pub roaming_app_data: PathBuf,
    /// Directories searched (shallowly) for git repositories.
    pub repo_roots: Vec<PathBuf>,
    pub worktree_min_age: Duration,
    pub temp_min_age: Duration,
    pub transcript_min_age: Duration,
    /// How long a repository must have seen no git activity before its build artifacts are reported.
    pub build_min_age: Duration,
}

impl ScanConfig {
    pub fn from_env() -> Option<Self> {
        let home = dirs::home_dir()?;
        let local_app_data = dirs::data_local_dir()?;
        let roaming_app_data = dirs::config_dir()?;
        let extra_roots = std::env::var("SWEEP_REPO_ROOTS").unwrap_or_default();
        let repo_roots = distinct_roots(
            ["Documents/Github", "source/repos", "code", "dev", "projects"]
                .iter()
                .map(|p| home.join(p))
                .chain(split_roots(&extra_roots))
                .filter(|p| p.is_dir())
                .collect(),
        );
        Some(Self {
            home,
            local_app_data,
            roaming_app_data,
            repo_roots,
            worktree_min_age: Duration::from_secs(3 * 86_400),
            temp_min_age: Duration::from_secs(7 * 86_400),
            transcript_min_age: Duration::from_secs(14 * 86_400),
            build_min_age: Duration::from_secs(30 * 86_400),
        })
    }
}

/// `SWEEP_REPO_ROOTS` is semicolon-separated on every platform, since `:` appears in Windows paths.
fn split_roots(value: &str) -> impl Iterator<Item = PathBuf> + '_ {
    value.split(';').map(str::trim).filter(|root| !root.is_empty()).map(PathBuf::from)
}

/// A root listed twice would report each of its repositories twice. Spellings differ for the same
/// folder: `Github` and `GitHub` on a case-insensitive disk, or `\` and `/` separators.
fn distinct_roots(mut roots: Vec<PathBuf>) -> Vec<PathBuf> {
    roots.sort_by_cached_key(|p| rules::git::normalize(p));
    roots.dedup_by_key(|p| rules::git::normalize(p));
    roots
}

#[derive(Debug, serde::Serialize, serde::Deserialize)]
pub struct ScanReport {
    pub candidates: Vec<Candidate>,
    pub elapsed_ms: u64,
    pub scanned_at_ms: u64,
}

pub fn scan(config: &ScanConfig) -> ScanReport {
    let start = Instant::now();
    // Captured once, before any rule starts a git child process: `git -C <repo>` sits in the
    // repository, and would be seen there by another rule as a process using it.
    let liveness = sessions::Liveness::capture(&config.home);
    let ((mut candidates, worktrees), (builds, docker)) = rayon::join(
        || rayon::join(|| rules::caches::scan(config), || rules::worktrees::scan(config, &liveness)),
        || rayon::join(|| rules::builds::scan(config, &liveness), || rules::docker::scan(config)),
    );
    candidates.extend(worktrees);
    candidates.extend(builds);
    candidates.extend(docker);
    candidates.retain(|c| c.bytes > 0);
    // Approvals name a candidate by its label, so two candidates must never share one
    // (same folder name in two repositories, for instance): the path settles it.
    let mut seen = std::collections::HashMap::<String, usize>::new();
    for candidate in &candidates {
        *seen.entry(candidate.label.to_lowercase()).or_default() += 1;
    }
    for candidate in &mut candidates {
        if seen[&candidate.label.to_lowercase()] > 1 {
            candidate.label = format!("{} [{}]", candidate.label, candidate.path.display());
        }
    }
    // Rules build paths from forward-slash literals and git prints forward slashes;
    // re-collecting the components gives every path the platform's separator.
    for candidate in &mut candidates {
        candidate.path = candidate.path.components().collect();
    }
    candidates.sort_by_key(|c| std::cmp::Reverse(c.bytes));
    ScanReport { candidates, elapsed_ms: start.elapsed().as_millis() as u64, scanned_at_ms: now_millis() }
}

pub fn now_millis() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_extra_repo_roots_on_semicolons() {
        let roots: Vec<PathBuf> = split_roots(r"C:\work; D:\src;;").collect();
        assert_eq!(roots, [PathBuf::from(r"C:\work"), PathBuf::from(r"D:\src")]);
        assert_eq!(split_roots("").count(), 0);
    }

    #[test]
    fn repo_roots_spelled_differently_are_scanned_once() {
        let dir = std::env::temp_dir().join(format!("sweep-roots-{}", std::process::id()));
        // `create_dir` fails on an existing directory, so cleanup can never hit foreign data.
        std::fs::create_dir(&dir).unwrap();
        std::fs::create_dir(dir.join("Github")).unwrap();
        std::fs::create_dir(dir.join("other")).unwrap();
        let roots = distinct_roots(vec![
            dir.join("Github"),
            dir.join("other"),
            dir.join("GitHub"),
            PathBuf::from(format!("{}/Github/", dir.display())),
        ]);
        std::fs::remove_dir_all(&dir).unwrap();
        // The first spelling of each folder is the one kept.
        assert_eq!(roots, [dir.join("Github"), dir.join("other")]);
    }
}
