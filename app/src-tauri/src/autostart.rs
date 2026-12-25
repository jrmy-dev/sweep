//! Start at login: the per-user Run key on Windows, a LaunchAgent on macOS, an XDG autostart
//! entry elsewhere. The OS is a parameter so every branch is tested on any machine; only the
//! Windows one touches something other than a file, and tests never call it.

use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// Passed by the logon entry so the app starts in the tray without showing a window.
pub const BACKGROUND_FLAG: &str = "--background";
const RUN_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
const RUN_VALUE: &str = "Sweep";
const LAUNCH_AGENT: &str = "dev.byjrmy.sweep";

/// The folders the entry lives under, from the app's path resolver.
pub struct Places {
    pub home: PathBuf,
    pub config_dir: PathBuf,
}

/// The per-user Run key needs no elevation and no extra dependency; `reg.exe` is addressed by
/// absolute path so nothing on PATH can stand in for it.
fn reg(args: &[&str]) -> Result<bool, String> {
    let root = std::env::var_os("SystemRoot").ok_or("SystemRoot is not set")?;
    let exe = Path::new(&root).join("System32").join("reg.exe");
    Ok(sweep_core::process::command(exe).args(args).output().map_err(|e| e.to_string())?.status.success())
}

/// The file sweep writes itself at a fixed path; `None` on Windows, where the entry is a registry value.
pub fn entry_path(os: &str, places: &Places) -> Option<PathBuf> {
    match os {
        "windows" => None,
        "macos" => Some(places.home.join("Library").join("LaunchAgents").join(format!("{LAUNCH_AGENT}.plist"))),
        // Named after the app's identifier rather than "sweep", which another program could use.
        _ => Some(places.config_dir.join("autostart").join(format!("{LAUNCH_AGENT}.desktop"))),
    }
}

/// Whether a file found at the entry's path is one sweep wrote: anything else is left alone and
/// does not count as start at login being on.
fn is_ours(os: &str, text: &str) -> bool {
    if os == "macos" {
        return text.contains(&format!("<string>{LAUNCH_AGENT}</string>"));
    }
    let mut lines = text.lines();
    lines.clone().any(|line| line == "Name=Sweep") && lines.any(|line| line.starts_with("Exec=") && line.ends_with(&format!(" {BACKGROUND_FLAG}")))
}

/// The entry's text, `None` when there is no file; bytes that are not UTF-8 are not sweep's.
fn read_entry(path: &Path) -> Result<Option<String>, String> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(String::from_utf8_lossy(&bytes).into_owned())),
        // A file where a folder of the path should be: there is no entry either.
        Err(e) if matches!(e.kind(), io::ErrorKind::NotFound | io::ErrorKind::NotADirectory) => Ok(None),
        Err(e) => Err(format!("Could not read the start at login entry: {e}")),
    }
}

fn xml_escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(c),
        }
    }
    out
}

/// Loaded by launchd at the next login; `Aqua` keeps it out of SSH and background sessions,
/// which have no menu bar to show the icon in.
pub fn launch_agent_plist(exe: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>Label</key>
	<string>{LAUNCH_AGENT}</string>
	<key>ProgramArguments</key>
	<array>
		<string>{}</string>
		<string>{BACKGROUND_FLAG}</string>
	</array>
	<key>RunAtLoad</key>
	<true/>
	<key>LimitLoadToSessionType</key>
	<string>Aqua</string>
</dict>
</plist>
"#,
        xml_escape(exe)
    )
}

/// The Desktop Entry Spec quotes an argument first, then applies the string escapes to the whole
/// value, so a backslash in the path ends up as four. `%` starts a field code and is doubled.
fn exec_argument(exe: &str) -> String {
    let mut quoted = String::from("\"");
    for c in exe.chars() {
        if matches!(c, '"' | '`' | '$' | '\\') {
            quoted.push('\\');
        }
        quoted.push(c);
    }
    quoted.push('"');
    let mut out = String::with_capacity(quoted.len());
    for c in quoted.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '%' => out.push_str("%%"),
            _ => out.push(c),
        }
    }
    out
}

pub fn desktop_entry(exe: &str) -> String {
    format!(
        "[Desktop Entry]\nType=Application\nName=Sweep\nExec={} {BACKGROUND_FLAG}\nX-GNOME-Autostart-enabled=true\n",
        exec_argument(exe)
    )
}

