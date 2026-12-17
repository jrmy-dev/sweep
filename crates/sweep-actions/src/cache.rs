use std::fs;
use std::io;
use std::time::Duration;

use sweep_core::{ScanConfig, ScanReport, now_millis};

use crate::State;

/// A full scan walks millions of files, so the last report is reused while it is younger than
/// `max_age`; the first caller to find it older pays for a new scan.
pub fn scan_cached(state: &State, config: &ScanConfig, max_age: Duration) -> io::Result<ScanReport> {
    if let Some(report) = load(state)
        && now_millis().saturating_sub(report.scanned_at_ms) <= max_age.as_millis() as u64
    {
        return Ok(report);
    }
    let report = sweep_core::scan(config);
    save(state, &report)?;
    Ok(report)
}

pub fn load(state: &State) -> Option<ScanReport> {
    serde_json::from_str(&fs::read_to_string(state.root.join("last-scan.json")).ok()?).ok()
}

pub fn save(state: &State, report: &ScanReport) -> io::Result<()> {
    fs::create_dir_all(&state.root)?;
    // Write-then-rename so a reader never sees a half-written report.
    let tmp = state.root.join("last-scan.json.tmp");
    fs::write(&tmp, serde_json::to_vec(report).map_err(io::Error::other)?)?;
    fs::rename(tmp, state.root.join("last-scan.json"))
}
