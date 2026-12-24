//! Running a tool's own cleaner (`uv cache prune`, `npm cache clean`, ...) without trusting the
//! environment sweep happens to be started from.

use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::time::{Duration, Instant};

use sweep_core::candidate::Text;
use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};

pub(crate) const TIMEOUT: Duration = Duration::from_secs(10 * 60);

/// What `CreateProcess` (or the `cmd.exe` wrapper std uses for batch files) can actually launch;
/// PATHEXT usually also lists script types such as `.JS` or `.VBS`.
const LAUNCHABLE: [&str; 4] = [".com", ".exe", ".bat", ".cmd"];

/// `path` is the search path to use, normally the `PATH` sweep was started with.
pub(crate) fn resolve_on(program: &str, path: &OsStr) -> Option<PathBuf> {
    let pathext = std::env::var("PATHEXT").unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".into());
    resolve(program, path, &pathext)
}

/// Absolute path of `program`, searched in the absolute entries of `path` only. Letting the OS or
/// `cmd /C` do the lookup would try the current directory first, and the daemon's current
/// directory is not a place to run code from.
pub(crate) fn resolve(program: &str, path: &OsStr, pathext: &str) -> Option<PathBuf> {
    if program.is_empty() || program.contains(['/', '\\', ':']) {
        return None;
    }
    let names: Vec<String> = if cfg!(windows) {
        let launchable = |ext: &&str| LAUNCHABLE.contains(&ext.to_lowercase().as_str());
        pathext.split(';').filter(launchable).map(|ext| format!("{program}{ext}")).collect()
    } else {
        vec![program.to_owned()]
    };
    std::env::split_paths(path)
        // An empty or relative entry means "relative to the current directory".
        .filter(|dir| dir.is_absolute())
        .find_map(|dir| names.iter().map(|name| dir.join(name)).find(|candidate| candidate.is_file()))
}

/// Whether a process of `program` exists right now: pruning a cache under a running install
/// can remove what that install is about to link. `None` when the process table is unreadable.
pub(crate) fn is_running(program: &str) -> Option<bool> {
    let mut system = System::new().ok()?;
    system.refresh_processes_specifics(
        ProcessesToUpdate::All,
        true,
        ProcessRefreshKind::nothing().with_cmd(UpdateKind::Always),
    );
    // Our own process is always listed, so an empty table means the probe is broken.
    if system.processes().is_empty() {
        return None;
    }
    // Our own command line may name the tool (`sweep clean --approve "uv cache"`).
    let own = std::process::id();
    Some(system.processes().values().any(|p| p.pid().as_u32() != own && matches_tool(p.name(), p.cmd(), program)))
}

/// Whether Docker Desktop itself is up, going by its backend and its window. `None` when the
/// process table is unreadable.
pub(crate) fn docker_desktop_running() -> Option<bool> {
    let mut system = System::new().ok()?;
    system.refresh_processes_specifics(ProcessesToUpdate::All, true, ProcessRefreshKind::nothing());
    if system.processes().is_empty() {
        return None;
    }
    let is_docker = |name: &OsStr| ["com.docker.backend.exe", "docker desktop.exe"].contains(&name.to_string_lossy().to_lowercase().as_str());
    Some(system.processes().values().any(|p| is_docker(p.name())))
}

/// Tools whose cleaner takes the cache's own lock and waits for every other process of the tool
/// (uv: up to 5 min, then it gives up): sweep's own check would add nothing but a block that
/// never lifts while a `uvx` MCP server stays up for the whole session.
pub(crate) fn locks_its_cache(program: &str) -> bool {
    program == "uv"
}

/// Launchers that work on the same cache as `program`: a running `uvx` or `npx` is installing
/// into the very store `uv cache prune` or `npm cache clean` would empty.
fn launchers(program: &str) -> &[&str] {
    match program {
        "uv" => &["uv", "uvx"],
        "pnpm" => &["pnpm", "pnpx"],
        "npm" => &["npm", "npx"],
        "pip" => &["pip", "pip3"],
        _ => &[],
    }
}

/// Docker's helpers (`docker-agent`, `wsl -d docker-desktop`) run for as long as Docker does:
/// only its command-line clients count, by their exact name.
const DOCKER_CLIENTS: [&str; 3] = ["docker", "docker-compose", "docker-buildx"];

