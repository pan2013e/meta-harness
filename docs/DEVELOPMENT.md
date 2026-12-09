# Develop Meta-Harness

Use this guide to build, test, and package the app. Read [the engineering contract](../AGENTS.md) before changing code. For system behavior and API contracts, see [the technical specification](SPECIFICATION.md).

## Toolchain

Install Node.js 24 with npm, Git, stable Rust with rustfmt and Clippy, and a C/C++ toolchain. Windows supports Visual Studio C++ Build Tools or a matching WinLibs MinGW-w64 toolchain. macOS needs Xcode Command Line Tools. Linux needs its distribution's build tools. The Docker image includes these tools and GitHub CLI. [Platform setup](../AGENTS.md#3-environment--toolchain-bootstrap-notes-windows-macos--linux) · [Develop inside Meta-Harness](REMOTE.md#develop-meta-harness-in-its-own-workspace)

## Local development

From the repository root, install the web dependencies, build the assets embedded by the Rust server, and start the backend as a standard user.

```sh
npm --prefix web ci
npm --prefix web run build
cargo run --locked --bin meta-harness -- --no-open --no-tray
```

Open the local sign-in URL printed by the CLI for the embedded UI. The link expires after ten minutes and pairs one browser. For hot reload, start the backend with `--auth-token <TOKEN>` and run `npm --prefix web run dev` in a second terminal. Open the URL printed by Vite and enter the same token on the sign-in screen.

To keep a development instance separate from an existing app, set `MH_DATA_DIR`, `MH_CONFIG_DIR`, and `MH_WORKSPACE_DIR` to temporary directories and choose another loopback port with `--bind`. When using Vite with that instance, point the proxy targets in [the Vite configuration](../web/vite.config.ts) at the same test port.

## UI corner radii

Platform values live in `web/src/platform-corners.css`. The browser identifies the client platform, so a Linux server can still show the iOS style on an iPhone. Use `rounded-sm` for small details, `rounded-md` for controls, `rounded-lg` for cards, and `rounded-full` for pills or circles. `rounded-message`, `rounded-code`, and `rounded-menu` name chat bubbles, code blocks, and floating menus explicitly. `ModalDialog` and coarse-pointer context menus apply the dialog and sheet values directly. Use `dialog-actions` for actions that should share the dialog’s radius. The composer surface and its main actions share the platform card radius. Apply theme colors independently.

Windows follows Fluent geometry. macOS and iOS use app-defined values informed by Apple’s controls and sheets. Android uses a Material 3-inspired scale. Linux uses an Adwaita-inspired default because Linux desktop environments use different themes.

## Verification

Run the checks from the repository root in this order. The web build must finish before Cargo embeds its assets.

```sh
node scripts/version.mjs --check
npm --prefix web run typecheck
npm --prefix web run test
npm --prefix web run build
cargo fmt --all -- --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace
```

Build the browser fixture after the web build, then run Playwright.

```sh
cargo build --locked --bin mh-test-fixture
npm --prefix web exec -- playwright install chromium firefox webkit
npm --prefix web run test:e2e
```

On Linux, add `--with-deps` to the browser installation command to install system libraries. CI runs desktop Chromium, Firefox, and WebKit, plus Chromium with an Android profile and WebKit with an iPhone profile, on Ubuntu, macOS, and Windows. The browser fixture uses temporary data and offline agents. Physical-device checks belong in the [manual release checklist](RELEASE-CHECKLIST.md).

## Documentation media

With the web app, browser fixture, and Playwright browser installed, capture screenshots from the current workbench.

```sh
npm --prefix web run screenshots -- --out ui-review --browser chromium
```

The gallery includes desktop captures at 1440 × 900 CSS pixels with 2× device scale and a separate mobile set. Use a fresh output directory for each run. Capture the README GIF from the same UI with offline demo data and representative model names. Keep the cursor visible as it moves between controls, mark clicks, and hold each result long enough to read at the width of the README.

For each release, capture all themes with `npm --prefix web run screenshots -- --theme all --out docs/media/screenshots/vMAJOR.MINOR.PATCH/workbench --browser chromium`. Capture desktop and mobile views for the changed workflows too, then link the galleries from the version folder. Commit the archive before tagging the release. [Release screenshot archive](media/screenshots/README.md)

## Build and release

Run `node scripts/build.mjs --cli-only` for a standalone binary in `dist/cli`. Run `node scripts/build.mjs` to also build the Electron app in `dist/desktop`. Use `--unpacked` for an Electron packaging smoke test.

Follow the repository's versioning rules for release changes and record noteworthy changes under **Unreleased**. For macOS and Windows packaging, signing, and publication, see the [build and release reference](SPECIFICATION.md#74-build-and-versioning) and the [manual release checklist](RELEASE-CHECKLIST.md).
