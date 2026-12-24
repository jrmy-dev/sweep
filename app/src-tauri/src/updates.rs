//! Update checks and installation through `tauri-plugin-updater`.
//!
//! The plugin is only registered when `plugins.updater.pubkey` in `tauri.conf.json` holds a valid
//! minisign public key: it reads `latest.json` from the latest GitHub release and installs a
//! package only once its signature checks out. A build without the key cannot update itself.

use std::sync::{Arc, Mutex, MutexGuard, TryLockError};
use std::time::Duration;

use serde::Serialize;
use sweep_actions::config::Config;
use sweep_actions::{Lock, State};
use tauri::utils::config::BundleType;
use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_updater::UpdaterExt;

use crate::{CommandResult, SCAN, blocking, state};

const DAY_MS: u64 = 24 * 60 * 60 * 1000;
/// Leaves the start, often at login, to the disk scan and the rest of the system.
const FIRST_CHECK: Duration = Duration::from_secs(60);
/// How often the loop looks whether a check is due, so turning the setting on takes effect within the hour.
const TICK: Duration = Duration::from_secs(60 * 60);
const CANNOT_UPDATE: &str = "This build cannot update itself";
const APP_BUSY: &str = "A scan or clean is running: install the update when it has finished";
const DISK_BUSY: &str = "Another sweep run is acting on the disk: install the update when it has finished";
const ALREADY_INSTALLING: &str = "The update is already being installed";
#[cfg(target_os = "macos")]
const CANNOT_REPLACE: &str = "Sweep cannot replace itself in this folder: download the new version from github.com/jrmy-dev/sweep/releases";
/// Left in the state folder before a restart that installs or follows an update.
const REOPEN_MARKER: &str = "open-after-update";

/// Whether this copy can install an update without asking for administrator rights, which sweep
/// never does for itself. A .deb or .rpm copy would be updated through `pkexec`, a password prompt
/// or `sudo`; on Linux only the AppImage replaces itself. `bundle` is how this copy was packaged.
pub fn self_install_supported(os: &str, bundle: Option<BundleType>) -> bool {
    match os {
        "windows" | "macos" => true,
        _ => matches!(bundle, Some(BundleType::AppImage)),
    }
}

/// On macOS the plugin swaps the app bundle in place and, where the user cannot write, asks for an
/// administrator password instead. Both the folder holding the bundle and the bundle itself must
/// be the user's to change; a translocated copy run from the disk image is not.
#[cfg(target_os = "macos")]
fn can_replace_bundle(exe: &std::path::Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    let Ok(bundle) = tauri_plugin_updater::extract_path_from_executable(exe) else { return false };
    let Some(folder) = bundle.parent() else { return false };
    let probe = folder.join(format!(".sweep-update-{}", std::process::id()));
    let Ok(file) = std::fs::File::create_new(&probe) else { return false };
    let me = file.metadata().map(|meta| meta.uid());
    drop(file);
    let _ = std::fs::remove_file(&probe);
    let Ok(me) = me else { return false };
    std::fs::metadata(&bundle).is_ok_and(|meta| meta.uid() == me && meta.mode() & 0o200 != 0)
}

/// The app restarts with the arguments it was started with, `--background` included when it
/// started at login, which would leave the window the user was looking at closed.
fn mark_reopen(state: &State) {
    // At worst the new version starts in the tray, as it would at login.
    let _ = std::fs::write(state.root.join(REOPEN_MARKER), b"");
}

/// Whether a restart for an update asked for the window. The marker goes either way, so that it
/// never outlives the start it was meant for.
pub fn take_reopen_marker(state: Option<&State>) -> bool {
    state.is_some_and(|state| std::fs::remove_file(state.root.join(REOPEN_MARKER)).is_ok())
}

/// A minisign public key as `tauri signer generate` prints it: base64 of
/// "untrusted comment: …\n<base64 of 42 bytes starting with Ed>".
pub fn valid_pubkey(key: &str) -> bool {
    use base64::Engine;
    let b64 = base64::engine::general_purpose::STANDARD;
    let Ok(decoded) = b64.decode(key.trim()) else { return false };
    let Ok(text) = String::from_utf8(decoded) else { return false };
    let mut lines = text.lines();
    let comment_ok = lines.next().is_some_and(|l| l.starts_with("untrusted comment:"));
    let key_ok = lines.next().and_then(|l| b64.decode(l.trim()).ok()).is_some_and(|k| k.len() == 42 && k.starts_with(b"Ed"));
    comment_ok && key_ok
}

