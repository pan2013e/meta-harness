# Meta-Harness Next-Gen Orchestration & CoW Storage — Implementation Plan

> [!IMPORTANT]
> **Temporary Execution Contract (For `@codex` Handoff):**
> This document is the mandatory engineering specification and milestone execution plan for implementing Milestones 1–6 in Meta-Harness.
> - You may commit this file while work is in progress so worktrees and agents share one contract.
> - **Never** reference or link `docs/IMPLEMENTATION-PLAN.md` from permanent documentation (`README.md`, `AGENTS.md`, `docs/SPECIFICATION.md`, `docs/USAGE.md`, `docs/REMOTE.md`, `CHANGELOG.md`, or `skills/meta-harness-docs/**`).
> - **Mandatory Self-Removal:** Once Milestone 6 and every verification gate are 100% complete and passing, execute Section 9 to remove `docs/IMPLEMENTATION-PLAN.md` (`git rm docs/IMPLEMENTATION-PLAN.md`) and re-run the full verification suite before final delivery.

---

## 1. Global Specifications, Invariants & Coding Rules

Every milestone below must obey [AGENTS.md](../AGENTS.md) plus the rules in this section. Violation of any rule fails the milestone gate.

### 1.1 Unidirectional Crate Dependency Graph
Maintain strict acyclic dependencies across the workspace (`Cargo.toml`):

```text
Milestones 1–4:
  mh-core  ◄──  mh-store  ◄──  mh-acp  ◄──  mh-switch  ◄──  mh-server

Milestones 5–6 (adding `crates/mh-vfs`):
  mh-core  ◄──  mh-store  ◄──  mh-vfs  ◄──  mh-acp  ◄──  mh-switch  ◄──  mh-server
```

- Zero upward dependencies and zero circular dependencies.
- `mh-vfs` may depend on `mh-core` and `mh-store`, never on `mh-acp`, `mh-switch`, or `mh-server`.

### 1.2 Rust Standards (Edition 2024)
- **Error Handling:** Use `thiserror` in all library crates (`mh-core`, `mh-store`, `mh-vfs`, `mh-acp`, `mh-switch`). Use `anyhow` **only** at binary entrypoints (`crates/mh-server/src/main.rs`).
- **No Panics in Non-Test Code:** Zero `.unwrap()` or `.expect()` on runtime I/O, SQLite queries, user input, FUSE/VFS callbacks, SSH/SFTP streams, Git CLI outputs, or ACP JSON-RPC payloads.
- **`unsafe` Discipline:** Restrict `unsafe` strictly to minimal OS FFI wrappers (`clonefile` on macOS, `ioctl(FICLONE)` and Landlock syscalls on Linux, Win32 `DeviceIoControl` / `FSCTL_DUPLICATE_EXTENTS_TO_FILE`, Job Objects, or explicit `LoadLibraryExW`/`GetProcAddress` delay-loading on Windows). Every `unsafe` block **must** carry a concise `// SAFETY:` comment proving pointer validity, handle ownership, alignment, and fork/thread safety.
- **Async & Mutex Discipline:**
  - Never hold a `std::sync::MutexGuard` (including `Store::conn()`) across an `.await`.
  - Never hold `SessionRuntime::git_merge_lock` across an LLM turn (`session/prompt`) or an external verification/build subprocess; `git_merge_lock` guards only fast local Git index/ref/merge operations.
  - Preserve ACP `session/update` delta coalescing (16–33 ms batch window in `crates/mh-acp/src/client.rs`).
- **Cross-Platform Path, Symlink & Process Discipline:**
  - Normalize paths with `dunce` (`mh_core::normalize_path` / `mh_core::normalize_for_create`) so Windows never leaks `\\?\` verbatim prefixes to `git` or Node CLIs and macOS resolves `/var -> /private/var`.
  - Open/write workspace files through directory-handle-scoped helpers (`mh_core::scoped_file`) to reject symlink traversal/substitution.
  - Attach every spawned subprocess (`git`, post-merge check commands, SSH helpers, terminals, ACP agents) to `mh_acp::ProcessTreeGuard` (or `mh_acp::worker_scope::WorkerScope` inside Linux remote containers) so zero orphan processes survive cancellation or server exit.
  - Preserve `crates/mh-server/src/privilege.rs` startup refusal when running as Unix `root` (`uid == 0`) or with an elevated Windows Administrator token across all CLI subcommands, including any new `VfsFsmonitor` entrypoint.

### 1.3 Frontend Standards (`web/`)
- Strict TypeScript (`"strict": true`), zero `any` in domain models or API DTOs (`web/src/types/api.ts`). Mirror Rust `serde` schemas 1:1.
- Preserve `@tanstack/react-virtual` row virtualization and `React.memo` boundaries in `web/src/components/chat/` and `web/src/components/drawer/`.
- Every interactive flow added or altered in `web/` must have deterministic Vitest unit/component test coverage (`web/src/**/*.test.{ts,tsx}`).

### 1.4 SQLite Schema & Migration Rules (`crates/mh-store/src/migrations.rs`)
- Current baseline schema version is **`16`**.
- Assign exactly one monotonic migration version per schema-changing milestone:
  - **Milestone 3:** Migration `17`
  - **Milestone 4:** Migration `18`
  - **Milestone 5:** Migration `19`
  - **Milestone 6:** Migration `20`
- Guard every migration with `if current_ver < N` wrapped in `BEGIN; ... INSERT INTO schema_migrations (version) VALUES (N); COMMIT;`.
- All new columns on existing tables must supply a `DEFAULT` or explicit backfill so existing v16 databases upgrade losslessly.
- Add a migration upgrade test in `crates/mh-store` verifying upgrade from prior versions and round-trip reads/writes for each new version.

### 1.5 Security, Licensing & Dependency Rules
- **Untrusted Repo Protection:** Project/session post-merge verification commands (`check_command`) and CoW seed directory lists (`cow_seed_dirs`) **must** live in Meta-Harness's SQLite database and be editable **only** via authenticated REST endpoints (`PATCH /api/projects/{id}`, `PATCH /api/sessions/{id}`). **Never** auto-discover or execute commands from checked-out repository files.
- **Remote Container Boundary:** Maintain all `MH_REMOTE_ROOT` path-containment invariants (`SwitchEngine::project_directory`, `validate_managed_path`, `validate_stored_checkout`) and Landlock ABI 6 startup verification.
- **License & Lockfile Compliance:** Every new Cargo crate (`Cargo.toml`) or npm dependency (`web/package.json`) must use a standard permissive license (`MIT`, `Apache-2.0`, `BSD-*`, `ISC`) whose license notice files are discoverable by `notices()` in `scripts/build.mjs`. Keep `Cargo.lock` and `web/package-lock.json` updated so `--locked` CI builds pass on Windows, macOS, and Linux.

### 1.6 Explicit Non-Goals (Do Not Implement)
1. **No Rigid Workflow DAGs:** Keep conversational group chat and `@mention` routing fluid with composable Rust guardrails; do **not** implement hardcoded multi-stage `Plan -> Code -> Test -> Review` state machines.
2. **No Port Slicing or Per-Worker Docker Containers:** Leave localhost ports and runtime package caches unmanaged (except opt-in CoW directory seeding in Milestone 3).
3. **No Outbound Credential MITM Proxy:** Keep native CLI OAuth flows direct; isolate secrets via cross-OS env scrubbing and Linux Landlock FS rules (Milestone 4).
4. **No Startup Auto-Respawn Outbox:** Never automatically spawn LLM turns on server boot to avoid unprompted token burn.
5. **No Non-ACP Turn Drivers:** Keep 100% of agent turns on `mh_acp::AcpClient` (`codex app-server` / Claude SDK turn drivers remain out of scope).
6. **No Windows `ProjFS` or Loopback-NFS VFS Backends:** Target `fuse3` (Linux), `FUSE-T` (macOS), and `WinFsp` (Windows) in `crates/mh-vfs`.

### 1.7 Commits, Versioning & Documentation Synchronization
- Follow `AGENTS.md` §5: conventional commit subjects (`feat: ...`, `fix: ...`, `docs: ...`), one SemVer bump per change commit via `node scripts/version.mjs <patch|minor>`, verified with `node scripts/version.mjs --check`.
- Update `CHANGELOG.md` under `## Unreleased` for each milestone.
- Keep `AGENTS.md`, `docs/SPECIFICATION.md`, `docs/USAGE.md`, `docs/REMOTE.md`, and `skills/meta-harness-docs/**` (which are embedded into the binary via `crates/mh-switch/src/skills.rs` `BUILTIN_META_HARNESS_DOCS_FILES`) synchronized whenever architecture, protocols, APIs, permissions, or storage behavior change.

