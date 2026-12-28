use std::collections::BTreeMap;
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
    /// Move the idle entries of a tool or agent folder into the quarantine, never on a verdict
    /// alone. What moves, and which running program blocks it, comes from the rule table again
    /// (`rules::caches::quarantine_plan`), not from this report.
    QuarantineStale,
    /// Compact a virtual disk in place (Docker Desktop's data disk, a WSL distribution's disk).
    /// The one action that needs an administrator.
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
    /// `reason` and a manual action's hint in a form the app can show in its own language.
    /// Absent from scans cached by older versions, where the English text is shown instead.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason_text: Option<Text>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hint_text: Option<Text>,
}

/// A user-facing sentence the app translates: `key` names it in the app's language files and
/// `params` fill its placeholders. The English sentence next to it stays the reference, the
/// one the journal, the CLI and agents read.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Text {
    pub key: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub params: BTreeMap<String, String>,
}

impl Text {
    pub fn new(key: &str) -> Self {
        Self {
            key: key.into(),
            params: BTreeMap::new(),
        }
    }

    pub fn with(mut self, name: &str, value: impl ToString) -> Self {
        self.params.insert(name.into(), value.to_string());
        self
    }
}
