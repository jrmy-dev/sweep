# sweep

[![CI](https://github.com/jrmy-dev/sweep/actions/workflows/ci.yml/badge.svg)](https://github.com/jrmy-dev/sweep/actions/workflows/ci.yml)
[![Latest release](https://img.shields.io/github/v/release/jrmy-dev/sweep?sort=semver)](https://github.com/jrmy-dev/sweep/releases)
[![License: MIT OR Apache-2.0](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue)](#licence)

Reclaim the disk space your coding agents leave behind: stale worktrees, build folders and tool caches, checked against git state and live sessions before anything is touched.

sweep runs on Windows 11, macOS and Linux, as a command-line program (`sweep`, `sweep.exe` on Windows) and a desktop app that sits in the tray, or the menu bar on macOS. It only calls an item safe after checking that nothing would be lost, never deletes your files directly, and writes every action to a local journal.

Website: [sweep.byjrmy.dev](https://sweep.byjrmy.dev) · **[Download the latest release](https://github.com/jrmy-dev/sweep/releases/latest)**

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="site/shots/candidates-dark.webp">
    <img src="site/shots/candidates-light.webp" alt="The Candidates screen of the desktop app: two safe caches selected, and review items such as Docker images and a stale build folder, each with the reason for its verdict and its size" width="900">
  </picture>
</p>

## Why sweep?

AI coding agents create worktrees, fill package caches and leave build folders and processes behind, many times a day. Deleting them blindly can lose work; leaving them fills the disk. sweep sits in between:

- **Verdicts before actions.** Every candidate is `safe`, `review` or `keep`, with a one-sentence reason. Only a deterministic check can make something `safe`.
- **Git and session aware.** A worktree with uncommitted files, commits found nowhere else, a running process or a live Claude Code session in it is kept, and every check runs again right before a removal.
- **Nothing deleted directly.** sweep uses the tool's own cleaner, `git worktree remove` without `--force`, or a move into a quarantine you can restore with `sweep undo`.
- **A journal of everything.** Each action is written before the disk is touched and again with its result, skips and failures included.
- **Agents can look, not clean.** A read-only MCP server lets your agent see disk state; an opt-in Claude Code hook tidies up the worktree of a session that ended, through the same gates.
- **Local.** No account, no telemetry; the CLI makes no network call.

## A scan

A scan on Windows:

```text
PS C:\Users\dev> sweep scan
≤  43.2 GB  safe    uv cache  —  Prune drops unused entries; files hard-linked into environments free nothing
                    C:\Users\dev\AppData\Local\uv\cache
≤  36.5 GB  review  Docker data disk  —  Virtual disk never shrinks on its own, and compacting only hands back what was already freed inside it; it stops Docker and its containers meanwhile, and asks for administrator rights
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

## Quick start

Install the desktop app, or put the CLI on your `PATH` (see [Install](#install)), then:

```sh
sweep scan                               # list candidates, read-only
sweep clean                              # dry run: what would be cleaned, and the review items you can approve
sweep clean --apply                      # clean the safe items
sweep clean --apply --approve "npm cache"   # also clean one review item, by its exact label
sweep history                            # what was done, and the run ids
sweep undo <RUN_ID>                      # put back what a run moved to quarantine
```

The desktop app shows the same scan with check boxes, and can run the safe rules you opt into in the background.

## How it compares

Several good tools already reclaim developer disk space. [kondo](https://github.com/tbillington/kondo) and [npkill](https://github.com/voidcosmos/npkill) find and remove build and dependency folders across projects, and [WizTree](https://diskanalyzer.com/) shows where space went on a whole drive. None of them is aware of git state, so they cannot tell you whether a worktree holds a commit that exists nowhere else or whether a session is running inside it; that question is what sweep is built around: verdicts first, and no deletion without a journal entry. If one of those tools already fits your workflow, keep using it.

## Install

| | Windows | macOS | Linux |
| --- | --- | --- | --- |
| Supported | Windows 11, x86_64 | macOS 11 or later, one universal build for Apple silicon and Intel | x86_64 with glibc 2.35 or later (Ubuntu 22.04 and newer distributions) |
| Desktop app | NSIS installer (`.exe`) | `.dmg` | AppImage, `.deb`, `.rpm` |
| CLI | `.zip` | `.tar.gz` | `.tar.gz` |

Linux on arm64 has no release build yet; [build from source](#build-from-source) there.

On Windows the desktop app is also a winget package: `winget install jrmy-dev.Sweep`. A new version reaches winget once its moderators approve it, usually a day or more after the release.

The installers and binaries are not code-signed yet, so each system warns the first time you start them:

- **Windows.** SmartScreen shows "Windows protected your PC". Click More info, then Run anyway.
- **macOS.** Open the `.dmg` and drag Sweep into Applications. The first launch is blocked because the app is not notarized. Open System Settings, then Privacy & Security, find the message about Sweep and click Open Anyway. On macOS 15 a right-click and Open no longer gets past this. From a terminal you can instead run `xattr -dr com.apple.quarantine /Applications/Sweep.app`. Keep the app in Applications: "Open at login" refuses a copy run from the disk image, or one that macOS runs from a temporary location (App Translocation).
- **Linux.** Make the AppImage executable with `chmod +x` on the downloaded file, then run it. The `.deb` and `.rpm` install with your package manager, for example `sudo apt install ./<file>.deb` or `sudo dnf install ./<file>.rpm`.

The CLI archive holds `sweep` (or `sweep.exe`), the licences and this README; put the binary in a folder on your `PATH`. Each archive has a `.sha256` file next to it that `sha256sum -c` accepts (`shasum -a 256 -c` on macOS). On macOS, if a browser downloaded the archive, clear the quarantine flag before the first run with `xattr -d com.apple.quarantine sweep`.

### Uninstall

First restore anything you still want from the quarantine with `sweep undo <run-id>`, or free it with `sweep purge --run <run-id>`. In the app, turn off the start at login switch, then quit it from its tray menu. Then:

- **Windows.** Uninstall Sweep from Settings, then Apps, then Installed apps (Apps & features on older builds).
- **macOS.** Drag Sweep out of `/Applications` to the Bin.
- **Linux.** Remove the package with `sudo apt remove sweep` or `sudo dnf remove sweep`, or delete the AppImage.
- **CLI.** Delete the `sweep` binary (`sweep.exe` on Windows) from the folder you put it in.

The state directory, the start at login entry, a saved API key and the app's WebView data stay behind until you delete them: [PRIVACY.md](PRIVACY.md#deleting-everything) lists each one.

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

<details>
<summary>How gates 2, 6, 7 and 8 decide, in detail</summary>

For a worktree inside its repository, only folders up to the repository's root count for gate 2: a session opened above it, such as in the home folder, does not trip it. For a worktree kept outside the repository (in `~/.claude-worktrees` or `~/.codex/worktrees`, for example), any folder containing it counts.

A squash-merge PR leaves the branch's own commits on no other ref, so gate 6 also accepts a branch whose whole change is already in the default branch (the target of `origin/HEAD`, local `main` or `master`, or the remote branch they track). sweep proves it by comparing trees, without writing anything: some commit of the default branch since the merge base must have every file the branch changed exactly as the branch has it, content and mode, among the last 1000 that touch those files. It works on whole files: if the default branch changed one of those files before the squash landed, the worktree stays `keep`. So does a detached HEAD, a branch with several merge bases or with no net change, and any git error.

Gate 7 is stricter than an ordinary review. `git worktree remove` deletes ignored files, and they have no other copy and no undo, so sweep never removes such a worktree itself, approved or not. The same applies when git status could not be read. The candidate lists the files and the command to run by hand once you have saved what you need.

Gate 8, and any git state that cannot be read (the worktree's git directory, or the comparison of its commits with other branches), is also a `review` with no action to approve: the candidate says to scan again once the check can run, or gives the command to run by hand. Every gate runs again right before a removal, and an approval covers only gates 9 and 10, the reviews you could see and accept: if the recheck lands anywhere else, the worktree is kept, approved or not.

Ignored directories that a build or install recreates (`node_modules`, `target`, `dist`, `build`, `.venv` and similar, at the top level of the worktree) do not count against gate 7. Deeper in the tree, as in a monorepo package, such a directory only counts when the folder holding it has the project file that explains it (`package.json` for `node_modules`, `Cargo.toml` for `target`, ...); `dist` and `coverage` there always count. Any `__pycache__` folder is recreated, at any depth. An ignored file or folder that the main worktree holds at the same path with identical content (a copied `.env` or `.claude/settings.local.json`, for example) does not count either: removing the worktree loses nothing. Files over 64 MiB, and files or folders that are themselves links, are never compared, so they still count.

</details>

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

<details>
<summary>When the gates run, how the move works, and when space is freed</summary>

Gates 1, 2 and 4 to 6 decide whether the folder is listed at all. All six run immediately before the move, and only a clean pass lets it happen: a gate that trips, or that cannot run (git fails, the session registry or the process list cannot be read), leaves the folder in place and journals the reason.

The move is a rename, never a copy. It fails, is journaled as failed and leaves the folder where it was when the repository is not on the same disk as the state directory, and on Windows when a file inside is held open. macOS and Linux let a rename go through even while a program has a file open, so there gates 3, 5 and 6 are what keep a folder in use in place. `sweep undo <run-id>` puts the folder back as it was; if its repository has been deleted in the meantime, the folder stays in quarantine and the failure says so.

Moving a folder to quarantine frees nothing by itself: the space is released when the run is purged, at the end of `quarantine_days` (automatically only while the desktop app or `sweep daemon` runs, see [Purging without the app](#purging-without-the-app)) or at once with `sweep purge --run <run-id>`. The size shown is the folder's apparent size. Files that are hard-linked elsewhere, as pnpm does from its store into `node_modules`, release their space only once the last link is gone, for example after `pnpm store prune`.

</details>

### What is detected

| Group | Items | Verdict |
| --- | --- | --- |
| Caches with a pruning cleaner | uv cache, pnpm store | `safe`, through `uv cache prune` and `pnpm store prune` |
| Caches with a full-wipe cleaner | npm cache, pip cache | `review`, approvable (a full wipe can break a running install) |
| Caches with a full-wipe cleaner, through the tool | Bun install cache, NuGet packages, Go build cache | `review`, approvable, through `bun pm cache rm`, `dotnet nuget locals global-packages --clear` and `go clean -cache`, skipped while the tool runs |
| Caches moved to quarantine | Gradle caches (skipped while a Gradle daemon runs), Cargo registry `cache` and `src` (skipped while Cargo runs; the index stays), Playwright and Puppeteer browsers | `review`, approvable, restorable with `sweep undo` |
| Other tool caches | JetBrains, Hugging Face and Ollama models, Android emulator and system images | `review`, manual hint only: which versions or models to keep is yours to choose |
| Docker (Windows only) | Unused images, build cache | `review`, approvable, through `docker image prune --all` and `docker builder prune`, always on Docker Desktop's own engine. Containers and volumes are never touched, and sweep never runs `docker system prune`. While Docker is stopped they are listed unmeasured, and approving one in a run you start yourself starts Docker Desktop to prune it, then stops it again; the background loop never starts Docker. The space stays inside the data disk until that disk is compacted |
| Virtual disks (Windows only) | Docker data disk | `review`, approvable from a run you start yourself, never in the background: see [Compacting Docker's data disk](#compacting-dockers-data-disk) |
| Virtual disks (Windows only) | WSL distribution disks | `review`, approvable from a run you start yourself, never in the background, once you have stopped the distribution: see [Compacting a WSL disk](#compacting-a-wsl-disk) |
| Agent data | Claude Code session history (stale transcripts and their session folders), Codex session history (stale rollout files), Claude Code `debug`, `paste-cache` and `image-cache` entries older than `temp_min_age_days` | `review`, approvable (moved to quarantine); memory folders are never counted or moved |
| Agent data | Claude Code `shell-snapshots` (a running session reads its snapshot before every shell command, however old), claude-mem database | `review`, manual hint only |
| Editor state | VS Code and Cursor workspace storage untouched for 30 days | `review`, approvable (moved to quarantine), skipped while the editor runs |
| Temp (Windows only) | Temp entries older than `temp_min_age_days` | `review`, approvable (moved to quarantine) |
| Temp (Windows only) | Crash dumps in `%LOCALAPPDATA%\CrashDumps` | `review`, approvable (moved to quarantine) |
| Temp (macOS and Linux) | Claude Code temp files: session scratch folders in `/tmp/claude-<uid>` (or under `CLAUDE_CODE_TMPDIR`, and `TMPDIR` on Linux) untouched for `temp_min_age_days` | `review`, manual hint only (on Windows they are part of Temp entries) |
| Worktrees | Linked worktrees of repositories found under the repository roots | by the gates above |
| Build output | Git-ignored build and dependency folders in repositories with no git activity for 30 days, no live session and no process working in them | `review`, approvable (moved to quarantine as one item, by the gates above) |

Repositories are searched one level deep in `Documents/Github`, `source/repos`, `code`, `dev` and `projects` under your home directory, plus `src`, `git` and `workspace` on macOS and Linux and `Developer` on macOS, and any folder listed in `SWEEP_REPO_ROOTS` (separated by `;` on every system).

Why some items are Windows only, and other differences between systems, are in [Differences between systems](#differences-between-systems).

## Commands

| Command | What it does |
| --- | --- |
| `sweep scan [--json] [--fresh]` | Lists candidates. Read-only. Reuses a report younger than 15 minutes unless `--fresh` is given. |
| `sweep clean [--apply] [--approve <LABEL>]...` | Plans the cleaning of every `safe` candidate, plus the `review` candidates named with `--approve`. Dry run unless `--apply` is given. Always rescans first. |
| `sweep history [--json] [-l, --limit <N>] [--run <RUN_ID>]` | Shows the journal, manual and automatic runs alike. Default limit 50. `--run` shows only that run's entries, however old. |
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

### Purging without the app

The desktop app's background loop purges quarantine runs older than `quarantine_days`. If you only use the CLI and do not keep `sweep daemon` running, nothing does that for you, and quarantined items keep their space until you run `sweep purge`. To have it done once a day, schedule it, giving the full path to the binary.

Windows (Task Scheduler):

```powershell
schtasks /Create /SC DAILY /ST 12:00 /TN "sweep purge" /TR "C:\path\to\sweep.exe purge"
```

macOS and Linux (`crontab -e`):

```sh
0 12 * * * /path/to/sweep purge
```

`sweep purge` takes the same lock as `clean --apply` and only deletes runs past `quarantine_days`, so a missed day just means a later purge. It never purges early under disk pressure: that is part of automatic cleaning and needs the app or `sweep daemon` with `auto_clean` on.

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

```sh
claude mcp add sweep -- /path/to/sweep mcp
```

To register it with Codex CLI, which writes it to `~/.codex/config.toml`:

```powershell
codex mcp add sweep -- "C:\path\to\sweep.exe" mcp
```

```sh
codex mcp add sweep -- /path/to/sweep mcp
```

Codex can then check free space and see what is reclaimable, without being able to clean. The scan itself already covers Codex: worktrees under `~/.codex/worktrees` go through the same gates as any other, and stale rollout files in Codex's session history are listed under agent data. The session hooks below are written for Claude Code.

Whatever these tools return ends up in the agent's context, and so with that agent's provider. See [PRIVACY.md](PRIVACY.md).

The server is also listed on [Glama](https://glama.ai/mcp/servers/jrmy-dev/sweep), where you can look through its tools before installing it.

**Session hook.** `sweep hook` is meant for a Claude Code `SessionStart` hook. When free space is under `alert_free_gb` it prints one line telling the agent that space is low, to avoid creating large caches or extra worktrees, and to mention `sweep clean` to you. Otherwise it prints nothing. It does not scan, clean or write anything, and any error reads as "nothing to say" so it cannot break a session start.

**Worktree removal at session end.** `sweep session-end` is meant for a Claude Code `SessionEnd` hook. Unlike everything else in this section it changes the disk, so add it only if you want sessions to tidy up after themselves. When the session really ends (reason `prompt_input_exit` or `logout`; not `clear`, `resume`, or `other`, which may be a session that will be resumed) and the folder it was started in (`CLAUDE_PROJECT_DIR`, not wherever it moved to since) is inside a linked worktree of a repository under your configured roots, it starts a background process and returns at once. That process waits up to two minutes for the session and its processes to leave the worktree, then removes it through the same path as `sweep clean --apply`: every gate runs again except the age gate, which the session's end replaces, the removal is journaled with the trigger `session`, and the branch is kept. To keep a worktree you mean to come back to, lock it with `git worktree lock <path>`: a locked worktree is always `keep`, whatever ends. A removed one can be recreated from the branch and commit in its journal entry (`branch <name> at <sha>`, shown by `sweep history`) with `git worktree add <path> <name>`, or `git worktree add -b <name> <path> <sha>` if the branch is gone since (`git worktree add --detach <path> <sha>` for a `detached HEAD at <sha>` entry). A worktree that is dirty, holds commits found nowhere else, or is still in use stays, and the journal says why. It prints nothing and any error is silent. Whether Claude Code runs the hook when a desktop session is closed or archived depends on Claude Code.

## Compacting Docker's data disk

This section is about Windows only: on macOS and Linux sweep does not look at Docker, and never compacts or elevates anything.

Docker Desktop keeps images, containers and volumes in one virtual disk, `docker_data.vhdx`. The file grows when needed and never shrinks: what `docker image prune` frees stays inside it until the disk is compacted. Compacting a virtual disk is the only thing sweep does that needs administrator rights, so it only happens when you approve `Docker data disk` in a run you started yourself (`sweep clean --apply --approve "Docker data disk"`, or the app). The background loop never does it.

Compacting only hands back space that was already freed inside the disk. Approve `Docker unused images` and `Docker build cache` in the same run: they always run before the compaction. If Docker is stopped when you scan, both are still listed, unmeasured, and the run starts Docker Desktop for them and leaves it stopped afterwards. Volumes are never pruned.

What happens, in order:

1. Docker Desktop is stopped with `docker desktop stop`, and with it every running container.
2. sweep waits until nothing has the disk open. If another WSL distribution keeps it open, the run fails and says so; sweep never runs `wsl --shutdown` for you.
3. Windows asks for administrator rights, for `cmd.exe` (Windows Command Processor). It runs two `diskpart` commands, `select vdisk` and `compact vdisk`, on that one file. The commands are fixed in the command line: there is no script file that another program could change.
4. Docker Desktop is started again, whether the compaction worked, failed or was declined, unless it was stopped before the run and only started for the prunes.
5. The containers that were running are started again. Docker itself only brings back those with a restart policy; set `restart_containers = false` to leave the others stopped.

The journal records what the file actually lost. To do it by hand instead: quit Docker Desktop, run `wsl --shutdown`, then in an administrator terminal start `diskpart` and enter `select vdisk file="%LOCALAPPDATA%\Docker\wsl\disk\docker_data.vhdx"` with the path written out in full, then `compact vdisk`.

### Compacting a WSL disk

A distribution installed from the Microsoft Store keeps its files in one `ext4.vhdx` that also never shrinks. Its candidate is labelled `WSL disk (<package>)`, and it is compacted the same way as Docker's disk, with the same administrator prompt and the same two `diskpart` commands, only when you approve it in a run you started yourself. sweep never stops a distribution: free space inside it first, stop it with `wsl --terminate <name>` (or `wsl --shutdown` for all of them), wait a minute for WSL to let go of the disk, then run the clean. If the disk is still in use, the run skips it and says so.

## Desktop app

The desktop app shows the same scan, the journal, the quarantine and the settings, and it is what runs sweep in the background.

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="site/shots/history-dark.webp">
    <img src="site/shots/history-light.webp" alt="The History screen: each action with its trigger (manual, automatic or session end), its result, including skips and failures with their reason, and its size" width="720">
  </picture>
</p>


- **Tray.** Closing the window leaves the app in the tray, or the menu bar on macOS. On Windows and macOS, left-click the icon to reopen the window; on Linux, clicking it opens the menu. The menu has Open and Quit, and its first line shows the free space, a low-space warning or an available update. Only one instance runs: starting the app again brings up the existing window.
- **Background loop.** While the app runs, it scans every `scan_interval_minutes`, cleans opted-in safe items if automatic cleaning is on, and expires the quarantine. No console window is opened. `sweep daemon` is the console equivalent; run one or the other, since they share a lock.
- **Start at login.** A switch in Settings, named "Start with Windows" on Windows, "Open at login" on macOS and "Start at login" on Linux, makes the app start with `--background` when you sign in: in the tray, with no window. On Windows it adds a per-user value named `Sweep` under `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`. On macOS it writes the launch agent `~/Library/LaunchAgents/dev.byjrmy.sweep.plist`, and refuses while the app runs from the disk image or from a temporary location macOS moved it to (App Translocation): keep it in the Applications folder. On Linux it writes `~/.config/autostart/dev.byjrmy.sweep.desktop` (under `$XDG_CONFIG_HOME` if you set it), pointing at the AppImage when you run one. Turning the switch off removes that value or file. No elevation is needed.
- **Quarantine.** The Quarantine screen lists every run with what it holds and when it expires. Restore puts a run back; Delete now permanently deletes it and frees its space at once, after a second click on the same button.
- **Low disk space.** There is no pop-up notification. When free space on the volume holding your home folder is under `alert_free_gb`, the first line of the tray menu says so, as does the tray tooltip on Windows and macOS, and the free-space figure in the app sidebar is highlighted.
- **Languages.** The interface ships in English, French, Spanish, German, Portuguese, Italian, Japanese and Simplified Chinese. The language is picked from the system's preferred languages at launch and can be changed in Settings. Verdict reasons, manual hints and the reasons in the process list show in the app's language. The command line, the journal (including the result details on the History screen) and the MCP tools stay in English, and a scan saved by an older version of sweep shows its reasons in English until the next scan.

### Updates

The desktop app checks for a new version about a minute after it starts, then once a day while it runs, window open or not. The check is one request for `latest.json` from the project's GitHub releases and sends nothing about your disk (see [PRIVACY.md](PRIVACY.md)). Turn it off with "Check for updates automatically" in Settings; "Check now" next to it runs one check when you press it. The CLI never checks.

- **Nothing is downloaded until you press Install.** A new version shows as a banner in the window and as the first line of the tray menu.
- **Packages are signed.** The app checks the package's signature against the public key built into it before installing, and refuses one that does not match. The project's public key is committed in `app/src-tauri/tauri.conf.json`, so a copy you build from source checks the official releases like an installed one and can replace itself with an official signed build; see [Build from source](#build-from-source). A copy built with that key blanked never checks and cannot update itself.
- **Not during a run.** The app refuses to install an update while a scan, a clean or another sweep run is acting on the disk; install it once that has finished.
- **Restart.** On Windows the installer closes Sweep, updates it and starts it again. On macOS and Linux the banner asks you to restart the app.
- **Where it cannot update itself.** Replacing a `.deb` or `.rpm` copy needs administrator rights, which Sweep never asks for: those copies do not check for updates, and you get new versions from the [releases page](https://github.com/jrmy-dev/sweep/releases) or your package manager. Only the AppImage updates itself on Linux. On macOS, Sweep installs an update only where you can replace the app yourself; in a folder you cannot write, it tells you to download the new version instead.
- **Older copies.** A copy installed before automatic updates existed cannot update itself: install one newer version by hand, and the ones after it can update themselves.

## Differences between systems

- **Windows only.** Docker (unused images, build cache, data disk compaction), WSL disks, temp files and crash dumps are only scanned on Windows. On macOS, Docker Desktop's data folder sits behind a privacy prompt and its disk file is sparse, so what a cleanup frees could not be measured honestly; on Linux, Docker Engine has no Docker Desktop context, and sweep never prunes another engine. Temp is left out because of the next point. The one exception is Claude Code's own temp folder, which is measured on macOS and Linux but only ever gets a manual hint: sweep never moves anything out of it.
- **Open files.** Windows refuses to move a file that a program holds open, which is one more guard for quarantine moves. macOS and Linux allow it, so there the remaining guards for a build folder are the activity gates (24 hours, 30 days) and the process working directories.
- **Tray on Linux.** GNOME shows the tray icon only with an AppIndicator extension installed. Linux trays have no tooltip and no click on the icon: the first line of the menu carries the free space and the low-space warning. If the window stays blank (seen with some NVIDIA drivers and under Wayland), start the app with `WEBKIT_DISABLE_DMABUF_RENDERER=1` set.
- **Folder access on macOS.** The first scan that looks into `~/Documents` (for `Documents/Github`) makes macOS ask whether Sweep may access the Documents folder. If you refuse, no repository there is found and nothing there is proposed.
- **Tool lookup in the desktop app.** Started from the Finder, an application menu or at login, the app gets a short system `PATH`. On macOS and Linux it adds a fixed list of folders after that `PATH`: `/opt/homebrew/bin` (macOS), `/usr/local/bin`, `~/.local/bin`, `~/.cargo/bin`, `~/.bun/bin`, pnpm's folder (`~/Library/pnpm` or `~/.local/share/pnpm`), `~/.volta/bin` and `/snap/bin` (Linux). Tools installed through nvm are not found by the app, which then journals the cleaner as not found; the CLI started from your shell finds them.
- **API key storage.** The key for the second opinion from Claude goes to Windows Credential Manager, the macOS Keychain, or the Secret Service on Linux (GNOME Keyring, KWallet). Without a running Secret Service, saving the key fails and says so. On Linux a copy is also cached in the kernel keyring (keyutils), in memory, until you restart or a few days after you log out; "Remove key" in Settings clears both copies, deleting the entry in your keyring app does not clear the cached one. On macOS, the app is signed ad hoc, so after each update macOS may ask once whether Sweep may read its saved key from the keychain; "Always Allow" stops the question until the next update.
- **Sizes.** sweep counts in binary units (1 GB is 1024³ bytes), as Windows Explorer does. Finder and GNOME Files count in decimal units, so they show a larger number for the same folder.

## Configuration

Settings live in `config.toml` in the state directory. `sweep config` prints the path and the values in use, and the app's Settings screen edits the same file. Missing keys fall back to their defaults, and out-of-range values are clamped when the file is read.

| | Windows | macOS | Linux |
| --- | --- | --- | --- |
| State directory (journal, last scan, lock) | `%LOCALAPPDATA%\sweep` | `~/Library/Application Support/sweep` | `$XDG_STATE_HOME/sweep`, by default `~/.local/state/sweep` |
| Settings | `config.toml` in the state directory | same | same |
| Quarantine | `quarantine` in the state directory | same | same |

`SWEEP_STATE_DIR` replaces the state directory on every system.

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
| `temp_min_age_days` | `7` | 1 to 3,650 | Age after which temp entries, and Claude Code's temp folders on macOS and Linux, are counted. |
| `transcript_min_age_days` | `14` | 1 to 3,650 | Age after which session history is counted. |
| `restart_containers` | `true` | | Windows only. After Docker's data disk is compacted, start again the containers that were running before it. |
| `ai_review` | `false` | | Desktop app only. Shows an "Ask Claude" button on the review items; the API key itself is kept in the system's credential store (Windows Credential Manager, the macOS Keychain or the Secret Service on Linux), not here. See [PRIVACY.md](PRIVACY.md). |
| `check_updates` | `true` | | Desktop app only. Checks GitHub for a new version shortly after the app starts, then once a day. See [Updates](#updates). |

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

Cache locations follow the tools' own overrides where they exist (`UV_CACHE_DIR`, `PIP_CACHE_DIR`, `NPM_CONFIG_CACHE`, `CARGO_HOME`, `GRADLE_USER_HOME`, `GOCACHE`, `ANDROID_HOME`, `ANDROID_SDK_ROOT`). On Linux, the default cache and data folders follow `XDG_CACHE_HOME` and `XDG_DATA_HOME` when they are absolute paths; uv's cache follows `XDG_CACHE_HOME` on macOS too.

## Safety model

- **No direct deletion of your files.** An item is reclaimed in one of three ways: the owning tool's own cleaner (for example `uv cache prune`), `git worktree remove` without `--force`, or a move into the quarantine. Many candidates have no action at all, only a hint telling you how to do it yourself.
- **Quarantine is reversible, until it is purged.** Quarantined items stay on disk and can be restored with `sweep undo <run-id>` for `quarantine_days`. A run whose purge failed or was interrupted is the exception: part of an item may already be gone, so it stays in quarantine and is no longer restored. The background loop of the desktop app, or of `sweep daemon`, purges runs past that age whether or not `auto_clean` is on. With the CLI alone, nothing purges in the background: run `sweep purge` yourself or schedule it (see [Purging without the app](#purging-without-the-app)). Purging is the only permanent deletion sweep performs on your files. You can purge one run earlier yourself, with `sweep purge --run <run-id>` or Delete now in the app.
- **Early release needs automatic cleaning.** Only with `auto_clean` on, if free space on the quarantine's volume drops under `force_free_gb`, the background loop purges the oldest runs early, one at a time and only until the threshold is met. Runs younger than one hour are never purged this way.
- **Not everything can be undone.** A tool cleaner's work is not restorable (the cache refills on demand). A removed worktree is not restorable either: its branch is left in place, and the branch and commit are recorded in the journal so it can be recreated with `git worktree add <path> <branch>`.
- **Everything is journaled, before and after.** Each action is appended to the journal and synced to disk as an intent before the disk is touched, then again with its result. Skips and failures are recorded with their reason.
- **Automatic cleaning is off by default and opt-in per rule.** It only ever takes `safe` items of the rules you listed, and worktree removals and quarantine moves are capped per pass.
- **Approvals are exact.** `--approve` needs the whole label of a `review` candidate that has an action. For a worktree, the approval covers the `review` verdict you saw: if the recheck before removal finds it has turned `keep`, it is spared. For a build folder the approval holds only while every gate still passes at the moment of the move, and a gate that cannot run counts as tripped.
- **Cleaners run defensively.** A tool's cleaner is resolved on absolute `PATH` entries only (on macOS and Linux, the `PATH` sweep started with followed by a fixed list of folders, see [Differences between systems](#differences-between-systems); never through a login shell), skipped while that tool or one of its launchers is running (except uv, whose own prune waits for its other processes), run at most once per 24 hours, and killed after 10 minutes.
- **Links are not followed.** A link or junction is never measured through, and never moved on its own: a build folder that is itself one is not a candidate. Links inside a folder that is moved go with it, untouched.
- **One run at a time.** A lock file prevents the background loop and a manual run from acting on the same items.
- **Agents can look, not clean.** The MCP tools and the session hook are read-only. The one exception is the opt-in `SessionEnd` hook, which only removes the worktree of the session that ended, through the same gates and journal as a manual clean; nothing an agent says can widen it.
- **Processes are only listed.** `sweep ps` never ends a process.
- **Local by default.** No telemetry, no account, and the CLI makes no network call. The desktop app makes two kinds: the update check, with the package download when you press Install, on by default and off with a switch in Settings, which asks GitHub for the latest version and sends nothing about your disk; and the optional second opinion from Claude: off by default, your own API key, sent only when you press "Ask Claude", metadata only, and advice only (it never changes a verdict or what is cleaned). See [PRIVACY.md](PRIVACY.md).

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

```sh
git clone https://github.com/jrmy-dev/sweep.git
cd sweep
cargo build --release
./target/release/sweep scan
./target/release/sweep clean                # dry run
./target/release/sweep clean --apply
```

The desktop app (Tauri and Svelte) lives in `app/` and additionally needs Node.js 22 and pnpm 11, the versions CI uses. On Linux it also needs the WebKitGTK and tray libraries, for example on Debian and Ubuntu `sudo apt install libwebkit2gtk-4.1-dev libayatana-appindicator3-dev librsvg2-dev libdbus-1-dev pkg-config patchelf`:

```sh
cd app
pnpm install
pnpm tauri build
```

A build made this way carries the project's update public key from `app/src-tauri/tauri.conf.json`. On Windows, macOS and as a Linux AppImage it checks the official GitHub releases like an installed copy, and pressing Install replaces it with the official signed build; `pnpm tauri dev` checks too on Windows and macOS. To keep your own build, turn off "Check for updates automatically" in Settings (`check_updates = false`), or blank `plugins.updater.pubkey` in that file before building: a copy built without a key never checks.

Run the tests with `cargo test`.

## Reporting a bug

Open an issue on [GitHub](https://github.com/jrmy-dev/sweep/issues) with:

- the output of `sweep --version`, and your operating system and its version;
- the command you ran, or what you did in the app, and whether `--apply` was used;
- if an action was involved, the relevant lines of `sweep history --json`, with any path you do not want to share removed.

For a security problem, such as sweep removing something a gate should have protected, do not open a public issue: follow [SECURITY.md](SECURITY.md).

## Roadmap

Planned and not implemented yet:

- Code-signed release binaries, and notarized ones on macOS
- Linux builds for arm64
- A Scoop package

## Contributing

Bug reports, rule ideas and pull requests are welcome. Read [CONTRIBUTING.md](CONTRIBUTING.md) first: sweep acts on other people's disks, so changes to detection or actions follow strict rules, and every gate needs a test. Issues labelled [good first issue](https://github.com/jrmy-dev/sweep/labels/good%20first%20issue) are a good place to start. See also the [changelog](CHANGELOG.md), the [code of conduct](CODE_OF_CONDUCT.md), the [privacy notes](PRIVACY.md) and the [security policy](SECURITY.md).

If sweep freed space for you, a star helps other people find it.

## Licence

Licensed under either of

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE))
- MIT license ([LICENSE-MIT](LICENSE-MIT))

at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in this work by you, as defined in the Apache-2.0 licence, shall be dual licensed as above, without any additional terms or conditions.
