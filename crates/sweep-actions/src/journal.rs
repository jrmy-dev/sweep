use std::fs::{self, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::State;

/// Who started the run. Automatic runs must be as traceable as manual ones.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Trigger {
    Manual,
    Daemon,
    /// A Claude Code `SessionEnd` hook, for the worktree of the session that ended.
    Session,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum Outcome {
    /// Intent, written and synced before the disk is touched. A pending entry with no later
    /// result for the same path means the process died in between.
    Pending,
    Done,
    Skipped { reason: String },
    Failed { error: String },
    Restored,
    Purged,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Entry {
    pub at_ms: u64,
    /// Groups everything one invocation did; also the handle for `undo`.
    pub run_id: String,
    pub trigger: Trigger,
    pub label: String,
    pub path: PathBuf,
    pub action: String,
    pub bytes: u64,
    pub outcome: Outcome,
    /// Where the item now lives, when it can still be restored.
    pub quarantined_at: Option<PathBuf>,
    /// What the user needs to recreate something that cannot be restored (e.g. a worktree's branch and commit).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

pub fn append(state: &State, entry: &Entry) -> io::Result<()> {
    fs::create_dir_all(&state.root)?;
    let mut file = OpenOptions::new().create(true).read(true).append(true).open(state.journal_path())?;
    let mut line = String::new();
    // A crash can leave the last line without its newline; this entry must not be glued onto it.
    if file.seek(SeekFrom::End(0))? > 0 {
        let mut last = [0u8];
        file.seek(SeekFrom::End(-1))?;
        file.read_exact(&mut last)?;
        if last[0] != b'\n' {
            line.push('\n');
        }
    }
    line.push_str(&serde_json::to_string(entry).map_err(io::Error::other)?);
    line.push('\n');
    // One write per entry so a crash can only cut the last line short.
    file.write_all(line.as_bytes())?;
    // The journal is write-ahead: an intent that is still in the page cache when the machine
    // dies would leave a moved item with no record of where it came from.
    file.sync_data()
}

pub fn read_all(state: &State) -> io::Result<Vec<Entry>> {
    let bytes = match fs::read(state.journal_path()) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    // Lines are parsed independently, as bytes: one line cut short by a crash or holding
    // invalid UTF-8 must not make the rest of the history unreadable.
    Ok(bytes.split(|b| *b == b'\n').filter_map(|line| serde_json::from_slice(line).ok()).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_entry_written_after_a_line_cut_short_is_not_lost() {
        let root = std::env::temp_dir().join(format!("sweep-journal-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let state = State { root: root.clone() };
        let entry = |run_id: &str| Entry {
            at_ms: 1,
            run_id: run_id.into(),
            trigger: Trigger::Daemon,
            label: "Fixture".into(),
            path: "unused".into(),
            action: "quarantine".into(),
            bytes: 0,
            outcome: Outcome::Done,
            quarantined_at: None,
            note: None,
        };
        append(&state, &entry("1")).unwrap();
        // The process died mid-write: no closing brace and no newline.
        let mut raw = fs::read(state.journal_path()).unwrap();
        raw.extend_from_slice(b"{\"at_ms\":1,\"run_id\":\"2\",\"pa");
        fs::write(state.journal_path(), raw).unwrap();

        append(&state, &entry("3")).unwrap();
        append(&state, &entry("4")).unwrap();
        let ids: Vec<String> = read_all(&state).unwrap().into_iter().map(|e| e.run_id).collect();
        assert_eq!(ids, ["1", "3", "4"]);
        // Only the torn line got a newline added: intact lines are not followed by blank ones.
        assert_eq!(fs::read(state.journal_path()).unwrap().iter().filter(|b| **b == b'\n').count(), 4);
        fs::remove_dir_all(&root).unwrap();
    }
}
