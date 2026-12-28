use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use rayon::prelude::*;

use crate::candidate::{Action, Candidate, Kind, Text, Verdict};
use crate::size::{dir_size, is_tree_older, stale_children_size, stale_claude_temp_size, stale_files_size};
use crate::ScanConfig;

/// Editors never clean the storage of workspaces that were deleted or renamed.
const WORKSPACE_STORAGE_MIN_AGE: Duration = Duration::from_secs(30 * 86_400);

enum Measure {
    Whole,
    File,
    StaleChildren(Duration),
    /// `StaleChildren` with each Claude Code session's folder judged on its own.
    StaleClaudeTemp(Duration),
    StaleFiles(Duration),
    StaleTranscripts(Duration),
}

struct Rule {
    kind: Kind,
    label: String,
    /// Names the reason and the hint in the app's language files.
    key: &'static str,
    path: PathBuf,
    measure: Measure,
    exact: bool,
    verdict: Verdict,
    reason: &'static str,
    action: Action,
}

fn run(program: &str, args: &[&str]) -> Action {
    Action::RunCommand { program: program.into(), args: args.iter().map(|a| (*a).into()).collect() }
}

fn manual(hint: &str) -> Action {
    Action::Manual { hint: hint.into() }
}

#[allow(clippy::too_many_arguments)]
fn rule(
    kind: Kind,
    label: &str,
    key: &'static str,
    path: PathBuf,
    exact: bool,
    verdict: Verdict,
    reason: &'static str,
    action: Action,
) -> Rule {
    Rule { kind, label: label.into(), key, path, measure: Measure::Whole, exact, verdict, reason, action }
}

fn review(kind: Kind, label: &str, key: &'static str, path: PathBuf, reason: &'static str, hint: &str) -> Rule {
    rule(kind, label, key, path, true, Verdict::Review, reason, manual(hint))
}

fn env_dir(name: &str) -> Option<PathBuf> {
    std::env::var_os(name).filter(|value| !value.is_empty()).map(PathBuf::from)
}

/// Where the tools whose folder depends on the OS keep their data. The `Option` fields are rules
/// that only exist on Windows.
struct Locations {
    uv: PathBuf,
    npm: PathBuf,
    pnpm: PathBuf,
    pip: PathBuf,
    jetbrains: PathBuf,
    playwright: PathBuf,
    go: PathBuf,
    android_images: PathBuf,
    huggingface: PathBuf,
    /// Elsewhere, crash dumps are small reports the OS manages itself, or belong to root.
    crash_dumps: Option<PathBuf>,
    /// Elsewhere, nothing like Windows file locking stops a move of a file a running program
    /// holds open (sockets, locks), and `/tmp` is shared between users and often another disk.
    temp: Option<PathBuf>,
    /// The folder holding the WSL distributions' packages.
    wsl_packages: Option<PathBuf>,
}

/// `os` is a value of `std::env::consts::OS`; anything other than Windows and macOS follows the
/// XDG layout of Linux.
fn locations(os: &str, c: &ScanConfig, env: &dyn Fn(&str) -> Option<PathBuf>) -> Locations {
    let (home, local) = (&c.home, &c.local_app_data);
    // The XDG specification says a relative value is to be ignored.
    let absolute = |name: &str| env(name).filter(|p| p.is_absolute());
    let xdg_cache = absolute("XDG_CACHE_HOME").unwrap_or_else(|| home.join(".cache"));
    let xdg_data = absolute("XDG_DATA_HOME").unwrap_or_else(|| home.join(".local/share"));
    let windows = os == "windows";
    let platform_cache = match os {
        "windows" => local.clone(),
        "macos" => home.join("Library/Caches"),
        _ => xdg_cache.clone(),
    };
    let npm_env = env("NPM_CONFIG_CACHE").or_else(|| env("npm_config_cache"));
    let android_sdk = env("ANDROID_HOME").or_else(|| env("ANDROID_SDK_ROOT")).unwrap_or_else(|| match os {
        "windows" => local.join("Android/Sdk"),
        "macos" => home.join("Library/Android/sdk"),
        _ => home.join("Android/Sdk"),
    });
    Locations {
        // uv follows XDG on macOS too.
        uv: env("UV_CACHE_DIR").unwrap_or_else(|| if windows { local.join("uv/cache") } else { xdg_cache.join("uv") }),
        npm: npm_env.unwrap_or_else(|| if windows { local.join("npm-cache") } else { home.join(".npm") }),
        pnpm: match os {
            "windows" => local.join("pnpm/store"),
            "macos" => home.join("Library/pnpm/store"),
            _ => xdg_data.join("pnpm/store"),
        },
        pip: env("PIP_CACHE_DIR").unwrap_or_else(|| match os {
            "windows" => local.join("pip/cache"),
            _ => platform_cache.join("pip"),
        }),
        jetbrains: platform_cache.join("JetBrains"),
        playwright: platform_cache.join("ms-playwright"),
        // Go refuses a relative `GOCACHE`, and `off` disables the cache: neither names a folder.
        go: absolute("GOCACHE").unwrap_or_else(|| platform_cache.join("go-build")),
        android_images: android_sdk.join("system-images"),
        // The order `huggingface_hub` reads them in; it takes the XDG cache on every OS.
        huggingface: env("HF_HUB_CACHE")
            .or_else(|| env("HUGGINGFACE_HUB_CACHE"))
            .or_else(|| env("HF_HOME").map(|hf_home| hf_home.join("hub")))
            .unwrap_or_else(|| xdg_cache.join("huggingface/hub")),
        crash_dumps: windows.then(|| local.join("CrashDumps")),
        temp: windows.then(|| local.join("Temp")),
        wsl_packages: windows.then(|| local.join("Packages")),
    }
}

