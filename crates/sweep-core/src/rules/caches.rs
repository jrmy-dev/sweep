use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use rayon::prelude::*;

use crate::candidate::{Action, Candidate, Kind, Text, Verdict};
use crate::size::{dir_size, is_tree_older, stale_children_size, stale_files_size};
use crate::ScanConfig;

/// Editors never clean the storage of workspaces that were deleted or renamed.
const WORKSPACE_STORAGE_MIN_AGE: Duration = Duration::from_secs(30 * 86_400);

enum Measure {
    Whole,
    File,
    StaleChildren(Duration),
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

/// `env` resolves a directory override; injected so tests never mutate the process environment.
fn rules(c: &ScanConfig, env: &dyn Fn(&str) -> Option<PathBuf>) -> Vec<Rule> {
    let (home, local, roaming) = (&c.home, &c.local_app_data, &c.roaming_app_data);
    let cargo_home = env("CARGO_HOME").unwrap_or_else(|| home.join(".cargo"));
    let gradle_home = env("GRADLE_USER_HOME").unwrap_or_else(|| home.join(".gradle"));
    let npm_cache = env("NPM_CONFIG_CACHE").or_else(|| env("npm_config_cache")).unwrap_or_else(|| local.join("npm-cache"));

    let mut rules = vec![
        rule(
            Kind::ToolCache,
            "uv cache",
            "uv",
            env("UV_CACHE_DIR").unwrap_or_else(|| local.join("uv/cache")),
            false,
            Verdict::Safe,
            "Prune drops unused entries; files hard-linked into environments free nothing",
            run("uv", &["cache", "prune"]),
        ),
        rule(
            Kind::ToolCache,
            "npm cache",
            "npm",
            npm_cache,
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
            local.join("pnpm/store"),
            false,
            Verdict::Safe,
            "Prune drops unlinked packages; files hard-linked into projects free nothing",
            run("pnpm", &["store", "prune"]),
        ),
        rule(
            Kind::ToolCache,
            "pip cache",
            "pip",
            env("PIP_CACHE_DIR").unwrap_or_else(|| local.join("pip/cache")),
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
            local.join("JetBrains"),
            false,
            Verdict::Review,
            "Includes caches of IDE versions that may be uninstalled",
            manual("Remove folders of IDE versions no longer installed"),
        ),
        review(
            Kind::ToolCache,
            "Playwright browsers",
            "playwright",
            local.join("ms-playwright"),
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
            home.join(".cache/huggingface/hub"),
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
            local.join("go-build"),
            "Regenerable, the next Go builds start cold",
            "Run `go clean -cache`",
        ),
        review(
            Kind::Temp,
            "Crash dumps",
            "crash_dumps",
            local.join("CrashDumps"),
            "Memory dumps of crashed programs, only useful for debugging those crashes",
            "Delete the `.dmp` files once no crash is being investigated",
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
            local.join("Android/Sdk/system-images"),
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
        Rule {
            kind: Kind::Temp,
            label: "Temp files".into(),
            key: "temp",
            path: local.join("Temp"),
            measure: Measure::StaleChildren(c.temp_min_age),
            exact: false,
            verdict: Verdict::Review,
            reason: "Extracted files keep their archive dates, and installers and agent scratch folders live here",
            action: Action::QuarantineStaleChildren { min_age_secs: c.temp_min_age.as_secs() },
        },
    ];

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
    rules.extend(wsl_disks(local).map(|(distro, path)| Rule {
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
fn wsl_disks(local: &Path) -> impl Iterator<Item = (String, PathBuf)> {
    fs::read_dir(local.join("Packages")).into_iter().flatten().flatten().filter_map(|package| {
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
    rules(config, &env_dir)
        .into_par_iter()
        .filter(|r| r.path.exists())
        .map(|r| {
            let bytes = match r.measure {
                Measure::Whole => dir_size(&r.path),
                Measure::File => fs::metadata(&r.path).map_or(0, |m| m.len()),
                Measure::StaleChildren(age) => stale_children_size(&r.path, age),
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

        let found = scan(&fx.config());
        let history = found.iter().find(|c| c.label == "Claude Code session history").unwrap();
        assert_eq!(history.bytes, 120);
        assert!(history.reason.contains("memory"));
        // A quarantine action here would move whole project folders, memory included.
        assert!(matches!(history.action, Action::Manual { .. }));
        assert!(fx.0.join("home/.claude/projects/proj/memory/MEMORY.md").exists());
    }

    #[test]
    fn full_wipes_and_temp_are_never_safe() {
        let fx = Scratch::new("verdicts");
        let verdict = |label: &str| rules(&fx.config(), &no_env).into_iter().find(|r| r.label == label).unwrap().verdict;
        for label in ["npm cache", "pip cache", "Temp files"] {
            assert_eq!(verdict(label), Verdict::Review, "{label}");
        }
        for label in ["uv cache", "pnpm store"] {
            assert_eq!(verdict(label), Verdict::Safe, "{label}");
        }
    }

    #[test]
    fn folders_the_action_only_partly_empties_are_not_exact() {
        let fx = Scratch::new("exact");
        let rules = rules(&fx.config(), &no_env);
        for label in ["npm cache", "Cargo registry"] {
            assert!(!rules.iter().find(|r| r.label == label).unwrap().exact, "{label}");
        }
    }

    #[test]
    fn env_overrides_move_cache_locations() {
        let fx = Scratch::new("env");
        let env = |name: &str| {
            ["UV_CACHE_DIR", "npm_config_cache", "CARGO_HOME", "GRADLE_USER_HOME", "PIP_CACHE_DIR"]
                .contains(&name)
                .then(|| PathBuf::from("X:/").join(name))
        };
        let rules = rules(&fx.config(), &env);
        let path = |label: &str| rules.iter().find(|r| r.label == label).unwrap().path.clone();
        assert_eq!(path("uv cache"), PathBuf::from("X:/UV_CACHE_DIR"));
        assert_eq!(path("npm cache"), PathBuf::from("X:/npm_config_cache"));
        assert_eq!(path("pip cache"), PathBuf::from("X:/PIP_CACHE_DIR"));
        assert_eq!(path("Cargo registry"), PathBuf::from("X:/CARGO_HOME/registry"));
        assert_eq!(path("Gradle caches"), PathBuf::from("X:/GRADLE_USER_HOME/caches"));
    }

    #[test]
    fn wsl_disk_is_measured_as_a_file() {
        let fx = Scratch::new("wsl");
        fx.write("local/Packages/Distro_abc/LocalState/ext4.vhdx", 77);
        fx.write("roaming/Code/User/workspaceStorage/old/state.vscdb", 5);
        let found = scan(&fx.config());
        let disk = found.iter().find(|c| c.label == "WSL disk (Distro_abc)").unwrap();
        assert_eq!((disk.kind, disk.bytes), (Kind::VirtualDisk, 77));
        // Freshly written storage is younger than the fixed 30-day threshold.
        assert_eq!(found.iter().find(|c| c.label == "VS Code workspace storage").unwrap().bytes, 0);
    }
}
