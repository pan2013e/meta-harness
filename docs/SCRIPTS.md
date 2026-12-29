# Helper scripts

Run these commands from the repository root unless a row names a different host or directory. Start with the [toolchain setup](DEVELOPMENT.md#toolchain). Use the [verification commands](DEVELOPMENT.md#verification) before handing off a change. Replace placeholders such as `IMAGE` and `PACKAGE` with your own values.

## Build, test, and capture

On Linux, run `/usr/bin/python3 -B scripts/test_browser_apt.py` to test the [browser dependency cache](BROWSER-BASELINE.md#ubuntu-browser-dependencies) in temporary directories. The download and restore commands in `scripts/browser_apt.py` are for disposable GitHub-hosted CI runners only.

| Task | Command | Result or prerequisite |
| --- | --- | --- |
| Check version consistency | `node scripts/version.mjs --check` | Checks the Rust, web, and Electron manifests and lockfiles. |
| Make a patch version bump | `node scripts/version.mjs patch` | Updates all manifests and lockfiles together. The script also accepts `minor`, `major`, or an explicit version. |
| Run focused Rust tests | `node scripts/cargo-cache.mjs test --locked -p mh-core` | Replace `mh-core` with the crate under test. Use any Cargo subcommand through the launcher to share compiler artifacts across worktrees. [Cache setup and cleanup](DEVELOPMENT.md#toolchain) |
| Inspect the shared compiler cache | `node scripts/cargo-cache.mjs --show-stats` | Reports hits and cache size. Use `--stop-server` to stop the cache server after builds finish. |
| Build the standalone server | `node scripts/build.mjs --cli-only` | Installs web dependencies, builds the assets, and writes the CLI to `dist/cli`. |
| Build or smoke-test Electron | `node scripts/build.mjs` or `node scripts/build.mjs --unpacked` | Writes desktop artifacts to `dist/desktop`. Use `--unpacked` to open the build locally without creating an installer. |
| Test the browser UI | `npm --prefix web run test:e2e` | Build the web assets and `mh-test-fixture` and install Playwright browsers first. Tests use offline fixture data. [Browser setup](DEVELOPMENT.md#verification) |
| Capture screenshots | `node scripts/capture-ui-screenshots.mjs --build --browser chromium --out ui-review` | Install web dependencies and the Playwright browser first. The script writes a gallery and manifest. Omit `--build` to reuse the existing web assets and fixture. Use `--theme all` for a release capture. |
| Capture iPhone safe areas | `node scripts/capture-ui-screenshots.mjs --browser webkit --theme all --safe-area-top 59 --safe-area-bottom 34 --header-comparison --out ui-review/headers` | Reuse the built web assets and fixture. Captures the workspace, open drawer, Settings, and a bottom sheet at 390×844. The comparison mode defaults to 59 px at the top and 34 px at the bottom. |
| Test a Meta-Harness executor checkout | `bash scripts/test-in-executor.sh --probe` or `bash scripts/test-in-executor.sh --check` | Run in your own writable executor checkout inside the Linux container. Cargo output and executable fixtures use its `target/`, with a checkout-specific compiler cache and a short Linux socket for deep paths. Use `--probe` to check temporary execution and Git, `--check` for the supported checks, or `-- COMMAND ARG` for a focused command. [Executor workflow](REMOTE.md#develop-meta-harness-in-its-own-workspace) |
| Test the release and deployment helpers | `node --test scripts/update-container.test.mjs scripts/check-container-layers.test.mjs scripts/test-harness-handshake.test.mjs` | Uses fixtures in place of Docker upgrades, registry changes, and live provider sign-in. |
| Test Microsoft Store submission handling | `pwsh -File scripts/test-store-submission.ps1` | Requires PowerShell 7.3 or later and uses a fixture backend. |

For a focused rerun, pass the test name after `--` in Cargo. For example, `node scripts/cargo-cache.mjs test --locked -p mh-server --test e2e_switch -- TEST_NAME --test-threads=1` runs a matching integration test in isolation. In Playwright, `npm --prefix web run test:e2e -- --project desktop-chromium --grep "TEST_TITLE"` selects a single browser profile and matching test titles.

## Docker development and deployment

| Task | Command | Host or effect |
| --- | --- | --- |
| Export and validate the Compose bundle | `docker buildx build --target deployment --output type=local,dest=target/deployment .`, then `bash scripts/test-deployment-compose.sh target/deployment` | Requires Bash, Docker Buildx, Docker Compose, Node.js, and jq. Tests the exported bundle and its Compose combinations. |
| Test an image refresh | `bash scripts/test-container-refresh.sh` | Run on a Linux Docker host with Buildx and jq. Uses a temporary loopback registry and builders. |
| Smoke-test a built image | `bash scripts/test-container-packages.sh IMAGE` | Run on a disposable Linux Docker builder. Exercises packaged commands, Chromium font rendering, the Compose bundle, web shell, and worker restrictions. |
| Verify the image can build the project | `bash scripts/test-container-development.sh IMAGE ARCH REVISION` | Use a native Linux Docker host and matching `amd64` or `arm64` image. Uses the tracked source at `REVISION`, which defaults to `HEAD`. |
| Check or update a deployment | `node scripts/update-container.mjs preflight` or `node scripts/update-container.mjs X.Y.Z` | Run the copy from the deployment bundle on the Docker host. `preflight` checks the configured image. A version argument pulls that version and updates the configured Compose services. [Deployment updates](REMOTE.md#update-a-deployment) |
| Share a Mac project folder | `node scripts/share-workspace.mjs FOLDER PRIVATE_PATH` | Run the copy from the deployment bundle on the Mac that owns the files. Requires Docker Compose, a running app, Mutagen, and an empty workspace volume. Extra paths are excluded from the two-way sync. [Folder sharing](REMOTE.md#share-a-mac-folder-including-the-home-folder) |

## Packaging and release workflows

Use the [release checklist](RELEASE-CHECKLIST.md) for the sequence, credentials, and manual checks. These are the useful local entry points.

| Task | Command | Result or prerequisite |
| --- | --- | --- |
| Check the release changelog | `node scripts/release-notes.mjs vX.Y.Z` | Prints the versioned notes after checking that the tag matches the workspace version and the Unreleased section is empty. |
| Generate macOS update assets | `node scripts/prepare-macos-update.mjs X.Y.Z dist/desktop/meta-harness-desktop-macos-arm64.dmg` | Run with the built DMG, GitHub CLI, and Zstandard available. Writes update assets next to the DMG. |
| Validate a Store package locally | `pwsh -File scripts/submit-store-appx.ps1 -PackagePath PACKAGE -ExpectedVersion X.Y.Z.0` | Prints validated package metadata. The Store workflow uses `-CheckAccess` to check Partner Center access and `-Submit` to submit the package. |
| Inventory a Linux release image | `bash scripts/audit-container.sh IMAGE ARCH OUT_DIR` | Run on the matching Linux architecture with Docker, jq, curl, and sha256sum. Writes OSV reports and an npm inventory to `OUT_DIR`. |

The workflows pass the required inputs and credentials to the following helpers.

| Workflow or caller | Helpers |
| --- | --- |
| [Release build](../.github/workflows/release-build.yml) | `resolve-agent-versions.mjs` resolves provider versions once for both architectures. `build-container-image.sh` builds release images or refreshes harness layers and pushes to GHCR. `image-platform-digest.mjs` extracts the native digest from registry JSON. `check-container-layers.mjs` verifies the unchanged layers. `harness-compatibility-notes.mjs` turns both ACP reports into publication notes. |
| Container release tests and audit | `test-harness-handshake.mjs` runs inside an offline build container and writes ACP results. `test-container-shell.mjs` runs inside the disposable container created by `test-container-packages.sh`. `container-npm-sbom.mjs` inventories the installed Node packages inside the image. |
| [Store submission](../.github/workflows/store-submit.yml) | `build.mjs --store` builds the Windows package with the Store identity supplied by the workflow. `store-submission.psm1` implements package validation and Partner Center calls for `submit-store-appx.ps1`. |
| [Store release attachment](../.github/workflows/store-release-asset.yml) | `store-download/` is the .NET helper that retrieves the signed Store package. `attach-store-release.ps1` verifies its signature, architecture, identity, and version before uploading it to the public GitHub release. |