/// Claude Code's temp folder on macOS and Linux: `claude-<uid>` under its temp root. On Windows
/// it is `%TEMP%\claude`, already measured and quarantined as part of "Temp files", so there is
/// no rule there.
fn claude_temp(os: &str, env: &dyn Fn(&str) -> Option<PathBuf>, uid: Option<u32>) -> Option<PathBuf> {
    if os == "windows" {
        return None;
    }
    let uid = uid?;
    let absolute = |name: &str| env(name).filter(|p| p.is_absolute());
    // `CLAUDE_CODE_TMPDIR` replaces the root on every OS. Without it Claude Code takes Node's
    // `os.tmpdir()` on Linux, which follows `TMPDIR`, but `/tmp` on macOS, where `TMPDIR` is a
    // per-user `/var/folders` path it ignores (its documented default, observed up to 2.1.352).
    let root = absolute("CLAUDE_CODE_TMPDIR")
        .or_else(|| if os == "macos" { None } else { absolute("TMPDIR") })
        .unwrap_or_else(|| PathBuf::from("/tmp"));
    Some(root.join(format!("claude-{uid}")))
}

/// Claude Code names its folder after `getuid()`, which std does not expose: the owner of the
/// home folder is the user running sweep in every usual setup. A wrong guess only points the
/// rule at a missing folder, and the rule never acts on its own.
#[cfg(unix)]
fn current_uid(home: &Path) -> Option<u32> {
    use std::os::unix::fs::MetadataExt;
    fs::metadata(home).ok().map(|meta| meta.uid())
}

#[cfg(not(unix))]
fn current_uid(_home: &Path) -> Option<u32> {
    None
}

