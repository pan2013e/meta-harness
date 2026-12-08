# Development, Testing, Self-Bootstrapping, & Release Guide

Follow this guide when modifying Meta-Harness itself (including when using Meta-Harness group chats inside the `meta-harness` repo!).

---

## 1. Environment Prerequisites (Windows, macOS, Linux)

Verify tool versions before building:

```sh
node -v    # Node.js 24
npm -v
git --version
cargo --version
```

- **Windows.** Use Visual Studio C++ Build Tools for `stable-x86_64-pc-windows-msvc` or WinLibs MinGW-w64 for `stable-x86_64-pc-windows-gnu`. Make the matching C and C++ tools available to Cargo. Bundled SQLite and tokenizer code use the native compiler.
- **macOS.** Install Xcode Command Line Tools with `xcode-select --install` and install stable Rust with `rustup`.
- **Linux.** Install the distribution's C and C++ development tools and install stable Rust with `rustup`.
- **Meta-Harness Docker image.** GitHub CLI, Node.js, npm, the native compilers, and stable Rust with Cargo, rustfmt, and Clippy are included. Use the installed toolchain in the read-only image. Run the web gates before Cargo so the embedded assets match the checkout. Keep test data and listeners separate from the running workspace.

Install frontend dependencies once:

```sh
npm --prefix web ci
```

---

## 2. Self-Bootstrapping Tips (Running Meta-Harness on Meta-Harness)

Because Meta-Harness uses Git worktrees (`.meta-harness/worktrees/<session_id>/_integration` and `_exec_<handle>`):

1. **Use a separate development instance.** Set `MH_DATA_DIR`, `MH_CONFIG_DIR`, and `MH_WORKSPACE_DIR` to test directories. Launch with `--bind 127.0.0.1:<FREE_PORT> --no-open --no-tray`. The instance then uses its own settings and database and leaves any existing server on port `4410` available. For hot reload, run `npm --prefix web run dev`. Set both proxy targets in your local `web/vite.config.ts` to the test backend port when it differs from `4410`.
2. **Inside a Docker agent executor, use `scripts/test-in-executor.sh`:** Container executors run with private Git state (`GIT_DIR`/`GIT_INDEX_FILE`), so running tests that create temporary Git fixtures directly can conflict with the executor's Git environment. Use the checkout's fixture runner instead:
   - `bash scripts/test-in-executor.sh --probe` — check executor fixture readiness.
   - `bash scripts/test-in-executor.sh --check` — run version check, frontend checks/build, Rust fmt/clippy, and `mh-core`/`mh-store` tests.
   - `bash scripts/test-in-executor.sh -- <cmd>` — run targeted tests in an isolated `target/` fixture dir with repository-specific Git variables cleared only in the subprocess, while verifying the executor's `HEAD` and status remain unchanged. Keep ordinary Git operations in the executor's original environment.
3. **Rebuild `web/dist` before embedding:** `crates/mh-server/src/lib.rs` embeds `../../web/dist` via `RustEmbed` at compile time. Whenever files under `web/` change, run `npm --prefix web run build` BEFORE `cargo build` or `cargo test --locked --workspace`.
4. **Mirror DTO changes across Rust & TypeScript:** Keep serde field names in `crates/mh-core/src/domain.rs`, `crates/mh-core/src/whiteboard.rs`, and `crates/mh-core/src/skills.rs` aligned 1:1 with `web/src/types/api.ts` and `web/src/api/client.ts`.
5. **Normalize paths and skill hashes across operating systems.** Use `/` for workspace-relative paths in stored or wire data. Normalize CRLF to LF when hashing skill text so repository checkout settings yield the same skill fingerprint.

---

## 3. Deterministic Offline Testing

Meta-Harness supports deterministic integration testing without external AI subscriptions or network access:

- `crates/mh-acp/src/mock_agent.rs` speaks ACP stdio JSON-RPC 2.0 through `mock-acp-agent` and `mh-test-fixture mock-agent`. It supports prompt directives after stripping context XML blocks such as `<available_skills>` and `<group_chat_updates>`:
  - `[MOCK:REPLY text="..."]` — Return fixed final output.
  - `[MOCK:WRITE path="src/foo.rs" content="..."]` — Exercise `fs/write_text_file` & unified diff capture.
  - `[MOCK:SH cmd="..."]` — Exercise brokered `terminal/create` + `terminal/wait_for_exit`.
  - `[MOCK:MCP tool="skill_read" args={"skill":"meta-harness-docs"}]` (with optional `permission=required`) — Exercise `meta-harness mcp-bridge` tool calls & auto-approval checks.
  - `[MOCK:ORCH_AUTO]`, `[MOCK:CURATE]`, `[MOCK:SLEEP ms=... until="..."]`, `[MOCK:429]`, `[MOCK:CHILD_UPDATE]` — Cover quota-aware dispatch, memory curation, `<250 ms` cancellation, 429 failover, and child-session filtering.
