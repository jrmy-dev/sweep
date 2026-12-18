# Privacy

sweep is a local tool. This page says what it reads, what it stores and where, what an AI agent can see if you connect one, and what would change if a planned optional feature ships.

## Short version

- sweep itself sends nothing anywhere. It makes no network calls, has no telemetry and needs no account.
- What sweep writes is in one folder on your disk, plus the few items listed below for the desktop app. You can delete all of it at any time.
- If you register sweep's MCP server or session hook with an AI agent, that agent can read what they return. This is off until you register them.
- A planned, optional feature would send metadata (never file contents) to the Claude API with your own key. It is not implemented, and it will be off unless you turn it on.

## What sweep reads

To build a scan, sweep reads:

- sizes and modification dates of files in known tool locations (package caches, temp folders, virtual disks, agent data folders);
- git state of the repositories it finds: worktree list, status (including the names of ignored files), branch and commit identifiers;
- the process table: names, command lines, working directories, memory and start times;
- the Claude Code session registry, to learn which folders have a live session.

sweep itself does not open your source files, documents or session transcripts. The git commands it runs (such as `git status`) compare working files with the index, as git always does, and report only their state.

## What sweep stores, and where

The state directory is `%LOCALAPPDATA%\sweep` by default (or the folder named by `SWEEP_STATE_DIR`):

| File | Contents |
| --- | --- |
| `journal.jsonl` | One line per action: time, run id, trigger (manual or daemon), label, path, action, size, outcome, and for a removed worktree its branch and commit. |
| `config.toml` | Your settings. Present only once settings have been saved from the app or written by hand. |
| `last-scan.json` | The most recent scan: candidate labels, paths, sizes, verdicts, reasons and actions. A reason can name a few ignored files of a worktree. |
| `quarantine\` | The items moved out of place by a clean, grouped by run, until they are restored or purged. These are your original files. |
| `sweep.lock` | A lock file that keeps two runs from acting at once. It holds the id of the last run. |
| `cleaner-stderr.log` | The error output of the last tool cleaner sweep ran. Overwritten each time. |

These files contain paths from your machine, which can include project and user names. They are not encrypted and are readable by your Windows account. `sweep ps` shows process command lines on screen and does not store them.

The desktop app adds three things outside that folder:

| Where | Contents |
| --- | --- |
| `%LOCALAPPDATA%\dev.sweep.app\` | The WebView's own data folder (cache and local storage). |
| The WebView's local storage, inside that folder | The interface language, once you pick one in Settings. Automatic detection stores nothing. |
| Registry value `Sweep` under `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` | Present only while "Start with Windows" is on. It holds the path of the app and the `--background` flag. |

The app loads its interface and fonts from its own bundle and does not contact a server.

## What leaves your machine

Through sweep itself, nothing. sweep does not send data to its author or to anyone else.

Tools that sweep runs on your behalf (`uv cache prune`, `pnpm store prune`, `git worktree remove`, and for review items you approve `npm cache clean`, `pip cache purge`, `docker image prune`, `docker builder prune`, and `docker desktop stop`, `diskpart`, `docker desktop start` and `docker start` to compact Docker's data disk) are your own installed tools and behave as they normally do.

## AI agents you connect

sweep can expose information to an AI coding agent in two ways. Neither is active unless you register it yourself; `sweep install` only prints the commands and changes nothing.

- **MCP server (`sweep mcp`).** A local program the agent starts and talks to over standard input and output. It gives the agent read access to: free and total disk space, the last scan (labels, paths, sizes, verdicts, reasons and actions), the 50 most recent journal entries (including paths), and a shortened list of leftover processes (pid, name, memory, age, and the program with its script name; no arguments and no working directory). It cannot clean, restore or change settings.
- **Session hook (`sweep hook`).** When disk space is low, it prints one line with the amount of free space for the agent to read. Otherwise it prints nothing.

Whatever an agent reads this way becomes part of its conversation and is handled by that agent's provider under their terms, like anything else the agent reads on your machine. sweep has no control over it from there.

## Planned: optional AI explanations

Status: planned, not implemented.

The idea is to help with `review` items by asking a model to explain what an item is. If it ships:

- it will be opt-in, off by default, and will use an API key that you provide; requests go from your machine to the Claude API under your own account and its terms;
- it will send metadata only: paths, sizes, dates and git state (for example "clean, 0 unpushed commits");
- it will never send file contents;
- its answer will only be able to make a verdict stricter (for example `review` to `keep`), never looser.

This page will be updated with the exact fields before the feature is released.

## Deleting everything

1. In the app's Settings, turn off "Start with Windows". This removes the registry value. (By hand: delete the value `Sweep` under `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`.)
2. Quit the app from its tray menu, and stop `sweep daemon` if you run it.
3. If you registered them, remove the MCP server and the session hook from your agent's settings.
4. Restore anything you still want from the quarantine with `sweep undo <run-id>` (`sweep history` lists the run ids).
5. Delete the state directory, `%LOCALAPPDATA%\sweep`. This permanently deletes the quarantine with it.
6. If you used the desktop app, also delete the `dev.sweep.app` folder under `%LOCALAPPDATA%`.

Removing the binaries then leaves nothing of sweep behind.

## Contact

Questions about this page: [contact@byjrmy.dev](mailto:contact@byjrmy.dev).
