//! Compacting Docker Desktop's data disk and the disks of WSL distributions. The file never
//! shrinks on its own: what a prune frees stays inside it until `diskpart` compacts it, which only
//! an administrator may do and only while nothing has the disk open.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use sweep_core::candidate::Text;
use sweep_core::rules::{caches, docker};
use sweep_core::size::is_reparse_point;
use sweep_core::{Candidate, ScanConfig};

use crate::clean::Run;
use crate::config::Config;
use crate::journal::{self, Outcome};
use crate::{elevate, tool};

const DOCKER_TIMEOUT: Duration = Duration::from_secs(5 * 60);
/// The WSL virtual machine lets go of the disk about a minute after its last distribution stops.
const RELEASE_TIMEOUT: Duration = Duration::from_secs(150);

/// The machine's side of a compaction, injected so that a test never stops Docker or raises a prompt.
pub(crate) trait Host {
    /// `None` when the process table could not be read.
    fn docker_running(&self) -> Option<bool>;
    fn stop_docker(&self) -> Result<(), String>;
    /// Waits for whatever holds the disk to let go of it; false if it never did.
    fn wait_released(&self, file: &Path) -> bool;
    /// Raises the administrator prompt, then compacts.
    fn compact(&self, file: &Path) -> Result<(), String>;
    fn start_docker(&self) -> Result<(), String>;
    /// The containers running right now, or `None` when Docker could not say.
    fn running_containers(&self) -> Option<Vec<String>>;
    fn start_containers(&self, ids: &[String]) -> Result<(), String>;
}

struct Machine {
    docker: PathBuf,
    /// A directory sweep owns, for the command-line client to run in.
    cwd: PathBuf,
}

impl Machine {
    fn desktop(&self, verb: &str) -> Result<(), String> {
        desktop(&self.docker, &self.cwd, verb)
    }

    /// Asks Docker Desktop's own engine, never the one the user's shell points to.
    fn engine(&self, args: &[&str]) -> Result<String, String> {
        let args: Vec<String> = docker::ENGINE.iter().chain(args).map(|arg| (*arg).to_owned()).collect();
        tool::output(&self.docker, &args, &self.cwd, DOCKER_TIMEOUT, None).map_err(|failure| failure.error)
    }
}

/// `docker desktop start` or `stop`, which return once Docker Desktop has done it. `cwd` is a
/// directory sweep owns, for the command-line client to run in.
pub(crate) fn desktop(docker: &Path, cwd: &Path, verb: &str) -> Result<(), String> {
    tool::run(docker, &["desktop".to_owned(), verb.to_owned()], cwd, DOCKER_TIMEOUT, None).map(drop).map_err(|failure| failure.error)
}

impl Host for Machine {
    fn docker_running(&self) -> Option<bool> {
        tool::docker_desktop_running()
    }

    fn stop_docker(&self) -> Result<(), String> {
        self.desktop("stop")
    }

    fn wait_released(&self, file: &Path) -> bool {
        let deadline = Instant::now() + RELEASE_TIMEOUT;
        while !is_released(file) {
            if Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(Duration::from_secs(2));
        }
        true
    }

    fn compact(&self, file: &Path) -> Result<(), String> {
        elevated_compact(file)
    }

    fn start_docker(&self) -> Result<(), String> {
        self.desktop("start")
    }

    fn running_containers(&self) -> Option<Vec<String>> {
        let listed = self.engine(&["ps", "--quiet", "--no-trunc"]).ok()?;
        // Ids are hexadecimal: a line of anything else is not a list to act on.
        let id = |line: &str| line.chars().all(|c| c.is_ascii_hexdigit()).then(|| line.to_owned());
        listed.lines().map(str::trim).filter(|line| !line.is_empty()).map(id).collect()
    }

    fn start_containers(&self, ids: &[String]) -> Result<(), String> {
        let args: Vec<&str> = std::iter::once("start").chain(ids.iter().map(String::as_str)).collect();
        self.engine(&args).map(drop)
    }
}