---

## 2. Universal Baseline Verification Suite

Because `crates/mh-server/src/lib.rs` embeds `../../web/dist` via `RustEmbed`, **always build `web/` before running Cargo checks**. Every milestone gate requires running and passing **every** command below in order with zero warnings or skipped assertions:

```powershell
# 1. Version manifest & lockfile consistency
node scripts/version.mjs --check

# 2. Frontend typecheck, unit tests, and production bundle
Set-Location web
npm run typecheck
npm test
npm run build
Set-Location ..

# 3. Rust formatting, strict clippy, and full offline workspace tests
cargo fmt --all -- --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace
```

*(On macOS/Linux, run the equivalent shell sequence in `bash`/`zsh`.)*

---

## 3. Milestone 1 — Prompt & MCP Hygiene (Zero Schema Migration)

### Objective
Eliminate unnecessary MCP tool schemas from `tools/list` for roles/sessions that cannot invoke them, and eliminate silent 600-character truncation loss during `<group_chat_updates>` cross-harness handoffs.

### Detailed Implementation Plan

1. **Role & Session-Mode MCP `tools/list` Filtering**
   - **Files:** `crates/mh-switch/src/mcp.rs`, `crates/mh-server/src/routes.rs`, `crates/mh-switch/src/router.rs`.
   - Define `SwitchToolScope` in `crates/mh-switch/src/mcp.rs`:
     ```rust
     #[derive(Debug, Clone, Copy, PartialEq, Eq)]
     pub struct SwitchToolScope {
         pub is_orchestrator: bool,
         pub isolation_mode: mh_core::IsolationMode,
         pub has_project_memory: bool,
     }
     ```
   - Export `pub fn list_switch_tools_for_scope(scope: SwitchToolScope) -> Vec<Value>` and retain `list_switch_tools()` returning the full unfiltered catalog for backward-compatible tests/docs:
     - Omit `orchestrator_dispatch`, `memory_curate_job`, and `models_list_catalog` whenever `!scope.is_orchestrator`.
     - Omit `peer_consult` whenever `scope.isolation_mode == IsolationMode::SharedCwd`.
     - Omit `memory_recall` and `memory_record_fact` whenever `!scope.has_project_memory` (`session.project_id.is_none()`).
   - **Self-Brand Orchestrator vs. Executor Distinction:** A member handle configured as `session.orchestrator_member` can operate as Orchestrator in `_integration` **or** receive `orchestrator_dispatch` tasks into `_exec_<handle>`. Track in `SessionRuntime` whether `caller`'s active turn is an orchestrator-context turn (`is_orchestrator_turn`) — defaulting to checking `session.orchestrator_member.as_deref() == Some(caller)` when queried outside a turn, and strictly `false` during `AgentDispatch` / `PeerConsult` / `Normal` executor turns in `_exec_<handle>`.
   - Wire `routes::internal_mcp_handler` (`action == "list"`, around `crates/mh-server/src/routes.rs:3085`) to query `SwitchEngine::tool_scope_for_member(&payload.session_id, &payload.caller).await` and return `list_switch_tools_for_scope(scope)`.
   - Keep existing runtime authorization checks inside `execute_mcp_tool` as defense-in-depth (and reject `peer_consult` / `memory_*` consistently if called out of scope).

2. **Adaptive `<group_chat_updates>` Delta Budget & Pull Pointers**
   - **File:** `crates/mh-switch/src/router.rs` (`SwitchEngine::compose_prompt`, around lines 2482–2509).
   - Replace the flat `truncate_str(&message, 600)` clip with an adaptive budget helper (e.g., `format_group_chat_updates`):
     - Total `<group_chat_updates>` message-body character budget: `6_000` chars across all unseen messages in the batch.
     - Identify the **most recent** unseen substantive message (`MessageKind::Text` or `ConsultThread` where `sender_id != member.handle`); grant it up to `3_000` chars so long refactors, plans, or review findings survive handoffs intact.
     - Grant earlier unseen messages up to `800` chars each (consuming from the remaining `6_000`-char budget, shrinking earlier entries first if needed so the newest unseen messages are never squeezed below `1_500` chars when budget permits).
     - Whenever any message of `total_chars` chars is shortened to `shown_chars`, append an explicit pull hint immediately inside `</msg>`:
       - When `m.turn_id` is `Some(tid)`:
         `\n[truncated {shown_chars}/{total_chars} chars — call chat_read_messages(before_seq={next_seq}) or trajectory_read(turn_id="{tid}") for full text]`
       - When `m.turn_id` is `None`:
         `\n[truncated {shown_chars}/{total_chars} chars — call chat_read_messages(before_seq={next_seq}) for full text]`
         (where `next_seq = m.seq + 1`, matching `list_messages` `seq < before_seq` semantics).

### Required Tests
- **`mh-switch` unit tests:**
  - Verify `list_switch_tools_for_scope` matrix across: Orchestrator vs. Executor, self-brand Orchestrator running an `AgentDispatch` executor turn, `WorktreePerMember` vs. `SharedCwd`, and project session vs. Quick Session (`project_id == None`).
  - Verify `format_group_chat_updates` preserves a 2,500-char handoff design doc without truncation, enforces total budget across 15+ long messages without exceeding `6_000` chars, and includes exact `before_seq` + `turn_id` hints when truncated.
