# sweep

sweep is a Windows 11 tool that reclaims disk space and reports leftover processes on machines running many AI coding agents (Claude Code, Codex, Cursor) and developer tools. It only calls an item safe after checking that nothing would be lost, never deletes your files directly, and writes every action to a local journal.

It comes as a command-line program (`sweep.exe`) and a desktop app that sits in the tray. Releases, when available, are on the [GitHub releases page](https://github.com/jrmy-dev/sweep/releases): a zip with the CLI and an installer for the desktop app. The binaries are not code-signed yet, so Windows SmartScreen will warn on first run. You can also [build from source](#build-from-source).

```text
PS C:\Users\dev> sweep scan
≤  43.2 GB  safe    uv cache  —  Prune drops unused entries; files hard-linked into environments free nothing
                    C:\Users\dev\AppData\Local\uv\cache
≤  36.5 GB  review  Docker data disk  —  Virtual disk never shrinks on its own; compacting it stops Docker and its containers meanwhile, and asks for administrator rights
                    C:\Users\dev\AppData\Local\Docker\wsl\disk
   22.7 GB  review  Android emulator images  —  Each virtual device holds several GB
                    C:\Users\dev\.android\avd
    3.1 GB  keep    Worktree api-fix-auth (api)  —  A live Claude Code session is running in c:/users/dev/code/api-fix-auth
                    C:/Users/dev/code/api-fix-auth
≤   2.6 GB  review  Temp files  —  Extracted files keep their archive dates, and installers and agent scratch folders live here
                    C:\Users\dev\AppData\Local\Temp
    1.4 GB  safe    Worktree tidy-logs (api)  —  Agent worktree: clean, commits preserved elsewhere, unused and idle past the minimum age
                    C:/Users/dev/.cursor/worktrees/api/tidy-logs

safe 44.6 GB · review 61.8 GB · keep 3.1 GB · scanned 2026-12-08 16:02Z in 38.4 s
```

`≤` marks an upper bound: a prune only drops entries nothing references, so the amount actually freed is measured afterwards and is often lower. For uv and pnpm it can be far lower: both hard-link cache files into your environments and projects, and a file that is still linked elsewhere frees no space when its cache entry goes.

## How verdicts work

Every candidate gets one verdict:

| Verdict | Meaning |
| --- | --- |
| `safe` | Every deterministic check passed. Cleaned by `sweep clean --apply`, and by the background loop if you opted that rule in. |
| `review` | A person has to decide. Cleaned only when its exact label is given with `--approve`, and only if sweep has an action for it. Many review items carry a manual hint instead of an action and cannot be approved. |
| `keep` | Not touched. Listed so you can see why. No flag overrides it. |

Only three things can be `safe` today: the uv cache and the pnpm store (their cleaners drop only unreferenced entries), and an agent worktree that passes every gate below. Everything else waits for a person.

### Worktree gates

A linked git worktree goes through these gates in order. A gate that cannot run yields `review`, never `safe`: that covers an unreadable git directory, git status or commit comparison, which are checked between the gates listed here. All gates run again immediately before a removal, because sessions start and files change between a scan and an action.

| # | Gate | If it trips |
| --- | --- | --- |
| 1 | Worktree is locked by git | `keep` |
| 2 | A live Claude Code session is running in it, or in a folder containing it (see below) | `keep` |
| 3 | Any running process has its working directory inside it | `keep` |
| 4 | A rebase, merge, cherry-pick, revert or bisect is in progress | `keep` |
| 5 | Uncommitted or untracked files exist | `keep` |
| 6 | Commits exist on no remote and on no other local branch, unless the branch was squash-merged into the default branch (see below) | `keep` |
| 7 | Ignored files a build cannot recreate (for example `.env`, a local database) | `review`, manual only |
| 8 | Session registry or process working directories could not be read | `review`, manual only |
| 9 | Not inside an agent-managed worktree folder (Claude Code, Codex, Cursor, opencode, or a `<repo>.worktrees` folder next to the repository) | `review` |
| 10 | Active within `worktree_min_age_days` | `review` |
|   | All ten pass | `safe` |

For a worktree inside its repository, only folders up to the repository's root count for gate 2: a session opened above it, such as in the home folder, does not trip it. For a worktree kept outside the repository (in `~/.claude-worktrees` or `~/.codex/worktrees`, for example), any folder containing it counts.

A squash-merge PR leaves the branch's own commits on no other ref, so gate 6 also accepts a branch whose whole change is already in the default branch (the target of `origin/HEAD`, local `main` or `master`, or the remote branch they track). sweep proves it by comparing trees, without writing anything: some commit of the default branch since the merge base must have every file the branch changed exactly as the branch has it, content and mode, among the last 1000 that touch those files. It works on whole files: if the default branch changed one of those files before the squash landed, the worktree stays `keep`. So does a detached HEAD, a branch with several merge bases or with no net change, and any git error.

Gate 7 is stricter than an ordinary review. `git worktree remove` deletes ignored files, and they have no other copy and no undo, so sweep never removes such a worktree itself, approved or not. The same applies when git status could not be read. The candidate lists the files and the command to run by hand once you have saved what you need.

Gate 8, and any git state that cannot be read (the worktree's git directory, or the comparison of its commits with other branches), is also a `review` with no action to approve: the candidate says to scan again once the check can run, or gives the command to run by hand. Every gate runs again right before a removal, and an approval covers only gates 9 and 10, the reviews you could see and accept: if the recheck lands anywhere else, the worktree is kept, approved or not.

Ignored directories that a build or install recreates (`node_modules`, `target`, `dist`, `build`, `.venv` and similar, at the top level of the worktree) do not count against gate 7. Deeper in the tree, as in a monorepo package, such a directory only counts when the folder holding it has the project file that explains it (`package.json` for `node_modules`, `Cargo.toml` for `target`, ...); `dist` and `coverage` there always count. Any `__pycache__` folder is recreated, at any depth. An ignored file or folder that the main worktree holds at the same path with identical content (a copied `.env` or `.claude/settings.local.json`, for example) does not count either: removing the worktree loses nothing. Files over 64 MiB, and files or folders that are themselves links, are never compared, so they still count.

### Build output gates

Git-ignored build and dependency folders (`node_modules`, `.next`, `.turbo`, `target`, `.venv`, `__pycache__`, `.gradle`, `build`, .NET `bin` and `obj`, and similar) are looked for in each repository's root and its direct sub-folders, next to the project file that explains them (`package.json`, `Cargo.toml`, `pyproject.toml`, ...). `dist` is left out because it is sometimes committed. Such a folder is always `review`, never `safe`: sweep moves one only when you approved its exact label, and then moves it to the quarantine as a single item.

| # | Gate |
| --- | --- |
| 1 | It is a plain directory, not a link or a junction |
| 2 | It is a build or dependency folder of a project in a repository found under the repository roots; sub-folders with their own `.git` (submodules, nested repositories, worktrees) are not looked into |
| 3 | Nothing inside it was modified in the last 24 hours, since a build may be running |
| 4 | Git reports it as ignored; a folder holding a file added with `git add -f` is not |
| 5 | The repository had no commit and no change to its `HEAD` or index for 30 days |
| 6 | No live Claude Code session runs in the repository, and no running process has its working directory inside it; a session opened in a folder above the repository does not count |

Gates 1, 2 and 4 to 6 decide whether the folder is listed at all. All six run immediately before the move, and only a clean pass lets it happen: a gate that trips, or that cannot run (git fails, the session registry or the process list cannot be read), leaves the folder in place and journals the reason.

The move is a rename. It fails, is journaled as failed and leaves the folder where it was when a file inside is held open or when the repository is not on the same volume as the state directory. `sweep undo <run-id>` puts the folder back as it was; if its repository has been deleted in the meantime, the folder stays in quarantine and the failure says so.

Moving a folder to quarantine frees nothing by itself: the space is released when the run is purged, at the end of `quarantine_days` or at once with `sweep purge --run <run-id>`. The size shown is the folder's apparent size. Files that are hard-linked elsewhere, as pnpm does from its store into `node_modules`, release their space only once the last link is gone, for example after `pnpm store prune`.

### What is detected

| Group | Items | Verdict |
| --- | --- | --- |
| Caches with a pruning cleaner | uv cache, pnpm store | `safe`, through `uv cache prune` and `pnpm store prune` |
| Caches with a full-wipe cleaner | npm cache, pip cache | `review`, approvable (a full wipe can break a running install) |
| Other tool caches | Gradle, Cargo registry, JetBrains, Playwright and Puppeteer browsers, Hugging Face and Ollama models, Bun, NuGet, Go build cache, Android emulator and system images | `review`, manual hint only |
| Docker | Unused images, build cache | `review`, approvable, through `docker image prune --all` and `docker builder prune`, always on Docker Desktop's own engine. Containers and volumes are never touched, and sweep never runs `docker system prune`. Only listed while Docker is running; the space stays inside the data disk until that disk is compacted |
| Virtual disks | Docker data disk | `review`, approvable from a run you start yourself, never in the background: see [Compacting Docker's data disk](#compacting-dockers-data-disk) |
| Virtual disks | WSL distribution disks | `review`, manual hint only |
| Agent data | Claude Code session history and regenerable data folders, Codex session history, claude-mem database | `review`, manual hint only; memory folders are never counted |
| Editor state | VS Code and Cursor workspace storage untouched for 30 days | `review`, manual hint only |
| Temp | Temp entries older than `temp_min_age_days` | `review`, approvable (moved to quarantine) |
| Temp | Crash dumps | `review`, manual hint only |
| Worktrees | Linked worktrees of repositories found under the repository roots | by the gates above |
| Build output | Git-ignored build and dependency folders in repositories with no git activity for 30 days, no live session and no process working in them | `review`, approvable (moved to quarantine as one item, by the gates above) |

Repositories are searched one level deep in `Documents\Github`, `source\repos`, `code`, `dev` and `projects` under your home directory, plus any folder listed in `SWEEP_REPO_ROOTS` (semicolon-separated).

## Commands

| Command | What it does |
| --- | --- |
| `sweep scan [--json] [--fresh]` | Lists candidates. Read-only. Reuses a report younger than 15 minutes unless `--fresh` is given. |
| `sweep clean [--apply] [--approve <LABEL>]...` | Plans the cleaning of every `safe` candidate, plus the `review` candidates named with `--approve`. Dry run unless `--apply` is given. Always rescans first. |
| `sweep history [--json] [-l, --limit <N>]` | Shows the journal, manual and automatic runs alike. Default limit 50. |
| `sweep undo <RUN_ID>` | Puts back everything a run moved to quarantine. |
| `sweep purge [--days <N>]` | Permanently deletes quarantined items older than N days (default: `quarantine_days`). This is what frees their space. |
| `sweep purge --run <RUN_ID>` | Permanently deletes one quarantine run now, whatever its age. Cannot be combined with `--days`. |
| `sweep ps [--json]` | Lists agent processes whose launcher is gone, with the memory they hold. Read-only. |
| `sweep daemon [--once]` | Background loop in a console: scans on an interval, cleans opted-in safe items if `auto_clean` is on, expires the quarantine. |
| `sweep mcp` | Serves read-only tools to an AI agent over MCP (stdio). See [Agent integration](#agent-integration). |
| `sweep hook` | Prints a low-disk warning for a Claude Code SessionStart hook, and nothing when space is fine. Read-only. |
| `sweep session-end` | For a Claude Code SessionEnd hook: removes the ended session's worktree in the background if every gate passes. See [Agent integration](#agent-integration). |
| `sweep install` | Prints the commands that register the MCP server and the session hook. Changes nothing. |
| `sweep config` | Prints the path of the settings file and the settings in use. |

`--approve` takes the whole label exactly as the scan prints it, case-insensitively: `--approve "npm cache"`. A build folder is labelled with its name and its project, as in `--approve "node_modules (web-app)"` or `--approve "target (mono/api)"`; when two candidates would share a label, the path is appended to both. A fragment matches nothing. The dry run ends with the list of review candidates that can be approved, each with the flag to copy. `keep` candidates and candidates with only a manual hint are never included, whatever is passed.

## Compacting Docker's data disk

Docker Desktop keeps images, containers and volumes in one virtual disk, `docker_data.vhdx`. The file grows when needed and never shrinks: what `docker image prune` frees stays inside it until the disk is compacted. Compacting is the only thing sweep does that needs administrator rights, so it only happens when you approve `Docker data disk` in a run you started yourself (`sweep clean --apply --approve "Docker data disk"`, or the app). The background loop never does it.

What happens, in order:

1. Docker Desktop is stopped with `docker desktop stop`, and with it every running container.
2. sweep waits until nothing has the disk open. If another WSL distribution keeps it open, the run fails and says so; sweep never runs `wsl --shutdown` for you.
3. Windows asks for administrator rights, for `cmd.exe` (Windows Command Processor). It runs two `diskpart` commands, `select vdisk` and `compact vdisk`, on that one file. The commands are fixed in the command line: there is no script file that another program could change.
4. Docker Desktop is started again, whether the compaction worked, failed or was declined.
5. The containers that were running are started again. Docker itself only brings back those with a restart policy; set `restart_containers = false` to leave the others stopped.

The journal records what the file actually lost. To do it by hand instead: quit Docker Desktop, run `wsl --shutdown`, then in an administrator terminal start `diskpart` and enter `select vdisk file="%LOCALAPPDATA%\Docker\wsl\disk\docker_data.vhdx"` with the path written out in full, then `compact vdisk`.

## Desktop app

The desktop app shows the same scan, the journal, the quarantine and the settings, and it is what runs sweep in the background:

- **Tray.** Closing the window leaves the app in the tray. Left-click the icon to reopen the window; the menu has Open and Quit. Only one instance runs: starting the app again brings up the existing window.
- **Background loop.** While the app runs, it scans every `scan_interval_minutes`, cleans opted-in safe items if automatic cleaning is on, and expires the quarantine. No console window is opened. `sweep daemon` is the console equivalent; run one or the other, since they share a lock.
- **Start with Windows.** A switch in Settings adds a per-user value named `Sweep` under `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`. At sign-in the app then starts with `--background`: in the tray, with no window. Turning the switch off removes the value. No elevation is needed.
- **Quarantine.** The Quarantine screen lists every run with what it holds and when it expires. Restore puts a run back; Delete now permanently deletes it and frees its space at once, after a second click on the same button.
- **Low disk space.** There is no pop-up notification. When free space on the volume holding your user profile is under `alert_free_gb`, the tray tooltip says so and the free-space figure in the app sidebar is highlighted.
- **Languages.** The interface ships in English, French, Spanish, German, Portuguese, Italian, Japanese and Simplified Chinese. The language is picked from the system's preferred languages at launch and can be changed in Settings. Verdict reasons, manual hints and the reasons in the process list show in the app's language. The command line, the journal (including the result details on the History screen) and the MCP tools stay in English, and a scan saved by an older version of sweep shows its reasons in English until the next scan.

## Agent integration

Each piece is optional and inactive until you register it. `sweep install` prints the exact lines for your install path and changes nothing itself.

**MCP server.** `sweep mcp` speaks MCP over stdio and exposes four tools, all read-only. An agent can look; only a person, the background loop or the opt-in session end hook below can clean.

| Tool | Returns |
| --- | --- |
| `disk_status` | Free and total space on the main volume, the safe and review totals of the last scan, and its age. |
| `cleanup_candidates` | The last saved scan: label, path, size, verdict, reason and action of each candidate. |
| `cleanup_history` | The 50 most recent journal entries, newest first. |
| `leftover_processes` | Agent runtime processes whose launcher is gone: pid, name, memory, age, and a shortened command (the program and its script name, no arguments, no working directory). |

The tools never start a scan; they read the report the CLI or the background loop last saved. To register it with Claude Code:

```powershell
claude mcp add sweep -- "C:\path\to\sweep.exe" mcp
```

Whatever these tools return ends up in the agent's context, and so with that agent's provider. See [PRIVACY.md](PRIVACY.md).

**Session hook.** `sweep hook` is meant for a Claude Code `SessionStart` hook. When free space is under `alert_free_gb` it prints one line telling the agent that space is low, to avoid creating large caches or extra worktrees, and to mention `sweep clean` to you. Otherwise it prints nothing. It does not scan, clean or write anything, and any error reads as "nothing to say" so it cannot break a session start.

**Worktree removal at session end.** `sweep session-end` is meant for a Claude Code `SessionEnd` hook. Unlike everything else in this section it changes the disk, so add it only if you want sessions to tidy up after themselves. When the session really ends (reason `prompt_input_exit` or `logout`; not `clear`, `resume`, or `other`, which may be a session that will be resumed) and the folder it was started in (`CLAUDE_PROJECT_DIR`, not wherever it moved to since) is inside a linked worktree of a repository under your configured roots, it starts a background process and returns at once. That process waits up to two minutes for the session and its processes to leave the worktree, then removes it through the same path as `sweep clean --apply`: every gate runs again except the age gate, which the session's end replaces, the removal is journaled with the trigger `session`, and the branch is kept. A worktree that is dirty, holds commits found nowhere else, or is still in use stays, and the journal says why. It prints nothing and any error is silent. Whether Claude Code runs the hook when a desktop session is closed or archived depends on Claude Code.

## Configuration

Settings live in `config.toml` in the state directory, `%LOCALAPPDATA%\sweep` by default. `sweep config` prints the path and the values in use, and the app's Settings screen edits the same file. Missing keys fall back to their defaults, and out-of-range values are clamped when the file is read.

| Key | Default | Range | Meaning |
| --- | --- | --- | --- |
| `auto_clean` | `false` | | When false the background loop only scans, reports and expires the quarantine. |
| `auto_clean_rules` | `[]` | | Rules the background loop may clean. See below. Ignored by manual runs. |
| `max_auto_bytes_per_tick_gb` | `20` | 0 to 1,000,000 | Most one background pass may remove as worktrees or move to quarantine. |
| `scan_interval_minutes` | `30` | 5 to 10,080 (one week) | Time between background passes. |
| `quarantine_days` | `7` | 1 to 3,650 | How long quarantined items stay restorable. |
| `alert_free_gb` | `50` | 0 to 1,000,000 | Below this much free space the low-space warning shows. |
| `force_free_gb` | `25` | 0 to 1,000,000 | Below this much free space, and only with `auto_clean` on, the oldest quarantine runs are purged early. |
| `worktree_min_age_days` | `3` | 1 to 3,650 | A worktree active more recently is never `safe`. |
| `temp_min_age_days` | `7` | 1 to 3,650 | Age after which temp entries are counted. |
| `transcript_min_age_days` | `14` | 1 to 3,650 | Age after which session history is counted. |
| `restart_containers` | `true` | | After Docker's data disk is compacted, start again the containers that were running before it. |
| `ai_review` | `false` | | Desktop app only. Shows an "Ask Claude" button on the review items; the API key itself is kept in Windows Credential Manager, not here. See [PRIVACY.md](PRIVACY.md). |

### Automatic cleaning

`auto_clean = true` alone cleans nothing. Each rule is opted in by name in `auto_clean_rules`, and only candidates with a `safe` verdict are ever taken:

| Rule | What it enables |
| --- | --- |
| `"uv cache"` | `uv cache prune` |
| `"pnpm store"` | `pnpm store prune` |
| `"Agent worktrees"` | Every agent worktree with a `safe` verdict. Worktree labels differ per worktree, so they are enabled as a class. |

A rule name is a candidate's exact label, case-sensitive here. Listing the label of a `review` candidate has no effect: the background loop never cleans one.

```toml
auto_clean = true
auto_clean_rules = ["uv cache", "pnpm store", "Agent worktrees"]
```

`max_auto_bytes_per_tick_gb` is a budget per pass. A worktree, or an item bound for quarantine, that is larger than what is left of the budget is skipped and journaled once. Tool cleaners are not held back by it: a prune is all or nothing and only drops what nothing references. What a prune frees is still counted against the rest of the pass.

Environment variables:

| Variable | Meaning |
| --- | --- |
| `SWEEP_STATE_DIR` | Overrides the state directory. |
| `SWEEP_REPO_ROOTS` | Extra folders to search for repositories, separated by `;`. |

Cache locations follow the tools' own overrides where they exist (`UV_CACHE_DIR`, `PIP_CACHE_DIR`, `NPM_CONFIG_CACHE`, `CARGO_HOME`, `GRADLE_USER_HOME`).

## Safety model

- **No direct deletion of your files.** An item is reclaimed in one of three ways: the owning tool's own cleaner (for example `uv cache prune`), `git worktree remove` without `--force`, or a move into the quarantine. Many candidates have no action at all, only a hint telling you how to do it yourself.
- **Quarantine is reversible, until it is purged.** Quarantined items stay on disk and can be restored with `sweep undo <run-id>` for `quarantine_days`. A run whose purge failed or was interrupted is the exception: part of an item may already be gone, so it stays in quarantine and is no longer restored. The background loop purges runs past that age whether or not `auto_clean` is on. Purging is the only permanent deletion sweep performs on your files. You can purge one run earlier yourself, with `sweep purge --run <run-id>` or Delete now in the app.
- **Early release needs automatic cleaning.** Only with `auto_clean` on, if free space on the quarantine's volume drops under `force_free_gb`, the background loop purges the oldest runs early, one at a time and only until the threshold is met. Runs younger than one hour are never purged this way.
- **Not everything can be undone.** A tool cleaner's work is not restorable (the cache refills on demand). A removed worktree is not restorable either: its branch is left in place, and the branch and commit are recorded in the journal so it can be recreated.
- **Everything is journaled, before and after.** Each action is appended to the journal and synced to disk as an intent before the disk is touched, then again with its result. Skips and failures are recorded with their reason.
- **Automatic cleaning is off by default and opt-in per rule.** It only ever takes `safe` items of the rules you listed, and worktree removals and quarantine moves are capped per pass.
- **Approvals are exact.** `--approve` needs the whole label of a `review` candidate that has an action. For a worktree, the approval covers the `review` verdict you saw: if the recheck before removal finds it has turned `keep`, it is spared. For a build folder the approval holds only while every gate still passes at the moment of the move, and a gate that cannot run counts as tripped.
- **Cleaners run defensively.** A tool's cleaner is resolved on absolute `PATH` entries only, skipped while that tool or one of its launchers is running (except uv, whose own prune waits for its other processes), run at most once per 24 hours, and killed after 10 minutes.
- **Links are not followed.** A link or junction is never measured through, and never moved on its own: a build folder that is itself one is not a candidate. Links inside a folder that is moved go with it, untouched.
- **One run at a time.** A lock file prevents the background loop and a manual run from acting on the same items.
- **Agents can look, not clean.** The MCP tools and the session hook are read-only. The one exception is the opt-in `SessionEnd` hook, which only removes the worktree of the session that ended, through the same gates and journal as a manual clean; nothing an agent says can widen it.
- **Processes are only listed.** `sweep ps` never ends a process.
- **Local by default.** No telemetry, no account. The only network call is the optional second opinion from Claude in the desktop app: off by default, your own API key, sent only when you press "Ask Claude", metadata only, and advice only (it never changes a verdict or what is cleaned). See [PRIVACY.md](PRIVACY.md).

## Build from source

Requirements: a recent stable Rust toolchain and Git on your `PATH`.

```powershell
git clone https://github.com/jrmy-dev/sweep.git
cd sweep
cargo build --release
.\target\release\sweep.exe scan
.\target\release\sweep.exe clean            # dry run
.\target\release\sweep.exe clean --apply
```

The desktop app (Tauri and Svelte) lives in `app/` and additionally needs Node.js and pnpm:

```powershell
cd app
pnpm install
pnpm tauri build
```

Run the tests with `cargo test`.

## Roadmap

Planned and not implemented yet:

- Code-signed release binaries
- winget and Scoop packages

## How it compares

Several good tools already reclaim developer disk space. [kondo](https://github.com/tbillington/kondo) and [npkill](https://github.com/voidcosmos/npkill) find and remove build and dependency folders across projects, and [WizTree](https://diskanalyzer.com/) shows where space went on a whole drive. None of them is aware of git state, so they cannot tell you whether a worktree holds a commit that exists nowhere else or whether a session is running inside it; that question is what sweep is built around. yardmaster is the closest in spirit and is a broader dashboard for agent worktrees. sweep is narrower: Windows only, verdicts first, and no deletion without a journal entry. If one of those tools already fits your workflow, keep using it.

## Licence

Licensed under either of

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE))
- MIT license ([LICENSE-MIT](LICENSE-MIT))

at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in this work by you, as defined in the Apache-2.0 licence, shall be dual licensed as above, without any additional terms or conditions.
