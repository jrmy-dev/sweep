## What changes

<!-- One or two sentences. Link the issue if there is one. -->

## What could go wrong

<!-- What this could break, delete or misreport on someone's disk, and which tests cover it. -->

## Checklist

- [ ] `cargo test` passes
- [ ] `cargo clippy --all-targets -- -D warnings` passes
- [ ] New UI strings are in all 8 files of `app/src/lib/locales/` (or there are none)
- [ ] A change to an action has a test that reads the journal back (or there is none)
- [ ] The title is a [Conventional Commit](https://www.conventionalcommits.org/) (`feat:`, `fix:`, ...)
