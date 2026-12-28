//! The one place where sweep asks Windows for administrator rights, and the one child process
//! not started through `sweep_core::process::command`: an elevated launch only exists as
//! `ShellExecuteExW`. Nothing but the compaction of a virtual disk (Docker Desktop's data disk, a
//! WSL distribution's disk) comes through here.

use std::path::{Path, PathBuf};

/// `System32`, asked from Windows itself: an environment variable such as `SystemRoot` must
/// never choose which program runs as administrator.
#[cfg(windows)]
pub(crate) fn system_dir() -> Option<PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::System::SystemInformation::GetSystemDirectoryW;

    let mut buffer = [0u16; 260];
    // SAFETY: the buffer is valid for the length passed.
    let len = unsafe { GetSystemDirectoryW(buffer.as_mut_ptr(), buffer.len() as u32) } as usize;
    (len > 0 && len < buffer.len()).then(|| PathBuf::from(std::ffi::OsString::from_wide(&buffer[..len])))
}

/// Runs `program` with `parameters` as administrator, without a window, and waits for it however
/// long it takes: Windows shows its consent prompt first. Returns the program's exit code.
#[cfg(windows)]
pub(crate) fn run(program: &Path, parameters: &str) -> Result<u32, String> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::{CloseHandle, ERROR_CANCELLED, GetLastError};
    use windows_sys::Win32::System::Threading::{GetExitCodeProcess, INFINITE, WaitForSingleObject};
    use windows_sys::Win32::UI::Shell::{SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW};
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_HIDE;

    let wide = |text: &std::ffi::OsStr| text.encode_wide().chain(Some(0)).collect::<Vec<u16>>();
    let (verb, file, parameters) = (wide("runas".as_ref()), wide(program.as_os_str()), wide(parameters.as_ref()));
    // SAFETY: an all-zero SHELLEXECUTEINFOW is its documented empty state.
    let mut info: SHELLEXECUTEINFOW = unsafe { std::mem::zeroed() };
    info.cbSize = size_of::<SHELLEXECUTEINFOW>() as u32;
    // NOASYNC: this thread has no message loop to finish the launch after the call returns.
    info.fMask = SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC;
    info.lpVerb = verb.as_ptr();
    info.lpFile = file.as_ptr();
    info.lpParameters = parameters.as_ptr();
    info.nShow = SW_HIDE;
    // SAFETY: `info` and the strings it points to outlive the call.
    if unsafe { ShellExecuteExW(&mut info) } == 0 {
        // SAFETY: reads the calling thread's last error, set by the call above.
        let code = unsafe { GetLastError() };
        return Err(if code == ERROR_CANCELLED {
            "the administrator prompt was declined".into()
        } else {
            format!("Windows refused the elevated launch (error {code})")
        });
    }
    if info.hProcess.is_null() {
        return Err("Windows started the elevated command without a handle to wait on".into());
    }
    let mut exit = 0u32;
    // SAFETY: `hProcess` is a process handle this call owns until `CloseHandle`.
    // Never abandoned or killed halfway: an interrupted compaction is worse than a slow one.
    let known = unsafe {
        WaitForSingleObject(info.hProcess, INFINITE);
        let known = GetExitCodeProcess(info.hProcess, &mut exit) != 0;
        CloseHandle(info.hProcess);
        known
    };
    if known { Ok(exit) } else { Err("the exit code of the elevated command could not be read".into()) }
}

#[cfg(not(windows))]
pub(crate) fn system_dir() -> Option<PathBuf> {
    None
}

#[cfg(not(windows))]
pub(crate) fn run(_program: &Path, _parameters: &str) -> Result<u32, String> {
    Err("elevation only exists on Windows".into())
}
