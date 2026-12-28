# Changelog

## [1.3.0](https://github.com/jrmy-dev/sweep/compare/v1.2.2...v1.3.0) (2026-12-28)

### Features

* let sweep clean approved review items that only had a manual hint ([#25](https://github.com/jrmy-dev/sweep/issues/25)) ([db822e6](https://github.com/jrmy-dev/sweep/commit/db822e6d6255c52d0e316f1f4a2726ab14886c2e))

### Bug Fixes

* let the manifest check read the draft release ([#24](https://github.com/jrmy-dev/sweep/issues/24)) ([a26a347](https://github.com/jrmy-dev/sweep/commit/a26a347d7c0f174f1328a78006a6c9d9489207df))

## [1.2.2](https://github.com/jrmy-dev/sweep/compare/v1.2.1...v1.2.2) (2026-12-28)

### Bug Fixes

* keep the tray's free space current between background passes ([#23](https://github.com/jrmy-dev/sweep/issues/23)) ([9a58dcc](https://github.com/jrmy-dev/sweep/commit/9a58dccc65b748ee9a352fd1078a212ea7b37aa5))

## [1.2.1](https://github.com/jrmy-dev/sweep/compare/v1.2.0...v1.2.1) (2026-12-28)

### Bug Fixes

* publish the release only once latest.json is uploaded ([#22](https://github.com/jrmy-dev/sweep/issues/22)) ([ae60e8f](https://github.com/jrmy-dev/sweep/commit/ae60e8f71623ada2365b365bd02d1d81c4d8a341))

## [1.2.0](https://github.com/jrmy-dev/sweep/compare/v1.1.0...v1.2.0) (2026-12-28)

### Features

* scan Claude Code temp folders on macOS and Linux ([e5b6494](https://github.com/jrmy-dev/sweep/commit/e5b6494913f6a90acb19d915c33e4ab18ee2e399))

## [1.1.0](https://github.com/jrmy-dev/sweep/compare/v1.0.1...v1.1.0) (2026-12-27)

### Features

* add --run to sweep history ([47c43f8](https://github.com/jrmy-dev/sweep/commit/47c43f8bc3b548842dd24b3a1cbde658b18050f6)), closes [#4](https://github.com/jrmy-dev/sweep/issues/4)
* add a copy button to commands in By hand hints ([56e1263](https://github.com/jrmy-dev/sweep/commit/56e12630492f72bb811e6960932ffade03cbef0f)), closes [#7](https://github.com/jrmy-dev/sweep/issues/7)
* print the manual hint under manual-only candidates in sweep scan ([3fec4cc](https://github.com/jrmy-dev/sweep/commit/3fec4ccf0cdf8f19f7f7a4751b430e027f823d07)), closes [#2](https://github.com/jrmy-dev/sweep/issues/2)
* show sizes under 1 MB in KB in CLI output ([9f0da1f](https://github.com/jrmy-dev/sweep/commit/9f0da1f17c70aef6feca9cef6cf84b0c121e3f40)), closes [#3](https://github.com/jrmy-dev/sweep/issues/3)

## [1.0.1](https://github.com/jrmy-dev/sweep/compare/v1.0.0...v1.0.1) (2026-12-26)

### Bug Fixes

* tell agents when to use each MCP tool and what it returns ([2cc9c58](https://github.com/jrmy-dev/sweep/commit/2cc9c582a9cf3c6e3ce6eefb56ed18c4f6e82453))

## [1.0.0](https://github.com/jrmy-dev/sweep/compare/v0.8.0...v1.0.0) (2026-12-26)

### ⚠ BREAKING CHANGES

* from 1.0.0 on, the command line, the MCP tools, the rule labels and the config file follow semantic versioning: an incompatible change to any of them comes with a new major version. This release itself changes none of them.

### Features

* declare the command line, MCP tools and config stable ([5cc1acf](https://github.com/jrmy-dev/sweep/commit/5cc1acfae095b3bccb8a06c0328e4ab6e8bfc4f8))

## [0.8.0](https://github.com/jrmy-dev/sweep/compare/v0.7.0...v0.8.0) (2026-12-26)

### Features

* confirm before cleaning items that cannot be restored ([670e5a0](https://github.com/jrmy-dev/sweep/commit/670e5a0aae1b66530f531ad6639a7df47f8ed584))
* polish the desktop app interface ([c974580](https://github.com/jrmy-dev/sweep/commit/c97458051a26b170baf44cd1b2f4a90b8e8ba51f))
* support macOS and Linux and update the app automatically ([e973ef9](https://github.com/jrmy-dev/sweep/commit/e973ef9bdfbea9f98a106227a9904b132b086fc8))
* translate journal outcomes and tighten cleaning gates ([6b7d377](https://github.com/jrmy-dev/sweep/commit/6b7d377eb2187b76211453ef8d881114dcc20e33))

### Bug Fixes

* keep live session folders out of MCP answers ([da9b23d](https://github.com/jrmy-dev/sweep/commit/da9b23df59af37582c0a430c919942eda0bad147))
* stop taking other npm-prefixed scripts for npm ([ff52b11](https://github.com/jrmy-dev/sweep/commit/ff52b11ee331b931f934740560cf32f307096eda))
* use an app identifier the project owns ([20d8902](https://github.com/jrmy-dev/sweep/commit/20d8902046217184102035c4c584e80499fde81c))
* wait briefly for a lock a starting child still holds on Unix ([778a281](https://github.com/jrmy-dev/sweep/commit/778a281ed3816d85d5827a6cc767794526087565))

## [0.7.0](https://github.com/jrmy-dev/sweep/compare/v0.6.0...v0.7.0) (2026-12-18)

### Features

* make the app screens easier to follow ([4a8c7d4](https://github.com/jrmy-dev/sweep/commit/4a8c7d45f330f05a3690bb9ced418bb8a2806007))
* translate scan explanations in the app ([3796bdc](https://github.com/jrmy-dev/sweep/commit/3796bdcd934c0deecb9f0ff5ac939a5fb019a191))

## [0.6.0](https://github.com/jrmy-dev/sweep/compare/v0.5.0...v0.6.0) (2026-12-18)

### Features

* remove agent worktrees at session end and add an AI second opinion ([eb2388f](https://github.com/jrmy-dev/sweep/commit/eb2388f8977ced7fdce4a47e915f2ec2d79444d5))

## [0.5.0](https://github.com/jrmy-dev/sweep/compare/v0.4.1...v0.5.0) (2026-12-18)

### Features

* let squash-merged agent branches pass the unpushed-commits gate ([385e795](https://github.com/jrmy-dev/sweep/commit/385e795f4ac411dbf70f46863305b6459f8563f0))

## [0.4.1](https://github.com/jrmy-dev/sweep/compare/v0.4.0...v0.4.1) (2026-12-18)

### Bug Fixes

* stop false worktree keeps and show honest app figures ([644f3f2](https://github.com/jrmy-dev/sweep/commit/644f3f2618bc0951308d4c36038019cb20fb206b))

## [0.4.0](https://github.com/jrmy-dev/sweep/compare/v0.3.0...v0.4.0) (2026-12-18)

### Features

* start containers again after compacting Docker's disk ([7d11121](https://github.com/jrmy-dev/sweep/commit/7d11121954a8e4afb40e1084fa6a588f957af2a9))

## [0.3.0](https://github.com/jrmy-dev/sweep/compare/v0.2.0...v0.3.0) (2026-12-18)

### Features

* compact Docker's data disk on approval ([aa5fad6](https://github.com/jrmy-dev/sweep/commit/aa5fad6aa8067a6d550bf7f590f4c72abc8560cb))

### Bug Fixes

* name a compaction in the history and note an unchanged disk ([f42ccd0](https://github.com/jrmy-dev/sweep/commit/f42ccd016e8675fb607b30b03a87a2b51f157834))

## [0.2.0](https://github.com/jrmy-dev/sweep/compare/v0.1.0...v0.2.0) (2026-12-17)

### Features

* clean stale build folders and unused Docker images ([287845a](https://github.com/jrmy-dev/sweep/commit/287845ae573986eef971903ff9f4ad4ac9962d81))

### Bug Fixes

* show candidates that share a path ([721de35](https://github.com/jrmy-dev/sweep/commit/721de35ba22c08edc347124a3240bb3558c73f99))
