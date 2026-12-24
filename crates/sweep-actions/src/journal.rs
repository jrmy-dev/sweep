use std::fs::{self, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use sweep_core::candidate::Text;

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
    /// `reason` and `error` stay the reference the CLI and older versions read; the texts are
    /// their translatable form, absent from lines written before they existed and from what the
    /// OS or a tool said in its own words.
    Skipped {
        reason: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason_text: Option<Text>,
    },
    Failed {
        error: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error_text: Option<Text>,
    },
    Restored,
    Purged,
}

impl Outcome {
    /// Equal on the English alone: a result journaled before texts existed is the same result
    /// as one journaled now, which matters when a repeated skip must not be written again.
    pub fn same_result(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Skipped { reason: a, .. }, Self::Skipped { reason: b, .. }) => a == b,
            (Self::Failed { error: a, .. }, Self::Failed { error: b, .. }) => a == b,
            _ => self == other,
        }
    }

    pub(crate) fn failed(error: &io::Error) -> Self {
        Self::Failed { error: error.to_string(), error_text: io_text(error) }
    }
}

/// The OS words its errors in the system language: only the ones a user commonly meets get a key.
fn io_text(error: &io::Error) -> Option<Text> {
    // ERROR_SHARING_VIOLATION and ERROR_LOCK_VIOLATION, which std files under no kind of its own.
    if cfg!(windows) && matches!(error.raw_os_error(), Some(32 | 33)) {
        return Some(Text::new("journal.in_use"));
    }
    match error.kind() {
        io::ErrorKind::PermissionDenied => Some(Text::new("journal.access_denied")),
        io::ErrorKind::CrossesDevices => Some(Text::new("journal.other_volume")),
        _ => None,
    }
}

/// `key` for a sentence that wraps another one: `reason` holds the inner English and, when the
/// inner sentence has a translatable form, `reason_key` names it and its params sit alongside.
pub(crate) fn wrapping(key: &str, reason: &str, inner: Option<&Text>) -> Text {
    let mut text = Text::new(key);
    if let Some(inner) = inner {
        text.params = inner.params.clone();
        text = text.with("reason_key", &inner.key);
    }
    text.with("reason", reason)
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

    #[test]
    fn a_line_written_before_texts_existed_still_parses() {
        let line = r#"{"at_ms":1,"run_id":"1","trigger":"daemon","label":"uv cache","path":"p","action":"run_tool_cleaner","bytes":0,"outcome":{"status":"skipped","reason":"uv is running"},"quarantined_at":null}"#;
        let entry: Entry = serde_json::from_str(line).unwrap();
        assert_eq!(entry.outcome, Outcome::Skipped { reason: "uv is running".into(), reason_text: None });
        // Written back unchanged, so an older version reading a newer journal sees what it knows.
        assert!(!serde_json::to_string(&entry).unwrap().contains("reason_text"));
    }

    #[test]
    fn a_text_round_trips_and_older_lines_still_match_on_the_english() {
        let text = Text::new("journal.exit_code").with("code", 2);
        let failed = Outcome::Failed { error: "exit code: 2".into(), error_text: Some(text) };
        let json = serde_json::to_string(&failed).unwrap();
        assert_eq!(json, r#"{"status":"failed","error":"exit code: 2","error_text":{"key":"journal.exit_code","params":{"code":"2"}}}"#);
        assert_eq!(serde_json::from_str::<Outcome>(&json).unwrap(), failed);

        let older = Outcome::Failed { error: "exit code: 2".into(), error_text: None };
        assert!(failed.same_result(&older) && failed != older);
        assert!(!failed.same_result(&Outcome::Skipped { reason: "exit code: 2".into(), reason_text: None }));
    }

    #[test]
    fn a_wrapping_text_carries_the_inner_key_and_params() {
        let inner = Text::new("reason.wt_dirty").with("count", 3).with("reason", "clobbered");
        let text = wrapping("journal.no_longer_safe", "3 uncommitted or untracked file(s)", Some(&inner));
        let params: Vec<(&str, &str)> = text.params.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
        assert_eq!(params, [("count", "3"), ("reason", "3 uncommitted or untracked file(s)"), ("reason_key", "reason.wt_dirty")]);
        assert_eq!(wrapping("journal.not_safe", "x", None).params.len(), 1);
    }

    #[test]
    fn common_os_errors_get_a_key_and_the_rest_keep_their_own_words() {
        let key = |error: io::Error| io_text(&error).map(|text| text.key);
        assert_eq!(key(io::Error::from(io::ErrorKind::PermissionDenied)).as_deref(), Some("journal.access_denied"));
        assert_eq!(key(io::Error::from(io::ErrorKind::CrossesDevices)).as_deref(), Some("journal.other_volume"));
        assert_eq!(key(io::Error::other("anything else")), None);
        if cfg!(windows) {
            assert_eq!(key(io::Error::from_raw_os_error(32)).as_deref(), Some("journal.in_use"));
            assert_eq!(key(io::Error::from_raw_os_error(5)).as_deref(), Some("journal.access_denied"));
            assert_eq!(key(io::Error::from_raw_os_error(17)).as_deref(), Some("journal.other_volume"));
        }
    }
}
