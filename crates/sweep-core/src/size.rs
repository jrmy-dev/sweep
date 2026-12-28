use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use rayon::prelude::*;

/// Apparent size of a tree in bytes. Reparse points (junctions, symlinks) are
/// never followed, so a pnpm-style link farm is not counted twice and a scan
/// can never escape the tree. Hard links are counted once per link.
pub fn dir_size(path: &Path) -> u64 {
    children_size(path, |_, _| true)
}

/// Size of the top-level entries of `path` in which nothing was modified for at least `min_age`.
pub fn stale_children_size(path: &Path, min_age: Duration) -> u64 {
    stale_units_size(&units(path), min_age)
}

/// The same for Claude Code's own temp folder on macOS and Linux (`claude-<uid>`), which is laid
/// out like `claude` in the Windows temp folder.
pub fn stale_claude_temp_size(path: &Path, min_age: Duration) -> u64 {
    stale_units_size(&units_below(path, "claude"), min_age)
}

fn stale_units_size(units: &[PathBuf], min_age: Duration) -> u64 {
    let now = SystemTime::now();
    units
        .par_iter()
        .map(|unit| {
            let Ok(meta) = fs::symlink_metadata(unit) else { return 0 };
            if meta.file_type().is_symlink() || is_reparse_point(&meta) || !is_tree_older(unit, &meta, now, min_age) {
                0
            } else if meta.is_dir() {
                dir_size(unit)
            } else {
                meta.len()
            }
        })
        .sum()
}

/// The `units` of `path` in which nothing was modified for at least `min_age`, links left out:
/// the entries `stale_children_size` counts.
pub fn stale_units(path: &Path, min_age: Duration) -> Vec<PathBuf> {
    let now = SystemTime::now();
    units(path)
        .into_iter()
        .filter(|unit| {
            fs::symlink_metadata(unit).is_ok_and(|meta| {
                !meta.file_type().is_symlink() && !is_reparse_point(&meta) && is_tree_older(unit, &meta, now, min_age)
            })
        })
        .collect()
}

/// The largest entries below `path` holding nothing modified for at least `min_age`, at any
/// depth: together, the files `stale_files_size` counts, in as few moves as possible.
pub fn stale_subtrees(path: &Path, min_age: Duration) -> Vec<PathBuf> {
    fn walk(dir: &Path, now: SystemTime, min_age: Duration, out: &mut Vec<PathBuf>) {
        let Ok(entries) = fs::read_dir(dir) else { return };
        for entry in entries.flatten() {
            let Ok(meta) = entry.metadata() else { continue };
            if meta.file_type().is_symlink() || is_reparse_point(&meta) {
                continue;
            }
            if is_tree_older(&entry.path(), &meta, now, min_age) {
                out.push(entry.path());
            } else if meta.is_dir() {
                walk(&entry.path(), now, min_age, out);
            }
        }
    }
    let mut out = Vec::new();
    walk(path, SystemTime::now(), min_age, &mut out);
    out
}

/// Folders, relative to the one being cleaned, that hold one entry per Claude Code session: a
/// live session writes in its own all the time, so the folder as a whole is never idle and the
/// ended sessions' entries beside it would stay forever.
const PER_SESSION: &[&str] = &["claude", "claude/s"];

/// The entries of `path` judged one by one as stale or not: its children, except that the
/// per-session folders are replaced by their own entries.
pub fn units(path: &Path) -> Vec<PathBuf> {
    units_below(path, "")
}

/// `units` for a folder that sits at `relative` in the `PER_SESSION` layout.
fn units_below(path: &Path, relative: &str) -> Vec<PathBuf> {
    fn walk(dir: &Path, relative: &str, out: &mut Vec<PathBuf>) {
        let Ok(entries) = fs::read_dir(dir) else { return };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_lowercase();
            let relative = if relative.is_empty() { name } else { format!("{relative}/{name}") };
            let plain_dir = entry.metadata().is_ok_and(|m| m.is_dir() && !m.file_type().is_symlink() && !is_reparse_point(&m));
            if plain_dir && PER_SESSION.contains(&relative.as_str()) {
                walk(&entry.path(), &relative, out);
            } else {
                out.push(entry.path());
            }
        }
    }
    let mut out = Vec::new();
    walk(path, relative, &mut out);
    out
}