- **`mh-server/tests/e2e_switch.rs`:**
  - End-to-end `/internal/mcp` `action: "list"` checks confirming an executor member receives neither `orchestrator_dispatch` nor `memory_curate_job`, a `SharedCwd` session omits `peer_consult`, and a Quick Session omits `memory_recall` / `memory_record_fact`.

### Hard Passing Gate (M1 → M2)
- [ ] All Milestone 1 unit and E2E tests added and passing.
- [ ] Universal Baseline Verification Suite (Section 2) exits `0` with zero warnings.
- [ ] `git diff` reviewed against Section 1 rules (zero `.unwrap()` in non-test code, docs updated if needed).
- **STOP:** Do not begin Milestone 2 until every box in Gate M1 passes.

---

## 4. Milestone 2 — Crash Recovery, Stream-Inactivity Watchdog & Active-Turn Fencing

### Objective
Eliminate zombie `'running'` turns and `404` Dispatch Cards after backend restarts, detect silently stalled ACP harnesses without terminating healthy long turns or human waits, and fence `/internal/mcp` mutations + post-turn Git commits against cancelled/expired turns.

### Detailed Implementation Plan

1. **Startup Crash Reconciliation**
   - **Files:** `crates/mh-store/src/trajectories.rs`, `crates/mh-store/src/messages.rs`, `crates/mh-store/src/lib.rs`, `crates/mh-server/src/main.rs`.
   - Implement `Store::reconcile_startup_state(&self) -> Result<StartupReconciliation, StoreError>` inside one SQLite transaction:
     - `turn_trajectories`: update rows with `status = 'running'` -> `status = 'failed'`, `finished_at = now_millis()`, and set `summary = 'Interrupted by server restart.'` when `summary = ''`.
     - `messages`: find rows where `json_valid(metadata_json)` and `json_extract(metadata_json, '$.streaming') = 1` -> set `"streaming": false`, `"interrupted": true`, `"error": true`, `"error_stage": "restart"`, `"error_detail": "Meta-Harness restarted before this turn finished."` so the frontend's existing **Resume** action works out of the box.
     - `messages` (`kind = 'dispatch_card'`): update `"status": "pending"` (crashed mid-launch) -> `"status": "failed"`. **Preserve** `"status": "awaiting_confirmation"` untouched so pending confirmations survive restarts!
   - Invoke `store.reconcile_startup_state()?` once in `crates/mh-server/src/main.rs` right after `Store::open` (never inside `Commands::McpBridge` or maintenance CLI subcommands).

2. **SQLite-Backed Dispatch Confirmation Cards**
   - **Files:** `crates/mh-store/src/messages.rs`, `crates/mh-switch/src/router.rs` (`confirm_dispatch`, `cancel_dispatch`, lines 1328–1386).
   - Add `Store::take_awaiting_dispatch(&self, session_id: &str, dispatch_id: &str, new_status: &str) -> Result<Option<(ChatMessage, PendingDispatchPayload)>, StoreError>` performing an atomic transactional check-and-update on `messages` where `kind = 'dispatch_card'`, `session_id = ?1`, `json_extract(metadata_json, '$.dispatch_id') = ?2`, and `json_extract(metadata_json, '$.status') = 'awaiting_confirmation'`.
   - In `SwitchEngine::confirm_dispatch` and `cancel_dispatch`:
     - First check `rt.pending_dispatches`; if absent (e.g. post-restart), fall back to `Store::take_awaiting_dispatch` to rehydrate `PendingDispatch` from SQLite and update the card status atomically (preventing concurrent double-confirm races and eliminating post-restart `404`s).

3. **Pause-Aware Stream-Inactivity Watchdog**
   - **Files:** `crates/mh-core/src/config.rs`, `crates/mh-acp/src/client.rs`, `crates/mh-acp/src/broker.rs`, `crates/mh-switch/src/router.rs`.
   - Add `#[serde(default = "default_stream_inactivity_timeout_secs")] pub stream_inactivity_timeout_secs: u64` to `SwitchConfig` (`default = 300`; `0` disables).
   - In `AcpClient` / `TurnStreamAccumulator` (`crates/mh-acp/src/client.rs`), track `last_activity: AtomicU64` (updated on every inbound ACP notification or `fs/*`/`terminal/*`/`request_permission`/`elicitation` request) and an active wait counter (`paused_waits: Arc<AtomicUsize>` incremented while awaiting user permission prompts, `user_ask_question` / `elicitation`, or `peer_consult`).
   - Run a watchdog future alongside `session/prompt` in `router.rs`: while `paused_waits == 0` and elapsed time since `last_activity` reaches `stream_inactivity_timeout_secs`, cancel the prompt with `AcpError::Timeout("Harness stream stalled with no activity.".into())`, retire the subprocess via `supervisor.retire_member`, and mark the turn failed + resumable.

4. **Active-Turn Fencing on `/internal/mcp` & Post-Turn Git**
   - **Files:** `crates/mh-switch/src/router.rs`, `crates/mh-server/src/routes.rs`, `crates/mh-switch/src/mcp.rs`.
   - In `SessionRuntime`, maintain `active_turn_tokens: RwLock<HashMap<String, ActiveMemberTurn>>` recording `{ turn_id, chain_id, cancel_epoch }` for each member currently executing a turn (inserted before `managed.prompt(...)`, removed on turn exit/cancel).
   - In `SwitchEngine` / `execute_mcp_tool`, fence all **mutating** switch tools (`chat_send_message`, `peer_consult`, `user_ask_question`, `memory_record_fact`, `orchestrator_dispatch`, `memory_curate_job`) by verifying:
     1. `caller` has an active entry in `active_turn_tokens`;
     2. `*rt.cancel_epoch.read().await == entry.cancel_epoch`; and
     3. `chain` is not cancelled.
     Reject stale/post-cancel calls with `SwitchError::Cancelled` (rendered cleanly as an MCP `isError: true` response).
   - In `handle_post_turn_effects` (`router.rs`), re-check `*rt.cancel_epoch.read().await == epoch_at_start` and `!chain.cancelled` right before acquiring `git_merge_lock` / committing or integrating edits so a cancelled/timed-out worker cannot commit late disk writes.

### Required Tests
- **`mh-store` & `e2e_switch.rs`:**
  - Seed a DB with a `'running'` trajectory, a `"streaming": true` message, and an `"awaiting_confirmation"` `DispatchCard`; run `reconcile_startup_state()` and boot a fresh `SwitchEngine`:
    - Verify the trajectory and message transition to resumable failed/interrupted states.
    - Verify zero ACP agents spawn automatically on boot.
    - Verify `POST /api/sessions/{id}/dispatches/{dispatch_id}/confirm` returns `200 OK` and launches the dispatch, while a second concurrent confirm fails cleanly.
- **`mock_agent.rs` + `acp_integration.rs` / `e2e_switch.rs`:**
  - Silent-stall mode in `mock_agent` triggers `stream_inactivity_timeout_secs` (e.g., `1s` in test config) and transitions the turn to resumable failure.
  - Waiting on a pending `request_permission` or `user_ask_question` for `> stream_inactivity_timeout_secs` does **not** trigger the inactivity timeout.
