use std::path::Path;

use sysinfo::Disks;

/// Free bytes on the volume holding `path`, or `None` if no mounted volume contains it.
pub fn free_bytes(path: &Path) -> Option<u64> {
    space(path).map(|(free, _)| free)
}

/// `(free, total)` bytes of the volume holding `path`.
pub fn space(path: &Path) -> Option<(u64, u64)> {
    let disks = Disks::new_with_refreshed_list().ok()?;
    disks
        .iter()
        .filter(|d| path.starts_with(d.mount_point()))
        // The longest mount point is the most specific volume for this path.
        .max_by_key(|d| d.mount_point().as_os_str().len())
        .map(|d| (d.available_space(), d.total_space()))
}

#[cfg(test)]
mod tests {
    #[test]
    fn reports_free_space_for_the_temp_volume() {
        assert!(super::free_bytes(&std::env::temp_dir()).is_some_and(|b| b > 0));
    }
}