/// True when the entry and everything below it is older than `min_age`.
/// A directory's own mtime only changes when its direct children are added or removed,
/// so a write deep inside an "old" folder is invisible unless the whole tree is checked.
pub fn is_tree_older(path: &Path, meta: &fs::Metadata, now: SystemTime, min_age: Duration) -> bool {
    if !is_older(meta, now, min_age) {
        return false;
    }
    if !meta.is_dir() || meta.file_type().is_symlink() || is_reparse_point(meta) {
        return true;
    }
    // An unreadable directory cannot be proven idle.
    let Ok(entries) = fs::read_dir(path) else { return false };
    entries.flatten().all(|entry| entry.metadata().is_ok_and(|m| is_tree_older(&entry.path(), &m, now, min_age)))
}

fn children_size(path: &Path, include: impl Fn(&fs::DirEntry, &fs::Metadata) -> bool + Sync) -> u64 {
    let Ok(entries) = fs::read_dir(path) else { return 0 };
    let entries: Vec<_> = entries.flatten().collect();
    entries
        .par_iter()
        .map(|entry| {
            // On Windows this metadata comes from the directory listing itself: no extra syscall.
            let Ok(meta) = entry.metadata() else { return 0 };
            if meta.file_type().is_symlink() || is_reparse_point(&meta) || !include(entry, &meta) {
                0
            } else if meta.is_dir() {
                dir_size(&entry.path())
            } else {
                meta.len()
            }
        })
        .sum()
}

/// Size of every file below `path` not modified for at least `min_age`, at any depth.
/// For date-bucketed trees, where a top-level entry is never stale as a whole.
pub fn stale_files_size(path: &Path, min_age: Duration) -> u64 {
    fn walk(path: &Path, now: SystemTime, min_age: Duration) -> u64 {
        let Ok(entries) = fs::read_dir(path) else { return 0 };
        entries
            .flatten()
            .map(|entry| {
                let Ok(meta) = entry.metadata() else { return 0 };
                if meta.file_type().is_symlink() || is_reparse_point(&meta) {
                    0
                } else if meta.is_dir() {
                    walk(&entry.path(), now, min_age)
                } else if is_older(&meta, now, min_age) {
                    meta.len()
                } else {
                    0
                }
            })
            .sum()
    }
    walk(path, SystemTime::now(), min_age)
}

pub fn is_older(meta: &fs::Metadata, now: SystemTime, min_age: Duration) -> bool {
    meta.modified()
        .ok()
        .and_then(|m| now.duration_since(m).ok())
        .is_some_and(|age| age >= min_age)
}

/// Junctions and other links the size computation never follows.
#[cfg(windows)]
pub fn is_reparse_point(meta: &fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
    meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
}

