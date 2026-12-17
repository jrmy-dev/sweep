use std::path::PathBuf;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    /// Deterministic checks all passed; may be cleaned without asking.
    Safe,
    /// Needs a human (or the AI tier) to decide.
    Review,
    /// Must not be touched; listed so the user sees why.
    Keep,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    ToolCache,
    Temp,
    Worktree,
    AgentData,
    VirtualDisk,
    BuildArtifacts,
}

/// How a candidate would be reclaimed. Tool caches go through the tool's own
/// cleaner so its index stays consistent; we never delete those files directly.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Action {
    RunCommand { program: String, args: Vec<String> },
    GitWorktreeRemove { repo: PathBuf },
    /// Move top-level entries older than `min_age_secs` into the quarantine.
    QuarantineStaleChildren { min_age_secs: u64 },
    /// Move the candidate's own path into the quarantine as a single item.
    QuarantinePath,
    /// Compact Docker Desktop's data disk in place. The one action that needs an administrator.
    CompactDisk,
    Manual { hint: String },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Candidate {
    pub kind: Kind,
    pub label: String,
    pub path: PathBuf,
    pub bytes: u64,
    /// False when `bytes` is an upper bound (e.g. a prune that only drops unused entries).
    pub exact: bool,
    pub verdict: Verdict,
    pub reason: String,
    pub action: Action,
}
