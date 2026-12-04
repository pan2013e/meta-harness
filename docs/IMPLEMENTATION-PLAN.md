# Road to `v1.0.0` — Implementation Plan

> **Temporary Implementation Plan:** This document guides implementation from `v0.28.6` through the `v0.29.0` soak release and `v1.0.0`. Remove `docs/IMPLEMENTATION-PLAN.md` in the final cleanup/release commit once all milestones are implemented and verified.
>
> **Baseline:** `48fde2c` (`v0.28.6`) · **Target:** Public OSS `v1.0.0` for individual developers on Windows (Microsoft Store), macOS (unsigned ARM64 DMG + clear Gatekeeper instructions), and Linux Docker (GHCR).
>
> **Staged rollout:**
> 1. **Milestone 0 → `v0.29.0` Soak Release** (final Pass 3 security/recovery fixes incl. read-only `<common>/objects` via per-worker `GIT_OBJECT_DIRECTORY` + Beta labels on Virtual Worktrees & SSH Workspaces + security inventory refresh).
> 2. **Milestones 1–3 → `v1.0.0` Readiness** (close all 3 open audit lifecycle leaks, add real Linux `/dev/fuse` & loopback OpenSSH CI coverage, ship pre-migration SQLite backup, redacted Diagnostics Export, and First-Run Doctor).
> 3. **Milestone 4 → `v1.0.0` Stabilization & Contract Freeze** (post-soak Beta review, docs/contract freeze, remove `docs/IMPLEMENTATION-PLAN.md`, manual real-CLI smoke checklist, tag `v1.0.0`).

---

## 1. Explicit Non-Goals for `v1.0.0`

Keep scope sharp so `v1.0.0` ships cleanly without multi-month detours:
- **No Apple Developer signing/notarization** — keep the macOS ARM64 DMG unsigned with clear Gatekeeper instructions / optional Homebrew cask notes in `README.md`.
- **No native Linux desktop package** or standalone CLI tarball revival (Docker on GHCR remains the Linux target).
- **No Windows/macOS OS-level worker sandboxing** — document local desktops honestly as cooperative guardrails (`Require approval` default) and direct untrusted-repo workloads to Linux Docker (Landlock ABI 6).
- **No multi-tenant / enterprise auth** and **no paid live-CLI API runs in CI** (real Codex/Claude/Antigravity smoke tests stay on the manual release checklist).

---

## 2. Engineering Rules & Mandatory Passing Gates

Every milestone commit must uphold all invariants in `AGENTS.md`:
- **Strict crate boundaries:** Preserve unidirectional dependencies (`mh-core` ← `mh-store` ← `mh-vfs` ← `mh-acp` ← `mh-switch` ← `mh-server`).
- **Rust & TypeScript discipline:** Rust Edition 2024, `thiserror` in library crates (`anyhow` only in `mh-server/src/main.rs`), zero `any` in web domain models, zero `.unwrap()` on untrusted/runtime I/O, and documented safety comments on any OS `unsafe` block.
- **No unsafe file/path shortcuts:** Use `mh_core::scoped_file` / `dunce::canonicalize` / `O_NOFOLLOW` for all host file I/O on user- or worker-accessible paths, and keep blocking filesystem I/O off Tokio async worker threads.
- **One SemVer bump per milestone commit:** Use `node scripts/version.mjs <patch|minor|major>`, commit subject `type: summary`, and keep `CHANGELOG.md` updated under **Unreleased** (moving into versioned headers on `0.29.0` and `1.0.0`).
- **Hard verification order before every milestone commit (zero warnings, failures, or skipped checks):**
  1. `node scripts/version.mjs --check`
  2. `web`: `npm run typecheck`, `npm test`, `npm run build`
  3. Rust: `cargo fmt --all -- --check`, `cargo clippy --locked --workspace --all-targets -- -D warnings`, `cargo test --locked --workspace`
- **No silent regressions:** Every bug fix, lifecycle invariant, or security hardening item must add a deterministic automated test covering the failure mode.

---

## 3. Milestone Breakdown

### Milestone 0 — Pass 3 Follow-Up & `0.29.0` Soak Release Prep

Close the remaining Pass 3 security/recovery edge cases, isolate Linux worker Git object writes from shared `<common>/objects`, clearly mark Virtual Worktrees and SSH Workspaces as **Beta**, and prepare the `0.29.0` soak release.

