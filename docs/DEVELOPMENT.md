# Develop Meta-Harness

Use this guide to build, test, and package the app. Read [the engineering contract](../AGENTS.md) before changing code. For system behavior and API contracts, see [the technical specification](SPECIFICATION.md).

Find the command for a specific build, test, screenshot, container, or release task in the [helper script guide](SCRIPTS.md).

## Toolchain

Install Node.js 24 with npm, Git, stable Rust with rustfmt and Clippy, sccache, and a C/C++ toolchain. Windows supports Visual Studio C++ Build Tools or a matching WinLibs MinGW-w64 toolchain. macOS needs Xcode Command Line Tools. Linux needs its distribution's build tools. The Docker image includes these tools and GitHub CLI. [Platform setup](../AGENTS.md#3-environment--toolchain-bootstrap-notes-windows-macos--linux) · [Develop inside Meta-Harness](REMOTE.md#develop-meta-harness-in-its-own-workspace)

Cargo requires `sccache` on `PATH`. Install it with `winget install --id Mozilla.sccache -e` on Windows, `brew install sccache` on macOS, or your Linux package manager, such as `sudo apt install sccache` on Debian. Confirm with `sccache --version`. [sccache installation](https://github.com/mozilla/sccache#installation)

Run Rust builds through `node scripts/cargo-cache.mjs` from worktrees with write access to the main checkout. They share its Git-ignored `.sccache/shared/` directory, capped at **10 GiB** by default. Set `SCCACHE_CACHE_SIZE` to adjust the cap and restart the cache server to apply the new limit. Run `node scripts/cargo-cache.mjs --show-stats` to see hits and disk usage. To reclaim the cache, finish any running builds, stop the server with `node scripts/cargo-cache.mjs --stop-server` if it is still running, and delete `.sccache/shared/` in the main checkout. Direct Cargo calls default to a 512 MiB compiler cache under `.sccache/direct/`. Use `cargo clean` in each worktree to reclaim its separate `target/` outputs.

## Local development

From the repository root, install the web dependencies, build the assets embedded by the Rust server, and start the backend as a standard user.

```sh
npm --prefix web ci
npm --prefix web run build
node scripts/cargo-cache.mjs run --locked --bin meta-harness -- --no-open --no-tray
```

Open the local sign-in URL printed by the CLI for the embedded UI. The link expires after ten minutes and pairs one browser. For hot reload, start the backend with `--auth-token <TOKEN>` and run `npm --prefix web run dev` in a second terminal. Open the URL printed by Vite and enter the same token on the sign-in screen.

To keep a development instance separate from an existing app, set `MH_DATA_DIR`, `MH_CONFIG_DIR`, and `MH_WORKSPACE_DIR` to temporary directories and choose another loopback port with `--bind`. When using Vite with that instance, point the proxy targets in [the Vite configuration](../web/vite.config.ts) at the same test port.

## UI corner radii

Platform values live in `web/src/platform-corners.css`. The browser identifies the client platform, so a Linux server can still show the iOS style on an iPhone. Use `rounded-sm` for small details, `rounded-md` for controls, `rounded-lg` for cards, `rounded-menu` for floating menus and tooltips, and `rounded-2xl` for dialogs. Use `rounded-full` for circular indicators, switches, progress tracks, and sheet handles. `rounded-message` and `rounded-code` use the card radius. The composer uses the card radius and its buttons use the control radius. Set `presentation="ios-sheet"` on tall dialogs that should dock to the bottom of narrow iPhones. Use `Button` or `IconButton` with a `tooltip` for in-page descriptions of controls.

Windows follows Fluent geometry. macOS and iOS use app-defined values informed by Apple’s controls and sheets. Android uses a Material 3-inspired scale. Linux uses an Adwaita-inspired default because Linux desktop environments use different themes.

## Verification

**Working inside a Docker executor?** Use `bash scripts/test-in-executor.sh --probe`, then `bash scripts/test-in-executor.sh --check`. Run individual tests through `bash scripts/test-in-executor.sh -- COMMAND`. Direct test processes can commit temporary fixture changes to your managed branch. Use the [executor verification matrix](REMOTE.md#executor-verification) for commands that require a separate host.

Run the checks from the repository root in this order. The web build must finish before Cargo embeds its assets.

```sh
node scripts/version.mjs --check
npm --prefix web run typecheck
npm --prefix web run test
npm --prefix web run build
cargo fmt --all -- --check
node scripts/cargo-cache.mjs clippy --locked --workspace --all-targets -- -D warnings
node scripts/cargo-cache.mjs test --locked --workspace
```

Build the browser fixture after the web build, then run Playwright.

```sh
node scripts/cargo-cache.mjs build --locked --bin mh-test-fixture
npm --prefix web exec -- playwright install chromium firefox webkit
npm --prefix web run test:e2e
```

On Linux, add `--with-deps` to the browser installation command to install system libraries. CI runs desktop Chromium, Firefox, and WebKit, plus Chromium with an Android profile and WebKit with an iPhone profile, on Ubuntu, macOS, and Windows. The browser fixture uses temporary data and offline agents. Physical-device checks belong in the [manual release checklist](RELEASE-CHECKLIST.md).

### Browser CI

The CI workflow prepares the web assets and offline fixture on each OS. Rust checks and browser jobs then run independently. Rerun a failed browser job only after investigating its trace. A rerun is excluded from the first-pass streak. Playwright retries are disabled and a flaky result fails the job.

Normal CI runs three shards on Windows and two each on Ubuntu and macOS. Every `@platform` case runs once per OS and each remaining case runs once across the matrix. To measure a full suite on each OS, dispatch **CI** with **Run every browser case on every OS** enabled. This runs nine shards on Windows and six each on Ubuntu and macOS. Windows CI uses one browser worker per runner during the [concurrency trial](BROWSER-BASELINE.md#windows-concurrency-trial). Ubuntu, macOS and local runs retain two. The macOS matrix requests at most two browser runners at once, so a full run on macOS proceeds in three pairs. All shards must succeed on the first attempt.

`scripts/browser-shards.mjs` assigns longer cases first using mean seconds per case in each spec from the [baseline](BROWSER-BASELINE.md). New specs start at six seconds per case. The reporter checks the loaded tests against the generated list. Run `node --test scripts/browser-shards.test.mjs` to check the distribution rules.

## Documentation media

With the web app, browser fixture, and Playwright browser installed, capture screenshots from the current workbench.

```sh
npm --prefix web run screenshots -- --out ui-review --browser chromium
```

The gallery includes desktop captures at 1440 × 900 CSS pixels with 2× device scale and a separate mobile set. Use a fresh output directory for each run. Capture the README GIF from the same UI with offline demo data and representative model names. Keep the cursor visible as it moves between controls, mark clicks, and hold each result long enough to read at the width of the README.

For each release, capture all themes with `npm --prefix web run screenshots -- --theme all --out docs/media/screenshots/vMAJOR.MINOR.PATCH/workbench --browser chromium`. Repeat with one environment variable at a time and change the output directory for each run.

| Directory | Capture option |
| --- | --- |
| `base-update` | `MH_SCREENSHOT_BASE_UPDATE=1` |
| `storage-caches` | `MH_SCREENSHOT_STORAGE_CACHES=1` |
| `notifications` | `MH_SCREENSHOT_NOTIFICATIONS=1` |

For `headers`, clear the capture variables and use `--browser webkit --header-comparison --safe-area-top 59 --safe-area-bottom 34` with `--theme all`.

Include desktop and mobile views of changed workflows. Link the galleries from the version README, inspect the images and run `node scripts/check-ui-gallery.mjs vMAJOR.MINOR.PATCH`. Once verified, update the [index](media/screenshots/README.md), point historical references to GitHub tags and replace the previous gallery in the same commit before tagging.

Set `MH_SCREENSHOT_RELEASE_WORKFLOWS=1` for queued reviews, published PR links, Docker demo ownership, wrapper maintenance and the Claude usage pause. Set `MH_SCREENSHOT_GIT_RECOVERY=1` for the Git recovery and checkpoint captures. Set `MH_SCREENSHOT_STORAGE_CACHES=1` for the Storage & Data gallery. It uses offline example cache sizes to show the cleanup action and per-tool totals on desktop and mobile.

## Build and release

### Maintenance decisions for [#92](https://github.com/pan2013e/meta-harness/issues/92)

- **Version conflicts.** Keep the synchronized per-change bump and changelog policy for now. Integration-only bumps would avoid conflicts across parallel branches, but independent builds of those branches would all report the same version, including the bundled guide. We currently have no required integration job assigning the version before packaging. When branches diverge, retain dependency changes, align version fields with the new base and run the version script once. Verify with `node scripts/version.mjs --check` before committing.
- **Session contracts.** Keep the named TypeScript requests and a typed fixture shared with Rust. The server uses custom deserialization to distinguish omission from clearing a nullable field. Generated structural types alone would still require runtime tests of defaults and persisted values. Run `npm --prefix web test -- sessionRestContract` and `cargo test --locked -p mh-server --test session_rest_contract` when changing those endpoints.
- **Compatibility.** Keep existing SQLite migrations, profile-scoped resume IDs, and unscoped IDs for native default profiles. The schema-43 upgrade test checks the old ACP ID, cursor and persona choices through a reopen. The dispatch tests check recovery of an approval after editing defaults and restarting. The old built-in reset endpoint still returns HTTP 403 for older clients. Its unused browser binding and destructive reset implementation have been removed. Edited guides are backed up during startup.

For focused verification use `npm --prefix web test -- App.drafts`, `cargo test --locked -p mh-server --test e2e_switch dispatch_settings`, `cargo test --locked -p mh-store v43_session_upgrade`, and `cargo test --locked -p mh-acp --lib worktree::`. Apply the [Docker executor wrapper](REMOTE.md#executor-verification) inside managed checkouts and run the complete platform matrix before integration.

Run `node scripts/build.mjs --cli-only` for a standalone binary in `dist/cli`. Run `node scripts/build.mjs` to also build the Electron app in `dist/desktop`. Use `--unpacked` for an Electron packaging smoke test.

Follow the repository's versioning rules for release changes and record noteworthy changes under **Unreleased**. For macOS and Windows packaging, signing, and publication, see the [build and release reference](SPECIFICATION.md#74-build-and-versioning) and the [manual release checklist](RELEASE-CHECKLIST.md).

## WebSocket contract checks

The [shared fixture](../web/src/types/wsContract.fixture.ts) contains a JSON literal checked against the TypeScript event union with `satisfies`. Rust checks every explicit event name and round-trips the sample payloads through the production Serde types. Vitest feeds the same objects to the application store and checks their effects on status, permissions, the Git summary and paused handoffs.

When changing an event, update the Rust variant, the web union and the fixture in one change. Keep the literal valid JSON, add a representative payload for each changed shape, and assert the resulting state in [the frontend test](../web/src/store/wsContract.test.ts). Include nullable values and omitted optional fields. Run `npm --prefix web run typecheck`, `npm --prefix web test -- wsContract`, and `cargo test --locked -p mh-core --test ws_contract`. Normal CI runs these checks through the web and Rust suites. Use the same approach when a REST response acquires a second independently maintained shape.

## Harness compatibility checks

Run `node --test scripts/test-harness-handshake.test.mjs` and `cargo test --locked -p mh-acp` offline. The mock drives real ACP prompt, update, permission and cancellation paths without live provider access. Sanitized records exercise current and older history and capability shapes. A missing usage percentage must stay unavailable. An incompatible initialize result identifies the adapter and requires ACP v1. A missing required permission mode fails the turn.

Before promoting a new pair, run **Release build** with **publish** off. Each architecture stages the resolved CLI and wrapper versions, starts the bundled launchers with disposable profiles and networking disabled, and checks initialization, supported capabilities, configuration choices and session creation. Inspect the per-architecture `acp-*.json` files and the job log. A missing approval mode requires checking the supported mode IDs in `approval.rs`. Preserve the configured permission boundary. The publication workflow reruns the checks and requires matching version evidence from both architectures.

Keep the current transport for this release. A future Rust SDK trial should first decode these fixtures with its protocol types, then separately compare callback routing, cancellation and process cleanup against the mock integration suite. Executable discovery, package management, profile sign-in, quota probes and native transcript parsing remain vendor-specific work.
