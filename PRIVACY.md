# Privacy

sweep is a local tool. This page says what it reads, what it stores and where, what an AI agent can see if you connect one, what the desktop app's update check sends, and what the optional second opinion from Claude sends.

## Short version

- sweep has no telemetry and needs no account. The CLI sends nothing anywhere.
- The desktop app asks GitHub for the latest version shortly after it starts, then once a day. It is the only request the app makes on its own, it sends nothing about your disk or your files, and a switch in Settings turns it off. An update is downloaded only when you press Install.
- What sweep writes is in one folder on your disk, plus the few items listed below for the desktop app. You can delete all of it at any time.
- If you register sweep's MCP server or session hook with an AI agent, that agent can read what they return. This is off until you register them.
- The desktop app can ask Claude for a second opinion on review items. It is off by default, uses your own API key, runs only when you press its button, and sends the fields listed below, never an item's path or file contents.

## What sweep reads

To build a scan, sweep reads:

- sizes and modification dates of files in known tool locations (package caches, agent data folders, Claude Code's temp folder on macOS and Linux, and on Windows temp folders and virtual disks);
- git state of the repositories it finds: worktree list, status (including the names of ignored files), branch and commit identifiers;
- the process table: names, command lines, working directories, memory and start times;
- the Claude Code session registry (the `.json` entries under `~/.claude/sessions`, never the `.key` files beside them), to learn which folders have a live session;
- the content of a worktree's ignored files that a build cannot recreate, and of the file at the same path in the repository's main checkout, to tell whether the worktree holds the only copy. Only when both exist with the same size, at most 64 MiB per path, and never when the compared file or folder is itself a link. The two are compared byte for byte in memory; nothing of the content is stored or sent.

Apart from that comparison, sweep itself does not open your source files, documents or session transcripts. The git commands it runs (such as `git status`) compare working files with the index, as git always does, and report only their state.

## What sweep stores, and where

The state directory is the folder named by `SWEEP_STATE_DIR` if you set it, and otherwise:

| System | State directory |
| --- | --- |
| Windows | `%LOCALAPPDATA%\sweep` |
| macOS | `~/Library/Application Support/sweep` |
| Linux | `$XDG_STATE_HOME/sweep`, by default `~/.local/state/sweep` |

It holds:

| File | Contents |
| --- | --- |
| `journal.jsonl` | One line per action: time, run id, trigger (manual, daemon, or session for the session end hook), label, path, action, size, outcome, and for a removed worktree its branch and commit. |
| `config.toml` | Your settings. Present only once settings have been saved from the app or written by hand. |
| `last-scan.json` | The most recent scan: candidate labels, paths, sizes, verdicts, reasons and actions. A reason can name a few ignored files of a worktree. |
| `quarantine/` | The items moved out of place by a clean, grouped by run, until they are restored or purged. These are your original files. |
| `sweep.lock` | A lock file that keeps two runs from acting at once. It holds the id of the last run. |
| `cleaner-stdout.log` | The standard output of the last tool cleaner, or Docker command of a data disk compaction, that sweep ran; a compaction lists the ids of the running containers. Overwritten each time. |
| `cleaner-stderr.log` | The error output of that same command. Overwritten each time. |

These files contain paths from your machine, which can include project and user names. They are not encrypted and are readable by your user account. `sweep ps` shows process command lines on screen and does not store them. The setting that turns the update check off is `check_updates` in `config.toml`.

The desktop app adds a few things outside that folder:

| What | Windows | macOS | Linux |
| --- | --- | --- | --- |
| The WebView's own data (cache and local storage). The local storage holds the interface language once you pick one in Settings; automatic detection stores nothing. | `%LOCALAPPDATA%\dev.byjrmy.sweep\` | `~/Library/WebKit/dev.byjrmy.sweep/` and `~/Library/Caches/dev.byjrmy.sweep/` | `~/.local/share/dev.byjrmy.sweep/` (under `$XDG_DATA_HOME` if you set it) |
| The start at login entry. Present only while the switch ("Start with Windows", "Open at login", "Start at login") is on. It holds the path of the app and the `--background` flag. | Registry value `Sweep` under `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` | `~/Library/LaunchAgents/dev.byjrmy.sweep.plist` | `~/.config/autostart/dev.byjrmy.sweep.desktop` (under `$XDG_CONFIG_HOME` if you set it) |
| The API key for the second opinion from Claude, entry `anthropic-api-key` of service `sweep`. Present only after you save a key. "Remove key" in Settings deletes it, on Linux both copies. | Windows Credential Manager | The macOS Keychain | The Secret Service (GNOME Keyring, KWallet), plus a copy cached in the kernel keyring (keyutils), in memory only, which stays until you restart or expires a few days after you log out |

The app loads its interface and fonts from its own bundle. It contacts a server only for the update check and the second opinion from Claude, below.

## What leaves your machine

sweep does not send data to its author or to anyone else. The CLI makes no network request. The desktop app makes two kinds, described below: the update check, on by default, which sends nothing about your disk; and the second opinion from Claude, only when you ask for it.

Tools that sweep runs on your behalf (`uv cache prune`, `pnpm store prune`, `git worktree remove`, and for review items you approve `npm cache clean`, `pip cache purge`, `docker image prune`, `docker builder prune`, and `docker desktop stop`, `diskpart`, `docker desktop start` and `docker start` to compact Docker's data disk) are your own installed tools and behave as they normally do.

## Update check (desktop app, on by default)

The desktop app looks for a new version about a minute after it starts, then once a day while it runs, also when it runs in the tray with no window. "Check now" in Settings runs one check when you press it.

- **Where it goes.** One HTTPS `GET` request for `latest.json` to `github.com` (`https://github.com/jrmy-dev/sweep/releases/latest/download/latest.json`), which GitHub redirects to its asset host. The file lists the latest version, its release notes, and the address and signature of each package.
- **What it sends.** Nothing about your disk, your files, your scans or your settings. As with any download, GitHub sees your IP address and the request's user agent, and handles them under its own terms.
- **The download.** Only when you press Install, from the same GitHub release and asset host. The package is checked against the signing key built into the app before it is installed.
- **Turning it off.** Turn off "Check for updates automatically" in Settings (`check_updates = false` in `config.toml`). The app then makes no request on its own; "Check now" still works when you press it.
- **Builds from source.** The project's update public key is committed in the source, so a copy you build yourself makes the same check as an installed one, and the same switch turns it off. A copy built with that key removed never checks.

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
- **The key.** Stored in the system's credential store (Windows Credential Manager, the macOS Keychain, or the Secret Service on Linux), never in `config.toml`, the journal or the scan; on Linux a copy is also cached in the kernel keyring, as described above. "Remove key" deletes it. Turning the setting off keeps the key but sends nothing. On macOS, because the app is signed ad hoc, the first use of the key after each update may make macOS ask whether Sweep may read it from the keychain; "Always Allow" stops the question until the next update.
- **The answer.** Shown next to each item and kept in memory only, until the next scan or clean. It never changes a verdict, never selects an item and never reaches the background loop, the CLI or the MCP server: what gets cleaned is decided the same way with or without it.

## This website

The project's website, [sweep.byjrmy.dev](https://sweep.byjrmy.dev), sets no cookies, has no analytics or tracking, and stores nothing in your browser; its pages, fonts and images all come from the site itself. The home page makes one request to another host: it asks `api.github.com` for the latest release of sweep, to show the names and sizes of the files to download. As with any request, GitHub sees your IP address, your browser's user agent and the address of the site, and handles them under its own terms. Nothing else is sent. If the request fails or is blocked, the page still lists every installer.

## Deleting everything

1. In the app's Settings, turn off the start at login switch ("Start with Windows", "Open at login" on macOS, "Start at login" on Linux). This removes its entry. By hand: on Windows, delete the value `Sweep` under `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`; on macOS, delete `~/Library/LaunchAgents/dev.byjrmy.sweep.plist`; on Linux, delete `~/.config/autostart/dev.byjrmy.sweep.desktop`.
2. If you saved an API key, press "Remove key" in Settings. By hand: delete the `sweep` entry in Windows Credential Manager, in Keychain Access on macOS, or in your keyring app on Linux (such as Passwords and Keys, or KWalletManager). On Linux that leaves the copy cached in the kernel keyring, which only "Remove key" clears, until you restart or it expires a few days after you log out.
3. Quit the app from its tray menu (the menu bar on macOS), and stop `sweep daemon` if you run it.
4. If you registered them, remove the MCP server and the session hooks from your agent's settings.
5. Restore anything you still want from the quarantine with `sweep undo <run-id>` (`sweep history` lists the run ids).
6. Delete the state directory: `%LOCALAPPDATA%\sweep` on Windows, `~/Library/Application Support/sweep` on macOS, `~/.local/state/sweep` on Linux (`$XDG_STATE_HOME/sweep` if you set `XDG_STATE_HOME`), or the folder you set in `SWEEP_STATE_DIR`. This permanently deletes the quarantine with it.
7. If you used the desktop app, also delete its WebView data: `%LOCALAPPDATA%\dev.byjrmy.sweep` on Windows; `~/Library/WebKit/dev.byjrmy.sweep` and `~/Library/Caches/dev.byjrmy.sweep` on macOS; `~/.local/share/dev.byjrmy.sweep` on Linux.

Removing the app and the binaries then leaves nothing of sweep behind.

## Contact

Questions about this page: [contact@byjrmy.dev](mailto:contact@byjrmy.dev).
