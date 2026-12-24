//! Desktop shell: a tray icon that opens the window on demand. The window is destroyed when
//! closed, so no WebView stays in memory while the app idles in the tray.

mod ai;

use std::fs;
use std::time::Duration;

use serde::Serialize;
use sweep_actions::config::Config;
use sweep_actions::{Entry, Outcome, State, Trigger, cache, journal, quarantine};
use sweep_core::candidate::Text;
use sweep_core::processes::Leftover;
use sweep_core::{ScanConfig, ScanReport, disk, size};
use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Manager, RunEvent, WebviewUrl, WebviewWindowBuilder};

const REPORT_MAX_AGE: Duration = Duration::from_secs(15 * 60);
const GB: u64 = 1024 * 1024 * 1024;
const TRAY_ID: &str = "sweep";
static SCAN: std::sync::Mutex<()> = std::sync::Mutex::new(());
static BACKGROUND_ERROR: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

type CommandResult<T> = Result<T, CommandError>;

/// What a command rejects with. `key` lets the window recognise an error without reading the
/// English `message`, which stays the reference shown when there is no key.
#[derive(Debug, Serialize)]
struct CommandError {
    message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    key: Option<&'static str>,
}

impl From<String> for CommandError {
    fn from(message: String) -> Self {
        Self { message, key: None }
    }
}

impl From<&str> for CommandError {
    fn from(message: &str) -> Self {
        message.to_owned().into()
    }
}

impl From<std::io::Error> for CommandError {
    fn from(error: std::io::Error) -> Self {
        let key = sweep_actions::is_locked(&error).then_some("error.locked");
        Self { message: error.to_string(), key }
    }
}

fn state() -> CommandResult<State> {
    State::from_env().ok_or_else(|| "Could not locate the state directory".into())
}

fn scan_config(state: &State) -> CommandResult<ScanConfig> {
    let mut scan = ScanConfig::from_env().ok_or("Could not locate the user profile directories")?;
    Config::load(state).map_err(text)?.apply_to(&mut scan);
    Ok(scan)
}

fn text(error: impl std::fmt::Display) -> CommandError {
    error.to_string().into()
}

/// Disk walks and cleaners take seconds to minutes; they must never run on the UI thread.
async fn blocking<T: Send + 'static>(work: impl FnOnce() -> CommandResult<T> + Send + 'static) -> CommandResult<T> {
    tauri::async_runtime::spawn_blocking(work).await.map_err(text)?
}

#[derive(Serialize)]
struct StatusView {
    at_ms: u64,
    free_bytes: u64,
    total_bytes: u64,
    low_space_alert: bool,
    /// Drive holding the user profile, e.g. `C:`.
    volume: String,
    quarantine_days: u64,
    /// Why the last background pass failed, so an unattended failure is not silent.
    background_error: Option<String>,
}

fn read_status() -> CommandResult<StatusView> {
    let state = state()?;
    let config = Config::load(&state).map_err(text)?;
    let home = scan_config(&state)?.home;
    let (free_bytes, total_bytes) = disk::space(&home).ok_or("Could not read free disk space")?;
    let volume = home.components().next().map(|c| c.as_os_str().to_string_lossy().into_owned()).unwrap_or_default();
    Ok(StatusView {
        at_ms: sweep_core::now_millis(),
        free_bytes,
        total_bytes,
        low_space_alert: free_bytes < config.alert_free_gb * GB,
        volume,
        quarantine_days: config.quarantine_days,
        background_error: BACKGROUND_ERROR.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).clone(),
    })
}

#[tauri::command]
async fn status() -> CommandResult<StatusView> {
    blocking(read_status).await
}

