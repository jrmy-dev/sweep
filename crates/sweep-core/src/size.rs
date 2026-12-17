use std::fs;
use std::path::Path;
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
    let now = SystemTime::now();
    children_size(path, |entry, meta| is_tree_older(&entry.path(), meta, now, min_age))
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
        fs::remove_dir_all(&dir).unwrap();
    }
}