- **`e2e_switch.rs`:**
  - Simulate a late mutating `/internal/mcp` call (`chat_send_message` / `orchestrator_dispatch`) after `POST /api/sessions/{id}/cancel` or turn exit -> verify rejection by active-turn fence.

### Hard Passing Gate (M2 → M3)
- [ ] All Milestone 1 and Milestone 2 unit and E2E tests pass.
- [ ] Universal Baseline Verification Suite (Section 2) exits `0` with zero warnings.
- **STOP:** Do not begin Milestone 3 until every box in Gate M2 passes.

---

## 5. Milestone 3 — Zero-Driver CoW Reflinks, Auto-Dehydration & Integration Pipeline Upgrades

### Objective
Eliminate redundant disk usage out-of-the-box without requiring kernel/OS mount drivers (via OS-native CoW reflinks, tiered auto-dehydration, and opt-in dependency seeding), switch Git conflicts to warm executor-first resolution without locking `_integration`, and add non-blocking coalesced post-merge async checks with 1-click Fix cards.

### Detailed Implementation Plan

1. **SQLite Migration `v17`, Config & Domain DTOs**
   - **Files:** `crates/mh-store/src/migrations.rs`, `projects.rs`, `sessions.rs`, `crates/mh-core/src/domain.rs`, `config.rs`, `web/src/types/api.ts`.
   - **Migration `v17`:**
     - `ALTER TABLE projects ADD COLUMN check_command TEXT;`
     - `ALTER TABLE projects ADD COLUMN cow_seed_dirs_json TEXT NOT NULL DEFAULT '[]';`
     - `ALTER TABLE sessions ADD COLUMN check_command_override TEXT;`
     - `ALTER TABLE sessions ADD COLUMN last_check_status_json TEXT;`
   - Add to `GitConfig`:
     - `pub enable_os_cow_reflinks: bool` (default `true`)
     - `pub dehydrate_idle_executors: bool` (default `true`)
     - `pub idle_integration_ttl_hours: u64` (default `72`, `0` disables)
   - Validate `cow_seed_dirs` strictly: normalized relative paths with no `..`, no absolute prefixes, and never `.git` or `.meta-harness`.
   - Expose project/session `check_command` / `cow_seed_dirs` through `PATCH /api/projects/{id}` and `PATCH /api/sessions/{id}`.

2. **OS-Native CoW Worktree Materialization & Opt-In Seeding**
   - **Files:** `crates/mh-acp/src/cow.rs` (new), `crates/mh-acp/src/worktree.rs`, `crates/mh-acp/src/lib.rs`, `crates/mh-acp/Cargo.toml`.
   - Implement `crates/mh-acp/src/cow.rs`:
     - `pub fn try_cow_clone_tree(src_root: &Path, dst_root: &Path, skip_rel: &[&str]) -> CowCloneResult` returning whether native zero-copy CoW succeeded, fell back, or hit error:
       - **macOS (`#[cfg(target_os = "macos")]`):** `libc::clonefile` on directory entries with clean fallback on `ENOTSUP` / `EXDEV` / `EEXIST`.
       - **Linux (`#[cfg(target_os = "linux")]`):** recursive tree walk invoking `ioctl(dst_fd, FICLONE, src_fd)` (`0x40049409`) on regular files, copying permissions/symlinks cleanly, falling back on `EOPNOTSUPP` / `EXDEV` (`ext4`, `overlay2`).
       - **Windows (`#[cfg(target_os = "windows")]`):** probe ReFS block-clone capability and invoke `FSCTL_DUPLICATE_EXTENTS_TO_FILE` (`DeviceIoControl`) for regular files on Dev Drive / ReFS volumes, returning `Unsupported` immediately on NTFS without failing worktree setup.
   - Update worktree creation in `worktree.rs`:
     - When `enable_os_cow_reflinks` is `true` and source tree (`project_root` for `_integration` when clean and at `base_sha`, or `_integration` for `_exec_<handle>` when clean) matches target commit:
       - Run `git worktree add --no-checkout <dst> <branch>`.
       - Attempt `try_cow_clone_tree` (excluding `.git` and `.meta-harness`); if CoW succeeds, run `git reset --quiet HEAD` + `git update-index --refresh -q` in `<dst>` so Git's index reflects cloned files cleanly.
       - On `Unsupported` / dirty source / error: immediately execute `git checkout -f HEAD` inside `<dst>` (or standard `git worktree add`).
     - **Opt-In Dependency Seeding:** When `cow_seed_dirs` is non-empty **and** OS CoW cloning is supported on the project's filesystem, CoW-clone each existing configured seed directory (e.g., `node_modules`, `.venv`, `target`) from `_integration` (or `project_root`) into `<dst>`, skipping symlinks whose canonical target escapes `project_root`.

3. **Tiered Idle Worktree Auto-Dehydration**
   - **Files:** `crates/mh-acp/src/supervisor.rs`, `crates/mh-acp/src/worktree.rs`, `crates/mh-switch/src/router.rs`, `crates/mh-server/src/pty.rs`.
   - **Executor Hibernation Dehydration:** Hook `AcpSupervisor::reap_idle_clients` (via registered callback or shared hook to `SwitchEngine`) so whenever an idle member ACP client hibernates and `git.dehydrate_idle_executors == true`:
     - Verify the session is not running a turn for that member and acquire `member_lock.try_lock()`.
     - Verify `_exec_<handle>` has empty `git status --porcelain` AND its `HEAD` is an ancestor of `mh/<sid>/integration` (`git merge-base --is-ancestor HEAD <integration_branch>`).
     - If clean and merged, run `git worktree remove <exec_wt_path>` **keeping** `refs/heads/mh/<sid>/exec-<handle>` and retaining `member.worktree_path` in SQLite!
     - On next turn wake, `ensure_member_worktree` recreates `_exec_<handle>` at the **exact same path** (using `git worktree add <path> <branch>` / CoW), preserving `previous_cwd == Some(work_cwd)` in `router.rs` so ACP `session/load` resumes natively!
   - **Multi-Day `_integration` Dehydration:** Add a periodic background task (every 30 min) that checks unarchived sessions idle longer than `idle_integration_ttl_hours` with zero active turns and zero open Web Shell terminals (`PtySessions::has_session_pty`), checkpoints/removes `_integration` checkout if clean (`integration_branch` ref stays intact), and transparently re-creates it via `ensure_session_integration_worktree` whenever chat, diff, preview, or PTY accesses the session.

4. **Executor-First Git Conflict Rebase**
   - **Files:** `crates/mh-switch/src/router.rs`, `crates/mh-switch/src/orchestrator.rs`, `crates/mh-acp/src/worktree.rs`, `docs/SPECIFICATION.md`, `AGENTS.md`.
   - When `integrate_member_turn` returns `MergeOutcome::Conflict`:
     - `abort_worktree_merge` in `_integration` and **immediately drop `_merge_guard` (`rt.git_merge_lock`)**!
     - Consume 1 hop via `try_consume_hop` (respecting `max_hops` banner pause if limit reached).
     - Dispatch `TurnPurpose::ExecutorConflictResolution` to `member.handle` inside **`_exec_<handle>`** (warm ACP session!), instructing it to merge `mh/<sid>/integration` into its current branch, resolve conflicts, and commit.
     - On completion of `ExecutorConflictResolution`, run normal post-turn integration: if clean, merges straight into `_integration`; if still conflicted or failed, fall back to `session.orchestrator_member` (`TurnPurpose::ConflictResolution`), or if `orchestrator_member.is_none()`, post a `MessageKind::MergeNotice` with `"conflict_unresolved": true` and actionable target choices.