#[tauri::command]
async fn report(fresh: bool) -> CommandResult<ScanReport> {
    blocking(move || {
        // One scan at a time: several screens ask for the report at once, and a second caller
        // should find the first one's fresh result instead of walking the disk again.
        let state = state()?;
        let _running = match SCAN.try_lock() {
            Ok(running) => running,
            Err(std::sync::TryLockError::Poisoned(poisoned)) => poisoned.into_inner(),
            // The background pass scans as soon as the app starts and takes minutes: the last
            // report, whatever its age, beats an empty window. Its date is shown beside it.
            Err(std::sync::TryLockError::WouldBlock) => match cache::load(&state) {
                Some(report) if !fresh => return Ok(report),
                _ => SCAN.lock().unwrap_or_else(|poisoned| poisoned.into_inner()),
            },
        };
        let max_age = if fresh { Duration::ZERO } else { REPORT_MAX_AGE };
        cache::scan_cached(&state, &scan_config(&state)?, max_age).map_err(text)
    })
    .await
}

#[derive(Serialize)]
struct HistoryRow {
    at_ms: u64,
    run_id: String,
    trigger: &'static str,
    label: String,
    action: String,
    bytes: u64,
    status: &'static str,
    detail: String,
    /// `detail` in a form the window translates; absent for older lines and for what the OS or a
    /// tool said in its own words.
    #[serde(skip_serializing_if = "Option::is_none")]
    detail_text: Option<Text>,
    path: String,
    /// What is needed to recreate something that cannot be restored, e.g. a worktree's branch and commit.
    note: Option<String>,
}

fn history_row(entry: Entry) -> Option<HistoryRow> {
    let (status, detail, detail_text) = match entry.outcome {
        Outcome::Pending => ("pending", String::new(), None),
        // A quarantined item still takes its space, so it must not read as freed.
        Outcome::Done if entry.quarantined_at.is_some() => ("quarantined", String::new(), None),
        Outcome::Done => ("done", String::new(), None),
        Outcome::Restored => ("restored", String::new(), None),
        Outcome::Purged => ("purged", String::new(), None),
        Outcome::Skipped { reason, reason_text } => ("skipped", reason, reason_text),
        Outcome::Failed { error, error_text } => ("failed", error, error_text),
    };
    Some(HistoryRow {
        at_ms: entry.at_ms,
        run_id: entry.run_id,
        trigger: match entry.trigger {
            Trigger::Manual => "manual",
            Trigger::Daemon => "daemon",
            Trigger::Session => "session",
        },
        label: entry.label,
        action: entry.action,
        bytes: entry.bytes,
        status,
        detail,
        detail_text,
        path: entry.path.display().to_string(),
        note: entry.note,
    })
}

#[tauri::command]
async fn history() -> CommandResult<Vec<HistoryRow>> {
    blocking(|| {
        let all = journal::read_all(&state()?).map_err(text)?;
        // An intent line is only shown when no result followed it, which means a crash mid-action.
        let resolved = |i: usize, e: &Entry| {
            e.outcome == Outcome::Pending
                && all[i + 1..].iter().any(|later| later.run_id == e.run_id && later.path == e.path)
        };
        let mut rows: Vec<HistoryRow> = all
            .iter()
            .enumerate()
            .filter(|(i, e)| !resolved(*i, e))
            .filter_map(|(_, e)| history_row(e.clone()))
            .collect();
        rows.reverse();
        rows.truncate(500);
        Ok(rows)
    })
    .await
}

#[derive(Serialize)]
struct QuarantineRun {
    run_id: String,
    created_ms: u64,
    bytes: u64,
    items: usize,
    expires_ms: u64,
    /// Which rules put items in this run, so a restore is not blind.
    labels: Vec<String>,
}

