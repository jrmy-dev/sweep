//! Read-only detection of processes left behind by finished agent sessions.
//! Nothing here terminates a process.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};

use crate::candidate::Text;

/// Runtimes that agents spawn for dev servers, MCP servers, language servers and builds.
/// Anything else is out of scope: we only ever report processes we can explain.
const AGENT_RUNTIMES: [&str; 14] = [
    "node", "bun", "deno", "python", "pythonw", "uv", "uvx", "npx", "pnpm", "esbuild", "tsserver", "rust-analyzer",
    "cargo", "claude",
];

/// A leftover must have outlived its launcher by a while; a parent that just exited is normal churn.
const MIN_AGE_SECS: u64 = 10 * 60;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Leftover {
    pub pid: u32,
    pub name: String,
    pub memory_bytes: u64,
    pub age_secs: u64,
    pub command: String,
    /// The program and the file name of its first argument, for readers that must not see the
    /// full command line: arguments can hold tokens and passwords.
    #[serde(skip)]
    pub short_command: String,
    pub cwd: Option<PathBuf>,
    pub reason: String,
    /// `reason` in a form the app can show in its own language.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason_text: Option<Text>,
}

/// Processes of a known agent runtime whose launcher is gone, largest memory first.
/// `None` when the process table cannot be read.
pub fn leftovers() -> Option<Vec<Leftover>> {
    let os = std::env::consts::OS;
    let mut system = System::new().ok()?;
    let refresh = ProcessRefreshKind::nothing().with_memory().with_cmd(UpdateKind::Always).with_cwd(UpdateKind::Always);
    // Only where pid 1 counts as a gone launcher: the owner and executable tell services and apps apart.
    let refresh = if os == "windows" { refresh } else { refresh.with_user(UpdateKind::Always).with_exe(UpdateKind::Always) };
    system.refresh_processes_specifics(ProcessesToUpdate::All, true, refresh);
    let now = crate::now_millis() / 1000;
    let own_pid = std::process::id();
    let own_user = system.process(sysinfo::Pid::from_u32(own_pid)).and_then(|p| p.user_id()).cloned();

    let mut found: Vec<Leftover> = system
        .processes()
        .values()
        .filter_map(|p| {
            let name = p.name().to_string_lossy().to_lowercase();
            let stem = name.strip_suffix(".exe").unwrap_or(&name);
            // Linux lists each thread as a process of its own, with its owner's name.
            if p.pid().as_u32() == own_pid || p.thread_kind().is_some() || !is_agent_runtime(stem) {
                return None;
            }
            if !same_user(os, own_user.as_ref(), p.user_id()) {
                return None;
            }
            let started = p.start_time();
            let age_secs = now.saturating_sub(started);
            if started == 0 || age_secs < MIN_AGE_SECS {
                return None;
            }
            let parent = p.parent().and_then(|ppid| system.process(ppid)).map(|parent| {
                (parent.pid().as_u32(), parent.start_time(), parent.name().to_string_lossy().into_owned())
            });
            let job = started_as_job(p.exe().is_some_and(in_app_bundle), p.pid().as_u32(), p.session_id().map(|sid| sid.as_u32()));
            let cgroup = || std::fs::read_to_string(format!("/proc/{}/cgroup", p.pid().as_u32())).ok();
            let parent = parent.as_ref().map(|(pid, start, name)| (*pid, *start, name.as_str()));
            let (reason, key) = launcher_state(os, parent, started, job, cgroup)?;
            let command = p.cmd().iter().map(|a| a.to_string_lossy()).collect::<Vec<_>>().join(" ");
            Some(Leftover {
                pid: p.pid().as_u32(),
                name: stem.to_owned(),
                memory_bytes: p.memory(),
                age_secs,
                command: truncate(&command, 160),
                short_command: short_command(stem, p.cmd()),
                cwd: p.cwd().map(|c| c.to_path_buf()),
                reason: reason.into(),
                reason_text: Some(Text::new(key)),
            })
        })
        .collect();
    found.sort_by_key(|l| std::cmp::Reverse(l.memory_bytes));
    Some(found)
}

