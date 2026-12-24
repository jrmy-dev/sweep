//! Liveness signals used to prove nobody is working in a directory: running
//! Claude Code sessions and the working directory of every readable process.

use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use serde::Deserialize;
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};

use crate::candidate::Text;
use crate::rules::git::{comparable_session_cwds, is_inside, liveness_key};

/// Seconds between the Windows FILETIME epoch (1601) and the Unix epoch.
const FILETIME_UNIX_OFFSET_SECS: u64 = 11_644_473_600;
const FILETIME_TICKS_PER_SEC: u64 = 10_000_000;
/// sysinfo reports whole seconds, the registry 100 ns ticks.
const START_TOLERANCE_SECS: u64 = 2;

/// One point-in-time view of the process table, shared by every check of a scan.
pub struct ProcessSnapshot(System);

impl ProcessSnapshot {
    pub fn capture() -> Option<Self> {
        let mut system = System::new().ok()?;
        system.refresh_processes_specifics(
            ProcessesToUpdate::All,
            true,
            ProcessRefreshKind::nothing().with_cwd(UpdateKind::Always),
        );
        Some(Self(system))
    }

    /// Working directories of the processes whose cwd the OS lets us read.
    ///
    /// On Windows the cwd lives in the target's memory, so it is only readable
    /// for processes this user may open: elevated, system and protected
    /// processes are silently absent. A cwd is also not an open-handle check:
    /// a process can hold files in a directory without sitting in it.
    pub fn cwds(&self) -> Vec<PathBuf> {
        self.0.processes().values().filter_map(|p| p.cwd()).map(Path::to_path_buf).collect()
    }
}

/// Who is currently using which directory. `None` means the signal could not
/// be collected, which must never be read as "nobody".
pub struct Liveness {
    pub(crate) session_cwds: Option<Vec<String>>,
    pub(crate) process_cwds: Option<Vec<String>>,
}

impl Liveness {
    pub fn capture(home: &Path) -> Self {
        let normalize_all = |paths: Vec<PathBuf>| paths.iter().map(|p| liveness_key(p)).collect::<Vec<_>>();
        let Some(processes) = ProcessSnapshot::capture() else {
            return Self { session_cwds: None, process_cwds: None };
        };
        Self {
            session_cwds: live_session_cwds(home, &processes).map(|cwds| comparable_session_cwds(&cwds)),
            // Our own cwd is always readable, so an empty list means the probe is broken.
            process_cwds: Some(normalize_all(processes.cwds())).filter(|cwds| !cwds.is_empty()),
        }
    }

    /// Why `dir` (in `liveness_key` form) is in use, going by the signals that could be read.
    /// Only something running inside `dir` counts: a session opened in the home folder would
    /// otherwise claim every repository on the disk.
    pub(crate) fn user_inside(&self, dir: &str) -> Option<(String, Text)> {
        self.user(dir, None)
    }

    /// Like `user_inside`, plus a session in a folder that contains `dir` and is inside `root`:
    /// a session in a repository works in the worktrees below it, but one in a folder above the
    /// repository would claim every worktree on the disk. A `dir` outside `root` (a worktree
    /// kept in a tool's own folder) has no such bound, so any folder containing it still counts.
    pub(crate) fn user_within(&self, dir: &str, root: &str) -> Option<(String, Text)> {
        self.user(dir, Some(root))
    }

    fn user(&self, dir: &str, root: Option<&str>) -> Option<(String, Text)> {
        let from_above = |cwd: &str| {
            root.is_some_and(|root| is_inside(dir, cwd) && (is_inside(cwd, root) || !is_inside(dir, root)))
        };
        if let Some(cwds) = &self.session_cwds
            && let Some(cwd) = cwds.iter().find(|cwd| is_inside(cwd, dir) || from_above(cwd))
        {
            return Some((
                format!("A live Claude Code session is running in {cwd}"),
                Text::new("reason.live_session").with("cwd", cwd),
            ));
        }
        if let Some(cwds) = &self.process_cwds
            && cwds.iter().any(|cwd| is_inside(cwd, dir))
        {
            return Some((
                "A running process has its working directory inside".into(),
                Text::new("reason.live_process"),
            ));
        }
        None
    }