5. **Debounced Post-Merge Async Check & 1-Click Fix Card**
   - **Files:** `crates/mh-core/src/domain.rs`, `crates/mh-switch/src/router.rs`, `crates/mh-server/src/routes.rs`, `web/src/components/chat/MessageRow.tsx`, `web/src/components/modals/SessionBehaviorSettings.tsx`, `web/src/store/useAppStore.ts`, `web/src/types/api.ts`.
   - Maintain a per-session debounced check controller in `SessionRuntime` (`check_generation: u64`, active `ProcessTreeGuard` / abort handle).
   - After a clean merge into `_integration`:
     - Determine effective `check_command = session.check_command_override.or(project.check_command)`.
     - If `None` / empty: keep existing immediate `sync_idle_worktrees_after_merge`.
     - If `Some(cmd)`: **skip immediate peer sync**, increment `check_generation`, wait a short coalesce debounce (`250 ms`), cancel any superseded running check, spawn `cmd` inside `_integration` via `worker_process::spawn` / `ProcessTreeGuard` (with bounded output capture `256 KiB` and timeout, e.g. `600s`):
       - Broadcast `WsEvent::GitCheckUpdated { session_id, commit_sha, status, summary, output_excerpt }` and persist `last_check_status_json` on the session.
       - If **`status == "passed"`** (and `commit_sha` is still current `_integration` HEAD): execute the deferred `sync_idle_worktrees_after_merge`!
       - If **`status == "failed"`**: keep idle peer worktrees unsynced against the broken commit, append a `MessageKind::MergeNotice` card (`metadata: { "kind": "post_merge_check_failed", "commit_sha": ..., "last_member": ..., "command": ..., "output_excerpt": ... }`), and render a **1-click "Fix"** button in `web/` (`POST /api/sessions/{id}/check-fix`) that dispatches a fix turn to `last_member` (or `@orchestrator`) without auto-burning tokens on intentional WIP turns.

### Required Tests
- **`mh-store`:** Migration `v16 -> v17` upgrade & CRUD tests for `check_command` and `cow_seed_dirs`.
- **`mh-acp`:** CoW clone tests verifying tracked file cloning, Git index clean status after CoW + fallback, `cow_seed_dirs` canonical boundary rejection of `..`/`.git`, and native CoW syscall execution where OS FS supports it.
- **`e2e_switch.rs`:**
  - Auto-dehydration of clean `_exec_<handle>` on hibernation + transparent recreation at identical path + `session/load` resume.
  - Executor-first conflict resolution in `_exec_<handle>` allowing concurrent clean merges from another peer while resolving, plus fallback to Orchestrator and no-orchestrator conflict card.
  - Debounced post-merge check holding peer worktree sync on failure, releasing peer sync on pass, and 1-click `POST /api/sessions/{id}/check-fix`.
- **`web/` Vitest:** Check failure card 1-click Fix action + session/project check command & CoW seed settings UI tests.

### Hard Passing Gate (M3 → M4)
- [ ] Migration `v16 -> v17` test and all Milestone 1–3 tests (Rust + Vitest) pass.
- [ ] Universal Baseline Verification Suite (Section 2) exits `0` with zero warnings.
- **STOP:** Do not begin Milestone 4 until every box in Gate M3 passes.

---

## 6. Milestone 4 — Path Scopes (`CODEOWNERS`), Zero-Worktree Read-Only Personas & Landlock FS Hardening

### Objective
Enforce `writable_paths` / `read_only_paths` on both personas and dispatches, enforce true 4-layer read-only reviewers without allocating `_exec_*` directories, scrub ambient credentials from worker processes across all OSes, and isolate `data_dir`, sibling OAuth profiles, and `/workspace` using Linux Landlock FS rules.

### Detailed Implementation Plan

1. **SQLite Migration `v18`, Domain/MCP/API & `EffectiveAccessScope`**
   - **Files:** `Cargo.toml`, `crates/mh-core/Cargo.toml`, `crates/mh-core/src/domain.rs`, `crates/mh-core/src/access.rs` (new), `crates/mh-store/src/migrations.rs`, `crates/mh-store/src/sessions.rs`, `crates/mh-store/src/settings.rs`, `crates/mh-switch/src/mcp.rs`, `web/`.
   - **Migration `v18`:** Add `read_only INTEGER NOT NULL DEFAULT 0`, `writable_paths_json TEXT NOT NULL DEFAULT '[]'`, and `read_only_paths_json TEXT NOT NULL DEFAULT '[]'` to both `global_personas` and `session_members`. Copy through persona templates, session add/update APIs, and `fork_session`.
   - Extend `DispatchTaskSpec` (`domain.rs`) and `orchestrator_dispatch` JSON schema (`mcp.rs`) with optional `read_only: bool`, `writable_paths: Vec<String>`, and `read_only_paths: Vec<String>`.
   - Add `globset` (MIT/Apache-2.0) to workspace and `mh-core` (`crates/mh-core/src/access.rs`) to implement `EffectiveAccessScope::resolve(&member, &task)` + `allows_write(rel_path: &str) -> Result<(), ScopeViolation>`:
     - Validate all globs on input (reject `..`, absolute paths, backslashes normalized to `/`).
     - `effective_read_only = member.read_only || task.read_only`.
     - `effective_ro_paths = union(member.read_only_paths, task.read_only_paths)`.
     - `effective_writable`: empty if `effective_read_only`; intersection of `member.writable_paths` and `task.writable_paths` when both non-empty; else whichever is non-empty; else all workspace paths. `effective_ro_paths` **always overrides** `effective_writable`.
   - Update `web/` Global Personas, Member editor, and `MessageRow.tsx` `DispatchCard` badges.

