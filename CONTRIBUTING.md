# Contributing

Thanks for considering a contribution. sweep acts on other people's disks, so the bar for changes that touch detection or actions is deliberately high.

## Build and test

Requirements: a recent stable Rust toolchain and Git on your `PATH`. sweep targets Windows 11.

```powershell
cargo build
cargo test
cargo clippy --all-targets -- -D warnings
```

The desktop shell in `app/src-tauri` is a separate Cargo workspace; CI runs `cargo check` and `cargo clippy -- -D warnings` there as well.

Try a change against your own machine with read-only commands first:

```powershell
cargo run -p sweep-cli -- scan --fresh
cargo run -p sweep-cli -- clean          # dry run, prints the plan
```

To keep experiments away from your real journal and quarantine, point sweep at a scratch state directory:

```powershell
$env:SWEEP_STATE_DIR = "$env:TEMP\sweep-dev-state"
```

The desktop app is in `app/` and needs Node.js and pnpm: `pnpm install`, then `pnpm tauri dev`. While the app runs, its background loop holds the same lock as a manual `clean --apply` during each pass, and it uses the state directory from the environment it was started in.

## Layout

| Path | Role |
| --- | --- |
| `crates/sweep-core` | Read-only detection: rules, verdicts, sessions, processes. Nothing here changes the disk. |
| `crates/sweep-actions` | Everything that changes the disk: clean, quarantine, journal, daemon, settings. |
| `crates/sweep-cli` | The `sweep` binary, including the read-only MCP server and the session hook. |
| `app/` | Desktop app (Tauri and Svelte): tray, background loop, settings. Interface strings are in `app/src/lib/locales`, one file per language, with English as the fallback. |
| `site/` | Static landing page. No build step, no external assets. |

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