    /// Which signal could not be read, if any: `user_inside` finding nobody proves nothing then.
    pub(crate) fn unreadable(&self) -> Option<(&'static str, Text)> {
        if self.session_cwds.is_none() {
            Some((
                "Could not read the Claude Code session registry",
                Text::new("reason.no_sessions"),
            ))
        } else if self.process_cwds.is_none() {
            Some((
                "Could not read process working directories",
                Text::new("reason.no_processes"),
            ))
        } else {
            None
        }
    }
}

/// Subset of a `~/.claude/sessions/<pid>.json` entry. The sibling `.key` files
/// hold credentials and are never opened.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SessionEntry {
    pid: u32,
    cwd: Option<PathBuf>,
    proc_start: Option<String>,
    pid_domain: Option<String>,
}

/// Working directories of the Claude Code sessions that are still running.
///
/// `None` means the registry could not be trusted (unreadable, or an entry we
/// cannot parse or locate), in which case callers must not conclude that a
/// directory is unused. A session counts as live when its pid exists and, on
/// Windows, the process start time matches the recorded one, which rules out a
/// recycled pid. Anything we cannot compare is assumed live. When an entry has
/// no `cwd`, the cwd of the process itself is used instead.
pub fn live_session_cwds(home: &Path, processes: &ProcessSnapshot) -> Option<Vec<PathBuf>> {
    let claude_dir = home.join(".claude");
    let entries = match fs::read_dir(claude_dir.join("sessions")) {
        Ok(entries) => entries,
        // Without `~/.claude` Claude Code never ran for this user. With it but no
        // registry, this is a version we do not understand.
        Err(e) if e.kind() == ErrorKind::NotFound && !claude_dir.exists() => return Some(Vec::new()),
        Err(_) => return None,
    };

    let mut cwds = Vec::new();
    for entry in entries {
        let path = entry.ok()?.path();
        if path.extension().is_none_or(|ext| ext != "json") {
            continue;
        }
        let raw = match fs::read(&path) {
            Ok(raw) => raw,
            // The session exited between the listing and the read.
            Err(e) if e.kind() == ErrorKind::NotFound => continue,
            Err(_) => return None,
        };
        let session: SessionEntry = serde_json::from_slice(&raw).ok()?;
        let process = processes.0.process(Pid::from_u32(session.pid));

        // A pid from another pid namespace says nothing about our process table.
        let local = session.pid_domain.as_deref().is_none_or(is_local_domain);
        if local {
            let Some(process) = process else { continue };
            if start_time_mismatch(session.proc_start.as_deref(), process.start_time()) {
                continue;
            }
        }
        let cwd = session.cwd.or_else(|| process.filter(|_| local)?.cwd().map(Path::to_path_buf))?;
        cwds.push(cwd);
    }
    Some(cwds)
}

/// `pidDomain` looks like `<node platform>:<suffix>`.
fn is_local_domain(domain: &str) -> bool {
    let platform = match std::env::consts::OS {
        "windows" => "win32",
        "macos" => "darwin",
        os => os,
    };
    domain.split(':').next() == Some(platform)
}

