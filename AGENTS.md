# AGENTS.md — General Specifications & Engineering Contract

**Inside a writable Docker executor**, start with `bash scripts/test-in-executor.sh --probe` and `bash scripts/test-in-executor.sh --check`. Prefix every fixture or test command below with `bash scripts/test-in-executor.sh --` to isolate the managed Git index and executable temporary files. Keep ordinary repository operations in the original environment. Run the remaining [host checks](docs/REMOTE.md#executor-verification) in CI.

This document defines the mandatory architecture invariants, engineering standards, platform constraints, and verification gates for **any coding agent or developer** implementing **Meta-Harness**.

Read this file first. Consult [the technical specification](docs/SPECIFICATION.md) for worktree flows, protocols, storage, and UI contracts, and follow [the UI guidelines](docs/UI-GUIDELINES.md) (including its UI review checklist) for every frontend or UI change. Use [the developer guide](docs/DEVELOPMENT.md) for setup and the [helper script guide](docs/SCRIPTS.md) to find build, test, screenshot, and release commands. For user workflows, see [the usage guide](docs/USAGE.md).

---

## 1. Mission & Aligned Product Decisions

Meta-Harness is a local-first workspace where a human developer and multiple AI agent harnesses (`@codex`, `@claude`, `@antigravity`, and custom personas such as `@codex-reviewer`) collaborate in project group chats and standalone Quick Sessions.

Every design decision must uphold these core specifications (finalized during design alignment):

1. **Per-Session Integration Branch + Per-Harness Git Worktrees**:
   - Git-backed sessions use a dedicated integration worktree and branch (`mh/<session_id>/integration`) and lazily created executor worktrees (`mh/<session_id>/exec-<handle>`). Keep the primary checkout untouched until explicit promotion with merge, squash, or patch. Non-Git folders offer Git initialization and use serialized shared-folder mode when isolation is unavailable. Quick Sessions initialize a managed repository when Git is available.
   - **Clean merges first.** The Git broker commits executor edits and integrates clean changes without an LLM call. On conflict, the executor gets a resolution turn in its own checkout before orchestrator fallback. Sync idle peers after configured post-merge checks pass.
   - Clone tracked worktree files with native copy-on-write when possible and use Git checkout on other filesystems. Store seed directories and check commands in SQLite. Accept changes to those settings through the authenticated API. Dehydrate only clean checkouts and recreate them at their recorded paths.
   - Keep native Git worktrees as the default for local projects. Virtual worktrees use an on-demand Git blob cache and a per-checkout writable overlay. Local virtual Git checkouts query dirty paths through the authenticated loopback fsmonitor. Release mounts before removing their checkouts.
   - SSH projects use local virtual workspaces and linked worktrees on the SSH host. Keep harnesses and their sign-in local. Sync checkout deltas before executing commands on the SSH host. Use system OpenSSH with batch authentication and strict host-key checking, and store only the target and repository path. Require operator opt-in for outbound SSH from a container.
2. **Adapter vs. Session Member Separation**:
   - Distinguish **`HarnessAdapter`** (CLI binary + ACP driver + **shared subscription quota bucket**, e.g., `codex`, `claude`, `antigravity`) from **`SessionMember`** (handle `@claude`, role `orchestrator` vs `executor`, optional persona prompt, dedicated worktree).
   - The harness brand chosen as **Orchestrator** (operating in the session integration worktree) can **also** spawn/dispatch coding tasks to an executor member of the same harness brand (in its own executor worktree), drawing from the same adapter quota pool, and users can add custom-named personas (`@codex-reviewer`).
   - Global personas are templates for session members. Changes to templates affect future copies. Harness profile selection controls CLI sign-in and resume scope per adapter.
   - Persona and task write allowlists intersect. Either can make the turn read-only, and read-only paths take precedence. Read-only turns reuse the integration checkout without creating an executor worktree.
3. **ACP Native + Parallel Network Switch**:
   - Harness turns use the **Agent Client Protocol (ACP)** over JSON-RPC 2.0 stdio with the ordinary CLI profile or the configured separate profile.
   - Harnesses run **in parallel** across their isolated worktrees and communicate via Meta-Harness's embedded single-binary MCP bridge (`meta-harness mcp-bridge` injected into `session/new` `mcpServers`):
     - **Async Group-Chat Messaging** (`chat_send_message`, queued if recipient is busy). A mention in an agent's reply is displayed as text. Show direct peer recipients in chat and preserve chronological reply segments under one trajectory per turn.
     - **Synchronous Mid-Turn Consults** (`peer_consult`), allowing an active harness to pause mid-turn and await an answer from an idle peer, protected by a **Wait-For Graph cycle detector** so circular consults never deadlock.
     - **Peer Trajectory Inspection** (`trajectory_list` / `trajectory_read`).
     - **Collaborative Whiteboards** (`whiteboard_list`, `whiteboard_read`, `whiteboard_mutate`, `whiteboard_create_board`), enforcing optimistic revision checks, human-card lock protection, and zero-token prompt injection when boards are empty or unchanged.
     - **User questions** through session-scoped `elicitation/create` forms or `user_ask_question`. Keep answers explicit and cancel open requests with their turns.
   - **UI Visibility**: Peer messages and consults appear in main Group Chat (with `peer_consult` styled as compact collapsible threads). Sketchboard updates and trajectory reads appear in turn Steps.
   - Scope the MCP catalog and call authorization to the member's current turn role, session isolation, read-only side-chat status, and access to project memory. A configured orchestrator can take an executor turn with the executor catalog; read-only side chats expose only read-only inspection tools.
4. **`@mention` Routing + Autonomous Quota-Aware Orchestrator**:
   - A leading `@<handle>` recipient list routes directly to those members. Keep body mentions in the instruction. Ambiguous inline references may use a short, hidden orchestrator pass constrained to the mentioned session members.
   - Unmentioned messages route to the available orchestrator, with a fallback to an available member. The orchestrator can answer directly or dispatch to available targets. Honor `confirm_before_dispatch` when set via the session API. The composer exposes `/plan` for planning requests and per-recipient model and effort choices.
   - Built-in adapters prefer live provider quota probes by default. Honor saved adapter preferences, shared quota pools, cooldowns, and manual calibration. Display unavailable quota windows when the provider supplies no usable data.
5. **Orchestrator-Curated High-Level Episodic Memory**:
   - Project-wide memory lives in **SQLite (`WAL`) + FTS5** (shared across sessions of the same project).
   - Curate high-level summaries for completed project work using the orchestrator when configured and available (allowing explicit skips for casual/low-value exchanges), with deterministic records as a fallback for completed file work. Store job ownership, touched modules, outcomes, and harness/model notes.
6. **Approval Modes, Low Footprint & Optional Remote Access**:
   - Approve for me is the default for new group chats. Brokered reads from the project and writes inside the member workspace are allowed. Prompt for external file access and commands requiring approval. Session-scoped command approval applies to an exact direct invocation inside the workspace with no custom environment. Apply the selected mode to each persona through its harness's supported permission settings.
   - Approve registered embedded-switch MCP calls for all session personas. Enforce the switch's own role, routing, and dispatch confirmation checks.
   - The standalone CLI serves `127.0.0.1:4410` by default, opens the browser on loopback, and provides tray controls for Windows and macOS releases. Electron runs the same backend on token-protected loopback. Native listeners accept local clients only; non-loopback binds and reverse-proxied remote access require the isolated Linux container (`MH_REMOTE_ROOT`), HTTPS (directly or via a reverse proxy), and authentication (pairing token or passkey). The app refuses to run as root or with an elevated Windows token.

---

## 2. Hard Architectural Invariants (Do Not Violate)

1. **No Raw Terminal Scraping for Agent Turns**: Speak structured JSON-RPC 2.0 via ACP (`initialize`, `session/new`, `session/load`, `session/set_config_option`, `session/prompt`, `session/cancel`, `session/update`, `session/request_permission`, `fs/*`, `terminal/*`).
2. **Loop, Hop & Deadlock Protection**:
   - Every user message initiates a `chain_id` with `max_agent_hops_per_user_turn` (default `6`). Agent routing through `chat_send_message`, `peer_consult`, and orchestrator dispatch decrements remaining hops; at `0`, pause routing and surface a UI confirmation banner.
   - Maintain an in-memory **Wait-For Graph** across active `peer_consult` calls: reject any consult edge `A -> B` if `B` transitively waits on `A` (returning a structured MCP tool error advising async `chat_send_message` instead).
   - Provide **Stop All** through `POST /api/sessions/{id}/cancel` to promptly signal cancellation to active ACP turns and pending `peer_consult` calls. Target under 250 ms for cancellation signaling.
   - Fence switch mutations and post-turn Git writes against the caller's active turn and cancellation epoch. Recover interrupted turns at startup and preserve dispatch confirmations in SQLite. Start a recovered dispatch only after an explicit confirmation.
3. **Mention Parsing Hygiene**:
   - Mask blockquotes, fenced code blocks (` ``` ... ``` `), and inline code spans (`` `...` ``) before extracting mentions or skill directives. Exclude email addresses and scoped package names from routing.
4. **Cross-Platform Process, Git & Path Discipline** (Windows, macOS & Linux):
   - Resolve executables cleanly via `which` across all OSes (handling `.cmd` / `.ps1` / `.exe` shims on Windows and executable binaries on macOS/Linux) before spawning subprocesses.
   - Isolate and clean up every spawned child process tree across all OSes: attach to a **Windows Job Object** (`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`) on Windows, spawn into a dedicated process group (`process_group(0)` + `killpg(SIGTERM -> SIGKILL)`) on macOS & Linux, and set `prctl(PR_SET_PDEATHSIG, SIGTERM)` on Linux so zero orphan agent/Node processes survive server exit.
   - In remote containers, enter the Landlock signal scope before running user-influenced subprocesses, including the Linux PTY shell. Run each session member under a persistent `worker-scope` subreaper so detached services stay controllable by the same member across ACP hibernation and tear down cleanly when the scope closes. Keep cancellation and service shutdown under the parent supervisor.
   - Strip ambient service and provider credentials from worker launches. In remote containers, apply Landlock filesystem grants to ACP workers and brokered terminals. Grant writes only to the applicable checkout, private worker Git metadata, selected profile, per-adapter home, and shared temporary and runtime directories. Brokered reads may include sibling worktrees of the same repository.
   - Normalize paths with `dunce::canonicalize` (resolving macOS `/var -> /private/var` symlinks while avoiding raw `\\?\` verbatim prefixes on Windows that break `git` and Node CLIs).
   - Resolve per-OS configuration and state paths via `dirs`. Honor `MH_CONFIG_DIR`, `MH_DATA_DIR`, and `MH_WORKSPACE_DIR` for config, data, and Quick Session workspaces.
   - Prune session/member Git worktrees cleanly (`git worktree remove --force`) when a session is archived/deleted so `.git/worktrees` never accumulates stale locks.
5. **Single Binary MCP Bridge**:
   - Implement `meta-harness mcp-bridge` inside the main Rust binary. Forward stdio MCP JSON-RPC over a dedicated loopback HTTP listener with an `MH_BRIDGE_TOKEN` scoped to the session and member. Zero Python or auxiliary Node scripts.
6. **Token-Conscious Delta Context**:
   - Track `last_seen_msg_seq` per `SessionMember`. Forward unseen group chat messages when reusing ACP state and a bounded recent transcript when starting fresh. Include compact summaries, persona instructions, and relevant telemetry. Use local model-family token estimates for visible components and prefer reported harness totals and windows. For `/compact`, retain the summary and limit the rebuilt transcript to messages after the compaction marker.
   - Limit chat update bodies to 6,000 characters per batch, prioritize the newest substantive handoff, and give every clipped message an exact chat pagination pointer and a trajectory pointer when available.
7. **Session Files and Previews**:
   - Resolve files against the session's active workspace, enforce canonical path containment, and open through directory handles (`mh-core::scoped_file`) to reject substituted symlinks. HTML file previews (`/preview/{session_id}/{grant}/{*path}`) and remote Docker demo port previews (`/port-preview/{port}/{grant}/{*path}`, filtered by `MH_PORT_PREVIEW_PORTS` excluding privileged and reserved ports) use sandboxed contexts and short-lived signed grants bound to the session and originating login. Keep app authentication separate from preview grants.

---

## 3. Environment & Toolchain Bootstrap Notes (Windows, macOS & Linux)

Before starting Rust backend implementation on any host, verify Node.js 24, npm, Git, a current stable Rust toolchain, and sccache with `node -v`, `npm -v`, `git --version`, `cargo --version`, and `sccache --version`. Follow the [developer guide](docs/DEVELOPMENT.md#toolchain) to install sccache and use the shared compiler cache across worktrees.

- **Windows** (when `cargo` / Visual Studio C++ Build Tools `cl.exe` are absent):
  - Install Rustup **plus** a user-space GCC MinGW-w64 toolchain (`WinLibs`, providing `gcc.exe`, `libgcc`, and `libgcc_eh` for `rusqlite`'s `bundled` SQLite compilation):
    ```powershell
    winget install --id Rustlang.Rustup -e --accept-package-agreements --accept-source-agreements
    winget install --id BrechtSanders.WinLibs.POSIX.MSVCRT -e --accept-package-agreements --accept-source-agreements
    rustup toolchain install stable-x86_64-pc-windows-gnu
    rustup default stable-x86_64-pc-windows-gnu
    ```
    *(If Visual Studio C++ Build Tools are already installed, `stable-x86_64-pc-windows-msvc` works equally well.)*
- **macOS**:
  - Install Xcode Command Line Tools (`xcode-select --install`) and Rust (`curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh`).
- **Linux**:
  - Install a C compiler (`sudo apt install build-essential` / `dnf groupinstall "Development Tools"`) and Rust (`rustup`). Preserve bundled SQLite through `rusqlite` and Rustls for HTTP TLS.

---

## 4. Code Organization & Module Boundaries

Keep crates decoupled with strict unidirectional dependencies:

```text
mh-core       (domain DTOs, mention parsing, wait-for graph, paths & scoped file access, configuration, token estimation)
  ▲
mh-store      (SQLite + FTS5 schema, migrations, sessions, members, messages, trajectories, episodic memory, whiteboards)
  ▲
mh-vfs        (TreeSource, blob cache, sparse overlay, filesystem drivers)
  ▲
mh-acp        (ACP stdio supervisor, Git worktree broker, worktree-smart permissions, multi-tier quota probes)
  ▲
mh-switch     (parallel session router, hop guard, peer_consult RPC, orchestrator + memory curator, MCP handlers)
  ▲
mh-server     (Axum REST + WS hub, remote container auth & passkeys, port & file previews, static asset serving, CLI & `mcp-bridge` subcommand)
```

Frontend (`web/`):
```text
web/src/
├── api/          # Typed REST client, auth token handler & multiplexed WS client with auto-reconnect
├── store/        # Normalized Zustand store (`useAppStore.ts`: projects, sessions, chat, diff, trajectories, quotas, memory, whiteboards, skills)
├── components/
│   ├── sidebar/    # Project picker, Quick Sessions, session list, and session actions
│   ├── chat/       # Virtualized messages, consult threads, turn Steps, side chats, dispatch/permission cards, and @mention composer
│   ├── drawer/     # Trajectory rendering and event grouping
│   ├── whiteboard/ # Collaborative Sketchboard canvas, cards, Mermaid flowchart editor, history, and export
│   ├── modals/     # Global settings, memory, diff review, folder picker, and file previews
│   └── common/     # Accessible UI primitives, workspace tabs, keyboard shortcuts, status badges
└── types/        # Shared wire DTOs mirroring Rust serde types
```

The Electron launcher lives in `desktop/`. Build and version scripts live in `scripts/`.

When changing an area in an oversized module, first extract the affected area in a behavior-preserving commit if it has a clear boundary. Keep route handlers, routing concerns, store slices, and their tests together where possible. Use [issue #43](https://github.com/pan2013e/meta-harness/issues/43) to track the remaining work.

---

## 5. Coding Standards & Quality Gates

### Rust (`crates/*`)
- Use Rust Edition **2024** and the current stable toolchain.
- Use `thiserror` for library errors. Keep `anyhow` in `crates/mh-server/src/main.rs`.
- Propagate errors from user input, runtime I/O, SQLite, Git, SSH, virtual filesystem operations, and third-party ACP JSON. Reserve `unsafe` for OS interfaces and document each block's safety conditions.
- Coalesce ACP `session/update` streaming deltas (16–33ms batch window) before broadcasting over WebSocket and persisting to SQLite.
- **Pre-completion checks**:
  - `cargo fmt --all -- --check`
  - `cargo clippy --locked --workspace --all-targets -- -D warnings`
  - `cargo test --locked --workspace`

### Frontend (`web/*`)
- Every UI change must follow [docs/UI-GUIDELINES.md](docs/UI-GUIDELINES.md) and complete its [UI review checklist](docs/UI-GUIDELINES.md#10-mandatory-ui-change-checklist) across affected screens, sibling patterns, and all four themes before handoff.
- Strict TypeScript (`"strict": true`, zero `any` in domain models).
- Virtualize chat and trajectory lists (`@tanstack/react-virtual`) and memoize rows so streaming tokens across parallel agents sustain 60fps.
- **Pre-completion checks**:
  - `npm run typecheck` (`tsc --noEmit`)
  - `npm run test` (`vitest run`)
  - `npm run build`

### Offline Deterministic Integration Testing
- Use the deterministic mock in `crates/mh-acp/src/mock_agent.rs`. ACP tests launch `mock-acp-agent`. Server end-to-end tests use `mh-test-fixture` for mock ACP, MCP bridge, and offline SSH subprocesses, with manual quotas. The fixture is excluded from release packages.
- Run the Playwright suite with `npm --prefix web run test:e2e` after building the web assets and `mh-test-fixture`. Keep browser tests isolated from live accounts. CI uses one browser worker per Windows runner and two per Linux or macOS runner. Local runs default to two. CI shards general tests across all three systems. Tag tests that depend on the host platform with `@platform` to run them in every OS job. The suite covers desktop Chromium, Firefox, and WebKit and the Android and iPhone profiles.

### Versions and releases

- Write commit subjects as `type: summary`, using a lowercase type and a short imperative summary. Examples include `feat: add device sessions`, `fix: keep the mobile viewport fixed`, and `docs: update deployment instructions`.
- Include one SemVer bump in each change commit. Group related edits into a single bump and use `node scripts/version.mjs` to update the Rust, web, and Electron manifests and lockfiles together. Run `node scripts/version.mjs --check` before committing.
- During implementation of a local module or feature, prefer targeted checks for that module and its affected dependencies. Run the complete verification baseline before handing off the result.
- Run the version check first, then the web checks, then the Rust checks. The web build supplies the assets the Rust server embeds. Complete the baseline with zero warnings, failures, or skipped checks.
- Bump **patch** for backward-compatible fixes, docs, and internal maintenance. Bump **minor** for compatible features and breaking changes during the `0.x` series. Bump **major** for breaking changes to a stable public contract starting at 1.0.0. Document breaking changes in the changelog.
- Record noteworthy changes under **Unreleased** in `CHANGELOG.md` and move them to a versioned section for milestone releases. Tag published releases as `vMAJOR.MINOR.PATCH`.
- For every release, capture the complete desktop and mobile UI with the offline fixture in every shipped theme, including changed workflows. Exclude private data. Review the images and run `node scripts/check-ui-gallery.mjs vMAJOR.MINOR.PATCH`. Once the replacement passes, update the index and historical links, remove the previous gallery from the checkout and commit and push the new gallery and manifests under `docs/media/screenshots/vMAJOR.MINOR.PATCH/` before tagging. Retain only the latest reviewed set. Use Git history for comparisons.
- CI runs the verification gates on Windows, macOS, and Linux. The **Release build** workflow publishes the unsigned macOS ARM64 GUI and the Linux AMD64 and ARM64 Docker image on GHCR. **Attach the Microsoft Store package** separately verifies and attaches the signed Windows x64 GUI.