#[tauri::command]
async fn quarantine() -> CommandResult<Vec<QuarantineRun>> {
    blocking(|| {
        let state = state()?;
        let config = Config::load(&state).map_err(text)?;
        let Ok(runs) = fs::read_dir(state.quarantine_dir()) else { return Ok(Vec::new()) };
        let journal = journal::read_all(&state).map_err(text)?;
        let mut rows: Vec<QuarantineRun> = runs
            .flatten()
            .filter_map(|run| {
                let run_id = run.file_name().to_string_lossy().into_owned();
                let created_ms: u64 = run_id.parse().ok()?;
                let items = fs::read_dir(run.path()).map(|d| d.count()).unwrap_or(0);
                let mut labels: Vec<String> = journal
                    .iter()
                    .filter(|e| e.run_id == run_id && e.quarantined_at.is_some())
                    .map(|e| e.label.clone())
                    .collect();
                labels.sort();
                labels.dedup();
                (items > 0).then(|| QuarantineRun {
                    labels,
                    run_id,
                    created_ms,
                    bytes: size::dir_size(&run.path()),
                    items,
                    expires_ms: quarantine::expiry_ms(created_ms, &config, false),
                })
            })
            .collect();
        rows.sort_by_key(|r| std::cmp::Reverse(r.created_ms));
        // Same test as the background loop. Under pressure it releases the oldest run first and
        // stops once space is back, so only that run is sure to go early; the others may not.
        let under_pressure = disk::free_bytes(&state.quarantine_dir()).is_some_and(|free| free < config.force_free_gb.saturating_mul(GB));
        if under_pressure && let Some(oldest) = rows.last_mut() {
            oldest.expires_ms = quarantine::expiry_ms(oldest.created_ms, &config, true);
        }
        Ok(rows)
    })
    .await
}

#[tauri::command]
async fn leftovers() -> CommandResult<Vec<Leftover>> {
    blocking(|| sweep_core::processes::leftovers().ok_or_else(|| "Could not read the process table".into())).await
}

#[tauri::command]
async fn config() -> CommandResult<Config> {
    blocking(|| Config::load(&state()?).map_err(text)).await
}

#[tauri::command]
async fn save_config(config: Config) -> CommandResult<Config> {
    blocking(move || {
        let state = state()?;
        config.save(&state).map_err(text)?;
        // Read back so the UI shows the values after clamping, not what was typed.
        Config::load(&state).map_err(text)
    })
    .await
}

/// What a clean may act on after its rescan: rows ticked as safe that are still safe, and rows
/// ticked as review. A safe candidate the user never saw, or a row ticked as safe that has since
/// turned review, waits for the next look at the list.
fn selection<'a>(candidates: &'a [sweep_core::Candidate], safe: &[String], approve: &[String]) -> Vec<&'a sweep_core::Candidate> {
    let mut plan = sweep_actions::plan(candidates, approve);
    plan.retain(|c| match c.verdict {
        // Ticked as review and safe by now: the user asked for it either way.
        sweep_core::Verdict::Safe => safe.contains(&c.label) || approve.contains(&c.label),
        _ => approve.contains(&c.label),
    });
    plan
}

#[derive(Serialize)]
struct CleanSummary {
    run_id: String,
    done: usize,
    skipped: usize,
    failed: usize,
    quarantined_bytes: u64,
    freed_bytes: u64,
}

#[tauri::command]
async fn clean(safe: Vec<String>, approve: Vec<String>) -> CommandResult<CleanSummary> {
    blocking(move || {
        let _running = SCAN.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let state = state()?;
        let scan = scan_config(&state)?;
        // Taken before the scan so a conflict with another run fails at once, not minutes later.
        let mut lock = state.lock()?;
        // Always a fresh scan: acting on a cached report could remove something that changed since.
        let report = sweep_core::scan(&scan);
        let (run_id, entries) = {
            let plan = selection(&report.candidates, &safe, &approve);
            sweep_actions::apply_with_lock(&mut lock, &state, &scan, &plan, Trigger::Manual, &approve)?
        };
        let count = |wanted: fn(&Outcome) -> bool| entries.iter().filter(|e| wanted(&e.outcome)).count();
        let bytes = |quarantined: bool| {
            entries
                .iter()
                .filter(|e| e.outcome == Outcome::Done && e.quarantined_at.is_some() == quarantined)
                .map(|e| e.bytes)
                .sum()
        };
        let summary = CleanSummary {
            run_id,
            done: count(|o| *o == Outcome::Done),
            skipped: count(|o| matches!(o, Outcome::Skipped { .. })),
            failed: count(|o| matches!(o, Outcome::Failed { .. })),
            quarantined_bytes: bytes(true),
            freed_bytes: bytes(false),
        };
        let mut report = report;
        cache::save_after_run(&state, &mut report, &entries).map_err(text)?;
        Ok(summary)
    })
    .await
}