#### Deliverables
1. **Fix detached-HEAD / switched-branch worktree recovery & prune (`crates/mh-acp/src/worktree/recovery.rs`, `crates/mh-acp/src/worktree.rs`):**
   - In `recover_checkouts` (`recovery.rs:57-68`), identify managed session checkouts by verified path under `session_dir` (`_integration` or `_exec_<valid_handle>`) registered in `git worktree list --porcelain -z`, even when `HEAD` is detached or on a non-managed temporary branch.
   - Allow `recover_backing` to verify detached `HEAD` pointers (matching recorded OID + `metadata/gitdir == path/.git`).
   - Make `recover_backing` skip individual malformed `.mh-vfs-checkout-*/git-pointer` files (`continue` instead of aborting the session) and remove empty orphaned `.mh-vfs-checkout-*` directories during `prune_session_worktree_checkouts`.
   - Re-check/serialize `workspace(&path).is_none()` + `ensure_native_mount_idle(&path)` around `recover_backing` so concurrent mounts cannot race with recovery.

2. **Verify worktree Git metadata integrity before unsandboxed post-turn host Git calls (`crates/mh-acp/src/worktree.rs`, `crates/mh-acp/src/worktree/scope.rs`):**
   - Before running unsandboxed host Git operations (`commit_worktree_if_dirty`, `revert_out_of_scope`, `get_head_sha`) on a session checkout, verify that:
     - `<worktree_git_dir>/commondir` is a regular non-symlink file resolving strictly to the expected `<git_common_dir>`, and no unauthorized `config.worktree` overrides hooks/fsmonitor;
     - `<worktree_git_dir>/HEAD` is a regular non-symlink file pointing to the expected managed ref (`refs/heads/mh/<sid>/worktrees/<role>/head` or verified expected detached state during recovery) and that the backing ref is a direct OID file (not a symlink or `ref: ...` symref targeting `main` or a sibling branch).
   - Pass `-c core.hooksPath=/dev/null -c core.fsmonitor=false` on host Git invocations where appropriate as defense-in-depth.

3. **Isolate Linux worker Git object writes via per-worker `GIT_OBJECT_DIRECTORY` (`crates/mh-acp/src/signal_scope.rs`, `crates/mh-acp/src/fs_isolation.rs`, `crates/mh-acp/src/worktree.rs`, `crates/mh-acp/src/broker.rs`, `crates/mh-switch/src/workspace.rs`, `crates/mh-switch/src/router.rs`, `crates/mh-server/tests/linux_worker_scope.rs`):**
   - Remove the shared `<common>/objects` `WRITE_OBJECTS` Landlock grant completely so `<common>/objects` is strictly **read-only** for sandboxed Linux workers (closing same-UID `chmod u+w` + non-truncating `O_WRONLY` packfile corruption).
   - For writable Landlock-scoped Git worktree turns, prepare a per-worktree staging object directory inside `worktree_git_dir` (e.g. `<worktree_git_dir>/mh-worker-objects`, already covered by `worktree_git_dir` write access) and inject:
     - `GIT_OBJECT_DIRECTORY=<worktree_git_dir>/mh-worker-objects`
     - `GIT_ALTERNATE_OBJECT_DIRECTORIES=<common>/objects`
     into both the ACP worker process and brokered local terminals.
   - On turn completion (unsandboxed host, **after** verifying worktree Git metadata integrity and **before** `revert_out_of_scope` / `commit_worktree_if_dirty` / `get_head_sha`), safely ingest any newly written objects from `<worktree_git_dir>/mh-worker-objects` into `<common>/objects`:
     - Fast-path no-op when `mh-worker-objects` has no files.
     - Validate/copy only **new** loose objects (valid 2-hex-char fanout dir + 38-hex-char filename, non-symlink, verified via `create_new` so an existing object in `<common>/objects` can never be overwritten) and unpack/verify any packfiles cleanly (e.g., `git --git-dir=<common> unpack-objects --strict` from verified non-symlink `.pack` files), then clear `mh-worker-objects`.
   - Update Linux Landlock tests in `crates/mh-server/tests/linux_worker_scope.rs` to verify: (a) a worker can still run `git add` + `git commit` using its staging object dir, (b) `chmod u+w` + `O_WRONLY` / append on existing `<common>/objects` packfiles or loose objects fails with `EACCES`, and (c) post-turn host ingestion makes the worker's committed objects visible to the repository without overwriting existing objects.