/// `env` resolves a directory override and `uid` is the user's numeric id on Unix; both are
/// injected so tests never read or mutate the real environment.
fn rules(os: &str, c: &ScanConfig, env: &dyn Fn(&str) -> Option<PathBuf>, uid: Option<u32>) -> Vec<Rule> {
    let (home, roaming) = (&c.home, &c.roaming_app_data);
    let at = locations(os, c, env);
    let cargo_home = env("CARGO_HOME").unwrap_or_else(|| home.join(".cargo"));
    let gradle_home = env("GRADLE_USER_HOME").unwrap_or_else(|| home.join(".gradle"));

    let mut rules = vec![
        rule(
            Kind::ToolCache,
            "uv cache",
            "uv",
            at.uv,
            false,
            Verdict::Safe,
            "Prune drops unused entries; files hard-linked into environments free nothing",
            run("uv", &["cache", "prune"]),
        ),
        rule(
            Kind::ToolCache,
            "npm cache",
            "npm",
            at.npm,
            // The clean empties `_cacache` only; `_npx` and `_logs` are measured but stay.
            false,
            Verdict::Review,
            "Refilled on next install, but a full wipe can break an install an agent is running",
            run("npm", &["cache", "clean", "--force"]),
        ),
        rule(
            Kind::ToolCache,
            "pnpm store",
            "pnpm",
            at.pnpm,
            false,
            Verdict::Safe,
            "Prune drops unlinked packages; files hard-linked into projects free nothing",
            run("pnpm", &["store", "prune"]),
        ),
        rule(
            Kind::ToolCache,
            "pip cache",
            "pip",
            at.pip,
            true,
            Verdict::Review,
            "Refilled on next install, but a full wipe can break an install an agent is running",
            run("pip", &["cache", "purge"]),
        ),
        review(
            Kind::ToolCache,
            "Gradle caches",
            "gradle",
            gradle_home.join("caches"),
            "Regenerable, but the next builds re-download everything",
            "Stop Gradle daemons (`gradle --stop`), then delete the `caches` folder of the Gradle user home",
        ),
        rule(
            Kind::ToolCache,
            "Cargo registry",
            "cargo",
            cargo_home.join("registry"),
            // Measured with `registry/index`, which the hint leaves in place.
            false,
            Verdict::Review,
            "Regenerable, re-downloaded on next build",
            manual("Delete `registry/cache` and `registry/src` in the Cargo home"),
        ),
        rule(
            Kind::ToolCache,
            "JetBrains caches",
            "jetbrains",
            at.jetbrains,
            false,
            Verdict::Review,
            "Includes caches of IDE versions that may be uninstalled",
            manual("Remove folders of IDE versions no longer installed"),
        ),
        review(
            Kind::ToolCache,
            "Playwright browsers",
            "playwright",
            at.playwright,
            "Browser builds, re-downloaded by `npx playwright install`",
            "Run `npx playwright uninstall --all`",
        ),
        review(
            Kind::ToolCache,
            "Puppeteer browsers",
            "puppeteer",
            home.join(".cache/puppeteer"),
            "Browser builds, re-downloaded on the next Puppeteer install",
            "Delete the folder, then run `npx puppeteer browsers install` in projects that still need it",
        ),
        review(
            Kind::ToolCache,
            "Hugging Face models",
            "huggingface",
            at.huggingface,
            "Downloaded models and datasets; large ones take long to fetch again",
            "Run `huggingface-cli delete-cache` and select the revisions to drop",
        ),
        review(
            Kind::ToolCache,
            "Ollama models",
            "ollama",
            home.join(".ollama/models"),
            "Local models; each one must be pulled again after removal",
            "Run `ollama list`, then `ollama rm <model>` for the ones no longer used",
        ),
        review(
            Kind::ToolCache,
            "Bun install cache",
            "bun",
            home.join(".bun/install/cache"),
            "Download cache, refilled on next install",
            "Run `bun pm cache rm`",
        ),
        review(
            Kind::ToolCache,
            "NuGet packages",
            "nuget",
            home.join(".nuget/packages"),
            "Restored on the next build of every .NET project",
            "Run `dotnet nuget locals global-packages --clear`",
        ),
        review(
            Kind::ToolCache,
            "Go build cache",
            "go",
            at.go,
            "Regenerable, the next Go builds start cold",
            "Run `go clean -cache`",
        ),
        review(
            Kind::ToolCache,
            "Android emulator images",
            "android_avd",
            home.join(".android/avd"),
            "Each virtual device holds several GB",
            "Delete unused devices in Android Studio Device Manager",
        ),
        review(
            Kind::ToolCache,
            "Android system images",
            "android_images",
            at.android_images,
            "Emulator OS images, downloadable again from the SDK Manager",
            "Remove unused images in Android Studio SDK Manager, or `sdkmanager --uninstall \"system-images;...\"`",
        ),
        rule(
            Kind::AgentData,
            "claude-mem database",
            "claude_mem",
            home.join(".claude-mem"),
            false,
            Verdict::Review,
            "Plugin memory store; deleting loses recall of past sessions",
            manual("Set a retention in claude-mem rather than deleting"),
        ),
        Rule {
            kind: Kind::AgentData,
            label: "Claude Code session history".into(),
            key: "claude_history",
            path: home.join(".claude/projects"),
            measure: Measure::StaleTranscripts(c.transcript_min_age),
            exact: true,
            verdict: Verdict::Review,
            reason: "Transcripts untouched past the retention; deleting loses resume. `memory` folders are never counted",
            // Not a quarantine of stale children: that would move whole projects, memory included.
            action: manual(
                "In each project folder delete only stale `*.jsonl` files and their session folders; never touch `memory`",
            ),
        },
        Rule {
            kind: Kind::AgentData,
            label: "Codex session history".into(),
            key: "codex_history",
            path: home.join(".codex/sessions"),
            measure: Measure::StaleFiles(c.transcript_min_age),
            exact: true,
            verdict: Verdict::Review,
            reason: "Rollout files untouched past the retention; deleting loses resume",
            action: manual("Delete the oldest year/month folders"),
        },
    ];
    if let Some(path) = at.crash_dumps {
        rules.push(review(
            Kind::Temp,
            "Crash dumps",
            "crash_dumps",
            path,
            "Memory dumps of crashed programs, only useful for debugging those crashes",
            "Delete the `.dmp` files once no crash is being investigated",
        ));
    }
    if let Some(path) = at.temp {
        rules.push(Rule {
            kind: Kind::Temp,
            label: "Temp files".into(),
            key: "temp",
            path,
            measure: Measure::StaleChildren(c.temp_min_age),
            exact: false,
            verdict: Verdict::Review,
            reason: "Extracted files keep their archive dates, and installers and agent scratch folders live here",
            action: Action::QuarantineStaleChildren { min_age_secs: c.temp_min_age.as_secs() },
        });
    }
    if let Some(path) = claude_temp(os, env, uid) {
        rules.push(Rule {
            kind: Kind::AgentData,
            label: "Claude Code temp files".into(),
            key: "claude_temp",
            path,
            measure: Measure::StaleClaudeTemp(c.temp_min_age),
            // Idle Claude Code internals beside the session folders are measured too.
            exact: false,
            verdict: Verdict::Review,
            reason: "Scratch folders of Claude Code sessions idle past the temp files age; a session may have left work in one",
            // Never moved: here a running program keeps using a file that was moved away.
            action: manual("Delete the idle session folders while no Claude Code session is running"),
        });
    }

    rules.extend(["debug", "shell-snapshots", "paste-cache", "image-cache"].map(|name| {
        review(
            Kind::AgentData,
            &format!("Claude Code {name}"),
            "claude_data",
            home.join(".claude").join(name),
            "Regenerable Claude Code data, not needed to resume sessions",
            "Delete the folder contents while no Claude Code session is running",
        )
    }));
    rules.extend([("VS Code", "Code"), ("Cursor", "Cursor")].map(|(editor, dir)| Rule {
        kind: Kind::ToolCache,
        label: format!("{editor} workspace storage"),
        key: "workspace_storage",
        path: roaming.join(dir).join("User/workspaceStorage"),
        measure: Measure::StaleChildren(WORKSPACE_STORAGE_MIN_AGE),
        exact: true,
        verdict: Verdict::Review,
        reason: "Per-workspace extension state untouched for 30 days; may hold unsaved chat or editor history",
        action: manual("Close the editor, then delete the workspace folders not modified in the last 30 days"),
    }));
    rules.extend(at.wsl_packages.iter().flat_map(|packages| wsl_disks(packages)).map(|(distro, path)| Rule {
        kind: Kind::VirtualDisk,
        label: format!("WSL disk ({distro})"),
        key: "wsl",
        path,
        measure: Measure::File,
        exact: false,
        verdict: Verdict::Review,
        reason: "Holds the whole distribution; the file never shrinks when space is freed inside it",
        action: manual("Free space inside the distro, run `wsl --shutdown`, then compact the disk (`Optimize-VHD` or diskpart `compact vdisk`)"),
    }));
    rules
}