#[derive(Serialize)]
struct RestoreSummary {
    restored: usize,
    /// Left in quarantine, e.g. because the original path is occupied again.
    skipped: usize,
}

#[tauri::command]
async fn restore(run_id: String) -> CommandResult<RestoreSummary> {
    blocking(move || {
        // Waits for a scan or a clean of this app instead of failing on the lock it holds itself.
        let _running = SCAN.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let entries = quarantine::restore(&state()?, &run_id)?;
        let restored = entries.iter().filter(|e| e.outcome == Outcome::Restored).count();
        Ok(RestoreSummary { restored, skipped: entries.len() - restored })
    })
    .await
}

#[derive(Debug, Serialize)]
struct PurgeSummary {
    purged: usize,
    freed_bytes: u64,
}

/// A run that could not be deleted, or only in part, is an error: it must not read as space freed.
fn purge_summary(entries: &[Entry]) -> CommandResult<PurgeSummary> {
    if let Some(error) = entries.iter().find_map(|e| match &e.outcome {
        Outcome::Failed { error, .. } => Some(error),
        _ => None,
    }) {
        return Err(format!("The run could not be deleted: {error}").into());
    }
    Ok(PurgeSummary { purged: entries.len(), freed_bytes: entries.iter().map(|e| e.bytes).sum() })
}

#[tauri::command]
async fn purge_run(run_id: String) -> CommandResult<PurgeSummary> {
    blocking(move || {
        // Waits for a scan or a clean of this app instead of failing on the lock it holds itself.
        let _running = SCAN.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        purge_summary(&quarantine::purge_run(&state()?, &run_id, Trigger::Manual)?)
    })
    .await
}

/// A lock conflict means the user's own CLI or app run holds the state; the next pass retries,
/// so reporting it as a failure would cry wolf. It proves nothing about an earlier failure either,
/// so that one stays until a pass actually completes or fails differently.
fn background_error(previous: Option<String>, pass: &CommandResult<u64>) -> Option<String> {
    match pass {
        Ok(_) => None,
        Err(e) if e.key == Some("error.locked") => previous,
        Err(e) => Some(e.message.clone()),
    }
}

/// A failed pass still waits the interval the user chose; 30 minutes only stands in when the
/// settings themselves cannot be read.
fn wait_minutes(pass: CommandResult<u64>, configured: impl FnOnce() -> CommandResult<u64>) -> u64 {
    pass.or_else(|_| configured()).unwrap_or(30).max(5)
}

/// The daemon lives in the tray app rather than in a scheduled console program, so nothing
/// ever shows a terminal window. A failed pass is retried at the next interval.
fn background_loop(app: AppHandle) {
    loop {
        // A panic inside one pass must not end a loop meant to run for weeks.
        let pass = std::panic::catch_unwind(|| -> CommandResult<u64> {
            let state = state()?;
            let settings = Config::load(&state).map_err(text)?;
            let scan = scan_config(&state)?;
            let _running = SCAN.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            sweep_actions::daemon::tick(&state, &scan, &settings)?;
            Ok(settings.scan_interval_minutes)
        })
        .unwrap_or_else(|_| Err("The background pass stopped unexpectedly".into()));
        {
            let mut error = BACKGROUND_ERROR.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            *error = background_error(error.take(), &pass);
        }
        let minutes = wait_minutes(pass, || Ok(Config::load(&state()?).map_err(text)?.scan_interval_minutes));
        // The tray tooltip is the low-space alert: visible without opening a window.
        if let (Some(tray), Ok(status)) = (app.tray_by_id(TRAY_ID), read_status()) {
            let free_gb = status.free_bytes / GB;
            let tooltip =
                if status.low_space_alert { format!("Sweep: low disk space, {free_gb} GB free") } else { format!("Sweep: {free_gb} GB free") };
            let _ = tray.set_tooltip(Some(tooltip));
        }
        std::thread::sleep(Duration::from_secs(minutes * 60));
    }
}

