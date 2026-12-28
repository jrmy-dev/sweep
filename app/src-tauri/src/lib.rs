//! Desktop shell: a tray icon that opens the window on demand. The window is destroyed when
//! closed, so no WebView stays in memory while the app idles in the tray.

mod ai;
mod autostart;
mod updates;

use std::fs;
use std::time::Duration;

use serde::Serialize;
use sweep_actions::config::Config;
use sweep_actions::{Entry, Outcome, State, Trigger, cache, journal, quarantine};
use sweep_core::candidate::Text;
use sweep_core::processes::Leftover;
use sweep_core::{ScanConfig, ScanReport, disk, size};
use tauri::image::Image;
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::utils::config::BundleType;
use tauri::{AppHandle, Emitter, Manager, RunEvent, WebviewUrl, WebviewWindowBuilder, Wry};

const REPORT_MAX_AGE: Duration = Duration::from_secs(15 * 60);
const GB: u64 = 1024 * 1024 * 1024;
const TRAY_ID: &str = "sweep";
/// Free space read for the tray between background passes; cleanups started in the app refresh it at once.
const TRAY_REFRESH: Duration = Duration::from_secs(5 * 60);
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
    /// Drive holding the user profile, e.g. `C:`; empty outside Windows, where there are no drive letters.
    volume: String,
    quarantine_days: u64,
    /// Why the last background pass failed, so an unattended failure is not silent.
    background_error: Option<String>,
}

fn volume(os: &str, home: &std::path::Path) -> String {
    if os != "windows" {
        return String::new();
    }
    home.components().next().map(|c| c.as_os_str().to_string_lossy().into_owned()).unwrap_or_default()
}