/// Distributions name Python `python3` or `python3.12`; other runtimes keep one name.
fn is_agent_runtime(stem: &str) -> bool {
    AGENT_RUNTIMES.contains(&stem)
        || stem.strip_prefix("python3").is_some_and(|rest| {
            rest.is_empty() || rest.strip_prefix('.').is_some_and(|minor| !minor.is_empty() && minor.bytes().all(|b| b.is_ascii_digit()))
        })
}

/// Outside Windows an orphan is adopted by pid 1, which also starts every system service: one run
/// by another account (a `node` server under systemd, say) was never an agent's. An owner that
/// cannot be read is not taken for the user's own.
fn same_user<T: PartialEq>(os: &str, own: Option<T>, of: Option<T>) -> bool {
    os == "windows" || own.is_some_and(|own| of.is_some_and(|of| of == own))
}

/// The macOS Finder and Dock start apps through launchd, so an app such as Claude Desktop
/// (`Claude.app/Contents/MacOS/Claude`) has pid 1 for parent without having lost a launcher.
fn in_app_bundle(exe: &Path) -> bool {
    exe.to_string_lossy().contains(".app/Contents/MacOS/")
}

/// Whether pid 1 started the process on purpose rather than adopted it. Besides apps, launchd
/// and systemd start every job (a LaunchAgent, a `brew services` daemon, a system service) as the
/// leader of a session of its own, while what an agent left behind stays in the agent's session.
/// The app and the MCP tool show a listed process with its pid, which a user or an agent may then
/// end by hand, so a session that cannot be read counts as a job.
fn started_as_job(in_app_bundle: bool, pid: u32, session: Option<u32>) -> bool {
    in_app_bundle || session.is_none_or(|sid| sid == pid)
}

/// Why a process counts as left behind by its launcher, as an English reason and its key, or
/// `None` while the launcher is still there. `parent` is the pid, start time and name of the
/// process its parent pid points to, if one exists; `job` says pid 1 started it on purpose
/// (`started_as_job`); `cgroup` reads its `/proc/<pid>/cgroup`, `None` when that cannot be read.
fn launcher_state(
    os: &str,
    parent: Option<(u32, u64, &str)>,
    started: u64,
    job: bool,
    cgroup: impl FnOnce() -> Option<String>,
) -> Option<(&'static str, &'static str)> {
    const GONE: (&str, &str) = ("Launcher process no longer exists", "reason.launcher_gone");
    match parent {
        None => Some(GONE),
        // Windows keeps a dead parent's pid on the child, and pids are recycled:
        // a "parent" younger than its child is an unrelated process.
        Some((_, parent_start, _)) if parent_start > started => {
            Some(("Launcher exited and its PID was reused", "reason.pid_reused"))
        }
        // Unix hands an orphan to pid 1 (launchd, systemd), which is also the parent of the jobs
        // it started itself.
        Some((1, _, _)) if os != "windows" && !job => Some(GONE),
        // On Linux the `systemd --user` subreaper adopts orphans of a terminal or a session, which
        // stay in its `.scope` unit, but it is also the live parent of user services and autostarted
        // apps, each in a `.service` unit. The app and the MCP tool show a listed process with its
        // pid, which a user or an agent may then end by hand, so an unknown unit is not listed.
        Some((_, _, "systemd")) if os == "linux" => {
            cgroup().as_deref().and_then(systemd_unit).is_some_and(|unit| unit.ends_with(".scope")).then_some(GONE)
        }
        Some(_) => None,
    }
}

/// The innermost systemd unit named in a `/proc/<pid>/cgroup` text, read from the unified (v2)
/// line or the `name=systemd` line of a v1 layout. A service may nest cgroups of its own below
/// its unit, so the last path component is not always the unit.
fn systemd_unit(cgroup: &str) -> Option<&str> {
    let path = cgroup.lines().find_map(|line| {
        let mut fields = line.splitn(3, ':');
        let (_, controllers, path) = (fields.next()?, fields.next()?, fields.next()?);
        matches!(controllers, "" | "name=systemd").then_some(path)
    })?;
    path.rsplit('/').find(|unit| unit.ends_with(".service") || unit.ends_with(".scope"))
}