4. **Close remaining Pass 3 broker & scope polish:**
   - `crates/mh-acp/src/broker.rs:1157-1172`: Change `tool_call_paths` to return `(Vec<&str>, bool)` (`incomplete_locations`) without discarding remaining `locations` / `rawInput` entries, and refuse `FullAccess` auto-approval when `incomplete_locations` is true.
   - `crates/mh-acp/src/fs_isolation.rs:39`: Normalize `self.data_dir` via `mh_core::normalize_for_create` before passing it as the target to `contains()`.
   - `crates/mh-acp/src/worktree/scope.rs:911-921`: Treat `NotADirectory` / `NotFound` / `InvalidInput` from `scoped_file::read_dir_names` inside `case_only_changes` as a changed path instead of aborting `revert_out_of_scope`. Offload `repair_merge`'s `create_dir_all`/`tempdir_in` to `spawn_blocking`, and verify `saved.metadata()?.len() == size` in `scope/overlay.rs:148`.

5. **Add Beta labels for Virtual Git Worktrees & SSH Workspaces:**
   - `web/src/components/modals/WorkspaceBackendPicker.tsx:27`: Label `Virtual copy-on-write worktree (Beta)` with a concise note when selected.
   - `web/src/components/modals/FolderPickerModal.tsx:81, 270, 311, 318-337` & `web/src/components/sidebar/Sidebar.tsx:230`: Add a compact `Beta` badge on the `Remote SSH` tab, modal title, and toolbar tooltip (`Open SSH repository (Beta)`), plus a brief note on local harness execution + FUSE/WinFsp requirement.
   - Update `README.md`, `docs/USAGE.md`, and `docs/REMOTE.md` to mark Virtual Worktrees & SSH Workspaces as **Beta**.

6. **Prepare `0.29.0` soak release:**
   - Roll `CHANGELOG.md` **Unreleased** entries into `0.29.0`, bump via `node scripts/version.mjs minor` (reaching `0.29.0`), and update `docs/SECURITY-AUDIT.md` with the new hardening notes.

#### Hard Passing Gate (M0)
- New deterministic tests proving:
  - Detached-HEAD and switched-branch session worktrees (both native and virtual) archive and delete cleanly.
  - A tampered worktree `HEAD` symref (`ref: refs/heads/main`) or tampered `commondir` is rejected before `commit_worktree_if_dirty` commits.
  - Under Linux Landlock (`linux_worker_scope.rs`), `<common>/objects` is strictly read-only (`chmod u+w` + `O_WRONLY` fails) while worker `git commit` + post-turn object ingestion succeeds cleanly.
  - `locations: [{}]` with a denied `rawInput.filePath` is rejected under `FullAccess` + `fs_isolation`.
  - `case_only_changes` recovers cleanly when a saved directory ancestor is replaced by a file.
- All verification gates green with zero warnings/failures.

---

### Milestone 1 — Runtime Lifecycle & Resource Reclamation (Close All 3 Open Security Audit Findings)

Eliminate all three open operational findings in `docs/SECURITY-AUDIT.md#open-findings` so always-on Docker containers and multi-hour sessions stay lean, bounded, and leak-free.

#### 1A. PTY ↔ Session Archive / Delete / Member Teardown
- **Touchpoints:** `crates/mh-server/src/pty.rs`, `crates/mh-server/src/lib.rs`, `crates/mh-server/src/routes.rs`.
- **Implementation:**
  1. Move `terminals: Arc<pty::PtySessions>` into `AppState` (replacing the route-only `axum::Extension`), keeping `state.switch.set_open_shell_check(...)` wired to the same instance.
  2. Track **every** live PTY (both `resumable = true` and `resumable = false`) in `PtySessions` keyed by `terminal_id`, storing `session_id`, optional target member handle, `stop: CancellationToken`, and an exit-completion channel (`watch::Receiver<bool>` or `Notify`).
  3. Signal exit completion **after** `process_tree.kill_tree()`, `child.kill()` + `drop(master)` + `child.wait()`, and SSH `remote.finish(true)` complete — never before `child.wait()`.
  4. Add a `closing_sessions` / lifecycle guard on `PtySessions` checked under `runtime.lifecycle_lock` right before spawning/registering a PTY inside `handle_pty_socket` so an in-flight WebSocket upgrade cannot race with archive/delete.
  5. Call `state.terminals.close_session(&session_id, timeout).await` inside `patch_session` (archive), `remove_session` (delete session / delete project / `delete_archived`), and `close_member(&session_id, &handle)` inside `delete_session_member` **before** checkpointing/pruning worktrees (re-opening registration if archive fails).