2. **Zero-Worktree Read-Only Execution & 3-Layer Cross-OS Enforcement**
   - **Files:** `crates/mh-switch/src/router.rs`, `crates/mh-acp/src/approval.rs`, `crates/mh-acp/src/broker.rs`, `crates/mh-acp/src/supervisor.rs`.
   - **Zero `_exec_*` Checkout:** In `prepare_member_cwd`, when `effective_scope.read_only` is `true` in `WorktreePerMember` mode, do **not** create `_exec_<handle>` or `mh/<sid>/exec-<handle>`; use `_integration` directly as `cwd`. Include `effective_scope` (specifically `read_only` and scope digest) in `AcpSupervisor`'s `ManagedMemberClient` compatibility check so toggling a member between RW and RO cleanly respawns the CLI with updated sandbox flags.
   - **Layer 1 (Native CLI Flags in `approval.rs`):** When `read_only == true`, force `"read-only"` (`codex_local`), `"plan"` / read-only candidate (`claude_local`), and `"default"` + `--sandbox` (never `--dangerously-skip-permissions` / `yolo` / `auto_edit`, regardless of session `PermissionPolicy`!) for Google CLIs.
   - **Layer 2 (`WorkspaceBroker` in `broker.rs`):** Pass `Arc<RwLock<EffectiveAccessScope>>` in `MemberBrokerContext`. Reject `handle_write_text_file` and file-write `request_permission` callbacks whenever `!effective_scope.allows_write(rel_path)` with a clear message guiding the agent to `@orchestrator` if a shared contract change is needed. Inject `<access_scope>` instructions into `compose_prompt`.
   - **Layer 3 (Post-Turn Git Diff Guard):**
     - If an executor turn ran in `_exec_<handle>` and modified/created any file violating `EffectiveAccessScope` (e.g. via shell or internal `apply_patch`), revert **only** disallowed tracked/untracked files (`git checkout HEAD -- <path>` / `remove_file`), post a `MessageKind::MergeNotice` detailing the blocked paths, and integrate only compliant changes.
     - If a `read_only` turn ran in `_integration` (or `SharedCwd` snapshot) and dirtied tracked files (on non-Linux hosts without Landlock FS), revert stray edits introduced during that turn (when `_integration` was clean pre-turn) and emit a warning notice.

3. **Cross-OS Environment Scrubbing**
   - **File:** `crates/mh-acp/src/worker_process.rs`, `crates/mh-acp/src/worker_scope.rs`.
   - Before spawning ACP or `terminal/create` child processes, explicitly strip sensitive ambient credentials (`env_remove` on direct spawns and scrubbed/explicit env construction in `WorkerScope::spawn`) — stripping `MH_DESKTOP_TOKEN`, `MH_AUTH_TOKEN`, `MH_PAIRING_TOKEN`, `GITHUB_TOKEN`, `GH_TOKEN`, `GITLAB_TOKEN`, `AWS_SECRET_ACCESS_KEY`, `AWS_SESSION_TOKEN`, `GOOGLE_APPLICATION_CREDENTIALS`, `OPENAI_API_KEY`, `ANTHROPIC_API_KEY` unless explicitly supplied in adapter `extra_env` — while keeping OS essentials (`PATH`, `HOME`, `USERPROFILE`, `APPDATA`, `LOCALAPPDATA`, `XDG_*`, `TMP*`, `TEMP`, `LANG`, `LC_*`, `TERM`, `SSH_AUTH_SOCK`, `CODEX_HOME`, `CLAUDE_CONFIG_DIR`, `GEMINI_HOME`, `GEMINI_CLI_HOME`, `MH_BRIDGE_TOKEN`, `MH_PORT_PREVIEW_PORTS`, and configured proxy env).

4. **Linux Container Landlock FS Isolation**
   - **Files:** `crates/mh-acp/src/signal_scope.rs`, `crates/mh-acp/src/worker_scope.rs`, `crates/mh-acp/src/supervisor.rs`, `crates/mh-server/tests/linux_worker_scope.rs`.
   - Extend `WorkerScope` launch payload with optional Linux Landlock FS policy (`FsIsolationPolicy { read_only_workspace: bool, workspace_root: PathBuf, writable_worktree: Option<PathBuf>, git_common_dir: Option<PathBuf>, allowed_profile_dir: Option<PathBuf>, data_dir: PathBuf }`) applied right before `exec` inside the remote container (`MH_REMOTE_ROOT` / `workers_scoped()`):
     - Allow R+X on system paths (`/usr`, `/bin`, `/sbin`, `/lib`, `/lib64`, `/etc`, `/proc`, `/dev`, `/run`, `/opt`) and RW on `/tmp`, `/var/tmp`, and **only** `allowed_profile_dir` (hiding sibling adapters' credential dirs and **denying all access** to Meta-Harness's `data_dir` containing `state.sqlite`, `pairing-token`, `remembered_devices`).
     - On `workspace_root`:
       - When `read_only_workspace == true`: grant strictly `READ_FILE | READ_DIR | EXECUTE` (zero write/truncate/unlink/mkdir/rename rights).
       - When `read_only_workspace == false`: grant read-only on `workspace_root` broadly, and RW strictly on `writable_worktree` + required `.git` worktree/object/ref metadata dirs so sibling `_exec_*` checkouts and primary checkout remain kernel-protected.
     - Keep graceful fallback logging only if running outside Landlock ABI 6; in `MH_REMOTE_ROOT`, enforce strictly.

### Required Tests
- **`mh-core` / `mh-acp`:** Unit tests for `EffectiveAccessScope` glob matching, `read_only_paths` precedence, and `worker_process` env scrubbing (confirming `MH_DESKTOP_TOKEN` / `GITHUB_TOKEN` are absent while `MH_BRIDGE_TOKEN` / `PATH` remain).
- **`mh-store`:** Migration `v17 -> v18` upgrade test.
- **`e2e_switch.rs`:**
  - `read_only = true` persona creates **zero** `_exec_*` directory, rejects `fs/write_text_file`, and leaves `_integration` clean.
  - Path-scoped executor (`writable_paths: ["web/**"]`, `read_only_paths: ["crates/**"]`) rejects broker writes to `crates/foo.rs` AND strips simulated direct shell writes to `crates/foo.rs` before integration merge while merging `web/foo.ts`.
- **`crates/mh-server/tests/linux_worker_scope.rs` (Linux):** Test scoped worker receives `EACCES` reading `data_dir/pairing-token`, `EACCES` reading a sibling adapter's OAuth profile dir, and `EACCES` writing to `/workspace` when `read_only = true`.
- **`web/` Vitest:** Persona & DispatchCard `read_only` / path-scope UI controls and badges.

### Hard Passing Gate (M4 → M5)
- [ ] Migration `v17 -> v18` test and all Milestone 1–4 tests (Rust + Vitest) pass.
- [ ] Universal Baseline Verification Suite (Section 2) exits `0` with zero warnings.
- **STOP:** Do not begin Milestone 5 until every box in Gate M4 passes.

---

## 7. Milestone 5 — Unified Rust CoW Virtual Filesystem (`crates/mh-vfs` + `LocalGitSource`)

### Objective
Introduce `crates/mh-vfs` implementing an opt-in cross-platform FUSE-semantics Copy-on-Write Virtual Filesystem (`fuse3` on Linux, `FUSE-T` on macOS, `WinFsp` on Windows) with a pluggable `TreeSource` trait, shared content-addressed blob cache, sparse per-worktree `upperdir`, and stateless `meta-harness vfs-fsmonitor` `O(edits)` Git integration.

### Detailed Implementation Plan