/// An option (`--token=...`), an assignment or free text is dropped rather than shortened:
/// only something shaped like a script or package name says what runs without saying a secret.
fn short_command(program: &str, cmd: &[OsString]) -> String {
    let first = cmd.get(1).map(|arg| arg.to_string_lossy()).filter(|arg| !arg.starts_with('-'));
    let name = first.as_deref().and_then(|arg| Path::new(arg).file_name()).map(|name| name.to_string_lossy());
    match name {
        Some(name) if !name.contains(|c: char| c == '=' || c == '@' || c.is_whitespace()) => {
            format!("{program} {}", truncate(&name, 60))
        }
        _ => program.to_owned(),
    }
}

fn truncate(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        text.to_owned()
    } else {
        text.chars().take(max_chars).chain(['…']).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truncates_on_char_boundaries() {
        assert_eq!(truncate("héllo", 10), "héllo");
        assert_eq!(truncate("héllo wörld", 4), "héll…");
    }

    #[test]
    fn short_command_keeps_the_script_name_and_no_argument() {
        let cmd = |args: &[&str]| args.iter().map(OsString::from).collect::<Vec<_>>();
        // Only Windows splits a path on `\`.
        #[cfg(windows)]
        {
            assert_eq!(short_command("node", &cmd(&["node.exe", r"C:\app\server.js", "--token", "s3cret"])), "node server.js");
        }
        assert_eq!(short_command("node", &cmd(&["node", "/app/server.js", "--token", "s3cret"])), "node server.js");
        assert_eq!(short_command("node", &cmd(&["node", "/srv/app/server.js", "password"])), "node server.js");
        assert_eq!(short_command("python", &cmd(&["python", "-c", "print('s3cret')"])), "python");
        assert_eq!(short_command("uv", &cmd(&["uv", "API_KEY=s3cret"])), "uv");
        assert_eq!(short_command("npx", &cmd(&["npx", "https://user:s3cret@host"])), "npx");
        assert_eq!(short_command("claude", &cmd(&["claude", "fix the login bug"])), "claude");
        assert_eq!(short_command("bun", &[]), "bun");
    }

    #[test]
    fn python_is_recognised_under_its_versioned_names() {
        for name in ["python", "pythonw", "python3", "python3.12", "node", "claude"] {
            assert!(is_agent_runtime(name), "{name}");
        }
        for name in ["python2", "python3.", "python3.x", "python3-config", "python312", "nodemon", "py"] {
            assert!(!is_agent_runtime(name), "{name}");
        }
    }

    #[test]
    fn launcher_state_on_each_os() {
        let gone = Some("reason.launcher_gone");
        const TERMINAL: &str = "0::/user.slice/user-1000.slice/user@1000.service/app.slice/vte-spawn-1.scope\n";
        let key = |os: &str, parent: Option<(u32, u64, &str)>| {
            launcher_state(os, parent, 100, false, || Some(TERMINAL.into())).map(|(_, key)| key)
        };
        for os in ["windows", "macos", "linux"] {
            assert_eq!(key(os, None), gone, "{os}");
            assert_eq!(key(os, Some((42, 200, "explorer"))), Some("reason.pid_reused"), "{os}");
            assert_eq!(key(os, Some((42, 50, "bash"))), None, "{os}");
        }
        // An orphan on Unix is adopted by pid 1; on Windows pid 1 means nothing special.
        assert_eq!(key("macos", Some((1, 0, "launchd"))), gone);
        assert_eq!(key("linux", Some((1, 0, "systemd"))), gone);
        assert_eq!(key("windows", Some((1, 0, "System"))), None);
        // The `systemd --user` subreaper adopts orphans of the session on Linux only.
        assert_eq!(key("linux", Some((900, 0, "systemd"))), gone);
        assert_eq!(key("macos", Some((900, 0, "systemd"))), None);
        assert_eq!(key("windows", Some((900, 0, "systemd"))), None);
    }

    #[test]
    fn a_user_service_of_systemd_is_not_an_orphan() {
        let key = |cgroup: Option<&str>| {
            launcher_state("linux", Some((900, 0, "systemd")), 100, false, || cgroup.map(str::to_owned)).map(|(_, key)| key)
        };
        let gone = Some("reason.launcher_gone");
        // Adopted from a terminal or a login session: its scope outlived the launcher.
        assert_eq!(key(Some("0::/user.slice/user-1000.slice/user@1000.service/app.slice/vte-spawn-1.scope\n")), gone);
        assert_eq!(key(Some("0::/user.slice/user-1000.slice/session-2.scope\n")), gone);
        // A cgroup v1 layout names the unit on its `name=systemd` line.
        assert_eq!(key(Some("4:memory:/user.slice\n1:name=systemd:/user.slice/user-1000.slice/session-2.scope\n")), gone);
        // Started by the user manager on purpose: a service or an XDG autostart app.
        assert_eq!(key(Some("0::/user.slice/user-1000.slice/user@1000.service/app.slice/mcp.service\n")), None);
        assert_eq!(key(Some("0::/user.slice/user-1000.slice/user@1000.service/app.slice/app-gnome-x@autostart.service\n")), None);
        assert_eq!(key(Some("0::/user.slice/user-1000.slice/user@1000.service/app.slice/dev.service/payload\n")), None);
        assert_eq!(key(Some("1:name=systemd:/user.slice/user-1000.slice/user@1000.service/mcp.service\n")), None);
        // A cgroup that cannot be read, or names no unit, never lists the process.
        assert_eq!(key(None), None);
        assert_eq!(key(Some("0::/\n")), None);
        assert_eq!(key(Some("")), None);
        // pid 1 is not the user manager, and the cgroup is not consulted for it.
        assert_eq!(launcher_state("linux", Some((1, 0, "systemd")), 100, false, || None).map(|(_, key)| key), gone);
    }

    #[test]
    fn an_app_started_by_launchd_is_not_an_orphan() {
        let claude = Path::new("/Applications/Claude.app/Contents/MacOS/Claude");
        assert!(in_app_bundle(claude));
        assert!(!in_app_bundle(Path::new("/opt/homebrew/bin/node")));
        assert!(!in_app_bundle(Path::new("/Users/u/.local/bin/claude")));
        assert_eq!(launcher_state("macos", Some((1, 0, "launchd")), 100, true, || None), None);
        // Its launcher still counts once it is gone or recycled.
        assert_eq!(launcher_state("macos", None, 100, true, || None).map(|(_, key)| key), Some("reason.launcher_gone"));
        assert_eq!(launcher_state("macos", Some((42, 200, "x")), 100, true, || None).map(|(_, key)| key), Some("reason.pid_reused"));
    }

    #[test]
    fn a_job_pid_1_started_is_not_an_orphan() {
        // A LaunchAgent or `brew services` daemon leads its own session; an agent's orphan does not.
        assert!(started_as_job(false, 500, Some(500)));
        assert!(!started_as_job(false, 500, Some(420)));
        assert!(started_as_job(true, 500, Some(420)), "an app bundle");
        // A session that cannot be read is never taken for an orphan's.
        assert!(started_as_job(false, 500, None));
        for os in ["macos", "linux"] {
            let key = |job: bool| launcher_state(os, Some((1, 0, "launchd")), 100, job, || None).map(|(_, key)| key);
            assert_eq!(key(started_as_job(false, 500, Some(500))), None, "{os}");
            assert_eq!(key(started_as_job(false, 500, Some(420))), Some("reason.launcher_gone"), "{os}");
        }
    }

    #[test]
    fn outside_windows_only_the_users_own_processes_count() {
        for os in ["macos", "linux"] {
            assert!(same_user(os, Some(501), Some(501)), "{os}");
            assert!(!same_user(os, Some(501), Some(0)), "a service of root, {os}");
            // An owner that cannot be read is never taken for the user's own.
            assert!(!same_user(os, None, Some(501)), "{os}");
            assert!(!same_user(os, Some(501), None), "{os}");
            assert!(!same_user::<u32>(os, None, None), "{os}");
        }
        // Windows does not ask: the parent pid there tells orphans apart on its own.
        assert!(same_user::<u32>("windows", None, None));
        assert!(same_user("windows", Some(1), Some(2)));
    }

    #[test]
    fn never_reports_itself_or_young_processes() {
        let found = leftovers().expect("process table readable");
        assert!(found.iter().all(|l| l.pid != std::process::id() && l.age_secs >= MIN_AGE_SECS));
    }
}