/// npm and pnpm run as `node ...\npm-cli.js`, pip often as `python -m pip`: the executable name
/// alone misses them, so the first arguments are checked too.
fn matches_tool(name: &OsStr, cmd: &[OsString], program: &str) -> bool {
    if program == "docker" {
        let stem = Path::new(name).file_stem().unwrap_or_default().to_string_lossy().to_lowercase();
        return DOCKER_CLIENTS.contains(&stem.as_str());
    }
    let names = launchers(program);
    let names = if names.is_empty() { std::slice::from_ref(&program) } else { names };
    let is_tool = |text: &OsStr| {
        let stem = Path::new(text).file_stem().unwrap_or_default().to_string_lossy().to_lowercase();
        names.iter().any(|name| stem.strip_prefix(name).is_some_and(|rest| rest.is_empty() || rest.starts_with('-')))
    };
    is_tool(name) || cmd.iter().take(4).any(|arg| is_tool(arg))
}

/// Why a tool failed: the English the journal keeps and, when the sentence is sweep's own rather
/// than what the tool or the OS printed, its translatable form.
#[derive(Debug)]
pub(crate) struct Failure {
    pub error: String,
    pub text: Option<Text>,
}

impl From<String> for Failure {
    fn from(error: String) -> Self {
        Self { error, text: None }
    }
}

/// Runs the cleaner to completion or kills it at `timeout`, and returns the last line it printed,
/// usually its own account of what it removed. `cwd` must be a directory sweep owns.
pub(crate) fn run(program: &Path, args: &[String], cwd: &Path, timeout: Duration) -> Result<String, Failure> {
    let said = output(program, args, cwd, timeout)?;
    Ok(said.lines().rev().map(str::trim).find(|line| !line.is_empty()).unwrap_or_default().chars().take(200).collect())
}

/// Like `run`, and returns everything the program printed.
pub(crate) fn output(program: &Path, args: &[String], cwd: &Path, timeout: Duration) -> Result<String, Failure> {
    // Files rather than pipes: nobody drains a pipe while we poll, and a full one blocks the child.
    let (said, log) = (cwd.join("cleaner-stdout.log"), cwd.join("cleaner-stderr.log"));
    let stdout = File::create(&said).map_err(|e| e.to_string())?;
    let stderr = File::create(&log).map_err(|e| e.to_string())?;
    let mut child = sweep_core::process::command(program)
        .args(args)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(stdout)
        .stderr(stderr)
        .spawn()
        .map_err(|e| e.to_string())?;
    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(100)),
            Ok(None) => {
                kill_tree(&mut child);
                let seconds = timeout.as_secs();
                return Err(Failure {
                    error: format!("timed out after {seconds} s and was killed"),
                    text: Some(Text::new("journal.timed_out").with("seconds", seconds)),
                });
            }
            Err(e) => return Err(e.to_string().into()),
        }
    };
    if status.success() {
        return Ok(String::from_utf8_lossy(&std::fs::read(&said).unwrap_or_default()).into_owned());
    }
    let stderr = String::from_utf8_lossy(&std::fs::read(&log).unwrap_or_default()).trim().chars().take(500).collect::<String>();
    if !stderr.is_empty() {
        return Err(stderr.into());
    }
    // Written like std writes `status` on Windows, where a crash code reads in hexadecimal.
    let code = status.code().map(|code| if code < 0 { format!("{:#x}", code as u32) } else { code.to_string() });
    Err(Failure { error: status.to_string(), text: code.map(|code| Text::new("journal.exit_code").with("code", code)) })
}

