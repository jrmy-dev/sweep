//! Child-process creation shared by every crate.

use std::ffi::OsStr;
use std::process::Command;

/// A `Command` that never opens a console window.
///
/// When the caller is a GUI process (the desktop app, or the daemon started at logon), Windows
/// gives each console child such as `git` its own visible terminal. A scan runs hundreds of
/// them, which floods the screen with flashing windows.
pub fn command(program: impl AsRef<OsStr>) -> Command {
    #[allow(unused_mut)]
    let mut command = Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    command
}

/// A `Command` for a child meant to outlive its parent, with no console and outside the
/// parent's console process group. `breakaway` also asks to leave the parent's job object,
/// which a parent may forbid: spawning then fails, and the caller retries without it.
pub fn background(program: impl AsRef<OsStr>, breakaway: bool) -> Command {
    #[allow(unused_mut)]
    let mut command = Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;
        // Set once: `creation_flags` replaces the previous value rather than adding to it.
        let flags = DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP | if breakaway { CREATE_BREAKAWAY_FROM_JOB } else { 0 };
        command.creation_flags(flags);
    }
    #[cfg(not(windows))]
    let _ = breakaway;
    // A group of its own, so that a signal sent to the parent's group (Ctrl+C, a closed
    // terminal, or a hook runner ending its child's group on timeout) does not reach it.
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    command
}

#[cfg(test)]
mod tests {
    #[cfg(unix)]
    #[test]
    fn a_background_child_leads_its_own_process_group() {
        use std::process::Stdio;

        let child = super::background("/bin/sh", false)
            .args(["-c", "ps -o pgid= -p $$"])
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let pid = child.id();
        let out = child.wait_with_output().unwrap();
        assert!(out.status.success());
        assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), pid.to_string());
    }
}
