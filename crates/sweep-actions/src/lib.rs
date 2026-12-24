//! Everything that changes the disk lives here, behind an explicit `apply`.
//! Each action is written to the journal, whether it succeeded or not.

pub mod cache;
pub mod clean;
mod compact;
pub mod config;
pub mod daemon;
mod elevate;
pub mod journal;
pub mod quarantine;
pub mod session_end;
mod tool;

use std::ffi::OsString;
use std::fs::{File, OpenOptions, TryLockError};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::PathBuf;

pub use clean::{apply, apply_with_lock, plan};
pub use journal::{Entry, Outcome, Trigger};

#[derive(Debug, Clone)]
pub struct State {
    pub root: PathBuf,
}

impl State {
    /// `SWEEP_STATE_DIR` overrides the default so tests never touch real state.
    pub fn from_env() -> Option<Self> {
        let root = match std::env::var_os("SWEEP_STATE_DIR") {
            // Absolute, because the journal stores quarantine paths and `undo` may run from anywhere.
            Some(dir) if !dir.is_empty() => std::path::absolute(dir).ok()?,
            Some(_) => return None,
            None => default_root(std::env::consts::OS, |name| std::env::var_os(name))?,
        };
        Some(Self { root })
    }

    pub fn journal_path(&self) -> PathBuf {
        self.root.join("journal.jsonl")
    }

    pub fn quarantine_dir(&self) -> PathBuf {
        self.root.join("quarantine")
    }

    /// Takes the single-instance lock, failing at once if another sweep process holds it.
    /// The daemon and a manual run acting on the same scan would otherwise move the same items twice.
    pub fn lock(&self) -> io::Result<Lock> {
        std::fs::create_dir_all(&self.root)?;
        let path = self.root.join("sweep.lock");
        let file = OpenOptions::new().read(true).write(true).create(true).truncate(false).open(&path)?;
        match file.try_lock() {
            Ok(()) => Ok(Lock { file }),
            Err(TryLockError::WouldBlock) => Err(io::Error::new(io::ErrorKind::WouldBlock, Locked { path })),
            Err(TryLockError::Error(e)) => Err(e),
        }
    }
}

/// Where each OS keeps per-user application state, `get` reading the environment. Taken by
/// parameter so every branch runs in the tests of any OS.
fn default_root(os: &str, get: impl Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    // Relative values are ignored, as the XDG specification says: the journal stores absolute
    // quarantine paths, and `undo` may run from another directory.
    let absolute = |name: &str| get(name).map(PathBuf::from).filter(|path| path.is_absolute());
    match os {
        "windows" => Some(PathBuf::from(get("LOCALAPPDATA")?).join("sweep")),
        // macOS has no XDG state directory of its own.
        "macos" => Some(absolute("HOME")?.join("Library").join("Application Support").join("sweep")),
        _ => Some(absolute("XDG_STATE_HOME").or_else(|| Some(absolute("HOME")?.join(".local").join("state")))?.join("sweep")),
    }
}

/// The error inside the `io::Error` that `State::lock` returns when another instance holds the
/// lock, so a caller can tell it apart without reading the English message.
#[derive(Debug)]
pub struct Locked {
    path: PathBuf,
}

impl std::fmt::Display for Locked {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "another sweep instance is running (lock held on {}); try again when it is done", self.path.display())
    }
}

impl std::error::Error for Locked {}

/// Whether `error` is the lock conflict of `State::lock`.
pub fn is_locked(error: &io::Error) -> bool {
    error.get_ref().is_some_and(|inner| inner.is::<Locked>())
}

/// Held for the whole of a mutating operation; released when dropped or when the process dies.
pub struct Lock {
    file: File,
}

impl Lock {
    /// Run ids stay creation timestamps (the quarantine purge sorts on them), but two runs in the
    /// same millisecond would share a quarantine folder. The last id is kept in the lock file,
    /// which only the lock holder can read, so each new id is strictly greater.
    pub(crate) fn next_run_id(&mut self) -> io::Result<String> {
        let mut last = String::new();
        self.file.seek(SeekFrom::Start(0))?;
        self.file.read_to_string(&mut last)?;
        let id = now_millis().max(last.trim().parse::<u64>().map_or(0, |l| l + 1)).to_string();
        self.file.set_len(0)?;
        self.file.seek(SeekFrom::Start(0))?;
        self.file.write_all(id.as_bytes())?;
        Ok(id)
    }
}

pub use sweep_core::now_millis;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_default_state_folder_follows_each_os() {
        // Built from the temp directory so that they are absolute on the OS running the test.
        let (home, xdg, local) = (std::env::temp_dir().join("home"), std::env::temp_dir().join("xdg-state"), std::env::temp_dir().join("local"));
        let env = |name: &str| match name {
            "HOME" => Some(home.clone().into_os_string()),
            "XDG_STATE_HOME" => Some(xdg.clone().into_os_string()),
            "LOCALAPPDATA" => Some(local.clone().into_os_string()),
            _ => None,
        };
        assert_eq!(default_root("windows", env), Some(local.join("sweep")));
        assert_eq!(default_root("macos", env), Some(home.join("Library/Application Support/sweep")));
        assert_eq!(default_root("linux", env), Some(xdg.join("sweep")));
        assert_eq!(default_root("freebsd", env), Some(xdg.join("sweep")));

        // A relative XDG_STATE_HOME is ignored, as the XDG specification says.
        let relative = |name: &str| if name == "XDG_STATE_HOME" { Some(OsString::from("relative/state")) } else { env(name) };
        assert_eq!(default_root("linux", relative), Some(home.join(".local/state/sweep")));

        // Without a home there is nowhere to put the journal.
        let homeless = |name: &str| if name == "HOME" { None } else { relative(name) };
        assert_eq!(default_root("macos", homeless), None);
        assert_eq!(default_root("linux", homeless), None);
        assert_eq!(default_root("macos", |name: &str| (name == "HOME").then(|| OsString::from("home"))), None);
        assert_eq!(default_root("windows", |_: &str| None), None);
    }
}