/// Batch shims (`npm.cmd`) run the real tool as a grandchild, which `Child::kill` leaves alive.
pub(crate) fn kill_tree(child: &mut Child) {
    if cfg!(windows)
        && let Some(root) = std::env::var_os("SystemRoot")
    {
        let _ = sweep_core::process::command(Path::new(&root).join("System32").join("taskkill.exe"))
            .args(["/T", "/F", "/PID", &child.id().to_string()])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    let _ = child.kill();
    let _ = child.wait();
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("sweep-tool-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn only_uv_is_trusted_to_guard_its_own_cache() {
        assert!(locks_its_cache("uv"));
        for program in ["npm", "pnpm", "pip", "docker", "uvx"] {
            assert!(!locks_its_cache(program), "{program}");
        }
    }

    #[test]
    fn matches_wrapped_tools_but_not_lookalikes() {
        let cmd = |args: &[&str]| args.iter().map(OsString::from).collect::<Vec<_>>();
        assert!(matches_tool(OsStr::new("uv.exe"), &[], "uv"));
        assert!(matches_tool(OsStr::new("node.exe"), &cmd(&["node", r"C:\n\node_modules\npm\bin\npm-cli.js", "i"]), "npm"));
        assert!(matches_tool(OsStr::new("python.exe"), &cmd(&["python", "-m", "pip", "install", "x"]), "pip"));
        assert!(!matches_tool(OsStr::new("uvicorn.exe"), &cmd(&["uvicorn", "app:app"]), "uv"));
        assert!(matches_tool(OsStr::new("uvx.exe"), &cmd(&["uvx", "ruff"]), "uv"));
        assert!(matches_tool(OsStr::new("node.exe"), &cmd(&["node", r"C:\n\node_modules\npm\bin\npx-cli.js", "x"]), "npm"));
        assert!(matches_tool(OsStr::new("pnpx.cmd"), &[], "pnpm"));
        assert!(matches_tool(OsStr::new("pip3.exe"), &[], "pip"));
        assert!(!matches_tool(OsStr::new("npx.cmd"), &[], "pnpm"));
        assert!(!matches_tool(OsStr::new("uvx.exe"), &[], "docker"));
        assert!(matches_tool(OsStr::new("docker.exe"), &cmd(&["docker", "build", "."]), "docker"));
        assert!(matches_tool(OsStr::new("docker-compose.exe"), &[], "docker"));
        // Both run for as long as Docker Desktop does, and would block its cleaners for good.
        assert!(!matches_tool(OsStr::new("docker-agent.exe"), &cmd(&["docker-agent", "serve"]), "docker"));
        assert!(!matches_tool(OsStr::new("wsl.exe"), &cmd(&["wsl.exe", "-d", "docker-desktop"]), "docker"));
        assert!(!matches_tool(OsStr::new("node.exe"), &cmd(&["node", "server.js"]), "npm"));
    }

    #[cfg(windows)]
    #[test]
    fn resolves_on_absolute_path_entries_only_and_runs_with_a_timeout() {
        let root = scratch("resolve");
        let (bin, cwd) = (root.join("bin"), root.join("cwd"));
        fs::create_dir_all(&bin).unwrap();
        fs::create_dir_all(&cwd).unwrap();
        fs::write(bin.join("standin.cmd"), "@echo off\r\ncd > where.txt\r\necho first\r\necho Removed 3 files\r\necho.\r\nexit /b 0\r\n").unwrap();
        fs::write(bin.join("standin.js"), "").unwrap();
        fs::write(bin.join("failing.cmd"), "@echo boom 1>&2\r\n@exit /b 3\r\n").unwrap();
        fs::write(bin.join("silent.cmd"), "@exit /b 3\r\n").unwrap();
        fs::write(bin.join("slow.cmd"), "@ping -n 30 127.0.0.1 > nul\r\n").unwrap();

        let path = std::env::join_paths([PathBuf::from("."), PathBuf::new(), PathBuf::from("bin"), bin.clone()]).unwrap();
        let pathext = ".JS;.COM;.EXE;.BAT;.CMD";
        let found = resolve("standin", &path, pathext).unwrap();
        assert_eq!(found, bin.join("standin.CMD"));
        assert_eq!(resolve("standin", OsStr::new(".;bin"), pathext), None);
        assert_eq!(resolve("missing", &path, pathext), None);
        assert_eq!(resolve(r"bin\standin", &path, pathext), None);

        assert_eq!(run(&found, &[], &cwd, TIMEOUT).unwrap(), "Removed 3 files");
        let ran_in = fs::read_to_string(cwd.join("where.txt")).unwrap();
        assert!(ran_in.trim().eq_ignore_ascii_case(&cwd.to_string_lossy()), "{ran_in}");

        let failed = run(&bin.join("failing.cmd"), &[], &cwd, TIMEOUT).unwrap_err();
        // What the tool said is its own words, so there is nothing to translate.
        assert_eq!((failed.error.as_str(), failed.text), ("boom", None));
        let silent = run(&bin.join("silent.cmd"), &[], &cwd, TIMEOUT).unwrap_err();
        assert_eq!((silent.error.as_str(), silent.text), ("exit code: 3", Some(Text::new("journal.exit_code").with("code", 3))));

        let started = Instant::now();
        let error = run(&bin.join("slow.cmd"), &[], &cwd, Duration::from_millis(300)).unwrap_err();
        assert!(error.error.contains("timed out"), "{error:?}");
        assert_eq!(error.text.map(|text| text.key).as_deref(), Some("journal.timed_out"));
        assert!(started.elapsed() < Duration::from_secs(10));
        // The timed-out script's `ping` can outlive it and keep `cwd` open for a while.
        let _ = fs::remove_dir_all(&root);
    }
}