/// What the entry starts. A copy run from the DMG or Downloads may be translocated to a random
/// path that is gone after a restart, and one run in place from the mounted disk image under
/// `/Volumes/` is gone once the image is ejected; an AppImage runs from a mount point that changes
/// at each launch, so the image itself, which its runtime names in `APPIMAGE`, is what must be started.
pub fn launcher(os: &str, exe: &Path, appimage: Option<OsString>) -> Result<String, String> {
    if os != "windows" && os != "macos"
        && let Some(image) = appimage.and_then(|a| a.into_string().ok()).filter(|a| a.starts_with('/'))
    {
        return Ok(image);
    }
    let exe = exe.to_str().ok_or("The app's path cannot be written into a login entry")?;
    if os == "macos" && (exe.contains("/AppTranslocation/") || exe.starts_with("/Volumes/")) {
        return Err("Move Sweep to the Applications folder first".into());
    }
    Ok(exe.to_owned())
}

fn contents(os: &str, launcher: &str) -> String {
    if os == "macos" { launch_agent_plist(launcher) } else { desktop_entry(launcher) }
}

fn write_entry(path: &Path, text: Option<&str>) -> io::Result<()> {
    match text {
        Some(text) => {
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::write(path, text)
        }
        // Only ever the file sweep wrote itself at its fixed path.
        None => match fs::remove_file(path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            other => other,
        },
    }
}

pub fn enabled(os: &str, places: &Places) -> Result<bool, String> {
    match entry_path(os, places) {
        None => reg(&["query", RUN_KEY, "/v", RUN_VALUE]),
        Some(path) => Ok(read_entry(&path)?.is_some_and(|text| is_ours(os, &text))),
    }
}

pub fn set(os: &str, places: &Places, exe: &Path, appimage: Option<OsString>, enabled: bool) -> Result<bool, String> {
    let Some(path) = entry_path(os, places) else { return set_run_value(exe, enabled) };
    // Another program's file under this name is neither removed nor replaced.
    if read_entry(&path)?.is_some_and(|text| !is_ours(os, &text)) {
        if enabled {
            return Err(format!("Could not update the start at login entry: {} was not written by Sweep", path.display()));
        }
        return Ok(false);
    }
    let wanted = if enabled { Some(contents(os, &launcher(os, exe, appimage)?)) } else { None };
    let written = write_entry(&path, wanted.as_deref());
    // Judged by the state reached, as on Windows: a failed write that still left the wanted file is fine.
    let reached = match fs::read_to_string(&path) {
        Ok(text) => Some(text),
        Err(e) if e.kind() == io::ErrorKind::NotFound => None,
        Err(_) => return Err("Could not update the start at login entry".into()),
    };
    if reached != wanted {
        return Err(match written {
            Err(e) => format!("Could not update the start at login entry: {e}"),
            Ok(()) => "Could not update the start at login entry".into(),
        });
    }
    Ok(enabled)
}

