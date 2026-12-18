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
    let mut system = System::new().ok()?;
    system.refresh_processes_specifics(
        ProcessesToUpdate::All,
        true,
        ProcessRefreshKind::nothing()
            .with_memory()
            .with_cmd(UpdateKind::Always)
            .with_cwd(UpdateKind::Always),
    );
    let now = crate::now_millis() / 1000;
    let own_pid = std::process::id();

    let mut found: Vec<Leftover> = system
        .processes()
        .values()
        .filter_map(|p| {
            let name = p.name().to_string_lossy().to_lowercase();
            let stem = name.strip_suffix(".exe").unwrap_or(&name);
            if p.pid().as_u32() == own_pid || !AGENT_RUNTIMES.contains(&stem) {
                return None;
            }
            let started = p.start_time();
            let age_secs = now.saturating_sub(started);
            if started == 0 || age_secs < MIN_AGE_SECS {
                return None;
            }
            let (reason, key) = match p.parent().and_then(|ppid| system.process(ppid)) {
                None => ("Launcher process no longer exists", "reason.launcher_gone"),
                // Windows keeps a dead parent's pid on the child, and pids are recycled:
                // a "parent" younger than its child is an unrelated process.
                Some(parent) if parent.start_time() > started => {
                    ("Launcher exited and its pid was reused", "reason.pid_reused")
                }
                Some(_) => return None,
            };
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
        assert_eq!(short_command("node", &cmd(&["node.exe", r"C:\app\server.js", "--token", "s3cret"])), "node server.js");
        assert_eq!(short_command("node", &cmd(&["node", "/srv/app/server.js", "password"])), "node server.js");
        assert_eq!(short_command("python", &cmd(&["python", "-c", "print('s3cret')"])), "python");
        assert_eq!(short_command("uv", &cmd(&["uv", "API_KEY=s3cret"])), "uv");
        assert_eq!(short_command("npx", &cmd(&["npx", "https://user:s3cret@host"])), "npx");
        assert_eq!(short_command("claude", &cmd(&["claude", "fix the login bug"])), "claude");
        assert_eq!(short_command("bun", &[]), "bun");
    }

    #[test]
    fn never_reports_itself_or_young_processes() {
        let found = leftovers().expect("process table readable");
        assert!(found.iter().all(|l| l.pid != std::process::id() && l.age_secs >= MIN_AGE_SECS));
    }
}