#### 1B. Bounded, Cursor-Paginated Long-Turn Trajectories
- **Touchpoints:** `crates/mh-core/src/domain.rs`, `crates/mh-store/src/trajectories.rs`, `crates/mh-switch/src/router.rs`, `crates/mh-server/src/routes.rs`, `crates/mh-server/src/ws.rs`, `web/src/api/client.ts`, `web/src/store/useAppStore.ts`, `web/src/components/chat/TurnActivityTimeline.tsx`, `web/src/components/drawer/trajectory.ts`.
- **Implementation:**
  1. **Compact live preview without full event transfer:** Add an optional compact `latest_activity` summary (kind + short label/text, capped ~160 chars) to `WsEvent::TrajectoryCounters` and `TurnTrajectory` so collapsed streaming cards in `TurnActivityTimeline.tsx` keep their live 1-line status without needing `turnEvents[turnId]`.
  2. **Multi-turn WS subscription filtering:** Upgrade `ClientWsCmd::SubscribeTrajectory` to accept a set of expanded turn IDs (`turn_ids: Vec<String>`, keeping `turn_id` backward-compatible), and enforce subscription filtering in `ws.rs::should_forward` so `WsEvent::TrajectoryEvent` frames are sent **only** for turns the client actually expanded.
  3. **Cursor-paginated REST endpoint:** Extend `GET /api/trajectories/{turn_id}` with optional query params `before_id`, `after_id`, and `limit` (defaulting to a bounded tail window, e.g., `150`, max `500`), returning `{ events, has_more, oldest_id, total_events }` using the existing `idx_traj_events_turn (turn_id, id)` index.
  4. **Frontend lazy load & bounded rendering:**
     - Remove the eager `loadTurnEvents` calls for collapsed running/streaming turns inside `selectSession` (`useAppStore.ts:996-1009`); fetch events only when a user expands a turn (and send updated `SubscribeTrajectory` turn IDs over WS).
     - When a user clicks **"Load earlier steps"**, fetch `before_id = oldest_id`, prepend & deduplicate by `event.id` before `groupTrajectoryEvents`.
     - Virtualize or slice long expanded step lists (e.g., `@tanstack/react-virtual` or bounded window + load-more) and remove dead legacy `inspectedTurnId`/`inspectedEvents`/`drawerOpen` store fields if unused.

#### 1C. Safe `SessionRuntime` & Completed `ChainState` Reclamation
- **Touchpoints:** `crates/mh-switch/src/router.rs`, `crates/mh-acp/src/supervisor.rs`, `crates/mh-server/src/lib.rs`, `crates/mh-server/src/routes.rs`.
- **Implementation:**
  1. Add non-allocating `SwitchEngine::get_runtime(&self, session_id: &str) -> Option<Arc<SessionRuntime>>` and switch read-only queries (`get_session`, `get_member_statuses`, `list_pending_permissions`, `mark_inactive_questions`, `dehydrate_idle_integrations`) to use it.
  2. Track an explicit per-chain `in_flight_tasks: usize` counter (with an RAII drop guard covering spawned/queued turns waiting on `member_locks`/`shared_cwd_lock`), and evict completed `ChainState` entries once `in_flight_tasks == 0`, no `pending_dispatches` or `orchestrator_dispatched_turn` entry references the chain, no `paused_*` collections remain, and no pending `git_check` references the chain.
  3. Prune dead `Weak` entries in `client_message_locks`; remove deleted sessions from `SwitchEngine::runtimes` and `AcpSupervisor::closed_sessions` (`forget_session`) after `store.delete_session`.
  4. Add a periodic idle `SessionRuntime` reaper (e.g., every 5 minutes in `lib.rs`) that removes a runtime from `runtimes` **only** while holding `runtimes.lock()` and verifying `Arc::strong_count(&rt) == 1` (preventing lock-split races!) **and** confirming zero active/paused chains, zero pending dispatches/permissions/questions/consults/git-checks, zero live ACP clients, and zero open PTYs.

#### Hard Passing Gate (M1)
- Automated tests proving:
  - Archiving or deleting a session with an open resumable OR non-resumable Web Shell terminates the shell, waits for exit, and cleanly removes the worktree with zero lingering PTY handles.
  - Reopening a session with a collapsed running 500-event turn transfers zero `TrajectoryEvent` rows until expanded, WS only forwards `TrajectoryEvent` for subscribed turns, and cursor pagination loads earlier pages without duplicating grouped tool calls.
  - Completed `ChainState` entries and idle/deleted `SessionRuntime` entries are reclaimed without splitting locks or disturbing paused dispatches/queued turns/open PTYs.