/// Raises the administrator prompt, then compacts `file` with diskpart.
fn elevated_compact(file: &Path) -> Result<(), String> {
    let system = elevate::system_dir().ok_or("the Windows system folder could not be located")?;
    let parameters = command_line(file, &system.join("diskpart.exe")).ok_or(UNSAFE_PATH)?;
    match elevate::run(&system.join("cmd.exe"), &parameters)? {
        0 => Ok(()),
        code => Err(format!("diskpart ended with code {code}")),
    }
}

/// Opening the file while refusing to share it only succeeds when nobody else has it open.
fn is_released(file: &Path) -> bool {
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.share_mode(0);
    }
    options.open(file).is_ok()
}

const UNSAFE_PATH: &str = "the path of the disk holds characters that cannot be passed to diskpart safely; compact it by hand";

/// What the elevated `cmd.exe` is given: two diskpart commands piped into `consumer`. There is no
/// script file on purpose, since a file that an unelevated program can rewrite must never decide
/// what an administrator runs. `None` for a path that would need quoting tricks to get through.
fn command_line(file: &Path, consumer: &Path) -> Option<String> {
    // `~` is for the short form of a folder name (`RUNNER~1`); it means nothing to `cmd` on its own.
    let plain = |text: &str| text.chars().all(|c| c.is_ascii_alphanumeric() || " \\:._-~".contains(c));
    let (file, consumer) = (file.to_str().filter(|f| plain(f))?, consumer.to_str().filter(|c| plain(c))?);
    // A detached disk compacts as it is: nothing is attached, so nothing can be left attached.
    Some(format!(r#"/d /s /c "(echo select vdisk file="{file}"&echo compact vdisk)|"{consumer}"""#))
}

/// Only ever called for an approved candidate of a run that a person started.
pub(crate) fn run(run: &mut Run, config: &ScanConfig, candidate: &Candidate) -> io::Result<()> {
    // Scans elsewhere never report the disk, but a report on disk can be edited. Off Windows a
    // file always looks released (there is no share mode), and there is no diskpart to elevate.
    if !cfg!(windows) {
        return run.skip(candidate, "compacting a data disk is only supported on Windows".into(), None::<Text>);
    }
    if candidate.path != docker::data_disk(config).0 {
        return compact_wsl(run, config, candidate, &is_released, &elevated_compact);
    }
    let Some(docker) = run.resolve("docker") else {
        return run.skip(candidate, "docker was not found on PATH".into(), Text::new("journal.not_on_path").with("tool", "docker"));
    };
    let host = Machine { docker, cwd: run.state.root.clone() };
    // Settings that cannot be read fall back to the default, which is to restart.
    let restart = Config::load(run.state).map_or(true, |config| config.restart_containers);
    compact(run, config, candidate, &host, restart)
}

/// `restart` starts again the containers that were running: Docker only brings back those
/// with a restart policy.
pub(crate) fn compact(run: &mut Run, config: &ScanConfig, candidate: &Candidate, host: &dyn Host, restart: bool) -> io::Result<()> {
    // Worked out again rather than taken from the candidate, which comes from a report on disk.
    let (folder, file) = docker::data_disk(config);
    if candidate.path != folder {
        return run.skip(candidate, "not Docker Desktop's data disk".into(), Text::new("journal.not_docker_disk"));
    }
    if !fs::symlink_metadata(&file).is_ok_and(|meta| meta.is_file() && !is_reparse_point(&meta)) {
        return run.skip(candidate, "the data disk was not found where Docker Desktop keeps it".into(), Text::new("journal.docker_disk_missing"));
    }
    // Checked before Docker is stopped for nothing.
    if command_line(&file, Path::new("diskpart.exe")).is_none() {
        return run.skip(candidate, UNSAFE_PATH.into(), Text::new("journal.unsafe_disk_path"));
    }
    let Some(was_running) = host.docker_running() else {
        return run.skip(candidate, "could not read the process table".into(), Text::new("journal.no_process_table"));
    };
    // Docker that this run started for its prunes was stopped before: it stays stopped after.
    let bring_back = was_running && !run.started_docker;
    // Listed before anything stops; `None` when Docker would not say.
    let containers = if bring_back && restart { host.running_containers() } else { Some(Vec::new()) };
    let size = |file: &Path| fs::metadata(file).map_or(0, |meta| meta.len());
    let before = size(&file);

    let mut entry = run.entry(candidate, file.clone(), 0, Outcome::Pending);
    entry.note = bring_back.then(|| "Docker Desktop is stopped meanwhile: start it again if this run never finished".into());
    journal::append(run.state, &entry)?;

    let compacted = (|| -> Result<(), (String, Option<Text>)> {
        if was_running {
            let not_stopped = |e: String| (format!("Docker Desktop did not stop: {e}"), Some(Text::new("journal.docker_not_stopped").with("error", e)));
            host.stop_docker().map_err(not_stopped)?;
        }
        if !host.wait_released(&file) {
            // Not ended for the user: `wsl --shutdown` would also stop distributions that are not Docker's.
            let error = "the disk is still in use; another WSL distribution may keep it open (`wsl --shutdown` ends them all), then try again";
            return Err((error.into(), Some(Text::new("journal.disk_in_use"))));
        }
        host.compact(&file).map_err(|error| (error, None))
    })();
    // Docker comes back whatever happened, a declined prompt included.
    let restarted = if bring_back { host.start_docker() } else { Ok(()) };

    // Measured rather than trusted: how much comes back depends on what Docker discarded inside.
    entry.bytes = before.saturating_sub(size(&file));
    // diskpart fed through a pipe does not reliably report a failure: an unchanged file says more.
    let unchanged = (compacted.is_ok() && entry.bytes == 0).then(|| UNCHANGED.to_owned());
    let left_stopped = match (&restarted, containers) {
        // Without Docker there is nothing to start them in; the note below says so.
        (Err(_), _) => None,
        (Ok(()), None) => Some("the running containers could not be listed, so none was started again".to_owned()),
        (Ok(()), Some(ids)) if ids.is_empty() => None,
        (Ok(()), Some(ids)) => host.start_containers(&ids).err().map(|e| format!("not every container was started again: {e}")),
    };
    let not_restarted = restarted.err().map(|e| format!("Docker Desktop did not start again, start it by hand: {e}"));
    entry.note =
        Some([unchanged, not_restarted, left_stopped].into_iter().flatten().collect::<Vec<_>>().join("; ")).filter(|note| !note.is_empty());
    entry.outcome = match compacted {
        Ok(()) => Outcome::Done,
        Err((error, error_text)) => Outcome::Failed { error, error_text },
    };
    run.record(entry)
}

const UNCHANGED: &str = "the file did not shrink: nothing was left to hand back, or diskpart could not compact it";

const WSL_IN_USE: &str = "the disk is in use: stop the distribution (`wsl --terminate <name>`), wait a minute, then try again";

/// Compacts the disk of a WSL distribution. sweep never stops a distribution itself: one that
/// runs holds its disk, and the run says so. `released` and `compact` stand in for the disk's
/// state and the elevated diskpart in tests.
pub(crate) fn compact_wsl(
    run: &mut Run,
    config: &ScanConfig,
    candidate: &Candidate,
    released: &dyn Fn(&Path) -> bool,
    compact: &dyn Fn(&Path) -> Result<(), String>,
) -> io::Result<()> {
    // Worked out again rather than taken from the candidate, which comes from a report on disk.
    let found = caches::wsl_disk_paths(config).into_iter().find(|disk| *disk == candidate.path);
    let Some(file) = found.filter(|file| fs::symlink_metadata(file).is_ok_and(|meta| meta.is_file() && !is_reparse_point(&meta))) else {
        return run.skip(candidate, "not the disk of a WSL distribution".into(), Text::new("journal.not_wsl_disk"));
    };
    let file = &file;
    if command_line(file, Path::new("diskpart.exe")).is_none() {
        return run.skip(candidate, UNSAFE_PATH.into(), Text::new("journal.unsafe_disk_path"));
    }
    if !released(file) {
        return run.skip(candidate, WSL_IN_USE.into(), Text::new("journal.wsl_disk_in_use"));
    }
    let size = |file: &Path| fs::metadata(file).map_or(0, |meta| meta.len());
    let before = size(file);
    let mut entry = run.entry(candidate, file.clone(), 0, Outcome::Pending);
    journal::append(run.state, &entry)?;
    let compacted = compact(file);
    entry.bytes = before.saturating_sub(size(file));
    entry.note = (compacted.is_ok() && entry.bytes == 0).then(|| UNCHANGED.to_owned());
    entry.outcome = match compacted {
        Ok(()) => Outcome::Done,
        Err(error) => Outcome::Failed { error, error_text: None },
    };
    run.record(entry)
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use sweep_core::{Action, Kind, Verdict};

    use super::*;
    use crate::journal::Trigger;
    use crate::State;

    /// A Docker that is never there: every step is recorded, and the "compaction" halves the file.
    struct Fake {
        running: Option<bool>,
        stops: bool,
        released: bool,
        compacts: Result<(), String>,
        starts: bool,
        containers: Option<Vec<String>>,
        restarts: bool,
        steps: RefCell<Vec<&'static str>>,
    }

    impl Fake {
        fn working() -> Self {
            Self {
                running: Some(true),
                stops: true,
                released: true,
                compacts: Ok(()),
                starts: true,
                containers: Some(vec!["a1".into(), "b2".into()]),
                restarts: true,
                steps: RefCell::default(),
            }
        }

        fn step(&self, name: &'static str, ok: bool) -> Result<(), String> {
            self.steps.borrow_mut().push(name);
            if ok { Ok(()) } else { Err(format!("{name} failed")) }
        }
    }

    impl Host for Fake {
        fn docker_running(&self) -> Option<bool> {
            self.running
        }

        fn stop_docker(&self) -> Result<(), String> {
            self.step("stop", self.stops)
        }

        fn wait_released(&self, _file: &Path) -> bool {
            self.step("wait", true).is_ok() && self.released
        }

        fn compact(&self, file: &Path) -> Result<(), String> {
            self.steps.borrow_mut().push("compact");
            if self.compacts.is_ok() {
                fs::write(file, [0u8; 400]).unwrap();
            }
            self.compacts.clone()
        }

        fn start_docker(&self) -> Result<(), String> {
            self.step("start", self.starts)
        }

        fn running_containers(&self) -> Option<Vec<String>> {
            self.steps.borrow_mut().push("list");
            self.containers.clone()
        }

        fn start_containers(&self, ids: &[String]) -> Result<(), String> {
            assert_eq!(Some(ids), self.containers.as_deref());
            self.step("restart", self.restarts)
        }
    }

    /// A data disk of 1000 bytes under a `LOCALAPPDATA` of its own, with the candidate for it.
    struct Fixture {
        root: PathBuf,
        state: State,
        config: ScanConfig,
        candidate: Candidate,
    }

    impl Fixture {
        fn new(name: &str) -> Self {
            let root = std::env::temp_dir().join(format!("sweep-compact-{}-{name}", std::process::id()));
            // `create_dir` fails on an existing directory, so cleanup can never hit foreign data.
            fs::create_dir(&root).unwrap();
            let config = ScanConfig { local_app_data: root.join("local"), ..ScanConfig::from_env().unwrap() };
            let (folder, file) = docker::data_disk(&config);
            fs::create_dir_all(&folder).unwrap();
            fs::write(&file, [0u8; 1000]).unwrap();
            let candidate = Candidate {
                kind: Kind::VirtualDisk,
                label: "Docker data disk".into(),
                path: folder,
                bytes: 1000,
                exact: false,
                verdict: Verdict::Review,
                reason: String::new(),
                action: Action::CompactDisk,
                reason_text: None,
                hint_text: None,
            };
            Self { state: State { root: root.join("state") }, root, config, candidate }
        }

        fn compact(&self, host: &Fake) -> journal::Entry {
            self.compact_with(host, true)
        }

        fn compact_with(&self, host: &Fake, restart: bool) -> journal::Entry {
            let mut run = Run::for_test(&self.state, Trigger::Manual);
            compact(&mut run, &self.config, &self.candidate, host, restart).unwrap();
            run.entries.remove(0)
        }

        fn journal(&self) -> Vec<Outcome> {
            journal::read_all(&self.state).unwrap().into_iter().map(|e| e.outcome).collect()
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    /// A WSL distribution's disk of 1000 bytes in the fixture's `LOCALAPPDATA`, with its candidate.
    fn wsl_disk(fx: &Fixture) -> (ScanConfig, Candidate) {
        let config = ScanConfig { os: "windows", ..fx.config.clone() };
        // Written with `/`, as a report edited by hand could be: the compaction must use the
        // path it worked out itself.
        let file = config.local_app_data.join("Packages/Distro_abc/LocalState/ext4.vhdx");
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(&file, [0u8; 1000]).unwrap();
        let candidate = Candidate { label: "WSL disk (Distro_abc)".into(), path: file, ..fx.candidate.clone() };
        (config, candidate)
    }

    #[test]
    fn a_path_that_is_no_wsl_disk_is_never_compacted() {
        let fx = Fixture::new("wsl-unknown");
        let (config, wsl) = wsl_disk(&fx);
        let compacted = RefCell::new(false);
        let compact = |_: &Path| {
            *compacted.borrow_mut() = true;
            Ok(())
        };
        // A report edited to point at another file, and a disk of a system with no Store distributions.
        let elsewhere = Candidate { path: fx.root.join("other.vhdx"), ..wsl.clone() };
        fs::write(&elsewhere.path, [0u8; 10]).unwrap();
        for (config, candidate) in [(&config, &elsewhere), (&ScanConfig { os: "linux", ..config.clone() }, &wsl)] {
            let mut run = Run::for_test(&fx.state, Trigger::Manual);
            compact_wsl(&mut run, config, candidate, &|_| true, &compact).unwrap();
            assert!(matches!(&run.entries[0].outcome, Outcome::Skipped { reason_text: Some(t), .. } if t.key == "journal.not_wsl_disk"));
        }
        assert!(!*compacted.borrow());
        assert_eq!(fx.journal().len(), 2);
    }

    // The flows below need a disk path that `command_line` takes, and it takes no `/`: the
    // fixture's path only passes on Windows, the one OS where a compaction can run.
    #[cfg(windows)]
    #[test]
    fn a_docker_this_run_started_for_its_prunes_is_left_stopped() {
        let fx = Fixture::new("started-here");
        let host = Fake::working();
        let mut run = Run::for_test(&fx.state, Trigger::Manual);
        run.started_docker = true;
        compact(&mut run, &fx.config, &fx.candidate, &host, true).unwrap();
        // Stopped for the compaction, never started again, and no container list taken or restarted.
        assert_eq!(*host.steps.borrow(), ["stop", "wait", "compact"]);
        assert_eq!((&run.entries[0].outcome, run.entries[0].bytes), (&Outcome::Done, 600));
    }

    #[cfg(windows)]
    #[test]
    fn a_wsl_disk_is_compacted_only_once_its_distribution_let_go_of_it() {
        let fx = Fixture::new("wsl");
        let (config, candidate) = wsl_disk(&fx);
        let halve = |file: &Path| fs::write(file, [0u8; 500]).map_err(|e| e.to_string());
        let attempt = |released: bool, compact: &dyn Fn(&Path) -> Result<(), String>| {
            let mut run = Run::for_test(&fx.state, Trigger::Manual);
            compact_wsl(&mut run, &config, &candidate, &|_| released, compact).unwrap();
            run.entries.remove(0)
        };

        // Gate trips: the distribution still runs. Nothing is compacted, nor stopped for the user.
        let held = attempt(false, &|_| panic!("compacted a disk in use"));
        assert!(matches!(&held.outcome, Outcome::Skipped { reason_text: Some(t), .. } if t.key == "journal.wsl_disk_in_use"));
        // The prompt declined: a failure with the size unchanged.
        let declined = attempt(true, &|_| Err("the administrator prompt was declined".into()));
        assert_eq!((&declined.outcome, declined.bytes), (&Outcome::Failed { error: "the administrator prompt was declined".into(), error_text: None }, 0));
        let done = attempt(true, &halve);
        assert_eq!((&done.outcome, done.bytes, done.path.clone()), (&Outcome::Done, 500, candidate.path.clone()));
        // Nothing left to hand back is said, not hidden behind a success of zero bytes.
        let unchanged = attempt(true, &|_| Ok(()));
        assert_eq!((&unchanged.outcome, unchanged.note.as_deref()), (&Outcome::Done, Some(UNCHANGED)));

        // Write-ahead: every compaction that started has its intent before its result.
        let outcomes = fx.journal();
        assert!(matches!(outcomes[0], Outcome::Skipped { .. }));
        assert_eq!(&outcomes[1..3], [Outcome::Pending, declined.outcome.clone()]);
        assert_eq!(&outcomes[3..], [Outcome::Pending, Outcome::Done, Outcome::Pending, Outcome::Done]);
    }

    #[cfg(windows)]
    #[test]
    fn stops_docker_compacts_and_starts_it_again_with_the_measured_gain() {
        let fx = Fixture::new("flow");
        let host = Fake::working();
        let done = fx.compact(&host);
        assert_eq!(*host.steps.borrow(), ["list", "stop", "wait", "compact", "start", "restart"]);
        assert_eq!((&done.outcome, done.bytes, done.action.as_str(), done.note.as_deref()), (&Outcome::Done, 600, "compact_disk", None));
        assert_eq!(done.path, docker::data_disk(&fx.config).1);
        // Write-ahead: the intent, with how to recover, is on disk before Docker is touched.
        let journaled = journal::read_all(&fx.state).unwrap();
        assert_eq!(journaled.iter().map(|e| &e.outcome).collect::<Vec<_>>(), [&Outcome::Pending, &Outcome::Done]);
        assert!(journaled[0].note.as_deref().is_some_and(|note| note.contains("start it again")));
    }

    #[cfg(windows)]
    #[test]
    fn docker_comes_back_after_every_failure() {
        let declined = Err("the administrator prompt was declined".to_owned());
        let cases = [
            (Fake { compacts: declined, ..Fake::working() }, vec!["list", "stop", "wait", "compact", "start", "restart"], "declined"),
            (Fake { released: false, ..Fake::working() }, vec!["list", "stop", "wait", "start", "restart"], "still in use"),
            (Fake { stops: false, ..Fake::working() }, vec!["list", "stop", "start", "restart"], "did not stop"),
        ];
        for (index, (host, steps, error)) in cases.into_iter().enumerate() {
            let fx = Fixture::new(&format!("failure-{index}"));
            let failed = fx.compact(&host);
            assert_eq!(*host.steps.borrow(), steps);
            assert!(matches!(&failed.outcome, Outcome::Failed { error: e, .. } if e.contains(error)), "{failed:?}");
            assert_eq!(failed.bytes, 0);
            assert_eq!(fs::metadata(docker::data_disk(&fx.config).1).unwrap().len(), 1000);
            assert_eq!(fx.journal().len(), 2);
        }
    }

    #[cfg(windows)]
    #[test]
    fn a_docker_that_was_stopped_stays_stopped_and_one_that_will_not_start_is_reported() {
        let fx = Fixture::new("stopped");
        let host = Fake { running: Some(false), ..Fake::working() };
        assert_eq!(fx.compact(&host).outcome, Outcome::Done);
        assert_eq!(*host.steps.borrow(), ["wait", "compact"]);

        // An exit code of zero with a file that did not change is not reported as a gain.
        let fx = Fixture::new("unchanged");
        fs::write(docker::data_disk(&fx.config).1, [0u8; 400]).unwrap();
        let done = fx.compact(&Fake::working());
        assert_eq!((&done.outcome, done.bytes), (&Outcome::Done, 0));
        assert!(done.note.as_deref().is_some_and(|note| note.contains("did not shrink")), "{:?}", done.note);

        let fx = Fixture::new("no-restart");
        let done = fx.compact(&Fake { starts: false, ..Fake::working() });
        // The compaction itself worked: the result says so, and the note says what is left to do.
        assert_eq!((&done.outcome, done.bytes), (&Outcome::Done, 600));
        assert!(done.note.as_deref().is_some_and(|note| note.contains("start it by hand")), "{:?}", done.note);
    }

    #[cfg(windows)]
    #[test]
    fn containers_are_started_again_only_when_asked_and_only_in_a_docker_that_is_back() {
        let steps = |name: &str, host: Fake, restart: bool| {
            let fx = Fixture::new(name);
            let done = fx.compact_with(&host, restart);
            assert_eq!(done.outcome, Outcome::Done);
            (host.steps.take(), done.note)
        };
        // The option is off: Docker is not even asked what runs.
        assert_eq!(steps("containers-off", Fake::working(), false), (vec!["stop", "wait", "compact", "start"], None));
        // Nothing was running, so there is nothing to start.
        let idle = Fake { containers: Some(Vec::new()), ..Fake::working() };
        assert_eq!(steps("containers-none", idle, true), (vec!["list", "stop", "wait", "compact", "start"], None));
        // Docker did not come back: no container can be started in it.
        let (ran, note) = steps("containers-down", Fake { starts: false, ..Fake::working() }, true);
        assert_eq!(ran, ["list", "stop", "wait", "compact", "start"]);
        assert!(note.is_some_and(|note| note.contains("start it by hand") && !note.contains("container")));

        // A list that could not be read, or a start that failed, is said in the journal.
        let (ran, note) = steps("containers-unlisted", Fake { containers: None, ..Fake::working() }, true);
        assert_eq!(ran, ["list", "stop", "wait", "compact", "start"]);
        assert!(note.is_some_and(|note| note.contains("could not be listed")));
        let (ran, note) = steps("containers-failed", Fake { restarts: false, ..Fake::working() }, true);
        assert_eq!(ran.last(), Some(&"restart"));
        assert!(note.is_some_and(|note| note.contains("not every container")));
    }

    #[test]
    fn nothing_is_stopped_when_a_check_cannot_run_or_the_disk_is_not_dockers() {
        let fx = Fixture::new("gates");
        let skipped = |fx: &Fixture, host: &Fake, reason: &str| {
            let entry = fx.compact(host);
            assert!(matches!(&entry.outcome, Outcome::Skipped { reason: r, .. } if r.contains(reason)), "{entry:?}");
            assert!(host.steps.borrow().is_empty());
        };
        // Checked after the path, which elsewhere fails first.
        #[cfg(windows)]
        skipped(&fx, &Fake { running: None, ..Fake::working() }, "process table");

        // A candidate naming any other folder, as a tampered report could.
        let elsewhere = Fixture { candidate: Candidate { path: fx.root.join("other"), ..fx.candidate.clone() }, root: fx.root.join("unused"), state: fx.state.clone(), config: fx.config.clone() };
        skipped(&elsewhere, &Fake::working(), "not Docker Desktop's data disk");

        fs::remove_file(docker::data_disk(&fx.config).1).unwrap();
        skipped(&fx, &Fake::working(), "was not found");
        // Skips leave no intent behind.
        assert!(fx.journal().iter().all(|outcome| matches!(outcome, Outcome::Skipped { .. })));
    }

    #[test]
    fn only_plain_paths_reach_the_elevated_command_line() {
        let line = command_line(Path::new(r"C:\Users\some one\AppData\Local\Docker\wsl\disk\docker_data.vhdx"), Path::new(r"C:\Windows\System32\diskpart.exe"));
        assert_eq!(
            line.as_deref(),
            Some(r#"/d /s /c "(echo select vdisk file="C:\Users\some one\AppData\Local\Docker\wsl\disk\docker_data.vhdx"&echo compact vdisk)|"C:\Windows\System32\diskpart.exe"""#)
        );
        assert!(command_line(Path::new(r"C:\Users\RUNNER~1\AppData\Local\Docker\wsl\disk\docker_data.vhdx"), Path::new("diskpart.exe")).is_some());
        for hostile in [r#"C:\a"&calc&".vhdx"#, r"C:\a&b\d.vhdx", r"C:\%TEMP%\d.vhdx", r"C:\a)b\d.vhdx", r"C:\a^b\d.vhdx", "C:\\a\nb\\d.vhdx", r"C:\é\d.vhdx", r"C:\a|b\d.vhdx"] {
            assert_eq!(command_line(Path::new(hostile), Path::new("diskpart.exe")), None, "{hostile}");
            assert_eq!(command_line(Path::new(r"C:\d.vhdx"), Path::new(hostile)), None, "{hostile}");
        }
    }

    #[cfg(not(windows))]
    #[test]
    fn a_disk_is_never_compacted_off_windows_even_when_approved_by_hand() {
        let fx = Fixture::new("off-windows");
        let approve = [fx.candidate.label.clone()];
        let (_, entries) = crate::apply(&fx.state, &fx.config, &[&fx.candidate], Trigger::Manual, &approve).unwrap();
        let skipped = Outcome::Skipped { reason: "compacting a data disk is only supported on Windows".into(), reason_text: None };
        assert_eq!(entries[0].outcome, skipped);
        // A skip leaves no intent behind, and the disk as it was.
        assert_eq!(fx.journal(), [skipped]);
        assert_eq!(fs::metadata(docker::data_disk(&fx.config).1).unwrap().len(), 1000);
    }

    #[cfg(windows)]
    #[test]
    fn the_command_line_feeds_exactly_two_diskpart_commands() {
        use std::os::windows::process::CommandExt;

        let system = elevate::system_dir().unwrap();
        // `sort` stands in for diskpart and prints what it was fed. Never elevated.
        let line = command_line(Path::new(r"C:\some folder\docker_data.vhdx"), &system.join("sort.exe")).unwrap();
        let out = std::process::Command::new(system.join("cmd.exe")).raw_arg(&line).output().unwrap();
        let fed: Vec<String> = String::from_utf8_lossy(&out.stdout).lines().map(|l| l.trim().to_owned()).collect();
        assert_eq!(fed, ["compact vdisk", r#"select vdisk file="C:\some folder\docker_data.vhdx""#]);
    }

    #[cfg(windows)]
    #[test]
    fn a_disk_someone_holds_open_is_not_released() {
        let fx = Fixture::new("held");
        let file = docker::data_disk(&fx.config).1;
        assert!(is_released(&file));
        let held = fs::File::open(&file).unwrap();
        assert!(!is_released(&file));
        drop(held);
        assert!(is_released(&file));
    }
}