const RUN_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
const RUN_VALUE: &str = "Sweep";
/// Passed by the logon entry so the app starts in the tray without showing a window.
const BACKGROUND_FLAG: &str = "--background";

/// The per-user Run key needs no elevation and no extra dependency; `reg.exe` is addressed by
/// absolute path so nothing on PATH can stand in for it.
fn reg(args: &[&str]) -> CommandResult<bool> {
    let root = std::env::var_os("SystemRoot").ok_or("SystemRoot is not set")?;
    let exe = std::path::Path::new(&root).join("System32").join("reg.exe");
    Ok(sweep_core::process::command(exe).args(args).output().map_err(text)?.status.success())
}

#[tauri::command]
async fn autostart() -> CommandResult<bool> {
    blocking(|| reg(&["query", RUN_KEY, "/v", RUN_VALUE])).await
}

#[tauri::command]
async fn set_autostart(enabled: bool) -> CommandResult<bool> {
    blocking(move || {
        if enabled {
            let exe = std::env::current_exe().map_err(text)?;
            let launch = format!("\"{}\" {BACKGROUND_FLAG}", exe.display());
            reg(&["add", RUN_KEY, "/v", RUN_VALUE, "/t", "REG_SZ", "/d", &launch, "/f"])?;
        } else {
            reg(&["delete", RUN_KEY, "/v", RUN_VALUE, "/f"])?;
        }
        // Judged by the state reached rather than the write's exit code: deleting an entry that
        // is already gone fails, yet leaves exactly what was asked.
        let present = reg(&["query", RUN_KEY, "/v", RUN_VALUE])?;
        if present != enabled {
            return Err("Could not update the Start with Windows entry".into());
        }
        Ok(present)
    })
    .await
}

#[tauri::command]
async fn ai_key_saved() -> CommandResult<bool> {
    blocking(|| Ok(ai::KeyStore::get(&ai::CredentialManager)?.is_some())).await
}

/// The key goes one way only: no command ever hands it back to the window.
#[tauri::command]
async fn set_ai_key(key: String) -> CommandResult<()> {
    let key = key.trim().to_owned();
    if key.is_empty() {
        return Err("Paste a Claude API key first".into());
    }
    blocking(move || Ok(ai::KeyStore::set(&ai::CredentialManager, &key)?)).await
}

#[tauri::command]
async fn clear_ai_key() -> CommandResult<()> {
    blocking(|| Ok(ai::KeyStore::clear(&ai::CredentialManager)?)).await
}

/// Asks about the last saved report: the one the candidates screen shows.
#[tauri::command]
async fn ai_opinions(language: String) -> CommandResult<Vec<ai::Opinion>> {
    let (enabled, report) = blocking(|| {
        let state = state()?;
        let enabled = Config::load(&state).map_err(text)?.ai_review;
        Ok((enabled, cache::load(&state).ok_or("Scan first: there is no report to ask about")?))
    })
    .await?;
    Ok(ai::opinions(enabled, &ai::CredentialManager, &ai::Claude, &report.candidates, &language).await?)
}

fn open_window(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.set_focus();
        return;
    }
    let _ = WebviewWindowBuilder::new(app, "main", WebviewUrl::default())
        .title("Sweep")
        .inner_size(1100.0, 720.0)
        .min_inner_size(900.0, 560.0)
        // Zooming in is the only way to reach the narrow layout above the 900px minimum width.
        .zoom_hotkeys_enabled(true)
        .build();
}

