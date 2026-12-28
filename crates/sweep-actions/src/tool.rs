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
        .find_map(|dir| names.iter().map(|name| dir.join(name)).find(|candidate| is_launchable(candidate)))
}

/// Windows goes by the extension, checked above. Elsewhere a file without an execute bit, such as
/// a man page or a completion script sharing the tool's name, would only fail to start.
#[cfg(unix)]
fn is_launchable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    path.metadata().is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
}

#[cfg(not(unix))]
fn is_launchable(path: &Path) -> bool {
    path.is_file()
}

/// Folders that package managers install tools into, by OS. An app started from the Finder, the
/// login items or a desktop menu inherits a bare system PATH, so without them every cleaner would
/// be journaled as not found. No login shell is asked instead: that would run the user's rc files.
fn tool_folders(os: &str, home: &Path) -> Vec<PathBuf> {
    let at = |path: &str| PathBuf::from(path);
    match os {
        "windows" => Vec::new(),
        "macos" => vec![
            at("/opt/homebrew/bin"),
            at("/usr/local/bin"),
            home.join(".local/bin"),
            home.join(".cargo/bin"),
            home.join(".bun/bin"),
            home.join("Library/pnpm"),
            home.join(".volta/bin"),
        ],
        _ => vec![
            at("/usr/local/bin"),
            home.join(".local/bin"),
            home.join(".cargo/bin"),
            home.join(".bun/bin"),
            home.join(".local/share/pnpm"),
            home.join(".volta/bin"),
            at("/snap/bin"),
        ],
    }
}

/// The PATH sweep was started with, followed by the folders of `tool_folders` that exist and are
/// not on it yet. The startup PATH keeps priority: it is what the user chose.
pub(crate) fn search_path(os: &str, startup: Option<OsString>, home: &Path) -> Option<OsString> {
    search_path_with(os, startup, home, |dir| dir.is_dir())
}