/// Store-installed distributions keep their disk in the package's own data folder.
fn wsl_disks(packages: &Path) -> impl Iterator<Item = (String, PathBuf)> {
    fs::read_dir(packages).into_iter().flatten().flatten().filter_map(|package| {
        let disk = package.path().join("LocalState/ext4.vhdx");
        disk.is_file().then(|| (package.file_name().to_string_lossy().into_owned(), disk))
    })
}

/// Stale `*.jsonl` transcripts and per-session folders of every project. A project's `memory`
/// folder is user-written knowledge, so it is skipped by name whatever its age, as is any
/// other loose file.
fn stale_transcripts_size(projects: &Path, min_age: Duration) -> u64 {
    let now = SystemTime::now();
    let children = |dir: &Path| fs::read_dir(dir).into_iter().flatten().flatten();
    children(projects)
        .filter(|project| project.file_type().is_ok_and(|t| t.is_dir()))
        .flat_map(|project| children(&project.path()))
        // The filesystem is case-insensitive on Windows, so the name check must be too.
        .filter(|entry| !entry.file_name().eq_ignore_ascii_case("memory"))
        .map(|entry| {
            let path = entry.path();
            let Ok(meta) = entry.metadata() else { return 0 };
            if !is_tree_older(&path, &meta, now, min_age) {
                0
            } else if entry.file_type().is_ok_and(|t| t.is_dir()) {
                dir_size(&path)
            } else if meta.is_file() && path.extension().is_some_and(|ext| ext == "jsonl") {
                meta.len()
            } else {
                0
            }
        })
        .sum()
}

pub fn scan(config: &ScanConfig) -> Vec<Candidate> {
    scan_for(config.os, config, &env_dir, current_uid(&config.home))
}