- Move the 3 resolved bullets out of `docs/SECURITY-AUDIT.md#open-findings` and document their fixes.
- All verification gates green with zero warnings/failures.

---

### Milestone 2 — Real Linux `/dev/fuse` & Loopback OpenSSH CI Coverage

Eliminate the blind spot where CI passes purely on mocks and silently skips real FUSE/SSH paths.

#### Deliverables
1. **Strict Linux `/dev/fuse` CI execution (`.github/workflows/ci.yml`, `crates/mh-vfs/tests/mount_smoke.rs`):**
   - In `.github/workflows/ci.yml` on `ubuntu-latest`, install `fuse3` and `openssh-server`, verify `/dev/fuse` read/write access, and export `MH_REQUIRE_LINUX_FUSE=1` and `MH_REQUIRE_LOOPBACK_SSH=1`.
   - Update `mount_smoke.rs` (and Linux VFS e2e tests) so when `MH_REQUIRE_LINUX_FUSE=1` is set, an unavailable driver **fails the test** instead of silently returning early.

2. **Real Loopback `sshd` Integration Test (`crates/mh-vfs/tests/ssh_loopback.rs` and/or `crates/mh-server/tests/e2e_switch.rs`):**
   - On Linux (`#[cfg(target_os = "linux")]`), generate ephemeral Ed25519 host + client keys in a `TempDir`, spawn real `/usr/sbin/sshd -D -e -f <tmp_cfg>` on `127.0.0.1:<ephemeral_port>` as the non-root CI user (`UsePAM no`, `StrictModes no`, `PasswordAuthentication no`, `PubkeyAuthentication yes`), and configure an isolated `ssh_config` + `known_hosts`.
   - Exercise real `/usr/bin/ssh` end-to-end:
     - Verify untrusted/mismatched host key fails closed (`StrictHostKeyChecking=yes`).
     - Verify `BatchMode=yes` persistent `Control`, `git cat-file --batch`, `>128 KiB` binary file sync, remote worktree create/commit/diff/promote, and real Linux `fuser` `/dev/fuse` mount/unmount.
   - When `MH_REQUIRE_LOOPBACK_SSH=1` is set on Linux, fail rather than silently skipping if `sshd`/`ssh-keygen` is unavailable.

3. **Manual Pre-Release Smoke Checklist (`docs/RELEASE-CHECKLIST.md`):**
   - Document a concise, repeatable manual verification pass run before tagging releases: live Codex / Claude Code / Antigravity sign-in + turn + quota probe, macOS ARM64 DMG + FUSE-T mount + Gatekeeper flow, Windows Microsoft Store AppX + WinFsp mount, and GHCR Docker container passkey login + Landlock + demo port preview.

#### Hard Passing Gate (M2)
- `ubuntu-latest` CI runs and passes real `/dev/fuse` mount tests and real loopback `sshd` OpenSSH tests with zero silent skips.
- All verification gates green on Windows, macOS, and Linux.

---

### Milestone 3 — Public-User Safety Nets (DB Backup, Diagnostics Export, First-Run Doctor)

Make `v1.0.0` safe to upgrade, easy to onboard onto, and painless to support when public users open GitHub issues.

#### 3A. Automatic Pre-Migration SQLite Backup
- **Touchpoints:** `crates/mh-store/src/lib.rs`, `crates/mh-store/src/migrations.rs`, `crates/mh-server/src/routes.rs`.
- **Implementation:**
  1. Export `pub const LATEST_SCHEMA_VERSION: i64 = 20;` (updated whenever migrations bump) in `migrations.rs`.
  2. In `Store::open` (file-backed DBs only), inspect `schema_migrations` before calling `apply_migrations(&conn)`. Whenever `0 < current_ver < LATEST_SCHEMA_VERSION`, create `<db_parent>/backups/` (`0o700` on Unix, rejecting symlinks) and run `VACUUM INTO ?1` to write a self-contained WAL-safe snapshot `<stem>.v<current>-to-v<latest>-<utc_timestamp>.sqlite` (`0o600` on Unix).
  3. Rotate to retain the most recent 5 backups, and include `backups/` in `StorageSummary.database_bytes` (never deleted by `clear_caches`).

