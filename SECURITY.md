# Security

sweep moves and removes data on your behalf, so a bug in it can cost real work. Reports are welcome and taken seriously.

## Reporting a vulnerability

Please do not open a public issue for a security problem.

- Send a private report to [contact@byjrmy.dev](mailto:contact@byjrmy.dev).
- Include the sweep version (`sweep --version`), your operating system and its version, what happened, and the relevant lines of `sweep history --json` if an action was involved. Remove paths you do not want to share.

Reports are acknowledged as soon as a maintainer has read them. Once a fix is available, the report is credited unless you prefer otherwise.

Releases are published only on the [GitHub releases page](https://github.com/jrmy-dev/sweep/releases), with a SHA-256 file next to each CLI archive. The binaries and installers are not code-signed yet: Windows SmartScreen warns on first run, and macOS blocks the first launch until you allow it, as the README explains. The desktop app's own updates are signed with a separate key, see below. Do not run a sweep binary obtained anywhere else; building from source you have checked out yourself is always an option.

## Scope

In scope:

- data loss: anything that makes sweep delete, move or overwrite something a `keep` or `review` verdict should have protected, or that it could not restore when it claimed it could;
- a verdict of `safe` for an item that fails one of the documented gates;
- an `--approve` that cleans something other than the exactly named `review` candidate, or a candidate that only has a manual hint;
- an MCP tool or the `SessionStart` hook changing anything on disk, or the MCP process list exposing command-line arguments or working directories;
- the `SessionEnd` hook removing anything other than the linked worktree of the session that ended, or removing that worktree while a gate other than the age gate trips;
- code execution or privilege issues caused by sweep, for example through a crafted repository, path or environment;
- the desktop app installing an update whose signature does not match the public key built into it;
- journal integrity: an action that leaves no journal entry.

Out of scope:

- behaviour of the third-party tools sweep invokes (`uv`, `pnpm`, `npm`, `pip`, `git`) when run as documented;
- an attacker who already controls your user account, your `PATH` or the folders sweep adds to it;
- what an AI agent you connected does with the information the read-only MCP tools gave it;
- candidates that are reported as `review` with an imprecise size.

## Threat model

- **The main risk is sweep itself being wrong.** The design assumes verdicts can be mistaken: a failed or unavailable check never produces `safe`, worktree gates are re-run right before removal, `git worktree remove` is called without `--force`, a worktree holding ignored files that cannot be regenerated is never removed by sweep at all, and automatic worktree removals and quarantine moves share a per-pass byte budget. Tool cleaners are outside that budget; the only ones rated `safe` drop unreferenced entries.
- **Repositories are untrusted input.** Every git command sweep runs, for the worktree checks, the build-output scan and the removal itself, has `core.fsmonitor` disabled and hooks pointed at nothing, so a repository cannot make sweep execute a program of its choosing. Git also runs with optional locks off, so a scan does not rewrite an index, and with lazy fetching off, so a partial clone cannot make a scan download missing objects from its remote.
- **External cleaners are resolved, not trusted.** A tool's cleaner is looked up on absolute `PATH` entries only, never in the current directory, runs from sweep's own state directory, is skipped while the tool or one of its launchers is running (uv waits on its own cache lock instead), and is killed after a timeout. On macOS and Linux the search uses the `PATH` sweep started with, followed by a fixed list of absolute folders that are not already in it (`/opt/homebrew/bin` on macOS, `/usr/local/bin`, `~/.local/bin`, `~/.cargo/bin`, `~/.bun/bin`, pnpm's folder, `~/.volta/bin`, and `/snap/bin` on Linux); the startup `PATH` keeps priority, no login shell is started, so no shell startup file runs, and a file without the executable bit is ignored. A cleaner that times out there is killed with its whole process group.
- **Quarantine is a rename, not a copy.** Links and reparse points are never moved, items whose names cannot be journaled are skipped, and the intent is written and synced before the move so a crash cannot leave an item without a record. An item on a different disk than the quarantine stays where it is; sweep never falls back to copying and deleting.
- **Approvals are exact and manual.** `--approve` matches a whole label, never a fragment, and only for a `review` candidate with an action. The background loop takes no approvals: it cleans `safe` candidates of the rules listed in the settings and nothing else.
- **Agents get read-only access.** The MCP server offers four tools that read the last saved scan, the journal, disk space and a process list reduced to the program and its script name. It has no tool that cleans, restores or writes, and it never starts a scan. The `SessionStart` hook only prints a line. The `SessionEnd` hook is the one that acts: it takes only the folder Claude Code reports for the session that ended and removes only the linked worktree around it, through the same gates, recheck and journal as `sweep clean --apply`, with no approvals, so only a `safe` worktree goes (the session's end stands in for the age gate, and the per-pass byte budget does not apply). All three run only if you register them.
- **One action asks for administrator rights, on Windows only.** Compacting Docker's data disk elevates `cmd.exe` from the Windows system folder, located through the Windows API rather than an environment variable, to pipe two fixed `diskpart` commands. The disk path is recomputed, must be the plain file Docker Desktop keeps under your local app data, and may only hold letters, digits, spaces and `\ : . _ - ~`; anything else is refused instead of quoted. No script file is written, so nothing an unelevated program can edit decides what runs elevated. It needs an approval by name in a run started by hand; the background loop and the MCP server cannot trigger it. On macOS and Linux sweep never asks for elevated rights, and a compaction that reaches the clean step anyway is skipped and journaled. Everything else runs as your normal user.
- **Start at login is a per-user entry.** On Windows the desktop app writes a Run value through `reg.exe` addressed by absolute path, under `HKCU`. On macOS it writes the launch agent file `~/Library/LaunchAgents/dev.byjrmy.sweep.plist`, and on Linux the file `dev.byjrmy.sweep.desktop` in `~/.config/autostart` (or `$XDG_CONFIG_HOME/autostart`); it does not call `launchctl`. None of them needs elevation, and turning the switch off removes only that value or file, which sweep wrote at a fixed path; a file of the same name that sweep did not write is left in place. Only one instance of the app runs.
- **State is local and unprivileged.** The journal, settings and quarantine live in sweep's state directory in your user profile (the README lists it for each system), with your account's permissions. sweep is meant to run as your normal user, and anyone who can write that folder can already act as you.
- **Updates are verified before they install.** The desktop app loads its updater only when the build carries a valid public key, and then installs a package only if its minisign signature matches that key. The project's key is committed in `app/src-tauri/tauri.conf.json`, so a build from source checks the same releases and accepts the same signed packages as an installed copy; a build with that key blanked never checks and never installs. Neither does a Linux `.deb` or `.rpm` copy, which the updater would replace through `pkexec` or `sudo`; on macOS the app refuses to install where replacing it would take an administrator password. The check fetches `latest.json` over HTTPS from the project's GitHub releases; the package is downloaded only when you press Install. The app refuses to install while a scan, a clean or another sweep run is acting on the disk, so the Windows installer, which closes the app, cannot interrupt one.
- **No listening surface, two kinds of outbound call.** sweep opens no listening sockets; the MCP server speaks over standard input and output only, and the CLI makes no network request. The desktop app makes two kinds: the update check above, with the package download when you press Install, on by default and off with a switch in Settings, which sends nothing about your disk; and the optional second opinion from Claude: off by default, sent only when you press "Ask Claude", over HTTPS to the Claude API with your own key, which is kept in the system's credential store (Windows Credential Manager, the macOS Keychain, or the Secret Service on Linux, where a copy is also cached in memory in the kernel keyring until a restart or a few days after logout; "Remove key" clears both). It carries the label, kind, size and reason of review items (never an item's path or file contents; the path appended to two labels that would otherwise be equal is cut off), and the answer is only displayed: labels and reasons are passed to the model as data, and nothing it returns can change a verdict, select an item or reach the background loop, the CLI or the MCP server.