- See `crates/mh-server/tests/e2e_switch.rs` and `crates/mh-acp/tests/acp_integration.rs` for full end-to-end fixtures.
- Server integration tests launch the mock agent and bridge from `mh-test-fixture`. Release builds package only the `meta-harness` executable and enforce the startup privilege check.
- The server's offline SSH tests use a local shim and a temporary Git repository. A debug server test fixture can select its shim with `MH_SSH_BIN`. Linux CI also runs `ssh_loopback_uses_real_openssh_and_fuse` in `mh-acp` with a real loopback OpenSSH listener, temporary identities, strict host-key checking, and FUSE.
- Linux CI exports the Docker deployment stage through the normal `.dockerignore` and checks its Compose configurations (including `compose.egress.yaml`, `compose.egress-mihomo.yaml`, and `compose.fuse.yaml`) with `scripts/test-deployment-compose.sh`. That check validates the shipped transport, egress-proxy, and FUSE combinations without starting containers. Release smoke runs the same check on the bundle copied from the built image.
- **Browser E2E & UI captures:** After `npm --prefix web run build`, build `cargo build --locked --bin mh-test-fixture` and run `npm --prefix web run test:e2e` (CI covers desktop Chromium/Firefox/WebKit plus Android and iPhone profiles on Windows, macOS, and Linux). Capture fresh UI review screenshots with `npm --prefix web run screenshots -- --out ui-review --browser chromium`. See `docs/DEVELOPMENT.md`.
- To require the same Linux coverage locally, provide FUSE 3, read and write access to `/dev/fuse`, `ssh`, `ssh-keygen`, and the packaged `sshd` with its runtime files. The fixture starts its own loopback listener as a standard user. Set `MH_REQUIRE_LINUX_FUSE=1` and `MH_REQUIRE_LOOPBACK_SSH=1` for the workspace test run. Each strict flag makes missing prerequisites a test failure.
- For native mount changes, verify the driver is present before interpreting a green test run. Without a driver, the smoke test exercises the unavailable-driver response. With a driver, also run the local virtual checkout and SSH cases in `e2e_switch` to cover Git discovery, the shell, and teardown.

---

## 4. Mandatory Quality & Verification Gates

During implementation, prefer focused checks for changed modules and their affected dependencies. Run the full baseline before handoff. Run `node scripts/version.mjs --check` first. Run the frontend checks before the Rust checks so the server embeds the rebuilt web assets. Complete the baseline with zero warnings, failures, or skipped checks.

### Frontend (`web/`)
```sh
npm --prefix web run typecheck   # tsc --noEmit (strict mode, zero `any`)
npm --prefix web run test        # vitest run
npm --prefix web run build       # updates web/dist for RustEmbed
```

### Rust (`crates/*`)
```sh
cargo fmt --all -- --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace
```

### Versioning, Changelog, & Release Packaging
- **Single SemVer bump per commit (when committing):**
  ```sh
  node scripts/version.mjs <patch|minor|major>
  node scripts/version.mjs --check
  ```
  *(Keeps `Cargo.toml`, `Cargo.lock`, `web/package.json`, `desktop/package.json`, and lockfiles synchronized. Omit `--locked` only intentionally when updating `Cargo.lock`.)*
- Record notable changes under `## Unreleased` in `CHANGELOG.md`. Move them to the versioned section for milestone releases, and update `docs/SPECIFICATION.md`, `docs/USAGE.md`, and this bundled skill when their workflows change.
- Run the manual checks in `docs/RELEASE-CHECKLIST.md` on the cumulative candidate before publishing. Record evidence from the native packages, live harnesses, Docker, and workspace soak. Keep virtual worktrees and SSH workspaces marked **Beta** until each feature has its own cross-platform evidence.
- **Release packages**
  - `node scripts/build.mjs` -> Electron desktop installer/archive (`dist/desktop`) + standalone binary (`dist/cli`).
  - `node scripts/build.mjs --cli-only` -> Standalone binary (`dist/cli`).
  - Use `--unpacked` for an Electron packaging smoke build.
  - Publishing checks that Unreleased has been moved into a nonempty changelog section for the tag. Docker builds share one set of exact vendor CLI versions, verify their installed versions, and test the web shell's signal scope on Linux.
  - Run **Release build** from the matching version tag with publishing enabled. It publishes an unsigned Apple Silicon disk image and a versioned GHCR image for Linux AMD64 and ARM64. Copy the Compose files from the container image to deploy it.
  - On Windows, build the matching package with `node scripts/build.mjs --store` and the app's Partner Center identity values. Validate or submit `dist/store/meta-harness-store-windows-x64.appx` with `scripts/submit-store-appx.ps1` (or the `store-submit.yml` workflow). The Store package workflow verifies and attaches the published, signed AppX to its matching GitHub release.
