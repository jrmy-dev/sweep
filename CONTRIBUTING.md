# Contributing

Thanks for considering a contribution. sweep acts on other people's disks, so the bar for changes that touch detection or actions is deliberately high.

## Build and test

Requirements: a recent stable Rust toolchain and Git on your `PATH`. sweep targets Windows 11, macOS and Linux, and CI runs the tests on all three.

```powershell
cargo build
cargo test
cargo clippy --all-targets -- -D warnings
```

The desktop shell in `app/src-tauri` is a separate Cargo workspace; CI runs `cargo check` and `cargo clippy -- -D warnings` there as well. It only compiles once `app/dist` exists, because the frontend is embedded at build time: run `pnpm --dir app build` first.

Code that depends on the operating system takes it as a parameter (`"windows"`, `"macos"`, anything else behaves as Linux), so the macOS and Linux branches of path tables and similar logic run in the tests on any machine. To catch unused imports and dead code that only show on another system, clippy can check the root crates for a Linux target from Windows, once the target's standard library is installed with `rustup target add x86_64-unknown-linux-gnu`:

```powershell
cargo clippy --all-targets --target x86_64-unknown-linux-gnu -- -D warnings
```

The tests themselves only run on their own system, so Unix-only tests run in CI.

Try a change against your own machine with read-only commands first:

```powershell
cargo run -p sweep-cli -- scan --fresh
cargo run -p sweep-cli -- clean          # dry run, prints the plan
```

To keep experiments away from your real journal and quarantine, point sweep at a scratch state directory:

```powershell
$env:SWEEP_STATE_DIR = "$env:TEMP\sweep-dev-state"
```

```sh
export SWEEP_STATE_DIR="${TMPDIR:-/tmp}/sweep-dev-state"
```

The desktop app is in `app/` and needs Node.js 22 and pnpm 11, the versions CI uses: `pnpm install`, then `pnpm tauri dev`. `pnpm check` runs svelte-check, which type-checks the JavaScript and the components as CI does. On Linux it also needs the WebKitGTK and tray development packages, for example `libwebkit2gtk-4.1-dev libayatana-appindicator3-dev librsvg2-dev libdbus-1-dev pkg-config patchelf` on Debian and Ubuntu. While the app runs, its background loop holds the same lock as a manual `clean --apply` during each pass, and it uses the state directory from the environment it was started in.

The project's update public key is committed in `app/src-tauri/tauri.conf.json`, so a copy you build with `pnpm tauri build` checks the official GitHub releases like an installed one (on Windows, macOS and as a Linux AppImage), and pressing Install replaces it with the official signed build; `pnpm tauri dev` checks too on Windows and macOS. Turn off "Check for updates automatically" in Settings, or blank `plugins.updater.pubkey` before building, to keep your build.

## Layout

| Path | Role |
| --- | --- |
| `crates/sweep-core` | Read-only detection: rules, verdicts, sessions, processes. Nothing here changes the disk. |
| `crates/sweep-actions` | Everything that changes the disk: clean, quarantine, journal, daemon, settings. |
| `crates/sweep-cli` | The `sweep` binary, including the read-only MCP server and the session hook. |
| `app/` | Desktop app (Tauri and Svelte): tray, background loop, settings, updates. Interface strings are in `app/src/lib/locales`, one file per language, with English as the fallback. |
| `app/src-tauri/tauri.conf.json` | Tauri settings shared by every system. `tauri.windows.conf.json`, `tauri.macos.conf.json` and `tauri.linux.conf.json` add each system's bundle targets and options on top of it. |
| `site/` | Static landing page and privacy page. No build step; fonts, images and styles are served from the folder itself (Geist under the OFL, in `site/fonts`). The one external request is the landing page's call to `api.github.com` for the latest release, disclosed in `PRIVACY.md` and `privacy.html`. |

## Writing or changing a rule

These are requirements, not preferences.

1. **A failed check must keep the item.** If a gate cannot run (git fails, a file is unreadable, the process table is unavailable), the result is `review` or `keep`, never `safe`. "Unknown" is never read as "nobody is using it".
2. **Never delete directly.** A rule chooses one of the existing actions: the owning tool's own cleaner, `git worktree remove` without `--force`, a quarantine move, or a manual hint. Do not add code that removes user files outside the quarantine purge.
3. **`safe` must be provable.** Use `safe` only when a deterministic check shows nothing is lost, for example a cleaner that drops unreferenced entries. A cleaner that wipes a whole cache is `review`. Anything slow to download again or that may hold user data is `review` with a manual hint.
4. **Detection stays read-only.** A scan must not write to the things it inspects. This includes side effects such as git refreshing an index.
5. **Journal every action.** Write the intent before touching the disk and the result after, including skips and failures with a reason a user can act on.
6. **Say how big, honestly.** Set `exact` to false when the size is an upper bound, and measure what was actually freed.
7. **Reasons are user-facing.** One plain sentence, in English, explaining why the item got its verdict.
8. **A label is an identifier.** `--approve` and `auto_clean_rules` match labels exactly, so renaming one changes what users have opted into. Automatic cleaning only ever takes `safe` candidates.
9. **Agents stay read-only.** An MCP tool must not write to disk, start a scan, or return full command lines or working directories. The opt-in `SessionEnd` hook is the one hook that acts: it takes only the folder Claude Code reports, removes only the linked worktree around it, and goes through the same gates and journal as `clean --apply`.

## Tests

- **Tests only on temporary directories.** Create fixtures under the system temp directory, with a name unique to the test, and remove them afterwards. A test must never read or modify real caches, repositories, the real state directory or the real session registry.
- Inject the environment and liveness signals instead of reading the developer's own; a session running on the machine that runs the tests must not change the outcome.
- Every new gate needs a test for the case where it trips and a test for the case where it cannot run.
- A change to an action needs a test that reads the journal back.

## Pull requests

- Keep changes small and focused; unrelated refactors make safety review harder.
- Use [Conventional Commits](https://www.conventionalcommits.org/) for commit messages (`feat`, `fix`, `refactor`, `test`, `docs`, `chore`).
- Describe what could go wrong with the change and how the tests cover it.
- Security issues go through [SECURITY.md](SECURITY.md), not public issues.

## Licence

By contributing you agree that your contribution is dual licensed under MIT or Apache-2.0, as described in the [README](README.md#licence).