#### 3B. Bounded Log Ring Buffer & Redacted Diagnostics Export
- **Touchpoints:** `crates/mh-server/src/main.rs`, `crates/mh-server/src/lib.rs`, `crates/mh-server/src/routes.rs`, `web/src/api/client.ts`, `web/src/components/modals/SettingsDialog.tsx`.
- **Implementation:**
  1. Add a lightweight `tracing_subscriber::Layer` ring buffer (500 entries, each capped at 1 KiB) composed into `main.rs` and shared via `AppState` / `OnceLock`.
  2. Add authenticated `GET /api/diagnostics` (`Cache-Control: no-store`, `Content-Disposition: attachment; filename="meta-harness-diagnostics.json"`) returning a structured JSON bundle:
     - App version, commit, deployment mode, OS/arch, uptime, resident memory (`memory_stats`), active subprocess/PTY/runtime counts.
     - Git version/availability, sanitized adapter probe results, VFS driver status, proxy status (host/status only, zero credentials), storage summary + SQLite schema version + backup count.
     - Recent redacted ring-buffer log entries.
  3. **Strict redaction pass:** Never include chat messages, trajectories, env vars, tokens, cookies, passkeys, SSH host targets/usernames, or raw user paths (replace home/data/workspace prefixes with `<home>`, `<data_dir>`, `<workspaces_dir>`, and scrub `Bearer `, `token=`, `MH_*_TOKEN`, and API key patterns in log messages).
  4. Add an **Export diagnostics** button in `SettingsDialog.tsx` (`About` and/or `Storage & Data`) using `saveGeneratedFile`.

#### 3C. Guided First-Run Doctor & macOS Gatekeeper Docs
- **Touchpoints:** `crates/mh-server/src/routes.rs`, `web/src/types/api.ts`, `web/src/components/chat/ChatPane.tsx`, `README.md`.
- **Implementation:**
  1. Expose lightweight `git_available: bool` and `git_version: Option<String>` on `/api/health` (or bootstrap status).
  2. Upgrade the empty-state welcome view in `ChatPane.tsx` (`!activeSession`) into a compact **First-Run Doctor** checklist card whenever `readyCount === 0` (always visible until ≥1 harness is ready) or on first run (`projects.length === 0 && sessions.length === 0`, dismissible via `localStorage`):
     - **Git** (installed version vs warning explaining Shared Working Directory fallback).
     - **Harnesses** (detected CLI/sign-in status + direct **Open Harnesses & Models** button + **Re-check** action).
     - **Workspace** (direct **Open Project** / **Start Quick Session** actions).
  3. Update `README.md` with clear, copy-pasteable macOS Gatekeeper instructions for the unsigned ARM64 DMG (and optional Homebrew cask notes).

#### Hard Passing Gate (M3)
- Unit/integration tests proving:
  - Opening an older-schema file-backed SQLite DB with uncommitted WAL data produces a valid, self-contained pre-migration backup (`0o600` on Unix) and rotates beyond 5 backups without touching fresh DBs or ordinary restarts.
  - `GET /api/diagnostics` requires authentication, returns `Cache-Control: no-store`, and strips home paths, tokens, cookies, SSH targets, and API keys from both structured fields and log entries.
  - Vitest tests in `web/` verify the First-Run Doctor card renders actionable setup steps when `readyCount === 0` and triggers Settings / Re-check actions cleanly.
- All verification gates green with zero warnings/failures.

---

### Milestone 4 — `v1.0.0` Stabilization, Cleanup & Contract Freeze

1. **Post-soak Beta decision:** Review real-world `0.29.x` feedback across Windows WinFsp/ReFS, macOS FUSE-T, Linux FUSE, and SSH hosts. Graduate **Virtual Git Worktrees** and **SSH Workspaces** out of Beta only if dogfooding confirms stability on all 3 OSes; otherwise keep their Beta badges cleanly in `1.0.0`.
2. **Contract freeze audit:** Verify `configs/harnesses.example.toml`, REST/WS/MCP schemas, `docs/SPECIFICATION.md`, `docs/USAGE.md`, `docs/REMOTE.md`, and `docs/SECURITY-AUDIT.md` match the shipped code with zero stale statements.
3. **Final cleanup & `v1.0.0` cut:**
   - Delete `docs/IMPLEMENTATION-PLAN.md`.
   - Move `CHANGELOG.md` **Unreleased** entries to `1.0.0`.
   - Bump to `1.0.0` via `node scripts/version.mjs major` (or hold at `0.30.0` until `docs/RELEASE-CHECKLIST.md` passes on all 3 OSes before tagging `v1.0.0`).
   - Run all automated verification gates with zero warnings or failures.
