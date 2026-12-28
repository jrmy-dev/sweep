//! Docker Desktop: what its own prune commands would drop, and the virtual disk it all lives in.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use serde::Deserialize;

use crate::candidate::{Action, Candidate, Kind, Text, Verdict};
use crate::size::dir_size;
use crate::ScanConfig;

/// `docker system df` sizes every image, which takes a while; with the engine stopped it fails at once.
const DF_TIMEOUT: Duration = Duration::from_secs(60);

/// Docker Desktop's own engine, whatever `DOCKER_HOST` or `docker context use` currently point
/// to: a remote engine has nothing to do with the disk measured here, and must never be pruned
/// in its place. The flag overrides both.
pub const ENGINE: [&str; 2] = ["--context", "desktop-linux"];

/// What Docker says its prune commands would free inside the data disk, in bytes.
#[derive(Debug, Default, PartialEq)]
struct Reclaimable {
    images: u64,
    build_cache: u64,
}

/// The folder of Docker Desktop's data disk, and the disk in it.
pub fn data_disk(config: &ScanConfig) -> (PathBuf, PathBuf) {
    let folder = config.local_app_data.join("Docker").join("wsl").join("disk");
    let file = folder.join("docker_data.vhdx");
    (folder, file)
}

pub fn scan(config: &ScanConfig) -> Vec<Candidate> {
    // Windows only. On macOS the data disk is a sparse file, so a measured gain would always be
    // zero, and reading Docker's container folder raises a privacy prompt. Docker Engine on Linux
    // has no `desktop-linux` context, and falling back to another engine could prune the wrong one.
    if config.os != "windows" {
        return Vec::new();
    }
    let (disk, _) = data_disk(config);
    // Docker is only asked when its data disk is there: without one there is nothing to hand back.
    if !disk.is_dir() {
        return Vec::new();
    }
    candidates(&disk, df().as_deref().and_then(parse_df))
}

/// `reclaimable` is `None` when Docker could not be asked, usually because it is stopped. The
/// prunes are offered all the same, unmeasured: compacting the disk only hands back what was
/// freed inside it, and an approved prune starts Docker Desktop in a run a person started.
fn candidates(disk: &Path, reclaimable: Option<Reclaimable>) -> Vec<Candidate> {
    let known = reclaimable.is_some();
    let Reclaimable { images, build_cache } = reclaimable.unwrap_or_default();
    let prune = |label: &str, key: &str, bytes: u64, reason: &str, args: &[&str]| Candidate {
        kind: Kind::VirtualDisk,
        label: label.into(),
        // The disk rather than a made-up path: its size is what a prune is measured against,
        // and it does not shrink.
        path: disk.to_path_buf(),
        bytes,
        exact: false,
        verdict: Verdict::Review,
        reason: reason.into(),
        reason_text: Some(Text::new(key)),
        hint_text: None,
        action: Action::RunCommand { program: "docker".into(), args: ENGINE.iter().chain(args).map(|arg| (*arg).into()).collect() },
    };
    let (images_row, cache_row) = if known {
        (
            prune(
                "Docker unused images",
                "reason.docker_images",
                images,
                "No container uses these images; locally built ones must be rebuilt, and the space returns to Windows only once the data disk is compacted",
                IMAGE_PRUNE,
            ),
            prune(
                "Docker build cache",
                "reason.docker_build_cache",
                build_cache,
                "Build cache no build is using; the next builds start slower, and the space returns to Windows only once the data disk is compacted",
                BUILDER_PRUNE,
            ),
        )
    } else {
        (
            prune(
                "Docker unused images",
                "reason.docker_images_unknown",
                0,
                "Docker is not running, so its unused images could not be measured; approving starts Docker Desktop to prune them before the data disk is compacted",
                IMAGE_PRUNE,
            ),
            prune(
                "Docker build cache",
                "reason.docker_build_cache_unknown",
                0,
                "Docker is not running, so its build cache could not be measured; approving starts Docker Desktop to prune it before the data disk is compacted",
                BUILDER_PRUNE,
            ),
        )
    };
    let disk_row = Candidate {
        kind: Kind::VirtualDisk,
        label: "Docker data disk".into(),
        path: disk.to_path_buf(),
        // The rest of the file, so that the three rows add up to its size and no more.
        bytes: dir_size(disk).saturating_sub(images.saturating_add(build_cache)),
        exact: false,
        verdict: Verdict::Review,
        reason: "Virtual disk never shrinks on its own, and compacting only hands back what was already freed inside it; it stops Docker and its containers meanwhile, and asks for administrator rights".into(),
        reason_text: Some(Text::new("reason.docker_disk")),
        hint_text: None,
        action: Action::CompactDisk,
    };
    // A measured prune with nothing to drop is no candidate; an unmeasured one stays on offer.
    [images_row, cache_row, disk_row].into_iter().filter(|c| c.bytes > 0 || (!known && c.action != Action::CompactDisk)).collect()
}