pub fn run() {
    tauri::Builder::default()
        // A second launch (manual start while the logon instance runs) just surfaces the window.
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| open_window(app)))
        .invoke_handler(tauri::generate_handler![
            status, report, history, quarantine, leftovers, config, save_config, clean, restore,
            purge_run, autostart, set_autostart, ai_key_saved, set_ai_key, clear_ai_key, ai_opinions
        ])
        .setup(|app| {
            let open = MenuItem::with_id(app, "open", "Open Sweep", true, None::<&str>)?;
            let quit = MenuItem::with_id(app, "quit", "Quit", true, None::<&str>)?;
            let menu = Menu::with_items(app, &[&open, &quit])?;
            TrayIconBuilder::with_id(TRAY_ID)
                .icon(app.default_window_icon().cloned().expect("bundled icon"))
                .tooltip("Sweep")
                .menu(&menu)
                .show_menu_on_left_click(false)
                .on_menu_event(|app, event| match event.id.as_ref() {
                    "open" => open_window(app),
                    "quit" => app.exit(0),
                    _ => {}
                })
                .on_tray_icon_event(|tray, event| {
                    if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = event {
                        open_window(tray.app_handle());
                    }
                })
                .build(app)?;
            if !std::env::args().any(|arg| arg == BACKGROUND_FLAG) {
                open_window(app.handle());
            }
            let handle = app.handle().clone();
            std::thread::spawn(move || background_loop(handle));
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("failed to start Sweep")
        .run(|_, event| {
            // Closing the last window must leave the tray icon running.
            if let RunEvent::ExitRequested { api, code: None, .. } = event {
                api.prevent_exit();
            }
        });
}

#[cfg(test)]
mod tests {
    use sweep_actions::{Entry, Outcome, State, Trigger};
    use sweep_core::candidate::Text;
    use sweep_core::{Action, Candidate, Kind, Verdict};

    use super::{CommandError, background_error, history_row, purge_summary, selection, wait_minutes};

    fn candidate(label: &str, verdict: Verdict) -> Candidate {
        Candidate {
            kind: Kind::Worktree,
            label: label.into(),
            path: label.into(),
            bytes: 1,
            exact: true,
            verdict,
            reason: String::new(),
            action: Action::QuarantineStaleChildren { min_age_secs: 0 },
            reason_text: None,
            hint_text: None,
        }
    }

    #[test]
    fn a_row_ticked_as_safe_is_not_an_approval_once_it_turns_review() {
        let after_rescan = [
            candidate("ticked safe, still safe", Verdict::Safe),
            candidate("ticked safe, now review", Verdict::Review),
            candidate("never shown, safe", Verdict::Safe),
            candidate("ticked review", Verdict::Review),
            candidate("ticked review, now keep", Verdict::Keep),
            candidate("ticked review, now safe", Verdict::Safe),
        ];
        let safe = ["ticked safe, still safe".to_owned(), "ticked safe, now review".to_owned()];
        let approve =
            ["ticked review".to_owned(), "ticked review, now keep".to_owned(), "ticked review, now safe".to_owned()];
        let labels: Vec<&str> = selection(&after_rescan, &safe, &approve).iter().map(|c| c.label.as_str()).collect();
        assert_eq!(labels, ["ticked safe, still safe", "ticked review", "ticked review, now safe"]);
    }

    #[test]
    fn a_build_artifact_is_cleaned_only_when_ticked() {
        let artifact = Candidate { kind: Kind::BuildArtifacts, action: Action::QuarantinePath, ..candidate("node_modules (repo)", Verdict::Review) };
        let found = [artifact];
        assert!(selection(&found, &["node_modules (repo)".to_owned()], &[]).is_empty());
        assert_eq!(selection(&found, &[], &["node_modules (repo)".to_owned()]).len(), 1);
    }

    fn entry(action: &str, outcome: Outcome, quarantined_at: Option<&str>) -> Entry {
        Entry {
            at_ms: 1,
            run_id: "1000".into(),
            trigger: Trigger::Manual,
            label: "node_modules (repo)".into(),
            path: "repo/node_modules".into(),
            action: action.into(),
            bytes: 10,
            outcome,
            quarantined_at: quarantined_at.map(Into::into),
            note: None,
        }
    }

    #[test]
    fn a_moved_directory_reads_as_quarantined_not_as_freed() {
        let row = history_row(entry("quarantine", Outcome::Done, Some("quarantine/1000/0-node_modules"))).unwrap();
        assert_eq!((row.status, row.action.as_str(), row.bytes), ("quarantined", "quarantine", 10));
    }

    #[test]
    fn a_run_that_was_not_fully_deleted_is_an_error() {
        let summary = purge_summary(&[entry("purge", Outcome::Purged, None)]).unwrap();
        assert_eq!((summary.purged, summary.freed_bytes), (1, 10));
        let in_use = Outcome::Failed { error: "in use".into(), error_text: None };
        let failed = purge_summary(&[entry("purge", in_use, None)]).unwrap_err();
        assert!(failed.message.contains("in use") && failed.key.is_none(), "{failed:?}");
    }

    #[test]
    fn a_skip_reaches_the_window_with_its_translatable_form() {
        let text = Text::new("journal.tool_running").with("tool", "uv");
        let skipped = Outcome::Skipped { reason: "uv is running".into(), reason_text: Some(text.clone()) };
        let row = history_row(entry("run_tool_cleaner", skipped, None)).unwrap();
        assert_eq!((row.status, row.detail.as_str(), row.detail_text), ("skipped", "uv is running", Some(text)));
        // A line written before texts existed still shows its English.
        let older = Outcome::Failed { error: "exit code: 2".into(), error_text: None };
        let json = serde_json::to_value(history_row(entry("run_tool_cleaner", older, None)).unwrap()).unwrap();
        assert!(json.get("detail_text").is_none() && json["detail"] == "exit code: 2", "{json}");
    }

    #[test]
    fn a_lock_conflict_is_told_apart_by_its_key_not_its_words() {
        let root = std::env::temp_dir().join(format!("sweep-app-lock-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let state = State { root: root.clone() };
        let held = state.lock().unwrap();
        let message = format!("another sweep instance is running (lock held on {}); try again when it is done", root.join("sweep.lock").display());
        let conflict = CommandError::from(state.lock().err().unwrap());
        assert_eq!(serde_json::to_value(conflict).unwrap(), serde_json::json!({ "message": message, "key": "error.locked" }));
        drop(held);
        // The same words from anything else carry no key.
        let lookalike = CommandError::from(std::io::Error::new(std::io::ErrorKind::WouldBlock, message.clone()));
        assert_eq!(serde_json::to_value(lookalike).unwrap(), serde_json::json!({ "message": message }));
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_background_pass_blocked_by_a_lock_keeps_the_previous_error() {
        let locked = || Err(CommandError { message: "another sweep instance is running".into(), key: Some("error.locked") });
        let previous = Some("disk unreadable".to_owned());
        assert_eq!(background_error(previous.clone(), &locked()), previous);
        assert_eq!(background_error(None, &locked()), None);
        assert_eq!(background_error(previous.clone(), &Err("journal full".into())), Some("journal full".to_owned()));
        assert_eq!(background_error(None, &Err("disk unreadable".into())), previous);
        assert_eq!(background_error(previous, &Ok(30)), None);
    }

    #[test]
    fn a_failed_pass_waits_the_configured_interval() {
        assert_eq!(wait_minutes(Ok(60), || panic!("a pass that ran already knows its interval")), 60);
        assert_eq!(wait_minutes(Err("locked".into()), || Ok(120)), 120);
        assert_eq!(wait_minutes(Err("locked".into()), || Err("settings unreadable".into())), 30);
        assert_eq!(wait_minutes(Ok(1), || Ok(1)), 5);
    }
}