fn set_run_value(exe: &Path, enabled: bool) -> Result<bool, String> {
    if enabled {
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
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Scratch(PathBuf);

    impl Scratch {
        fn new(name: &str) -> Self {
            let root = std::env::temp_dir().join(format!("sweep-app-autostart-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&root);
            fs::create_dir_all(&root).unwrap();
            Self(root)
        }

        fn places(&self) -> Places {
            Places { home: self.0.join("home"), config_dir: self.0.join("config") }
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn each_os_has_its_own_entry() {
        let places = Places { home: PathBuf::from("/home/u"), config_dir: PathBuf::from("/home/u/.config") };
        assert_eq!(entry_path("windows", &places), None);
        assert_eq!(entry_path("macos", &places), Some(Path::new("/home/u/Library/LaunchAgents/dev.byjrmy.sweep.plist").to_path_buf()));
        assert_eq!(entry_path("linux", &places), Some(Path::new("/home/u/.config/autostart/dev.byjrmy.sweep.desktop").to_path_buf()));
        assert_eq!(entry_path("freebsd", &places), entry_path("linux", &places));
    }

    #[test]
    fn the_launch_agent_escapes_the_path() {
        let plist = launch_agent_plist("/Applications/R&D <\"Tom's\"> Sweep.app/Contents/MacOS/sweep-app");
        assert!(plist.contains("<string>/Applications/R&amp;D &lt;&quot;Tom&apos;s&quot;&gt; Sweep.app/Contents/MacOS/sweep-app</string>"), "{plist}");
        assert!(plist.contains("<string>--background</string>"));
        assert!(plist.contains("<key>RunAtLoad</key>\n\t<true/>"));
        assert!(plist.contains("<string>Aqua</string>"));
        assert!(plist.contains("<string>dev.byjrmy.sweep</string>"));
    }

    #[test]
    fn the_desktop_entry_quotes_the_path() {
        let entry = desktop_entry("/opt/my apps/sweep");
        assert_eq!(entry, "[Desktop Entry]\nType=Application\nName=Sweep\nExec=\"/opt/my apps/sweep\" --background\nX-GNOME-Autostart-enabled=true\n");
        assert_eq!(exec_argument(r#"/a"b`c$d\e%f"#), r#""/a\\"b\\`c\\$d\\\\e%%f""#);
        assert_eq!(exec_argument("/a\nb"), "\"/a\\nb\"");
    }

    #[test]
    fn a_translocated_copy_is_refused_and_an_appimage_starts_itself() {
        let translocated = Path::new("/private/var/folders/x/AppTranslocation/1234/d/Sweep.app/Contents/MacOS/sweep-app");
        assert_eq!(launcher("macos", translocated, None), Err("Move Sweep to the Applications folder first".into()));
        let on_disk_image = Path::new("/Volumes/Sweep/Sweep.app/Contents/MacOS/sweep-app");
        assert_eq!(launcher("macos", on_disk_image, None), Err("Move Sweep to the Applications folder first".into()));
        // Only macOS mounts disk images there.
        assert_eq!(launcher("linux", on_disk_image, None).unwrap(), on_disk_image.to_str().unwrap());
        let installed = Path::new("/Applications/Sweep.app/Contents/MacOS/sweep-app");
        assert_eq!(launcher("macos", installed, Some("/tmp/x.AppImage".into())).unwrap(), installed.to_str().unwrap());
        let mounted = Path::new("/tmp/.mount_SweepAb12/sweep-app");
        assert_eq!(launcher("linux", mounted, Some("/home/u/Apps/Sweep.AppImage".into())).unwrap(), "/home/u/Apps/Sweep.AppImage");
        assert_eq!(launcher("linux", mounted, Some("".into())).unwrap(), "/tmp/.mount_SweepAb12/sweep-app");
        assert_eq!(launcher("linux", mounted, Some("relative.AppImage".into())).unwrap(), "/tmp/.mount_SweepAb12/sweep-app");
        assert_eq!(launcher("linux", mounted, None).unwrap(), "/tmp/.mount_SweepAb12/sweep-app");
    }

    #[test]
    fn entries_are_written_read_back_and_removed() {
        for os in ["macos", "linux"] {
            let scratch = Scratch::new(os);
            let places = scratch.places();
            let exe = Path::new("/opt/sweep/sweep-app");
            assert!(!enabled(os, &places).unwrap());
            assert!(set(os, &places, exe, None, true).unwrap());
            assert!(enabled(os, &places).unwrap());
            let path = entry_path(os, &places).unwrap();
            assert_eq!(fs::read_to_string(&path).unwrap(), contents(os, "/opt/sweep/sweep-app"));
            assert!(!set(os, &places, exe, None, false).unwrap());
            assert!(!enabled(os, &places).unwrap() && !path.exists());
            // Turning off what is already off leaves exactly what was asked.
            assert!(!set(os, &places, exe, None, false).unwrap());
        }
    }

    #[test]
    fn another_programs_file_is_never_counted_removed_or_replaced() {
        let foreign = [
            ("macos", "<plist><dict><key>Label</key><string>org.example.sweep</string></dict></plist>\n"),
            ("linux", "[Desktop Entry]\nType=Application\nName=Sweep\nExec=/usr/bin/sweep --daemon\n"),
            ("linux", "[Desktop Entry]\nType=Application\nName=Sweeper\nExec=\"/opt/x\" --background\n"),
        ];
        for (os, text) in foreign {
            let scratch = Scratch::new(&format!("foreign-{os}"));
            let places = scratch.places();
            let path = entry_path(os, &places).unwrap();
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, text).unwrap();
            let exe = Path::new("/opt/sweep/sweep-app");
            assert!(!enabled(os, &places).unwrap(), "{os}: {text}");
            assert!(!set(os, &places, exe, None, false).unwrap(), "{os}: {text}");
            let error = set(os, &places, exe, None, true).unwrap_err();
            assert!(error.contains("was not written by Sweep"), "{error}");
            assert_eq!(fs::read_to_string(&path).unwrap(), text, "{os}: left as it was");
        }
        // What sweep itself wrote is recognised, whatever the app's path.
        for os in ["macos", "linux"] {
            assert!(is_ours(os, &contents(os, "/somewhere/else/sweep-app")), "{os}");
        }
    }

    #[test]
    fn an_entry_that_cannot_be_written_is_an_error() {
        let scratch = Scratch::new("blocked");
        let places = scratch.places();
        // A file where the folder should be: nothing can be created under it.
        fs::write(&places.config_dir, "not a folder").unwrap();
        let error = set("linux", &places, Path::new("/opt/sweep/sweep-app"), None, true).unwrap_err();
        assert!(error.starts_with("Could not update the start at login entry"), "{error}");
        assert!(!entry_path("linux", &places).unwrap().exists());
    }
}