// Never `docker system prune`: that also drops stopped containers and what they hold.
// Neither command touches a container or a volume.
const IMAGE_PRUNE: &[&str] = &["image", "prune", "--all", "--force"];
const BUILDER_PRUNE: &[&str] = &["builder", "prune", "--force"];

/// The answer of `docker system df`, or `None` when Docker is missing, stopped or too slow.
/// The command only reads, and a stopped engine stays stopped.
fn df() -> Option<String> {
    let mut child = crate::process::command("docker")
        .args(ENGINE)
        .args(["system", "df", "--format", "{{json .}}"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut stdout = child.stdout.take()?;
    // Read from another thread: a child that is only polled blocks once its pipe is full.
    let reader = std::thread::spawn(move || {
        let mut text = String::new();
        stdout.read_to_string(&mut text).ok().map(|_| text)
    });
    let deadline = Instant::now() + DF_TIMEOUT;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return reader.join().ok().flatten().filter(|_| status.success()),
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(100)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct DfLine {
    r#type: String,
    reclaimable: String,
}

/// One JSON object per line and per kind of data. Anything unexpected yields `None`: a figure
/// that cannot be read is not a zero.
fn parse_df(text: &str) -> Option<Reclaimable> {
    let (mut images, mut build_cache) = (None, None);
    for line in text.lines().filter(|line| !line.trim().is_empty()) {
        let line: DfLine = serde_json::from_str(line).ok()?;
        match line.r#type.as_str() {
            "Images" => images = Some(parse_size(&line.reclaimable)?),
            "Build Cache" => build_cache = Some(parse_size(&line.reclaimable)?),
            _ => {}
        }
    }
    Some(Reclaimable { images: images?, build_cache: build_cache? })
}

/// Docker prints sizes in decimal units, rounded to four digits, as in `22.88GB (68%)`.
fn parse_size(text: &str) -> Option<u64> {
    let size = text.split_whitespace().next()?;
    let (number, unit) = size.split_at(size.find(|c: char| c.is_ascii_alphabetic())?);
    let scale = match unit {
        "B" => 1.0,
        "kB" | "KB" => 1e3,
        "MB" => 1e6,
        "GB" => 1e9,
        "TB" => 1e12,
        _ => return None,
    };
    let number: f64 = number.parse().ok()?;
    (number.is_finite() && number >= 0.0).then_some((number * scale) as u64)
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    const DF: &str = r#"{"Active":"24","Reclaimable":"22.88GB (68%)","Size":"33.17GB","TotalCount":"47","Type":"Images"}
{"Active":"5","Reclaimable":"212.5MB (99%)","Size":"212.8MB","TotalCount":"27","Type":"Containers"}
{"Active":"12","Reclaimable":"1.727GB (70%)","Size":"2.463GB","TotalCount":"28","Type":"Local Volumes"}
{"Active":"0","Reclaimable":"250.7MB","Size":"3.811GB","TotalCount":"135","Type":"Build Cache"}
"#;

    /// A data disk of 1000 bytes in a directory of its own, removed when the test ends.
    struct Disk(PathBuf);

    impl Disk {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("sweep-docker-{}-{name}", std::process::id()));
            // `create_dir` fails on an existing directory, so cleanup can never hit foreign data.
            fs::create_dir(&dir).unwrap();
            fs::write(dir.join("docker_data.vhdx"), [0u8; 1000]).unwrap();
            Self(dir)
        }
    }

    impl Drop for Disk {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn reads_what_docker_reports_as_reclaimable() {
        assert_eq!(parse_df(DF), Some(Reclaimable { images: 22_880_000_000, build_cache: 250_700_000 }));
        assert_eq!(parse_size("0B (0%)"), Some(0));
        assert_eq!(parse_size("1.5kB"), Some(1500));
        assert_eq!(parse_size("2TB"), Some(2_000_000_000_000));
    }

    #[test]
    fn an_answer_that_cannot_be_read_is_not_a_zero() {
        for size in ["", "GB", "12", "1.5GiB", "-1GB", "NaNGB", "many GB"] {
            assert_eq!(parse_size(size), None, "{size}");
        }
        assert_eq!(parse_df(""), None);
        assert_eq!(parse_df("error during connect: the engine is not running"), None);
        assert_eq!(parse_df(&DF.replace("22.88GB", "lots")), None);
        // A kind of data that is missing was not measured.
        assert_eq!(parse_df(DF.lines().next().unwrap()), None);
        assert_eq!(parse_df(&DF.replace("Images", "Pictures")), None);
    }

    #[test]
    fn the_three_rows_add_up_to_the_disk_and_none_is_safe() {
        let disk = Disk::new("rows");
        let found = candidates(&disk.0, Some(Reclaimable { images: 600, build_cache: 100 }));
        let row = |label: &str| found.iter().find(|c| c.label == label).unwrap();
        assert_eq!((row("Docker unused images").bytes, row("Docker build cache").bytes, row("Docker data disk").bytes), (600, 100, 300));
        assert!(found.iter().all(|c| c.verdict == Verdict::Review && !c.exact && c.path == disk.0));
        let args = |label: &str| match &row(label).action {
            Action::RunCommand { program, args } if program == "docker" => args.join(" "),
            other => panic!("{other:?}"),
        };
        // Always Docker Desktop's engine, never the one the user's shell happens to point to.
        assert_eq!(args("Docker unused images"), "--context desktop-linux image prune --all --force");
        assert_eq!(args("Docker build cache"), "--context desktop-linux builder prune --force");
        // Never on a verdict: compacting is approved by name, like every other row here.
        assert_eq!(row("Docker data disk").action, Action::CompactDisk);
    }

    #[test]
    fn a_stopped_docker_still_offers_its_prunes_unmeasured() {
        let disk = Disk::new("silent");
        let found = candidates(&disk.0, None);
        let sizes: Vec<(&str, u64, &str)> =
            found.iter().map(|c| (c.label.as_str(), c.bytes, c.reason_text.as_ref().unwrap().key.as_str())).collect();
        // Compacting alone would hand back nothing that Docker did not free inside the disk first.
        assert_eq!(
            sizes,
            [
                ("Docker unused images", 0, "reason.docker_images_unknown"),
                ("Docker build cache", 0, "reason.docker_build_cache_unknown"),
                ("Docker data disk", 1000, "reason.docker_disk"),
            ]
        );
        assert!(found.iter().all(|c| c.verdict == Verdict::Review));
        assert!(found[2].reason.contains("already freed inside"));
        // Measured with nothing to drop: no prune row. More reported than the file holds: the
        // rest is zero, not a wrapped number, and the empty disk row goes too.
        let nothing = candidates(&disk.0, Some(Reclaimable::default()));
        assert_eq!(nothing.iter().map(|c| c.label.as_str()).collect::<Vec<_>>(), ["Docker data disk"]);
        let full = candidates(&disk.0, Some(Reclaimable { images: u64::MAX, build_cache: 5 }));
        assert!(!full.iter().any(|c| c.label == "Docker data disk"));
    }

    #[test]
    fn no_data_disk_means_docker_is_never_started_or_asked() {
        let root = std::env::temp_dir().join(format!("sweep-docker-{}-absent", std::process::id()));
        let config = ScanConfig { local_app_data: root, ..ScanConfig::from_env().unwrap() };
        assert!(scan(&config).is_empty());
    }

    #[test]
    fn docker_is_never_asked_outside_windows() {
        let fx = Disk::new("other-os");
        let config = ScanConfig { local_app_data: fx.0.clone(), ..ScanConfig::from_env().unwrap() };
        let (folder, file) = data_disk(&config);
        fs::create_dir_all(&folder).unwrap();
        fs::write(file, [0u8; 1000]).unwrap();
        // The early return comes before `df`, so no `docker` process is started either.
        for os in ["macos", "linux"] {
            assert!(scan(&ScanConfig { os, ..config.clone() }).is_empty(), "{os}");
        }
    }
}