/// The updater public key of this build, when it is a real key and not the empty placeholder.
pub fn configured_pubkey(config: &tauri::Config) -> Option<String> {
    config
        .plugins
        .0
        .get("updater")
        .and_then(|u| u.get("pubkey"))
        .and_then(|k| k.as_str())
        .filter(|k| valid_pubkey(k))
        .map(str::to_owned)
}

/// Registers the updater plugin only with a valid key: its configuration cannot load without
/// one, and an unsigned package must never be installed.
pub fn with_updater<R: tauri::Runtime>(builder: tauri::Builder<R>, pubkey: Option<&str>) -> tauri::Builder<R> {
    match pubkey {
        Some(key) => builder.plugin(tauri_plugin_updater::Builder::new().pubkey(key).build()),
        None => builder,
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Available {
    pub version: String,
    pub notes: Option<String>,
    /// As `latest.json` gives it (RFC 3339).
    pub date: Option<String>,
}

#[derive(Serialize)]
pub struct UpdateView {
    current: String,
    available: Option<Available>,
    /// False when this copy cannot update itself: a build without a valid updater key, or a Linux
    /// package other than the AppImage. It can only point at the releases page.
    can_install: bool,
    checked_at_ms: Option<u64>,
    /// The version installed since this copy started, waiting for a restart (macOS, Linux).
    installed: Option<String>,
    /// The version an `install_update` call is downloading or installing right now.
    installing: Option<String>,
}

/// Managed state: whether this copy may install, the update the last check found (kept for
/// `install_update`), when that check ran, the install in progress and the version installed
/// since the start.
pub struct Updates {
    can_install: bool,
    pending: Mutex<Option<tauri_plugin_updater::Update>>,
    last: Mutex<Option<(u64, Option<Available>)>>,
    installing: Arc<Mutex<Option<String>>>,
    installed: Mutex<Option<String>>,
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Held for a whole `install_update` call. Closing the window destroys the page that started it
/// while the download goes on: a window opened since learns of it here instead of offering the
/// version again, and a second call cannot start a concurrent download. Cleared on every way out.
struct Installing(Arc<Mutex<Option<String>>>);

impl Drop for Installing {
    fn drop(&mut self) {
        *locked(&self.0) = None;
    }
}

impl Updates {
    pub fn new(can_install: bool) -> Self {
        Self {
            can_install,
            pending: Mutex::new(None),
            last: Mutex::new(None),
            installing: Arc::new(Mutex::new(None)),
            installed: Mutex::new(None),
        }
    }

    fn view(&self, current: String) -> UpdateView {
        let last = locked(&self.last).clone();
        UpdateView {
            current,
            checked_at_ms: last.as_ref().map(|(at, _)| *at),
            available: last.and_then(|(_, available)| available),
            can_install: self.can_install,
            installed: self.installed_version(),
            installing: locked(&self.installing).clone(),
        }
    }

    fn begin_install(&self, version: String) -> Result<Installing, &'static str> {
        let mut slot = locked(&self.installing);
        if slot.is_some() {
            return Err(ALREADY_INSTALLING);
        }
        *slot = Some(version);
        Ok(Installing(Arc::clone(&self.installing)))
    }

    /// The window and the tray outlive neither a close nor a reopen: what is installed is kept
    /// here, so that neither offers the same version again before the restart.
    fn record_installed(&self, version: String) {
        *locked(&self.pending) = None;
        if let Some((_, available)) = locked(&self.last).as_mut() {
            *available = None;
        }
        *locked(&self.installed) = Some(version);
    }

    /// The version waiting for a restart, if one was installed since the start.
    pub fn installed_version(&self) -> Option<String> {
        locked(&self.installed).clone()
    }

    /// The version the tray offers, if the last check found one.
    pub fn available_version(&self) -> Option<String> {
        locked(&self.last).as_ref().and_then(|(_, available)| available.as_ref()).map(|a| a.version.clone())
    }

    fn checked_at(&self) -> Option<u64> {
        locked(&self.last).as_ref().map(|(at, _)| *at)
    }
}

fn current(app: &AppHandle) -> String {
    app.package_info().version.to_string()
}

/// A day after the last check; a clock set back counts as elapsed rather than freezing checks.
fn due(last_ms: Option<u64>, now_ms: u64) -> bool {
    last_ms.is_none_or(|last| now_ms.abs_diff(last) >= DAY_MS)
}

async fn check(app: &AppHandle) -> Result<UpdateView, String> {
    let updates = app.state::<Updates>();
    if !updates.can_install {
        return Err(CANNOT_UPDATE.into());
    }
    let updater = app.updater().map_err(|e| format!("Could not check for updates: {e}"))?;
    // The plugin only answers with a version newer than this one.
    let found = updater.check().await.map_err(|e| format!("Could not check for updates: {e}"))?;
    // The running binary is still the old one: the version installed since is no news.
    let installed = updates.installed_version();
    let found = found.filter(|u| installed.as_ref() != Some(&u.version));
    let available = found.as_ref().map(|u| Available {
        version: u.version.clone(),
        notes: u.body.clone(),
        date: u.raw_json.get("pub_date").and_then(|d| d.as_str()).map(str::to_owned),
    });
    *locked(&updates.pending) = found;
    *locked(&updates.last) = Some((sweep_core::now_millis(), available));
    crate::refresh_tray(app);
    Ok(updates.view(current(app)))
}

/// Shortly after start, then once a day, only while the setting is on. sweep lives in the tray and
/// its window comes and goes, so the check runs here rather than in the WebView.
pub fn spawn_checks(app: AppHandle) {
    if !app.state::<Updates>().can_install {
        return;
    }
    std::thread::spawn(move || {
        std::thread::sleep(FIRST_CHECK);
        let mut last_try: Option<u64> = None;
        loop {
            // Settings that cannot be read ask for nothing: no request leaves without the setting on.
            let wanted = state().ok().and_then(|s| Config::load(&s).ok()).is_some_and(|c| c.check_updates);
            let now = sweep_core::now_millis();
            if wanted && due(last_try.max(app.state::<Updates>().checked_at()), now) {
                last_try = Some(now);
                // Quiet on purpose: a missing `latest.json` while a release uploads is not worth a banner.
                if let Err(e) = tauri::async_runtime::block_on(check(&app)) {
                    eprintln!("update check failed: {e}");
                }
            }
            std::thread::sleep(TICK);
        }
    });
}

/// The Windows installer ends the app without `RunEvent::Exit`: cut in the middle of a clean it
/// would leave pending journal entries, in the middle of a compaction a stopped Docker. Both
/// guards are held until the install returns, or the process ends.
fn install_guard<'a>(scan: &'a Mutex<()>, state: &State) -> Result<(MutexGuard<'a, ()>, Lock), String> {
    let scan = match scan.try_lock() {
        Ok(guard) => guard,
        Err(TryLockError::Poisoned(poisoned)) => poisoned.into_inner(),
        Err(TryLockError::WouldBlock) => return Err(APP_BUSY.into()),
    };
    let lock = state.lock().map_err(|e| if sweep_actions::is_locked(&e) { DISK_BUSY.to_owned() } else { e.to_string() })?;
    Ok((scan, lock))
}

#[derive(Clone, Serialize)]
struct Progress {
    downloaded: u64,
    total: Option<u64>,
}

#[tauri::command]
pub async fn update_status(app: AppHandle) -> CommandResult<UpdateView> {
    Ok(app.state::<Updates>().view(current(&app)))
}

#[tauri::command]
pub async fn check_update(app: AppHandle) -> CommandResult<UpdateView> {
    Ok(check(&app).await?)
}

/// Downloads the update the last check found, verifies its signature and installs it. On Windows
/// the installer ends the app during the call. Emits `update-progress`.
#[tauri::command]
pub async fn install_update(app: AppHandle) -> CommandResult<()> {
    let (update, _installing) = {
        let updates = app.state::<Updates>();
        if !updates.can_install {
            return Err(CANNOT_UPDATE.into());
        }
        let update = locked(&updates.pending).clone().ok_or("No update to install: check for updates first")?;
        let installing = updates.begin_install(update.version.clone())?;
        (update, installing)
    };
    #[cfg(target_os = "macos")]
    if !can_replace_bundle(&std::env::current_exe().map_err(|e| e.to_string())?) {
        return Err(CANNOT_REPLACE.into());
    }
    // Refused before a download that could not be installed anyway.
    blocking(|| install_guard(&SCAN, &state()?).map(drop).map_err(Into::into)).await?;
    let mut downloaded: u64 = 0;
    let emitter = app.clone();
    let bytes = update
        .download(
            move |chunk, total| {
                downloaded += chunk as u64;
                let _ = emitter.emit("update-progress", Progress { downloaded, total });
            },
            || {},
        )
        .await
        .map_err(|e| format!("The update could not be downloaded: {e}"))?;
    // A scan or a clean may have started during the download.
    blocking(move || {
        let state = state()?;
        let _held = install_guard(&SCAN, &state)?;
        // On Windows the installer ends this process here and starts the new version.
        if cfg!(windows) {
            mark_reopen(&state);
        }
        let version = update.version.clone();
        if let Err(e) = update.install(bytes) {
            take_reopen_marker(Some(&state));
            return Err(format!("The update could not be installed: {e}").into());
        }
        app.state::<Updates>().record_installed(version);
        crate::refresh_tray(&app);
        Ok(())
    })
    .await
}

/// Restarts into the installed version. Guarded like the install itself: a background pass may
/// have started since, and ending the process in the middle of it would leave pending journal
/// entries. The guards are never released, the process ends with them.
#[tauri::command]
pub async fn restart_app(app: AppHandle) -> CommandResult<()> {
    blocking(move || {
        let state = state()?;
        let held = install_guard(&SCAN, &state)?;
        mark_reopen(&state);
        std::mem::forget(held);
        app.request_restart();
        Ok(())
    })
    .await
}

#[cfg(test)]
mod tests {
    use base64::Engine;

    use super::*;

    #[test]
    fn only_a_well_formed_minisign_key_counts() {
        let b64 = base64::engine::general_purpose::STANDARD;
        let mut raw = b"Ed".to_vec();
        raw.extend([7u8; 40]);
        let key = b64.encode(format!("untrusted comment: minisign public key: ABCDEF\n{}\n", b64.encode(&raw)));
        assert!(valid_pubkey(&key));
        assert!(!valid_pubkey(""), "empty placeholder");
        assert!(!valid_pubkey("not a key at all"));
        assert!(!valid_pubkey(&b64.encode("untrusted comment: x\nnot-base64!")));
        assert!(!valid_pubkey(&b64.encode(format!("comment\n{}", b64.encode(&raw)))), "no untrusted comment line");
        assert!(!valid_pubkey(&b64.encode(format!("untrusted comment: x\n{}", b64.encode(&raw[..41])))), "too short");

        let mut config: tauri::Config = serde_json::from_value(serde_json::json!({ "identifier": "com.example.test" })).unwrap();
        assert_eq!(configured_pubkey(&config), None, "no updater configuration");
        config.plugins.0.insert("updater".into(), serde_json::json!({ "endpoints": [], "pubkey": "" }));
        assert_eq!(configured_pubkey(&config), None, "placeholder");
        config.plugins.0.insert("updater".into(), serde_json::json!({ "endpoints": [], "pubkey": key.clone() }));
        assert_eq!(configured_pubkey(&config), Some(key));
    }

    #[test]
    fn the_committed_config_reads_the_release_manifest_and_builds_without_the_private_key() {
        let conf: serde_json::Value = serde_json::from_str(include_str!("../tauri.conf.json")).unwrap();
        let updater = &conf["plugins"]["updater"];
        assert_eq!(updater["endpoints"], serde_json::json!(["https://github.com/jrmy-dev/sweep/releases/latest/download/latest.json"]));
        let pubkey = updater["pubkey"].as_str().unwrap();
        assert!(pubkey.is_empty() || valid_pubkey(pubkey), "pubkey is neither empty nor a minisign key");
        // CI turns this on when it holds the signing key; committed, every local build would fail.
        assert!(conf["bundle"].get("createUpdaterArtifacts").is_none());
    }

    #[test]
    fn every_bundled_icon_is_in_the_repository() {
        let conf: serde_json::Value = serde_json::from_str(include_str!("../tauri.conf.json")).unwrap();
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        for icon in conf["bundle"]["icon"].as_array().unwrap() {
            assert!(root.join(icon.as_str().unwrap()).is_file(), "{icon} is listed but missing");
        }
    }

    #[test]
    fn checks_are_due_once_a_day() {
        assert!(due(None, 0));
        assert!(!due(Some(1_000), 1_000 + DAY_MS - 1));
        assert!(due(Some(1_000), 1_000 + DAY_MS));
        assert!(due(Some(10 * DAY_MS), DAY_MS), "clock set back");
    }

    #[test]
    fn an_install_waits_for_scans_cleans_and_other_runs() {
        let root = std::env::temp_dir().join(format!("sweep-app-install-guard-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let state = State { root: root.clone() };
        let scan = Mutex::new(());

        let running = scan.lock().unwrap();
        assert_eq!(install_guard(&scan, &state).err().as_deref(), Some(APP_BUSY));
        drop(running);

        let other_run = state.lock().unwrap();
        assert_eq!(install_guard(&scan, &state).err().as_deref(), Some(DISK_BUSY));
        assert!(scan.try_lock().is_ok(), "a refusal releases the scan guard");
        drop(other_run);

        let held = install_guard(&scan, &state).unwrap();
        assert!(scan.try_lock().is_err() && state.lock().is_err(), "both guards are held until the install returns");
        drop(held);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn the_view_reports_what_the_last_check_found() {
        let updates = Updates::new(true);
        let empty = serde_json::to_value(updates.view("0.7.0".into())).unwrap();
        assert_eq!(empty, serde_json::json!({ "current": "0.7.0", "available": null, "can_install": true, "checked_at_ms": null, "installed": null, "installing": null }));
        let found = Available { version: "0.8.0".into(), notes: Some("Notes".into()), date: None };
        *locked(&updates.last) = Some((42, Some(found)));
        assert_eq!(updates.available_version().as_deref(), Some("0.8.0"));
        let view = serde_json::to_value(updates.view("0.7.0".into())).unwrap();
        assert_eq!(view["available"], serde_json::json!({ "version": "0.8.0", "notes": "Notes", "date": null }));
        assert_eq!(view["checked_at_ms"], 42);
        assert!(!serde_json::to_value(Updates::new(false).view("0.7.0".into())).unwrap()["can_install"].as_bool().unwrap());

        // Installed and waiting for a restart: no longer offered, by the window or the tray.
        updates.record_installed("0.8.0".into());
        assert_eq!(updates.available_version(), None);
        let view = serde_json::to_value(updates.view("0.7.0".into())).unwrap();
        assert_eq!((&view["available"], &view["installed"], &view["checked_at_ms"]), (&serde_json::Value::Null, &serde_json::json!("0.8.0"), &serde_json::json!(42)));
    }

    #[test]
    fn one_install_at_a_time_shown_until_it_ends() {
        let updates = Updates::new(true);
        let first = updates.begin_install("0.8.0".into()).unwrap();
        assert_eq!(serde_json::to_value(updates.view("0.7.0".into())).unwrap()["installing"], "0.8.0", "a window opened since sees it");
        assert_eq!(updates.begin_install("0.8.0".into()).err(), Some(ALREADY_INSTALLING));
        drop(first);
        assert_eq!(serde_json::to_value(updates.view("0.7.0".into())).unwrap()["installing"], serde_json::Value::Null);

        // An install that fails or panics part way clears the slot as well.
        let unwound = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _installing = updates.begin_install("0.8.0".into()).unwrap();
            panic!("download failed");
        }));
        assert!(unwound.is_err());
        let again = updates.begin_install("0.8.1".into());
        assert!(again.is_ok(), "the next install is not refused");
    }

    #[test]
    fn on_linux_only_the_appimage_updates_itself() {
        assert!(self_install_supported("linux", Some(BundleType::AppImage)));
        for bundle in [Some(BundleType::Deb), Some(BundleType::Rpm), Some(BundleType::Pacman), None] {
            assert!(!self_install_supported("linux", bundle.clone()), "{bundle:?}");
        }
        assert!(!self_install_supported("freebsd", None));
        assert!(self_install_supported("windows", Some(BundleType::Nsis)));
        assert!(self_install_supported("macos", Some(BundleType::App)));
    }

    #[test]
    fn the_reopen_marker_serves_one_start() {
        let root = std::env::temp_dir().join(format!("sweep-app-reopen-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let state = State { root: root.clone() };
        assert!(!take_reopen_marker(Some(&state)));
        mark_reopen(&state);
        assert!(take_reopen_marker(Some(&state)));
        assert!(!take_reopen_marker(Some(&state)), "gone after the start that read it");
        // No state folder: nothing to read, and no window forced open.
        assert!(!take_reopen_marker(None));
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_bundle_in_a_folder_the_user_cannot_write_is_not_replaced() {
        use std::os::unix::fs::PermissionsExt;
        let root = std::env::temp_dir().join(format!("sweep-app-bundle-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let folder = root.join("Applications");
        let exe = folder.join("Sweep.app/Contents/MacOS/sweep-app");
        std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
        std::fs::write(&exe, b"").unwrap();
        assert!(can_replace_bundle(&exe));
        assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 1, "the probe is removed");
        std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o555)).unwrap();
        let refused = !can_replace_bundle(&exe);
        std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(refused);
        std::fs::remove_dir_all(&root).unwrap();
    }
}