fn scan_for(os: &str, config: &ScanConfig, env: &dyn Fn(&str) -> Option<PathBuf>, uid: Option<u32>) -> Vec<Candidate> {
    rules(os, config, env, uid)
        .into_par_iter()
        .filter(|r| r.path.exists())
        .map(|r| {
            let bytes = match r.measure {
                Measure::Whole => dir_size(&r.path),
                Measure::File => fs::metadata(&r.path).map_or(0, |m| m.len()),
                Measure::StaleChildren(age) => stale_children_size(&r.path, age),
                Measure::StaleClaudeTemp(age) => stale_claude_temp_size(&r.path, age),
                Measure::StaleFiles(age) => stale_files_size(&r.path, age),
                Measure::StaleTranscripts(age) => stale_transcripts_size(&r.path, age),
            };
            Candidate {
                kind: r.kind,
                label: r.label,
                path: r.path,
                bytes,
                exact: r.exact,
                verdict: r.verdict,
                reason: r.reason.into(),
                reason_text: Some(Text::new(&format!("reason.{}", r.key))),
                hint_text: matches!(r.action, Action::Manual { .. }).then(|| Text::new(&format!("hint.{}", r.key))),
                action: r.action,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Scratch(PathBuf);

    impl Scratch {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("sweep-caches-{}-{name}", std::process::id()));
            // `create_dir` fails on an existing directory, so cleanup can never hit foreign data.
            fs::create_dir(&dir).unwrap();
            Self(dir)
        }

        fn write(&self, relative: &str, len: usize) {
            let path = self.0.join(relative);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, vec![0u8; len]).unwrap();
        }

        fn config(&self) -> ScanConfig {
            ScanConfig {
                os: "windows",
                home: self.0.join("home"),
                local_app_data: self.0.join("local"),
                roaming_app_data: self.0.join("roaming"),
                repo_roots: Vec::new(),
                worktree_min_age: Duration::ZERO,
                temp_min_age: Duration::ZERO,
                transcript_min_age: Duration::ZERO,
                build_min_age: Duration::ZERO,
            }
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    const OSES: [&str; 3] = ["windows", "macos", "linux"];

    /// A uid for the Unix rules, so that no test depends on the user running it.
    const UID: u32 = 1000;

    fn no_env(_: &str) -> Option<PathBuf> {
        None
    }

    #[test]
    fn session_history_never_includes_memory() {
        let fx = Scratch::new("memory");
        fx.write("home/.claude/projects/proj/a.jsonl", 100);
        fx.write("home/.claude/projects/proj/a/subagents/b.jsonl", 20);
        fx.write("home/.claude/projects/proj/memory/MEMORY.md", 1000);
        fx.write("home/.claude/projects/proj/notes.txt", 3000);
        fx.write("home/.claude/projects/other/Memory/MEMORY.md", 500);
        let projects = fx.0.join("home/.claude/projects");
        assert_eq!(stale_transcripts_size(&projects, Duration::ZERO), 120);
        assert_eq!(stale_transcripts_size(&projects, Duration::from_secs(3600)), 0);

        for os in OSES {
            let found = scan_for(os, &fx.config(), &no_env, None);
            let history = found.iter().find(|c| c.label == "Claude Code session history").unwrap();
            assert_eq!(history.bytes, 120, "{os}");
            assert!(history.reason.contains("memory"));
            // A quarantine action here would move whole project folders, memory included.
            assert!(matches!(history.action, Action::Manual { .. }));
            assert!(fx.0.join("home/.claude/projects/proj/memory/MEMORY.md").exists());
        }
    }

    #[test]
    fn full_wipes_and_temp_are_never_safe() {
        let fx = Scratch::new("verdicts");
        let verdict = |os: &str, label: &str| {
            rules(os, &fx.config(), &no_env, Some(UID)).into_iter().find(|r| r.label == label).unwrap().verdict
        };
        for label in ["npm cache", "pip cache", "Temp files"] {
            assert_eq!(verdict("windows", label), Verdict::Review, "{label}");
        }
        for label in ["uv cache", "pnpm store"] {
            assert_eq!(verdict("windows", label), Verdict::Safe, "{label}");
        }
        for os in ["macos", "linux"] {
            assert_eq!(verdict(os, "Claude Code temp files"), Verdict::Review, "{os}");
        }
    }

    #[test]
    fn folders_the_action_only_partly_empties_are_not_exact() {
        let fx = Scratch::new("exact");
        let rules = rules("windows", &fx.config(), &no_env, None);
        for label in ["npm cache", "Cargo registry"] {
            assert!(!rules.iter().find(|r| r.label == label).unwrap().exact, "{label}");
        }
    }

    #[test]
    fn env_overrides_move_cache_locations() {
        let fx = Scratch::new("env");
        // Under the scratch folder, so that the paths are absolute on the OS running the test.
        let base = fx.0.join("env");
        let env = |name: &str| {
            ["UV_CACHE_DIR", "npm_config_cache", "CARGO_HOME", "GRADLE_USER_HOME", "PIP_CACHE_DIR", "GOCACHE", "ANDROID_SDK_ROOT"]
                .contains(&name)
                .then(|| base.join(name))
        };
        for os in OSES {
            let rules = rules(os, &fx.config(), &env, None);
            let path = |label: &str| rules.iter().find(|r| r.label == label).unwrap().path.clone();
            assert_eq!(path("uv cache"), base.join("UV_CACHE_DIR"), "{os}");
            assert_eq!(path("npm cache"), base.join("npm_config_cache"), "{os}");
            assert_eq!(path("pip cache"), base.join("PIP_CACHE_DIR"), "{os}");
            assert_eq!(path("Cargo registry"), base.join("CARGO_HOME/registry"), "{os}");
            assert_eq!(path("Gradle caches"), base.join("GRADLE_USER_HOME/caches"), "{os}");
            assert_eq!(path("Go build cache"), base.join("GOCACHE"), "{os}");
            assert_eq!(path("Android system images"), base.join("ANDROID_SDK_ROOT/system-images"), "{os}");
        }
        // `ANDROID_HOME` wins over the older name; `GOCACHE` must be absolute, as Go requires.
        let env = |name: &str| match name {
            "ANDROID_HOME" | "ANDROID_SDK_ROOT" => Some(base.join(name)),
            "GOCACHE" => Some(PathBuf::from("off")),
            _ => None,
        };
        let rules = rules("linux", &fx.config(), &env, None);
        let path = |label: &str| rules.iter().find(|r| r.label == label).unwrap().path.clone();
        assert_eq!(path("Android system images"), base.join("ANDROID_HOME/system-images"));
        assert_eq!(path("Go build cache"), fx.0.join("home/.cache/go-build"));
    }

    #[test]
    fn hugging_face_cache_is_found_where_huggingface_hub_looks() {
        let fx = Scratch::new("huggingface");
        let base = fx.0.join("env");
        let names = ["HF_HUB_CACHE", "HUGGINGFACE_HUB_CACHE", "HF_HOME", "XDG_CACHE_HOME"];
        let expected = [base.join("HF_HUB_CACHE"), base.join("HUGGINGFACE_HUB_CACHE"), base.join("HF_HOME/hub"), base.join("XDG_CACHE_HOME/huggingface/hub")];
        for os in OSES {
            // Each variable wins over the ones after it.
            for (skip, expected) in expected.iter().enumerate() {
                let env = |name: &str| names[skip..].contains(&name).then(|| base.join(name));
                assert_eq!(&locations(os, &fx.config(), &env).huggingface, expected, "{os}, {name}", name = names[skip]);
            }
            assert_eq!(locations(os, &fx.config(), &no_env).huggingface, fx.0.join("home/.cache/huggingface/hub"), "{os}");
        }
    }

    #[test]
    fn macos_locations_follow_library_and_xdg() {
        let fx = Scratch::new("macos");
        let (home, xdg) = (fx.0.join("home"), fx.0.join("xdg-cache"));
        let env = |name: &str| (name == "XDG_CACHE_HOME").then(|| xdg.clone());
        let at = locations("macos", &fx.config(), &env);
        assert_eq!(at.uv, xdg.join("uv"));
        assert_eq!(at.npm, home.join(".npm"));
        assert_eq!(at.pnpm, home.join("Library/pnpm/store"));
        assert_eq!(at.pip, home.join("Library/Caches/pip"));
        assert_eq!(at.jetbrains, home.join("Library/Caches/JetBrains"));
        assert_eq!(at.playwright, home.join("Library/Caches/ms-playwright"));
        assert_eq!(at.go, home.join("Library/Caches/go-build"));
        assert_eq!(at.android_images, home.join("Library/Android/sdk/system-images"));
        // A relative value is ignored, as the XDG specification says.
        let relative = |name: &str| (name == "XDG_CACHE_HOME").then(|| PathBuf::from("relative/cache"));
        assert_eq!(locations("macos", &fx.config(), &relative).uv, home.join(".cache/uv"));
    }

    #[test]
    fn linux_locations_follow_xdg() {
        let fx = Scratch::new("linux");
        let (home, cache, data) = (fx.0.join("home"), fx.0.join("xdg-cache"), fx.0.join("xdg-data"));
        let env = |name: &str| match name {
            "XDG_CACHE_HOME" => Some(cache.clone()),
            "XDG_DATA_HOME" => Some(data.clone()),
            _ => None,
        };
        let at = locations("linux", &fx.config(), &env);
        assert_eq!(at.uv, cache.join("uv"));
        assert_eq!(at.npm, home.join(".npm"));
        assert_eq!(at.pnpm, data.join("pnpm/store"));
        assert_eq!(at.pip, cache.join("pip"));
        assert_eq!(at.jetbrains, cache.join("JetBrains"));
        assert_eq!(at.playwright, cache.join("ms-playwright"));
        assert_eq!(at.go, cache.join("go-build"));
        assert_eq!(at.android_images, home.join("Android/Sdk/system-images"));
        let relative = |name: &str| ["XDG_CACHE_HOME", "XDG_DATA_HOME"].contains(&name).then(|| PathBuf::from("relative"));
        let at = locations("linux", &fx.config(), &relative);
        assert_eq!((at.uv, at.pnpm), (home.join(".cache/uv"), home.join(".local/share/pnpm/store")));
    }

    #[test]
    fn windows_paths_are_unchanged() {
        let fx = Scratch::new("windows");
        let local = fx.0.join("local");
        let at = locations("windows", &fx.config(), &no_env);
        assert_eq!(at.uv, local.join("uv/cache"));
        assert_eq!(at.npm, local.join("npm-cache"));
        assert_eq!(at.pnpm, local.join("pnpm/store"));
        assert_eq!(at.pip, local.join("pip/cache"));
        assert_eq!(at.jetbrains, local.join("JetBrains"));
        assert_eq!(at.playwright, local.join("ms-playwright"));
        assert_eq!(at.go, local.join("go-build"));
        assert_eq!(at.android_images, local.join("Android/Sdk/system-images"));
        assert_eq!(at.temp, Some(local.join("Temp")));
    }

    #[test]
    fn windows_only_rules_are_absent_elsewhere() {
        let fx = Scratch::new("windows-only");
        fx.write("local/Packages/Distro_abc/LocalState/ext4.vhdx", 77);
        fx.write("local/CrashDumps/app.dmp", 10);
        fx.write("local/Temp/old/file.txt", 10);
        let windows_only = |label: &str| ["Crash dumps", "Temp files"].contains(&label) || label.starts_with("WSL disk");
        let found = scan_for("windows", &fx.config(), &no_env, Some(UID));
        assert_eq!(found.iter().filter(|c| windows_only(&c.label)).count(), 3);
        // Claude Code's temp folder is inside "Temp files" there.
        assert!(!rules("windows", &fx.config(), &no_env, Some(UID)).iter().any(|r| r.label == "Claude Code temp files"));
        for os in ["macos", "linux"] {
            let labels: Vec<String> = rules(os, &fx.config(), &no_env, None).into_iter().map(|r| r.label).collect();
            assert!(!labels.iter().any(|label| windows_only(label)), "{os}: {labels:?}");
            assert!(!scan_for(os, &fx.config(), &no_env, None).iter().any(|c| windows_only(&c.label)), "{os}");
        }
    }

    #[test]
    fn labels_are_the_same_on_every_os() {
        let fx = Scratch::new("labels");
        let labels =
            |os: &str| rules(os, &fx.config(), &no_env, Some(UID)).into_iter().map(|r| r.label).collect::<Vec<_>>();
        let windows = labels("windows");
        // The one rule that only exists on macOS and Linux keeps one spelling on both.
        let unix_only = "Claude Code temp files";
        for os in ["macos", "linux"] {
            // Approvals and `auto_clean_rules` match labels exactly: a new spelling elsewhere would
            // be a rule nobody opted into.
            let labels = labels(os);
            assert!(labels.iter().all(|label| windows.contains(label) || label == unix_only), "{os}");
            assert!(labels.iter().any(|label| label == unix_only), "{os}");
        }
    }

    #[test]
    fn claude_temp_is_found_where_claude_code_puts_it() {
        let fx = Scratch::new("claude-temp-path");
        let base = fx.0.join("env");
        let env = |name: &str| ["CLAUDE_CODE_TMPDIR", "TMPDIR"].contains(&name).then(|| base.join(name));
        let tmpdir = |name: &str| (name == "TMPDIR").then(|| base.join(name));
        let relative = |name: &str| ["CLAUDE_CODE_TMPDIR", "TMPDIR"].contains(&name).then(|| PathBuf::from("relative"));
        let claude = |os: &str, env: &dyn Fn(&str) -> Option<PathBuf>| claude_temp(os, env, Some(UID));
        for os in ["macos", "linux"] {
            assert_eq!(claude(os, &env), Some(base.join("CLAUDE_CODE_TMPDIR/claude-1000")), "{os}");
            assert_eq!(claude(os, &no_env), Some(PathBuf::from("/tmp/claude-1000")), "{os}");
            assert_eq!(claude(os, &relative), Some(PathBuf::from("/tmp/claude-1000")), "{os}");
            // Without a uid there is no folder name to look for.
            assert_eq!(claude_temp(os, &env, None), None, "{os}");
        }
        // Linux follows `TMPDIR` like Node's `os.tmpdir()`; macOS keeps `/tmp`.
        assert_eq!(claude("linux", &tmpdir), Some(base.join("TMPDIR/claude-1000")));
        assert_eq!(claude("macos", &tmpdir), Some(PathBuf::from("/tmp/claude-1000")));
        assert_eq!(claude("windows", &env), None);
    }

    #[test]
    fn claude_temp_counts_only_ended_sessions() {
        let fx = Scratch::new("claude-temp-size");
        let root = fx.0.join("tmp");
        let env = |name: &str| (name == "CLAUDE_CODE_TMPDIR").then(|| root.clone());
        let hour = Duration::from_secs(3600);
        let config = ScanConfig { temp_min_age: hour, ..fx.config() };
        let find = |os: &str| scan_for(os, &config, &env, Some(UID)).into_iter().find(|c| c.label == "Claude Code temp files");
        // A missing folder is no candidate.
        for os in ["macos", "linux"] {
            assert!(find(os).is_none(), "{os}");
        }

        for session in ["s/111111111111/scratchpad/a.bin", "s/222222222222/scratchpad/b.bin", "0123abcd/c.bin"] {
            fx.write(&format!("tmp/claude-1000/{session}"), 10);
        }
        let old = SystemTime::now() - 2 * hour;
        // The ended session and the older per-project folder are idle down to their folder times;
        // the live session beside them was just written.
        for relative in ["s/111111111111/scratchpad/a.bin", "s/111111111111/scratchpad", "s/111111111111", "0123abcd/c.bin", "0123abcd"] {
            let path = root.join("claude-1000").join(relative);
            let mut options = fs::File::options();
            #[cfg(windows)]
            {
                use std::os::windows::fs::OpenOptionsExt;
                // FILE_FLAG_BACKUP_SEMANTICS: Windows refuses to open a directory without it.
                options.write(true).custom_flags(0x0200_0000);
            }
            #[cfg(not(windows))]
            {
                if path.is_dir() {
                    options.read(true);
                } else {
                    options.write(true);
                }
            }
            options.open(path).unwrap().set_modified(old).unwrap();
        }
        for os in ["macos", "linux"] {
            let found = find(os).unwrap();
            // The live session keeps only its own folder, not the whole `s` beside it.
            assert_eq!(found.bytes, 20, "{os}");
            assert!(!found.exact, "{os}");
            assert_eq!((found.verdict, found.kind), (Verdict::Review, Kind::AgentData), "{os}");
            assert!(matches!(found.action, Action::Manual { .. }), "{os}");
            assert_eq!(found.reason_text.as_ref().unwrap().key, "reason.claude_temp");
            assert_eq!(found.hint_text.as_ref().unwrap().key, "hint.claude_temp");
        }
        let config = ScanConfig { temp_min_age: Duration::ZERO, ..fx.config() };
        let all = scan_for("linux", &config, &env, Some(UID)).into_iter().find(|c| c.label == "Claude Code temp files").unwrap();
        assert_eq!(all.bytes, 30);
    }

    #[test]
    fn wsl_disk_is_measured_as_a_file() {
        let fx = Scratch::new("wsl");
        fx.write("local/Packages/Distro_abc/LocalState/ext4.vhdx", 77);
        fx.write("roaming/Code/User/workspaceStorage/old/state.vscdb", 5);
        let found = scan_for("windows", &fx.config(), &no_env, None);
        let disk = found.iter().find(|c| c.label == "WSL disk (Distro_abc)").unwrap();
        assert_eq!((disk.kind, disk.bytes), (Kind::VirtualDisk, 77));
        // Freshly written storage is younger than the fixed 30-day threshold.
        assert_eq!(found.iter().find(|c| c.label == "VS Code workspace storage").unwrap().bytes, 0);
    }
}