#[cfg(not(windows))]
pub fn is_reparse_point(_meta: &fs::Metadata) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sums_nested_files_and_filters_by_age() {
        let dir = std::env::temp_dir().join(format!("sweep-size-{}", std::process::id()));
        fs::create_dir_all(dir.join("a/b")).unwrap();
        fs::write(dir.join("x.bin"), [0u8; 100]).unwrap();
        fs::write(dir.join("a/b/y.bin"), [0u8; 50]).unwrap();
        assert_eq!(dir_size(&dir), 150);
        assert_eq!(stale_children_size(&dir, Duration::from_secs(3600)), 0);
        assert_eq!(stale_children_size(&dir, Duration::ZERO), 150);

        let meta = fs::metadata(&dir).unwrap();
        let later = SystemTime::now() + Duration::from_secs(7200);
        assert!(is_tree_older(&dir, &meta, later, Duration::from_secs(3600)));
        // Only the backdated file is stale; the directory holding a fresh nested file stays active.
        let backdate = |p: &Path| fs::File::options().write(true).open(p).unwrap().set_modified(SystemTime::now() - Duration::from_secs(7200)).unwrap();
        backdate(&dir.join("x.bin"));
        assert_eq!(stale_children_size(&dir, Duration::from_secs(3600)), 100);
        assert_eq!(stale_files_size(&dir, Duration::from_secs(3600)), 100);
        assert_eq!(stale_files_size(&dir, Duration::ZERO), 150);
        // What a quarantine moves: the backdated file alone, then everything in two moves.
        assert_eq!(stale_units(&dir, Duration::from_secs(3600)), [dir.join("x.bin")]);
        assert_eq!(stale_subtrees(&dir, Duration::from_secs(3600)), [dir.join("x.bin")]);
        let mut all = stale_subtrees(&dir, Duration::ZERO);
        all.sort();
        assert_eq!(all, [dir.join("a"), dir.join("x.bin")]);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn an_ended_session_folder_is_stale_beside_a_live_one() {
        let dir = std::env::temp_dir().join(format!("sweep-size-sessions-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        for session in ["claude/s/ended", "claude/s/live", "claude/oldtask", "other/s/nested"] {
            fs::create_dir_all(dir.join(session)).unwrap();
            fs::write(dir.join(session).join("f.bin"), [0u8; 10]).unwrap();
        }
        let old = SystemTime::now() - Duration::from_secs(7200);
        let backdate = |p: &Path| fs::File::options().write(true).open(p).unwrap().set_modified(old).unwrap();
        for session in ["claude/s/ended", "claude/oldtask", "other/s/nested"] {
            backdate(&dir.join(session).join("f.bin"));
        }
        // Folder times move with every entry added: only the files' ages are under test.
        for folder in ["claude", "claude/s", "claude/s/ended", "claude/oldtask", "other", "other/s", "other/s/nested"] {
            let mut options = fs::File::options();
            #[cfg(windows)]
            {
                use std::os::windows::fs::OpenOptionsExt;
                // FILE_FLAG_BACKUP_SEMANTICS: Windows refuses to open a directory without it.
                options.write(true).custom_flags(0x0200_0000);
            }
            #[cfg(not(windows))]
            options.read(true);
            options.open(dir.join(folder)).unwrap().set_modified(old).unwrap();
        }

        let mut found: Vec<String> =
            units(&dir).iter().map(|p| p.strip_prefix(&dir).unwrap().to_string_lossy().replace('\\', "/")).collect();
        found.sort();
        assert_eq!(found, ["claude/oldtask", "claude/s/ended", "claude/s/live", "other"]);
        // The live session keeps only its own folder: its neighbours and the unrelated `other` count.
        assert_eq!(stale_children_size(&dir, Duration::from_secs(3600)), 30);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_symlink_to_an_outside_folder_is_not_counted() {
        let root = std::env::temp_dir().join(format!("sweep-size-symlink-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let (dir, outside) = (root.join("measured"), root.join("outside"));
        fs::create_dir_all(&dir).unwrap();
        fs::create_dir_all(&outside).unwrap();
        fs::write(dir.join("own.bin"), [0u8; 10]).unwrap();
        fs::write(outside.join("big.bin"), [0u8; 1000]).unwrap();
        std::os::unix::fs::symlink(&outside, dir.join("link")).unwrap();

        assert_eq!(dir_size(&dir), 10);
        assert_eq!(stale_children_size(&dir, Duration::ZERO), 10);
        assert_eq!(stale_files_size(&dir, Duration::ZERO), 10);
        fs::remove_dir_all(&root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn an_unreadable_folder_is_never_idle() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("sweep-size-unreadable-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let locked = dir.join("locked");
        fs::create_dir_all(&locked).unwrap();
        fs::write(dir.join("x.bin"), [0u8; 10]).unwrap();
        fs::write(locked.join("y.bin"), [0u8; 10]).unwrap();
        // A `now` in the future makes every entry old without touching any timestamp.
        let later = SystemTime::now() + Duration::from_secs(7200);
        let min_age = Duration::from_secs(3600);
        let meta = fs::metadata(&dir).unwrap();
        assert!(is_tree_older(&dir, &meta, later, min_age));

        fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
        // Root reads the folder anyway: nothing to test there.
        let still_readable = fs::read_dir(&locked).is_ok();
        let idle = is_tree_older(&dir, &meta, later, min_age);
        // Restored before asserting, so a failure still leaves a fixture that can be removed.
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
        fs::remove_dir_all(&dir).unwrap();
        if still_readable {
            return;
        }
        assert!(!idle);
    }
}