fn search_path_with(os: &str, startup: Option<OsString>, home: &Path, exists: impl Fn(&Path) -> bool) -> Option<OsString> {
    let mut dirs: Vec<PathBuf> = startup.as_deref().map(|path| std::env::split_paths(path).collect()).unwrap_or_default();
    let before = dirs.len();
    for dir in tool_folders(os, home) {
        if !dirs.contains(&dir) && exists(&dir) {
            dirs.push(dir);
        }
    }
    if dirs.len() == before {
        return startup;
    }
    // A folder whose name holds the separator cannot be joined; the startup PATH still works.
    std::env::join_paths(dirs).ok().or(startup)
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
    // Our own command line may name the tool (`sweep clean --approve "uv cache"`), and Linux lists
    // each of our threads as a process of its own carrying that same command line.
    let own = std::process::id();
    Some(
        system
            .processes()
            .values()
            .any(|p| p.pid().as_u32() != own && p.thread_kind().is_none() && matches_tool(p.name(), p.cmd(), program)),
    )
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
    // On macOS VS Code's main process is `Electron`, known only by the bundle it runs from.
    if program == "code" && cmd.first().and_then(|arg| arg.to_str()).is_some_and(|arg| arg.contains("/Visual Studio Code.app/")) {
        return true;
    }
    // Gradle's daemon and wrapper run as `java ... <main class>`, past the first arguments.
    if program == "gradle"
        && cmd.iter().any(|arg| arg.to_str().is_some_and(|arg| arg.ends_with(".GradleDaemon") || arg.ends_with(".GradleWrapperMain")))
    {
        return true;
    }
    let names = launchers(program);
    let names = if names.is_empty() { std::slice::from_ref(&program) } else { names };
    // npm renames itself `npm install foo` (its process title), which Linux and macOS then report
    // as its name and command line: the first word counts as well as the whole text, which a
    // Windows path with spaces needs.
    let is_tool = |text: &OsStr| {
        let text = text.to_string_lossy();
        let first = text.split_whitespace().next().unwrap_or_default();
        [text.as_ref(), first].into_iter().any(|text| {
            let stem = Path::new(text).file_stem().unwrap_or_default().to_string_lossy().to_lowercase();
            // Only the tool's own entry scripts: any other `npm-*` (codegraph's `npm-shim.js`, kept
            // up by an MCP server all day) would block the cleaner for good.
            names.iter().any(|name| stem.strip_prefix(name).is_some_and(|rest| ["", "-cli", "-script"].contains(&rest)))
        })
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
/// usually its own account of what it removed. `cwd` must be a directory sweep owns. `path`, when
/// given, is the child's `PATH`: the search path the program was found on.
pub(crate) fn run(program: &Path, args: &[String], cwd: &Path, timeout: Duration, path: Option<&OsStr>) -> Result<String, Failure> {
    let said = output(program, args, cwd, timeout, path)?;
    Ok(said.lines().rev().map(str::trim).find(|line| !line.is_empty()).unwrap_or_default().chars().take(200).collect())
}

/// Like `run`, and returns everything the program printed.
pub(crate) fn output(program: &Path, args: &[String], cwd: &Path, timeout: Duration, path: Option<&OsStr>) -> Result<String, Failure> {
    // Files rather than pipes: nobody drains a pipe while we poll, and a full one blocks the child.
    let (said, log) = (cwd.join("cleaner-stdout.log"), cwd.join("cleaner-stderr.log"));
    let stdout = File::create(&said).map_err(|e| e.to_string())?;
    let stderr = File::create(&log).map_err(|e| e.to_string())?;
    let mut command = sweep_core::process::command(program);
    // npm and pnpm are often `#!/usr/bin/env node` scripts: from an app started with the bare
    // system PATH, `env` would not find the `node` sitting next to them.
    if let Some(path) = path {
        command.env("PATH", path);
    }
    // A group of its own, so that a timeout can end the tool's own children with it.
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    let mut child = command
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

/// Batch shims (`npm.cmd`) and shell wrappers run the real tool as a grandchild, which
/// `Child::kill` leaves alive.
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
    // `output` made the child the leader of its own group. Sent before `wait`, while the pid is
    // still reserved; for a child that leads no group there is no such group and nothing happens.
    // The shell's builtin, since some systems (NixOS) have no `/bin/kill`. No `--`: dash, the
    // `/bin/sh` of Debian and Ubuntu, reads it as a pid after `-9`, while every shell takes the
    // operand that follows the signal as a pid, a negative one included.
    if cfg!(unix) {
        let _ = sweep_core::process::command("/bin/sh")
            .args(["-c", "kill -9 \"-$1\"", "sh", &child.id().to_string()])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    let _ = child.kill();
    let _ = child.wait();
}

/// Writes an executable script through a `sh` child, so that this process never holds a write
/// descriptor on it: a test thread spawning a process at that moment would leak the descriptor
/// into its child until that child execs, and running the script would fail with "Text file busy".
#[cfg(all(test, unix))]
pub(crate) fn write_executable(path: &Path, text: &str) {
    use std::io::Write;
    let mut child = std::process::Command::new("/bin/sh")
        .args(["-c", "cat > \"$1\" && chmod 755 \"$1\"", "sh"])
        .arg(path)
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(text.as_bytes()).unwrap();
    assert!(child.wait().unwrap().success(), "could not write {}", path.display());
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
        // A backslash only separates folders on Windows.
        #[cfg(windows)]
        {
            assert!(matches_tool(OsStr::new("node.exe"), &cmd(&["node", r"C:\n\node_modules\npm\bin\npm-cli.js", "i"]), "npm"));
            assert!(matches_tool(OsStr::new("node.exe"), &cmd(&["node", r"C:\n\node_modules\npm\bin\npx-cli.js", "x"]), "npm"));
        }
        assert!(matches_tool(OsStr::new("node"), &cmd(&["node", "/usr/lib/node_modules/npm/bin/npm-cli.js", "i"]), "npm"));
        assert!(matches_tool(OsStr::new("node"), &cmd(&["node", "/usr/lib/node_modules/npm/bin/npx-cli.js", "x"]), "npm"));
        assert!(matches_tool(OsStr::new("python.exe"), &cmd(&["python", "-m", "pip", "install", "x"]), "pip"));
        assert!(!matches_tool(OsStr::new("uvicorn.exe"), &cmd(&["uvicorn", "app:app"]), "uv"));
        assert!(matches_tool(OsStr::new("uvx.exe"), &cmd(&["uvx", "ruff"]), "uv"));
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
        let daemon = cmd(&["java", "-Xmx2g", "-cp", "gradle-daemon-main.jar", "-Dfile.encoding=UTF-8", "org.gradle.launcher.daemon.bootstrap.GradleDaemon", "8.10"]);
        assert!(matches_tool(OsStr::new("java.exe"), &daemon, "gradle"));
        assert!(matches_tool(OsStr::new("java"), &cmd(&["java", "-cp", "gradle-wrapper.jar", "org.gradle.wrapper.GradleWrapperMain", "build"]), "gradle"));
        assert!(matches_tool(OsStr::new("gradle"), &[], "gradle"));
        assert!(!matches_tool(OsStr::new("java.exe"), &daemon, "cargo"));
        assert!(!matches_tool(OsStr::new("java.exe"), &cmd(&["java", "-jar", "app.jar"]), "gradle"));
        assert!(matches_tool(OsStr::new("Code.exe"), &[], "code"));
        let vscode = cmd(&["/Applications/Visual Studio Code.app/Contents/MacOS/Electron"]);
        assert!(matches_tool(OsStr::new("Electron"), &vscode, "code"));
        assert!(!matches_tool(OsStr::new("Electron"), &cmd(&["/Applications/Slack.app/Contents/MacOS/Slack"]), "code"));
        // npm's process title, as Linux and macOS report it: the name cut to 15 bytes, one argument.
        assert!(matches_tool(OsStr::new("npm install fo"), &cmd(&["npm install foo"]), "npm"));
        assert!(matches_tool(OsStr::new("node"), &cmd(&["npm exec cowsay"]), "npm"));
        assert!(!matches_tool(OsStr::new("node"), &cmd(&["npmrc-tool install"]), "npm"));
        assert!(!matches_tool(OsStr::new("node"), &cmd(&["node", "/usr/lib/node_modules/@colbymchenry/codegraph/npm-shim.js", "serve"]), "npm"));
        assert!(matches_tool(OsStr::new("python"), &cmd(&["python", "/venv/bin/pip-script.py", "install"]), "pip"));
        #[cfg(windows)]
        assert!(matches_tool(OsStr::new("node.exe"), &cmd(&["node", r"C:\Program Files\nodejs\node_modules\npm\bin\npm-cli.js"]), "npm"));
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

        assert_eq!(run(&found, &[], &cwd, TIMEOUT, None).unwrap(), "Removed 3 files");
        let ran_in = fs::read_to_string(cwd.join("where.txt")).unwrap();
        assert!(ran_in.trim().eq_ignore_ascii_case(&cwd.to_string_lossy()), "{ran_in}");

        let failed = run(&bin.join("failing.cmd"), &[], &cwd, TIMEOUT, None).unwrap_err();
        // What the tool said is its own words, so there is nothing to translate.
        assert_eq!((failed.error.as_str(), failed.text), ("boom", None));
        let silent = run(&bin.join("silent.cmd"), &[], &cwd, TIMEOUT, None).unwrap_err();
        assert_eq!((silent.error.as_str(), silent.text), ("exit code: 3", Some(Text::new("journal.exit_code").with("code", 3))));

        let started = Instant::now();
        let error = run(&bin.join("slow.cmd"), &[], &cwd, Duration::from_millis(300), None).unwrap_err();
        assert!(error.error.contains("timed out"), "{error:?}");
        assert_eq!(error.text.map(|text| text.key).as_deref(), Some("journal.timed_out"));
        assert!(started.elapsed() < Duration::from_secs(10));
        // The timed-out script's `ping` can outlive it and keep `cwd` open for a while.
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn tool_folders_follow_the_startup_path_once_each_and_only_if_they_exist() {
        let home = std::env::temp_dir().join("sweep-tool-home");
        let split = |path: Option<OsString>| path.map(|path| std::env::split_paths(&path).collect::<Vec<_>>()).unwrap_or_default();
        let startup = std::env::join_paths([home.join("first"), home.join(".cargo/bin")]).unwrap();
        // Injected rather than read: which of these folders exist depends on the machine.
        let missing = [home.join(".bun/bin"), PathBuf::from("/snap/bin"), PathBuf::from("/opt/homebrew/bin")];
        let exists = |dir: &Path| !missing.iter().any(|m| m == dir);

        // Windows keeps its PATH exactly.
        assert_eq!(search_path_with("windows", Some(startup.clone()), &home, exists), Some(startup.clone()));
        assert_eq!(search_path_with("windows", None, &home, exists), None);

        let linux = split(search_path_with("linux", Some(startup.clone()), &home, exists));
        let expected = ["first", ".cargo/bin"].map(|dir| home.join(dir)).into_iter().chain([PathBuf::from("/usr/local/bin")]);
        let expected: Vec<PathBuf> = expected.chain([".local/bin", ".local/share/pnpm", ".volta/bin"].map(|dir| home.join(dir))).collect();
        assert_eq!(linux, expected);

        let macos = split(search_path_with("macos", Some(startup.clone()), &home, exists));
        let expected = ["first", ".cargo/bin"].map(|dir| home.join(dir)).into_iter().chain([PathBuf::from("/usr/local/bin")]);
        let expected: Vec<PathBuf> = expected.chain([".local/bin", "Library/pnpm", ".volta/bin"].map(|dir| home.join(dir))).collect();
        assert_eq!(macos, expected);

        // No startup PATH at all: the folders alone.
        assert_eq!(split(search_path_with("linux", None, &home, exists)).first(), Some(&PathBuf::from("/usr/local/bin")));
        // Nothing to add: the startup PATH comes back as it was, byte for byte.
        assert_eq!(search_path_with("linux", Some(startup.clone()), &home, |_: &Path| false), Some(startup));
        assert_eq!(search_path_with("macos", None, &home, |_: &Path| false), None);
    }

    /// Writes an executable `#!/bin/sh` script.
    #[cfg(unix)]
    fn script(dir: &Path, name: &str, body: &str) -> PathBuf {
        let path = dir.join(name);
        write_executable(&path, &format!("#!/bin/sh\n{body}"));
        path
    }

    #[cfg(unix)]
    #[test]
    fn the_cleaner_runs_with_the_path_it_was_found_on() {
        let root = scratch("child-path");
        let (bin, tools, cwd) = (root.join("bin"), root.join("tools"), root.join("cwd"));
        for dir in [&bin, &tools, &cwd] {
            fs::create_dir_all(dir).unwrap();
        }
        // What `npm` is under Homebrew: a script whose interpreter sits in a folder of its own.
        let interpreter = format!("sweep-interpreter-{}", std::process::id());
        script(&tools, &interpreter, "echo interpreted\n");
        let cleaner = bin.join("standin");
        write_executable(&cleaner, &format!("#!/usr/bin/env {interpreter}\n"));

        let path = std::env::join_paths([tools.clone(), PathBuf::from("/usr/bin"), PathBuf::from("/bin")]).unwrap();
        assert_eq!(run(&cleaner, &[], &cwd, TIMEOUT, Some(&path)).unwrap(), "interpreted");
        // Without it the child keeps this process's PATH, which does not have the interpreter.
        assert!(run(&cleaner, &[], &cwd, TIMEOUT, None).is_err());
        let _ = fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn resolves_executables_on_absolute_entries_and_kills_the_group_on_timeout() {
        let root = scratch("resolve-unix");
        let (bin, cwd) = (root.join("bin"), root.join("cwd"));
        fs::create_dir_all(&bin).unwrap();
        fs::create_dir_all(&cwd).unwrap();
        let found = script(&bin, "standin", "pwd > where.txt\necho first\necho Removed 3 files\necho\nexit 0\n");
        // Not executable: a file that merely shares a tool's name.
        fs::write(bin.join("plain"), "#!/bin/sh\nexit 0\n").unwrap();
        script(&bin, "failing", "echo boom >&2\nexit 3\n");
        script(&bin, "silent", "exit 3\n");
        // The tool's own child: what a timeout must end too.
        script(&bin, "slow", "sleep 30 &\necho $! > sleep.pid\nwait\n");

        let path = std::env::join_paths([PathBuf::from("."), PathBuf::new(), PathBuf::from("bin"), bin.clone()]).unwrap();
        assert_eq!(resolve("standin", &path, ""), Some(found.clone()));
        let relative = std::env::join_paths([".", "bin"]).unwrap();
        assert_eq!(resolve("standin", &relative, ""), None);
        assert_eq!(resolve("missing", &path, ""), None);
        assert_eq!(resolve("plain", &path, ""), None);
        assert_eq!(resolve("bin/standin", &path, ""), None);

        assert_eq!(run(&found, &[], &cwd, TIMEOUT, None).unwrap(), "Removed 3 files");
        // The shell prints the physical path, and the temp folder of macOS is behind a link.
        let ran_in = fs::read_to_string(cwd.join("where.txt")).unwrap();
        assert_eq!(PathBuf::from(ran_in.trim()), fs::canonicalize(&cwd).unwrap());

        let failed = run(&bin.join("failing"), &[], &cwd, TIMEOUT, None).unwrap_err();
        assert_eq!((failed.error.as_str(), failed.text), ("boom", None));
        let silent = run(&bin.join("silent"), &[], &cwd, TIMEOUT, None).unwrap_err();
        assert_eq!((silent.error.as_str(), silent.text), ("exit status: 3", Some(Text::new("journal.exit_code").with("code", 3))));

        let started = Instant::now();
        let error = run(&bin.join("slow"), &[], &cwd, Duration::from_secs(1), None).unwrap_err();
        assert!(error.error.contains("timed out"), "{error:?}");
        assert_eq!(error.text.map(|text| text.key).as_deref(), Some("journal.timed_out"));
        let sleep = fs::read_to_string(cwd.join("sleep.pid")).unwrap().trim().to_owned();
        // Gone, or a zombie waiting for whoever adopted it to reap it.
        let alive = || {
            let out = std::process::Command::new("ps").args(["-o", "stat=", "-p", &sleep]).output().unwrap();
            let stat = String::from_utf8_lossy(&out.stdout).trim().to_owned();
            !stat.is_empty() && !stat.starts_with('Z')
        };
        while alive() {
            assert!(started.elapsed() < Duration::from_secs(10), "the tool's child outlived the timeout");
            std::thread::sleep(Duration::from_millis(100));
        }
        let _ = fs::remove_dir_all(&root);
    }
}
