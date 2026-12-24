# Privacy

sweep is a local tool. This page says what it reads, what it stores and where, what an AI agent can see if you connect one, and what the optional second opinion from Claude sends.

## Short version

- sweep sends nothing anywhere on its own. It has no telemetry and needs no account.
- What sweep writes is in one folder on your disk, plus the few items listed below for the desktop app. You can delete all of it at any time.
- If you register sweep's MCP server or session hook with an AI agent, that agent can read what they return. This is off until you register them.
- The desktop app can ask Claude for a second opinion on review items. It is off by default, uses your own API key, runs only when you press its button, and sends the fields listed below, never an item's path or file contents.

## What sweep reads

To build a scan, sweep reads:

- sizes and modification dates of files in known tool locations (package caches, temp folders, virtual disks, agent data folders);
- git state of the repositories it finds: worktree list, status (including the names of ignored files), branch and commit identifiers;
- the process table: names, command lines, working directories, memory and start times;
- the Claude Code session registry (the `.json` entries under `~/.claude/sessions`, never the `.key` files beside them), to learn which folders have a live session;
- the content of a worktree's ignored files that a build cannot recreate, and of the file at the same path in the repository's main checkout, to tell whether the worktree holds the only copy. Only when both exist with the same size, at most 64 MiB per path, and never when the compared file or folder is itself a link. The two are compared byte for byte in memory; nothing of the content is stored or sent.

Apart from that comparison, sweep itself does not open your source files, documents or session transcripts. The git commands it runs (such as `git status`) compare working files with the index, as git always does, and report only their state.

## What sweep stores, and where

The state directory is `%LOCALAPPDATA%\sweep` by default (or the folder named by `SWEEP_STATE_DIR`):

| File | Contents |
| --- | --- |
| `journal.jsonl` | One line per action: time, run id, trigger (manual, daemon, or session for the session end hook), label, path, action, size, outcome, and for a removed worktree its branch and commit. |
| `config.toml` | Your settings. Present only once settings have been saved from the app or written by hand. |
| `last-scan.json` | The most recent scan: candidate labels, paths, sizes, verdicts, reasons and actions. A reason can name a few ignored files of a worktree. |
| `quarantine\` | The items moved out of place by a clean, grouped by run, until they are restored or purged. These are your original files. |
| `sweep.lock` | A lock file that keeps two runs from acting at once. It holds the id of the last run. |
| `cleaner-stdout.log` | The standard output of the last tool cleaner, or Docker command of a data disk compaction, that sweep ran; a compaction lists the ids of the running containers. Overwritten each time. |
| `cleaner-stderr.log` | The error output of that same command. Overwritten each time. |

These files contain paths from your machine, which can include project and user names. They are not encrypted and are readable by your Windows account. `sweep ps` shows process command lines on screen and does not store them.

The desktop app adds four things outside that folder:

| Where | Contents |
| --- | --- |
| `%LOCALAPPDATA%\dev.sweep.app\` | The WebView's own data folder (cache and local storage). |
| The WebView's local storage, inside that folder | The interface language, once you pick one in Settings. Automatic detection stores nothing. |
| Registry value `Sweep` under `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` | Present only while "Start with Windows" is on. It holds the path of the app and the `--background` flag. |
| Windows Credential Manager, entry `anthropic-api-key` of service `sweep` | Present only after you save an API key for the second opinion from Claude. "Remove key" in Settings deletes it. |

The app loads its interface and fonts from its own bundle. It contacts a server only for the second opinion from Claude, below.

## What leaves your machine

On its own, nothing. sweep does not send data to its author or to anyone else. The one outbound call is the second opinion from Claude, and only when you ask for it.

Tools that sweep runs on your behalf (`uv cache prune`, `pnpm store prune`, `git worktree remove`, and for review items you approve `npm cache clean`, `pip cache purge`, `docker image prune`, `docker builder prune`, and `docker desktop stop`, `diskpart`, `docker desktop start` and `docker start` to compact Docker's data disk) are your own installed tools and behave as they normally do.

## AI agents you connect

sweep can be connected to an AI coding agent in three ways. None is active unless you register it yourself; `sweep install` only prints the commands and changes nothing.

- **MCP server (`sweep mcp`).** A local program the agent starts and talks to over standard input and output. It gives the agent read access to: free and total disk space, the last scan (labels, paths, sizes, verdicts, reasons and actions), the 50 most recent journal entries (including paths), and a shortened list of leftover processes (pid, name, memory, age, and the program with its script name; no arguments and no working directory). It cannot clean, restore or change settings.
- **Session hook (`sweep hook`).** When disk space is low, it prints one line with the amount of free space for the agent to read. Otherwise it prints nothing.
- **Session end hook (`sweep session-end`).** Reads the folder the session was started in and the end reason Claude Code passes to the hook, and may remove the linked worktree around that folder as described in the README: only when it passes every gate a `safe` verdict needs (the session's end stands in for the age gate), through the same journal as `sweep clean --apply`, with the trigger `session`. It sends nothing to the agent.

Whatever an agent reads this way becomes part of its conversation and is handled by that agent's provider under their terms, like anything else the agent reads on your machine. sweep has no control over it from there.

## Second opinion from Claude (desktop app, optional)

The desktop app can ask Claude whether each `review` item looks unused. It does nothing until you turn on "Second opinion from Claude" in Settings and save an Anthropic API key, and then only when you press "Ask Claude" on the Candidates screen.

- **Where it goes.** One request from your machine to the Claude API (`api.anthropic.com`, model Claude Haiku), under your own Anthropic account, its terms and its billing.
- **What it sends.** For each `review` item of the last scan, up to 40: its label, its kind, its size in bytes, and the one-sentence reason sweep gave, in English. A label can hold a folder, repository or WSL distribution name; when two items share a label, the path sweep appends to tell them apart is cut off before sending. A reason can name up to three ignored files of a worktree, by their path inside that worktree. It also sends the interface language, so the answer comes back in it.
- **What it never sends.** The item's path, file contents, the planned action, `safe` or `keep` items, the journal, process lists or anything else.
- **The key.** Stored in Windows Credential Manager, never in `config.toml`, the journal or the scan. "Remove key" deletes it. Turning the setting off keeps the key but sends nothing.
- **The answer.** Shown next to each item and kept in memory only, until the next scan or clean. It never changes a verdict, never selects an item and never reaches the background loop, the CLI or the MCP server: what gets cleaned is decided the same way with or without it.

## Deleting everything

1. In the app's Settings, turn off "Start with Windows". This removes the registry value. (By hand: delete the value `Sweep` under `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`.)
2. Quit the app from its tray menu, and stop `sweep daemon` if you run it.
3. If you registered them, remove the MCP server and the session hooks from your agent's settings.
4. Restore anything you still want from the quarantine with `sweep undo <run-id>` (`sweep history` lists the run ids).
5. Delete the state directory, `%LOCALAPPDATA%\sweep`. This permanently deletes the quarantine with it.
6. If you used the desktop app, also delete the `dev.sweep.app` folder under `%LOCALAPPDATA%`, and if you saved an API key, remove it in Settings first (or delete the `sweep` entry in Windows Credential Manager).

Removing the binaries then leaves nothing of sweep behind.

## Contact

Questions about this page: [contact@byjrmy.dev](mailto:contact@byjrmy.dev).