1. **Create `crates/mh-vfs` & SQLite Migration `v19`**
   - **Files:** `Cargo.toml`, `crates/mh-vfs/Cargo.toml`, `crates/mh-vfs/src/lib.rs`, `crates/mh-store/src/migrations.rs`, `projects.rs`, `sessions.rs`.
   - **Migration `v19`:** Add `workspace_backend TEXT NOT NULL DEFAULT 'native'` (`'native' | 'vfs'`) on `projects`, and `workspace_backend_override TEXT` on `sessions`.
   - **Driver Loading Invariant (Windows Critical):**
     - On Linux (`target_os = "linux"`): use pure-Rust `fuser` / `fuse3` communicating with `/dev/fuse`.
     - On macOS (`target_os = "macos"`): detect `FUSE-T` runtime (`libfuse-t` / FUSE-T mount path) dynamically.
     - On Windows (`target_os = "windows"`): load `winfsp-x64.dll` via explicit runtime `LoadLibraryW` / `GetProcAddress` wrapper (or dynamic loading crate) — **never** static-link `winfsp-x64.lib` at PE import table load time so `meta-harness.exe` launches and passes all tests seamlessly on Windows machines without `WinFsp` installed!

2. **Core VFS Engine (`TreeSource` + `RamTreeManifest` + `BlobCache` + `SparseUpperDir`)**
   - **Files:** `crates/mh-vfs/src/{source.rs, manifest.rs, cache.rs, upper.rs, fs.rs, mount.rs, error.rs}`.
   - **`TreeSource` Trait:**
     - `async fn head_revision(&self) -> Result<String, VfsError>`
     - `async fn load_manifest(&self, revision: &str) -> Result<TreeManifest, VfsError>` (path, POSIX mode, size, `BlobId`, symlink target)
     - `async fn fetch_blob(&self, oid: &BlobId) -> Result<Vec<u8> /* or streamed to temp */, VfsError>`
   - **`LocalGitSource`:** Reads tree entries via `git ls-tree -r -z --long <rev>` and streams missing blobs via persistent/pooled `git cat-file --batch` subprocesses attached to `ProcessTreeGuard`.
   - **`BlobCache`:** Content-addressed cache under `<MH_DATA_DIR>/cache/blobs/<2-hex>/<oid>`, written atomically via temp file + rename and opened read-only for zero-copy reads (`read`/`mmap`). Accounted for in `GET /api/storage` and cleared by `clear_caches` (when no mounts pin active blobs).
   - **`SparseUpperDir`:** Located at `<session_wt_root>/.vfs-upper/<member>/`:
     - Copy-up on first write/truncate/chmod; whiteout tombstones for `unlink`/`rmdir`; POSIX atomic `rename` (supporting `.git/index.lock -> .git/index` and compiler temp files); optional lower read-only layer mounting configured `cow_seed_dirs` (`node_modules`, `.venv`, `target`).
     - Maintain in-memory `dirty_paths: RwLock<BTreeSet<RelPath>>` + monotonic `change_seq: AtomicU64` + bounded changelog ring (`(seq, RelPath)`) so `vfs-fsmonitor` answers queries in `O(edits)`.