fn read_status() -> CommandResult<StatusView> {
    let state = state()?;
    let config = Config::load(&state).map_err(text)?;
    let home = scan_config(&state)?.home;
    let (free_bytes, total_bytes) = disk::space(&home).ok_or("Could not read free disk space")?;
    let volume = volume(std::env::consts::OS, &home);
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
async fn clean(app: AppHandle, safe: Vec<String>, approve: Vec<String>) -> CommandResult<CleanSummary> {
    let summary = blocking(move || {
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
    .await;
    refresh_tray(&app);
    summary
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
async fn purge_run(app: AppHandle, run_id: String) -> CommandResult<PurgeSummary> {
    let summary = blocking(move || {
        // Waits for a scan or a clean of this app instead of failing on the lock it holds itself.
        let _running = SCAN.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        purge_summary(&quarantine::purge_run(&state()?, &run_id, Trigger::Manual)?)
    })
    .await;
    refresh_tray(&app);
    summary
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

/// The first line of the tray menu: the low-space alert first, since Linux trays have no tooltip
/// to show it, then an installed update waiting for a restart, then an available one, then the
/// free space. Only an update makes it clickable, to open the window where it installs or restarts.
fn tray_status(free_gb: Option<u64>, low_space: bool, update: Option<&str>, installed: bool) -> (String, bool) {
    match (free_gb, update) {
        (Some(free_gb), _) if low_space => (format!("Low disk space: {free_gb} GB free"), false),
        _ if installed => ("Restart Sweep to finish updating".to_owned(), true),
        (_, Some(version)) => (format!("Sweep {version} is available"), true),
        (Some(free_gb), None) => (format!("{free_gb} GB free"), false),
        (None, None) => ("Sweep".to_owned(), false),
    }
}

/// The disabled first item of the tray menu, updated every few minutes, after each background pass,
/// cleanup and update check.
struct TrayStatus(MenuItem<Wry>);

/// The low-space alert and an available update, visible without opening a window: in the menu on
/// every OS, since Linux trays show no tooltip, and in the tooltip where there is one.
fn refresh_tray(app: &AppHandle) {
    let status = read_status().ok();
    let free_gb = status.as_ref().map(|s| s.free_bytes / GB);
    let low_space = status.as_ref().is_some_and(|s| s.low_space_alert);
    let update = app.try_state::<updates::Updates>().and_then(|u| u.available_version());
    let installed = app.try_state::<updates::Updates>().is_some_and(|u| u.installed_version().is_some());
    if let Some(item) = app.try_state::<TrayStatus>() {
        let (label, enabled) = tray_status(free_gb, low_space, update.as_deref(), installed);
        let _ = item.0.set_text(label);
        let _ = item.0.set_enabled(enabled);
    }
    if let (Some(tray), Some(free_gb)) = (app.tray_by_id(TRAY_ID), free_gb) {
        let tooltip = if low_space { format!("Sweep: low disk space, {free_gb} GB free") } else { format!("Sweep: {free_gb} GB free") };
        let _ = tray.set_tooltip(Some(tooltip));
    }
}

/// Background passes can be hours apart: a cleanup run from the command line, or a disk filling
/// up, must show in the tray without waiting for the next one.
fn tray_loop(app: AppHandle) {
    loop {
        refresh_tray(&app);
        std::thread::sleep(TRAY_REFRESH);
    }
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
        refresh_tray(&app);
        std::thread::sleep(Duration::from_secs(minutes * 60));
    }
}

fn autostart_places(app: &AppHandle) -> CommandResult<autostart::Places> {
    Ok(autostart::Places { home: app.path().home_dir().map_err(text)?, config_dir: app.path().config_dir().map_err(text)? })
}

#[tauri::command]
async fn autostart(app: AppHandle) -> CommandResult<bool> {
    blocking(move || Ok(autostart::enabled(std::env::consts::OS, &autostart_places(&app)?)?)).await
}

/// The AppImage runtime exports `APPIMAGE` to every process it starts: a .deb or .rpm copy
/// launched from an AppImage terminal or editor inherits another program's path.
fn own_appimage(bundle: Option<BundleType>, appimage: Option<std::ffi::OsString>) -> Option<std::ffi::OsString> {
    appimage.filter(|_| matches!(bundle, Some(BundleType::AppImage)))
}

#[tauri::command]
async fn set_autostart(app: AppHandle, enabled: bool) -> CommandResult<bool> {
    blocking(move || {
        let exe = std::env::current_exe().map_err(text)?;
        let places = autostart_places(&app)?;
        let appimage = own_appimage(tauri::utils::platform::bundle_type(), std::env::var_os("APPIMAGE"));
        Ok(autostart::set(std::env::consts::OS, &places, &exe, appimage, enabled)?)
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
    // A Dock icon and a real menu bar while the window is open, so Cmd+C and Cmd+V work in it.
    #[cfg(target_os = "macos")]
    let _ = app.set_activation_policy(tauri::ActivationPolicy::Regular);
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
    let context = tauri::generate_context!();
    let installable = updates::self_install_supported(std::env::consts::OS, tauri::utils::platform::bundle_type());
    let updater_key = updates::configured_pubkey(context.config()).filter(|_| installable);
    // A second launch (manual start while the logon instance runs) just surfaces the window.
    let builder = tauri::Builder::default().plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| open_window(app)));
    let builder = updates::with_updater(builder, updater_key.as_deref())
        .manage(updates::Updates::new(updater_key.is_some()))
        .invoke_handler(tauri::generate_handler![
            status, report, history, quarantine, leftovers, config, save_config, clean, restore,
            purge_run, autostart, set_autostart, ai_key_saved, set_ai_key, clear_ai_key, ai_opinions,
            updates::update_status, updates::check_update, updates::install_update, updates::restart_app
        ]);
    // Back to a menu bar app with no Dock icon once the window is gone.
    #[cfg(target_os = "macos")]
    let builder = builder.on_window_event(|window, event| {
        if let tauri::WindowEvent::Destroyed = event
            && window.label() == "main"
        {
            let _ = window.app_handle().set_activation_policy(tauri::ActivationPolicy::Accessory);
        }
    });
    builder
        .setup(|app| {
            // Read first and on every start, so that a marker never waits for a later login.
            let reopen = updates::take_reopen_marker(State::from_env().as_ref());
            let background = std::env::args().any(|arg| arg == autostart::BACKGROUND_FLAG) && !reopen;
            #[cfg(target_os = "macos")]
            if background {
                app.set_activation_policy(tauri::ActivationPolicy::Accessory);
            }
            let status = MenuItem::with_id(app, "status", "Sweep", false, None::<&str>)?;
            let open = MenuItem::with_id(app, "open", "Open Sweep", true, None::<&str>)?;
            let quit = MenuItem::with_id(app, "quit", "Quit", true, None::<&str>)?;
            let menu = Menu::with_items(app, &[&status, &PredefinedMenuItem::separator(app)?, &open, &quit])?;
            app.manage(TrayStatus(status));
            let tray = TrayIconBuilder::with_id(TRAY_ID);
            // The menu bar draws a template from its alpha only, recoloured for light and dark.
            let tray = if cfg!(target_os = "macos") {
                tray.icon_templated(Image::from_bytes(include_bytes!("../icons/tray-template@2x.png"))?)
            } else {
                tray.icon(app.default_window_icon().cloned().expect("bundled icon"))
            };
            tray.tooltip("Sweep")
                .menu(&menu)
                .show_menu_on_left_click(false)
                .on_menu_event(|app, event| match event.id.as_ref() {
                    "open" => open_window(app),
                    "status" => {
                        open_window(app);
                        // An open window may hold the offer hidden by "Later", which this item asks for.
                        let _ = app.emit_to("main", "show-update", ());
                    }
                    "quit" => app.exit(0),
                    _ => {}
                })
                .on_tray_icon_event(|tray, event| {
                    if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = event {
                        open_window(tray.app_handle());
                    }
                })
                .build(app)?;
            if !background {
                open_window(app.handle());
            }
            let handle = app.handle().clone();
            std::thread::spawn(move || background_loop(handle));
            let handle = app.handle().clone();
            std::thread::spawn(move || tray_loop(handle));
            updates::spawn_checks(app.handle().clone());
            Ok(())
        })
        .build(context)
        .expect("failed to start Sweep")
        // Only the macOS Dock reopen needs the handle.
        .run(|#[cfg_attr(not(target_os = "macos"), allow(unused_variables))] app, event| match event {
            // Closing the last window must leave the tray icon running. Cmd+Q never gets here: the
            // app menu's Quit ends the app straight away, as it does any macOS app.
            RunEvent::ExitRequested { api, code: None, .. } => api.prevent_exit(),
            #[cfg(target_os = "macos")]
            RunEvent::Reopen { .. } => open_window(app),
            _ => {}
        });
}

#[cfg(test)]
mod tests {
    use sweep_actions::{Entry, Outcome, State, Trigger};
    use sweep_core::candidate::Text;
    use sweep_core::{Action, Candidate, Kind, Verdict};
    use tauri::utils::config::BundleType;

    use super::{CommandError, background_error, history_row, own_appimage, purge_summary, selection, tray_status, volume, wait_minutes};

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
    fn the_tray_menu_leads_with_an_update_then_the_free_space() {
        assert_eq!(tray_status(Some(42), false, None, false), ("42 GB free".to_owned(), false));
        assert_eq!(tray_status(Some(12), true, None, false), ("Low disk space: 12 GB free".to_owned(), false));
        assert_eq!(tray_status(Some(42), false, Some("0.8.0"), false), ("Sweep 0.8.0 is available".to_owned(), true));
        assert_eq!(tray_status(Some(12), true, Some("0.8.0"), false), ("Low disk space: 12 GB free".to_owned(), false));
        assert_eq!(tray_status(None, false, Some("0.8.0"), false), ("Sweep 0.8.0 is available".to_owned(), true));
        assert_eq!(tray_status(None, false, None, false), ("Sweep".to_owned(), false));
        // Installed, waiting for a restart: that comes before a newer offer, never before low space.
        let restart = ("Restart Sweep to finish updating".to_owned(), true);
        assert_eq!(tray_status(Some(42), false, None, true), restart);
        assert_eq!(tray_status(None, false, Some("0.9.0"), true), restart);
        assert_eq!(tray_status(Some(12), true, None, true), ("Low disk space: 12 GB free".to_owned(), false));
    }

    #[test]
    fn the_menu_bar_template_is_drawn_at_both_scales() {
        for (bytes, size) in [(&include_bytes!("../icons/tray-template.png")[..], 22), (&include_bytes!("../icons/tray-template@2x.png")[..], 44)] {
            let image = tauri::image::Image::from_bytes(bytes).unwrap();
            assert_eq!((image.width(), image.height()), (size, size));
            // A template is drawn from its alpha alone: no colour may be lost on the way.
            assert!(image.rgba().chunks(4).all(|px| px[..3] == [0, 0, 0] || px[3] == 0));
        }
    }

    #[test]
    fn only_windows_names_a_drive() {
        assert_eq!(volume("linux", std::path::Path::new("/home/someone")), "");
        assert_eq!(volume("macos", std::path::Path::new("/Users/someone")), "");
        #[cfg(windows)]
        assert_eq!(volume("windows", std::path::Path::new(r"C:\Users\someone")), "C:");
    }

    #[test]
    fn a_failed_pass_waits_the_configured_interval() {
        assert_eq!(wait_minutes(Ok(60), || panic!("a pass that ran already knows its interval")), 60);
        assert_eq!(wait_minutes(Err("locked".into()), || Ok(120)), 120);
        assert_eq!(wait_minutes(Err("locked".into()), || Err("settings unreadable".into())), 30);
        assert_eq!(wait_minutes(Ok(1), || Ok(1)), 5);
    }

    #[test]
    fn only_an_appimage_copy_starts_the_image_named_in_its_environment() {
        let image = || Some(std::ffi::OsString::from("/home/u/Apps/Other.AppImage"));
        assert_eq!(own_appimage(Some(BundleType::AppImage), image()), image());
        for bundle in [Some(BundleType::Deb), Some(BundleType::Rpm), None] {
            assert_eq!(own_appimage(bundle.clone(), image()), None, "{bundle:?}");
        }
        assert_eq!(own_appimage(Some(BundleType::AppImage), None), None);
    }
}