/// True only when both start times are known and disagree. `procStart` was
/// verified to be a FILETIME on Windows; its meaning elsewhere is unknown, so
/// other platforms rely on pid existence alone.
fn start_time_mismatch(recorded: Option<&str>, actual_unix_secs: u64) -> bool {
    if !cfg!(windows) || actual_unix_secs == 0 {
        return false;
    }
    let Some(ticks) = recorded.and_then(|s| s.parse::<u64>().ok()) else { return false };
    let recorded_unix_secs = (ticks / FILETIME_TICKS_PER_SEC).saturating_sub(FILETIME_UNIX_OFFSET_SECS);
    recorded_unix_secs.abs_diff(actual_unix_secs) > START_TOLERANCE_SECS
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TempHome(PathBuf);

    impl TempHome {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("sweep-sessions-{}-{name}", std::process::id()));
            fs::create_dir(&dir).unwrap();
            Self(dir)
        }

        fn write_session(&self, file: &str, body: &str) {
            let dir = self.0.join(".claude/sessions");
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join(file), body).unwrap();
        }
    }

    impl Drop for TempHome {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn local_domain() -> &'static str {
        if cfg!(windows) {
            "win32:test"
        } else if cfg!(target_os = "macos") {
            "darwin:test"
        } else {
            "linux:test"
        }
    }

    fn own_start_ticks(processes: &ProcessSnapshot) -> u64 {
        let start = processes.0.process(Pid::from_u32(std::process::id())).unwrap().start_time();
        (start + FILETIME_UNIX_OFFSET_SECS) * FILETIME_TICKS_PER_SEC
    }

    #[test]
    fn snapshot_reads_own_cwd() {
        let processes = ProcessSnapshot::capture().unwrap();
        let own = std::env::current_dir().unwrap();
        assert!(processes.cwds().iter().any(|c| c == &own));
    }

    #[test]
    fn no_claude_dir_means_no_sessions() {
        let home = TempHome::new("empty");
        let processes = ProcessSnapshot::capture().unwrap();
        assert_eq!(live_session_cwds(&home.0, &processes), Some(Vec::new()));
    }

    #[test]
    fn claude_dir_without_registry_is_unknown() {
        let home = TempHome::new("noregistry");
        fs::create_dir(home.0.join(".claude")).unwrap();
        let processes = ProcessSnapshot::capture().unwrap();
        assert_eq!(live_session_cwds(&home.0, &processes), None);
    }

    #[test]
    fn keeps_live_sessions_and_drops_dead_or_recycled_pids() {
        let home = TempHome::new("live");
        let processes = ProcessSnapshot::capture().unwrap();
        let pid = std::process::id();
        let ticks = own_start_ticks(&processes);
        let domain = local_domain();

        home.write_session(
            "live.json",
            &format!(r#"{{"pid":{pid},"cwd":"/live","procStart":"{ticks}","pidDomain":"{domain}","extra":1}}"#),
        );
        home.write_session("dead.json", &format!(r#"{{"pid":4294967290,"cwd":"/dead","pidDomain":"{domain}"}}"#));
        home.write_session("foreign.json", r#"{"pid":4294967290,"cwd":"/foreign","pidDomain":"other:x"}"#);
        home.write_session("live.key", "not json, must never be read");
        let stale = ticks - 3600 * FILETIME_TICKS_PER_SEC;
        home.write_session(
            "recycled.json",
            &format!(r#"{{"pid":{pid},"cwd":"/recycled","procStart":"{stale}","pidDomain":"{domain}"}}"#),
        );

        let cwds = live_session_cwds(&home.0, &processes).unwrap();
        assert!(cwds.contains(&PathBuf::from("/live")));
        assert!(cwds.contains(&PathBuf::from("/foreign")));
        assert!(!cwds.contains(&PathBuf::from("/dead")));
        // The start-time guard only exists where the recorded format is known.
        assert_eq!(cwds.contains(&PathBuf::from("/recycled")), !cfg!(windows));
    }

    #[test]
    fn falls_back_to_process_cwd() {
        let home = TempHome::new("fallback");
        let processes = ProcessSnapshot::capture().unwrap();
        home.write_session("a.json", &format!(r#"{{"pid":{}}}"#, std::process::id()));
        assert_eq!(live_session_cwds(&home.0, &processes), Some(vec![std::env::current_dir().unwrap()]));
    }

    #[test]
    fn a_session_spelled_in_another_case_still_keeps_the_folder() {
        let liveness = Liveness { session_cwds: Some(vec![liveness_key(Path::new("/x/Repo"))]), process_cwds: Some(Vec::new()) };
        assert!(liveness.user_inside(&liveness_key(Path::new("/x/repo"))).is_some());
        let liveness = Liveness { session_cwds: Some(Vec::new()), process_cwds: Some(vec![liveness_key(Path::new("/x/REPO/src"))]) };
        assert!(liveness.user_inside(&liveness_key(Path::new("/x/repo"))).is_some());
    }

    #[test]
    fn unparseable_entry_is_unknown() {
        let home = TempHome::new("garbage");
        let processes = ProcessSnapshot::capture().unwrap();
        home.write_session("a.json", "{");
        assert_eq!(live_session_cwds(&home.0, &processes), None);
    }
}