3. **`WorkspaceBackend` Abstraction & Stateless `meta-harness vfs-fsmonitor`**
   - **Files:** `crates/mh-acp/src/worktree.rs`, `crates/mh-acp/Cargo.toml`, `crates/mh-server/src/main.rs`, `crates/mh-server/src/routes.rs`, `web/`.
   - Introduce `WorkspaceBackend` routing `WorktreePerMember` sessions between `NativeWorktreeBackend` (Milestone 3) and `VfsWorktreeBackend` (`mh-vfs`).
   - When creating a VFS worktree:
     - Run `git worktree add --no-checkout <wt> <branch>`.
     - Mount the VFS at `<wt>` using `LocalGitSource` (keeping `.git` worktree pointer accessible as normal).
     - Enable `extensions.worktreeConfig = true` in repo config and set in the **worktree's** config (`config.worktree`):
       `core.fsmonitor = "<self_exe> vfs-fsmonitor --url <loopback_url> --mount <mount_id>"` (with HMAC token passed via env/helper config, overriding `worktree.rs`'s default `core.fsmonitor=false` **only** for VFS worktrees).
   - Add hidden `Commands::VfsFsmonitor` in `crates/mh-server/src/main.rs` speaking Git `fsmonitor` protocol version 2 (`<arg1=2> <arg2=token>` -> prints `<new_token>\0` + NUL-separated dirty paths queried over loopback from the VFS daemon).
   - Fast-path `commit_worktree_if_dirty`: when backed by `VfsWorktreeBackend`, query `dirty_paths` directly from `SparseUpperDir`, stage only `dirty_paths` (`git update-index --add --remove --stdin`), commit, advance `TreeManifest` on `sync_member_worktree`, and prune committed upperdir files.
   - Ensure clean unmount (`fusermount3 -u` / `umount` / WinFsp stop) on member hibernation/dehydration, session archive/delete, and server shutdown.
   - Add `GET /api/vfs/status` (host backend availability + guided setup info for `FUSE-T` / `WinFsp` / `fuse3`) and project/session backend toggle in `web/` settings.

### Required Tests
- **`crates/mh-vfs` (Platform-Independent, Runs Everywhere):**
  - `RamTreeManifest` lookup/readdir, `BlobCache` content-addressed deduplication across 5 virtual worktrees, `SparseUpperDir` copy-up, whiteouts, nested directory rename, `.git/index.lock` atomic rename pattern, `dirty_paths` log + `vfs-fsmonitor` v2 formatting, and `LocalGitSource` against a temp Git repo.
- **`crates/mh-vfs/tests/mount_smoke.rs`:**
  - Probes host VFS driver availability (`fuse3` / `FUSE-T` / `WinFsp`). When mountable (e.g., Linux `/dev/fuse` or host with driver installed), mounts a real VFS worktree, runs `git status` verifying `vfs-fsmonitor` hook integration, modifies a file, commits via fast-path `dirty_paths`, and unmounts cleanly with zero leftover locks. When driver is absent on a test host, verifies `probe_vfs_driver()` returns a clear `Unavailable` status without crashing.
- **Windows Launch Sanity:** Confirm `meta-harness.exe` / integration test binary starts and passes `GET /api/vfs/status` cleanly when `WinFsp` is absent.
- **`mh-store`:** Migration `v18 -> v19` upgrade test.
- **`scripts/build.mjs`:** Verify `notices()` collects license metadata cleanly for any new crates in `Cargo.lock`.

### Hard Passing Gate (M5 → M6)
- [ ] Migration `v18 -> v19` test and all Milestone 1–5 tests (Rust + Vitest) pass.
- [ ] Universal Baseline Verification Suite (Section 2) exits `0` with zero warnings.
- [ ] `node scripts/build.mjs --cli-only` (or `notices()` verification) succeeds with any added dependencies.
- **STOP:** Do not begin Milestone 6 until every box in Gate M5 passes.

---

## 8. Milestone 6 — Remote SSH Workspaces Built on `mh-vfs` (`SshRemoteSource` + Delta-Synced Remote Exec)

### Objective
Enable local CLI harnesses (`codex`, `claude`, `agy` authenticated with the user's local OAuth subscriptions) to work in parallel on remote SSH repositories where Node/AI CLIs cannot be installed or signed into remotely — powered by `mh-vfs` (`SshRemoteSource`) and delta-synced remote command/PTY execution.

### Detailed Implementation Plan

1. **SQLite Migration `v20` & SSH Project Model**
   - **Files:** `crates/mh-store/src/migrations.rs`, `projects.rs`, `crates/mh-core/src/domain.rs`, `crates/mh-server/src/routes.rs`, `web/src/components/modals/FolderPickerModal.tsx`, `web/src/types/api.ts`.
   - **Migration `v20`:** Add `kind TEXT NOT NULL DEFAULT 'local'` (`'local' | 'ssh'`), `ssh_target TEXT`, and `ssh_remote_path TEXT` to `projects`.
   - **Security Invariants:**
     - **Never** store SSH private keys, passphrases, or passwords in SQLite or logs.
     - Use the system `ssh` binary (`MH_SSH_BIN` overridable only in test builds or config path resolved via `which`) with `BatchMode=yes`, `ConnectTimeout=15`, and `~/.ssh/config` / `ssh-agent` + `~/.ssh/known_hosts` host-key verification (surfacing untrusted host-key or auth failures clearly in `POST /api/projects/ssh-check`).
     - When `MH_REMOTE_ROOT` container mode is active, reject outbound SSH project creation by default unless explicitly permitted by operator configuration.

2. **`SshRemoteSource` in `crates/mh-vfs`**
   - **Files:** `crates/mh-vfs/src/ssh.rs`, `crates/mh-vfs/src/lib.rs`.
   - Implement `TreeSource` over a persistent multiplexed SSH stdio channel (using OpenSSH `ControlMaster` or persistent worker `sh` channel attached to `ProcessTreeGuard`), requiring **only** POSIX `sh` + `git` on the remote host:
     - `load_manifest`: fetch remote `HEAD` SHA + entire tree (`git -C <remote_path> ls-tree -r -z --long <rev>`) in **one** SSH round-trip, caching the manifest locally in RAM + disk so local `rg`, `glob`, and directory traversal run at local memory speed.
     - `fetch_blob`: stream missing file blobs on demand (`git -C <remote_path> cat-file --batch` over persistent stdio, with SFTP/tar fallback if non-Git) into local `BlobCache`, deduplicated across all local member VFS mounts.

3. **Remote Worktree Staging, Delta-Synced Command/PTY Execution & Remote Promotion**
   - **Files:** `crates/mh-acp/src/broker.rs`, `crates/mh-acp/src/worktree.rs`, `crates/mh-switch/src/router.rs`, `crates/mh-server/src/pty.rs`, `web/`.
   - **Untouched Remote Primary Checkout:** Never mutate `<ssh_remote_path>` directly during sessions. Manage remote linked worktrees under `<ssh_remote_path>/.meta-harness/worktrees/<sid>/` (`_integration` and `_exec_<handle>`) on branches `mh/<sid>/integration` and `mh/<sid>/exec-<handle>`.
   - **Delta Sync Before Remote Exec:** Before executing `WorkspaceBroker::handle_terminal_create`, post-merge `check_command`, or Web Shell `/api/sessions/{id}/pty` on an SSH session:
     - Stream **only** `SparseUpperDir`'s `dirty_paths` (changed/added files + deletions) into the matching remote worktree (`_exec_<handle>` or `_integration`) over the persistent SSH pipe.
     - Execute the command remotely inside that remote worktree (`cd <remote_wt> && ...`), attached to local `ProcessTreeGuard` + remote process-group kill signal on cancellation (`SIGTERM` -> `SIGKILL` to remote pgid).
     - Pull back any changed tracked files from that remote turn into local `SparseUpperDir` if the remote command modified tracked files (e.g., formatters/codegen).
   - **Remote Post-Turn Integration & Promotion:**
     - Commit synced edits on the remote member branch, run clean/executor-first merge into remote `_integration`, advance local VFS `TreeManifest` cursor to the new `mh/<sid>/integration` SHA, and wire Diff Review + Promote (`merge` | `squash` | `patch`) against the remote repo's base branch from the existing UI.
   - **Frontend UI:** Add "Remote SSH" tab in `FolderPickerModal.tsx` with target (`user@host`), remote path, "Test Connection & Driver" (`POST /api/projects/ssh-check`), and clear SSH badge in sidebar.

### Required Tests
- **100% Offline Mock-SSH E2E Test Suite (`crates/mh-vfs` + `crates/mh-server/tests/e2e_switch.rs`):**
  - Provide a deterministic local test SSH shim binary/mode in `mh-test-fixture` (invoked via `MH_SSH_BIN`) that maps SSH calls against an isolated temp directory acting as the "remote host" (with zero network/sshd requirement in CI!).
  - Verify full end-to-end flow:
    1. Attach SSH project -> `SshRemoteSource` loads `TreeManifest` in 1 call, deduplicates blobs across `@codex` and `@claude` VFS mounts.
    2. Parallel local edits isolate cleanly in `SparseUpperDir`.
    3. `terminal/create` delta-syncs dirty files to the remote worktree, executes the command in the remote directory, and reflects outputs back.
    4. Post-turn clean merge (and executor-first conflict rebase) updates remote `_integration` while remote `main` stays untouched until explicit `Promote`.
- **`mh-store`:** Migration `v19 -> v20` upgrade test.
- **`web/` Vitest:** Remote SSH folder picker modal connection check, error display, and project badge tests.

### Hard Passing Gate (M6 → Section 9 Final Cleanup)
- [ ] Migration `v19 -> v20` test and all Milestone 1–6 offline tests (Rust + Vitest) pass.
- [ ] Universal Baseline Verification Suite (Section 2) exits `0` with zero warnings.
- [ ] Standalone release/CLI build succeeds:
  ```powershell
  node scripts/build.mjs --cli-only
  ```

---

## 9. Final Documentation Sync & Plan Self-Removal Gate (Mandatory Completion Step)

Execute this checklist **only after Gate M6 is 100% green**:

1. **Permanent Documentation & Embedded Skill Audit:**
   - Verify `AGENTS.md`, `docs/SPECIFICATION.md`, `docs/USAGE.md`, `docs/REMOTE.md`, `CHANGELOG.md` (`## Unreleased`), and `skills/meta-harness-docs/**` accurately reflect everything shipped across Milestones 1–6.
   - Verify no permanent file references `IMPLEMENTATION-PLAN.md`.
2. **Delete Temporary Plan Document:**
   - Remove this file from Git / disk:
     ```powershell
     git rm -f docs/IMPLEMENTATION-PLAN.md  # or Remove-Item if untracked
     ```
   - Confirm zero references remain anywhere in the repository (`git grep -i "IMPLEMENTATION-PLAN"` must return no matches).
3. **Final Post-Removal Passing Gate:**
   - Run the complete Universal Baseline Verification Suite (Section 2):
     - `node scripts/version.mjs --check`
     - `cd web && npm run typecheck && npm test && npm run build`
     - `cargo fmt --all -- --check`
     - `cargo clippy --locked --workspace --all-targets -- -D warnings`
     - `cargo test --locked --workspace`
   - Run `node scripts/build.mjs --cli-only` to confirm clean embedded binary packaging after plan removal.
