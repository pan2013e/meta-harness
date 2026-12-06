# Meta-Harness Architecture & Module Map

Meta-Harness separates concerns across six layered Rust crates (`Edition 2024`), a React 19 SPA (`web/`), an Electron shell (`desktop/`), and synchronization scripts (`scripts/`).

---

## 1. Rust Crate Dependency DAG

```text
mh-core       (domain DTOs, mention parser, skill metadata, WaitForGraph, AppPaths, config, token estimator)
  ▲
mh-store      (SQLite WAL + FTS5, projects, sessions, messages, trajectories, project facts, whiteboards, settings, skill states)
  ▲
mh-vfs        (Git tree sources, disk blob cache, writable overlay, and filesystem drivers)
  ▲
mh-acp        (ACP JSON-RPC client & stdio supervisor, Git worktree broker, WorkspaceBroker permissions, quota probes, profiles)
  ▲
mh-switch     (SwitchEngine router, hop guard, peer_consult RPC, orchestrator telemetry/curation, built-in skills sync, MCP tools)
  ▲
mh-server     (Axum REST + /api/ws hub, remote container auth & passkeys, container packages, PTY WebShell, sandboxed file & port previews, CLI & `mcp-bridge`, RustEmbed SPA, tray)
```

Never introduce upward or cyclic crate dependencies.

---

## 2. Key Rust Modules & Responsibilities

### `crates/mh-core/src/`
- `domain.rs`, `access.rs`, & `whiteboard.rs` — Wire DTOs shared with `web/src/types/api.ts`: `Project`, `Session`, `SessionMember`, `GlobalPersona`, `PermissionRule`, `ChatMessage` (`MessageKind`), `TurnTrajectory`, `TrajectoryEvent`, `QuotaSnapshot`, `AdapterModelCatalog`, `StorageSummary`, `SessionContextReport`, `PendingPermissionView`, `WsEvent`, workspace access scope intersection (`access.rs`), and collaborative whiteboard graph/patch types (`whiteboard.rs`).
- `skills.rs` — `SkillSource`, `SkillSummary`, `SkillDetail`, `parse_skill_markdown`, `sanitize_skill_slug`, `RESERVED_SLASH_COMMANDS`, `scan_skill_dir`, `compute_skill_tree_hash`.
- `mention.rs` — `mask_code_regions`, `parse_mentions`, `parse_user_mentions` (skips leading workflow/skill `/tokens` before resolving leading `@recipients` + `@all`/`@orchestrator` and `[model:effort]` qualifiers).
- `dag.rs` — `WaitForGraph` tracking active `caller -> target` consult edges to detect and reject deadlocks.
- `paths.rs` & `scoped_file.rs` — `AppPaths::resolve()` (`MH_CONFIG_DIR`, `MH_DATA_DIR`, `MH_WORKSPACE_DIR`, `skills_dir()`), `expand_user_path`, `dunce::canonicalize`-based `normalize_path` / `normalize_for_create` / `is_path_within`, and directory-handle-scoped file/folder opens that reject substituted links.
- `config.rs` & `tokens.rs` — `harnesses.toml` loader, default context windows, and local GPT/Gemini/Claude token estimates.
- `chat_image.rs` — `ChatImage`, `ChatImageInput`, `MAX_CHAT_IMAGES`, `MAX_CHAT_REQUEST_BYTES` validation and MIME/size guards.
- `questions.rs` — Shared task-form fields and validated responses.
- `trajectory_activity.rs` projects oversized workspace event payloads and builds compact live activity summaries.
- `outbound_proxy.rs` & `process.rs` — Resolves the server and harness proxy at startup (keeping loopback direct) and shared OS process helpers.

### `crates/mh-store/src/`
- `migrations.rs` — SQLite `WAL` + `NORMAL` sync + foreign keys. Schema versions:
  - **v1:** `projects`, `sessions`, `session_members`, `session_permission_rules`, `messages`, `turn_trajectories`, `trajectory_events`, `episodic_jobs`, `episodic_jobs_fts` (FTS5), `project_facts`, `adapter_quota_prefs`.
  - **v2:** `adapter_model_prefs`.
  - **v3:** nullable `sessions.project_id` (Quick Sessions) + `archived_at`.
  - **v4:** `global_personas`.
  - **v5:** `session_harness_conversations` + trigger tracking native harness conversation IDs across resets/archives.
  - **v6:** `skill_states` (`state_key`, `source`, `origin`, `enabled`, `builtin_hash`, `updated_at`).
  - **v7:** `message_images` and the session-chain message index.
  - **v8:** project fact revisions and notification preferences.
  - **v9:** session pins, guidance mode, and fork origin.
  - **v10:** partial index `idx_messages_question_resolution` for tracking `user_question` resolution sequence.
  - **v11:** `removed_session_members` and `clear_removed_member` trigger.
  - **v12:** `passkeys` (origin-scoped WebAuthn credentials).
  - **v13:** `passkey_metadata` (labels, `created_at`, `last_used_at` referencing `passkeys`).
  - **v14:** `projects.in_recents` and `remembered_devices` (30-day persisted remote login token hashes and device metadata).
  - **v15:** `edited_harness_configs` (paths of active-profile harness config files edited in Meta-Harness for settings backups).
  - **v16:** orphan `episodic_jobs_fts` cleanup and `idx_messages_client_id` on `messages(session_id, client_message_id)`.
  - **v17:** seed directories, post-merge checks, and session overrides.
  - **v18:** workspace access scopes for personas and session members.
  - **v19:** project workspace backend and session override.
  - **v20:** project kind and SSH target and repository path.
  - **v21:** `whiteboards`, `whiteboard_revisions`, `member_whiteboard_cursors`, and `sessions.active_whiteboard_id`.
  - **v22:** `messages.context_seq` publication-order cursor and partial index `idx_messages_session_context_seq`.
  - **v23:** read-only side-chat links (`sessions.side_chat_parent_id` with `ON DELETE CASCADE`, `sessions.side_chat_anchor_seq`, and `idx_sessions_side_chat_parent`).
- `lib.rs` opens stores and invokes `backups.rs` before upgrading an older on-disk schema. `migrations.rs` exposes `LATEST_SCHEMA_VERSION`.
- `sessions.rs`, `messages.rs`, `trajectories.rs`, `memory.rs`, `whiteboards.rs`, `settings.rs`, `skills.rs`, `projects.rs`, `passkeys.rs`, and `devices.rs` implement persistence and FTS5 queries. Trajectory storage serves bounded cursor pages to the workspace, zero-based pages to MCP, and full recorded events to session exports.

### `crates/mh-vfs/src/`
- `source.rs`, `manifest.rs`, and `ssh.rs` supply Git manifests and request blobs on demand. SSH uses persistent OpenSSH shell and binary Git batch channels.
- `cache.rs`, `fs.rs`, `upper.rs`, and `seed.rs` store shared blobs, seed files, and per-worktree overlays. `mount.rs`, `linux.rs`, and `native_fuse.rs` select FUSE, FUSE-T, or WinFsp on the host.

### `crates/mh-acp/src/`
- `protocol.rs`, `client.rs`, & `turn_activity.rs` — ACP stdio JSON-RPC 2.0 client (`initialize`, `session/new`, `session/load`, `session/set_config_option`, `session/prompt`, `session/cancel`, `usage_update`, 25 ms delta coalescing, child-session isolation) and turn activity tracking.
- `supervisor.rs` — Lazy spawning keyed by `(session_id, member_handle)`, idle hibernation reaper (`idle_process_ttl_secs`), catalog cache, `run_ephemeral_prompt` (for auto-titling & intent classification), and native conversation archive/restore/delete hooks.
- `broker.rs`, `approval.rs`, & `fs_isolation.rs` — `WorkspaceBroker` handling `fs/read_text_file`, `fs/write_text_file`, `terminal/*`, `session/request_permission` (auto-allowing member worktree edits, project reads, read-only `skill_read_roots`, saved session patterns, and registered MCP switch tools), per-harness native approval-mode mapping, and remote container Landlock filesystem isolation (`fs_isolation.rs`).
- `worktree.rs`, `cow.rs`, & `post_merge.rs` manage integration and executor checkouts, copy-on-write cloning/seeding, commits, merges, post-merge checks, and promotion. `worktree/review.rs` builds bounded diff reviews. `worktree/worker_git.rs` verifies, retains, and publishes private container Git state. `worktree/metadata.rs`, `worktree/archive.rs`, `worktree/recovery.rs`, and `worktree/scope.rs` check checkout identity, enforce write scope, and handle lifecycle recovery.
- `virtual_worktrees.rs` mounts virtual checkouts and serves fsmonitor queries. `ssh_worktrees.rs` syncs sparse deltas, launches remote commands, and handles SSH checkout review and promotion.
- `quota.rs`, `profile.rs`, `antigravity.rs`, `maintenance.rs`, `trajectory.rs`, `platform.rs`, `signal_scope.rs`, `worker_scope.rs`, `worker_process.rs`, `mock_agent.rs` — Quota probes, Antigravity CLI lifecycle helpers, CLI version and sign-in jobs, isolated profiles, trajectory normalization, process-tree guards, Linux Landlock ABI 6 per-member `worker-scope` subreapers (keeping detached demos controllable across ACP hibernation), and the deterministic mock ACP agent used in tests.

### `crates/mh-switch/src/`
- `router.rs` owns `SwitchEngine`, `SessionRuntime`, and queued routing chains. It handles delta context, Git integration, conflict escalation, memory curation, quota failover, usage reporting, `/compact`, titles, and cancellation, with a 250 ms cancellation signaling target. Idle reaping checks the runtime and its work reservations before releasing it.
- `skills.rs` — Embedded `meta-harness-docs` hash-checked synchronization (`ensure_builtin_skills`), reset helper, global + `.agents/skills/` discovery, skill read & turn trajectory skill-event recording.
- `mcp.rs`, `orchestrator.rs`, `git_checks.rs`, `workspace.rs`, & `agent_github.rs` — MCP tool schemas (including `whiteboard_*`), scope-aware catalogs and authorization, telemetry formatting, curation prompts, post-merge check coordination, workspace backend resolution, and opt-in container agent GitHub access.
- `fork.rs` & `questions.rs` — Session forking (worktree + native ACP fork support) and pending user questions, transcript cards, and turn-scoped cancellation.

### `crates/mh-server/src/`
- `lib.rs` — `WebAssets` (`RustEmbed` of `../../web/dist`) and the Axum API, file/port preview, and SPA router. `/internal/mcp` is on a separate loopback listener.
- `routes.rs`, `skills.rs`, `settings.rs`, `whiteboards.rs`, `github.rs`, `harness_jobs.rs`, `harness_config.rs`, `project_clone.rs`, `storage_recovery.rs`, & `vfs_monitor.rs` — REST handlers, collaborative whiteboard routes (`/api/whiteboards/*`), GitHub CLI device sign-in and repository picker (`/api/settings/github*`, `/api/github/repositories`), skill Git/local/custom installers + Git-skill update check/apply (`/api/skills/{id}/git-update`), active-profile CLI config read/save (`/api/adapters/{id}/config`), Git project cloning (`/api/projects/clone`), storage breakdown/recovery bundle discard (`/api/storage/recovery/{id}`) & cleanup, and authenticated loopback fsmonitor for local virtual Git mounts (`vfs_monitor.rs`).
- `proxy_health.rs` & `service_latency.rs` — Proxy selection, health checks, and public-site latency measurements through the backend route.
- `git_status.rs` caches Git availability and numeric version for authenticated health and workspace bootstrap. `diagnostics.rs` produces the authenticated support download from allowlisted status fields and a bounded ring of operational events.
- `packages.rs`, `passkeys.rs`, & `notices.rs` — Remote container Pixi package allowlist/installer (`/api/settings/packages*`, honoring `MH_PACKAGE_ALLOWLIST` or bundled default), WebAuthn passkey management (`/api/auth/passkey*`, `/api/auth/verify*`), and paged third-party license notices (`/api/licenses`).
- `port_preview.rs` (with `port_preview/rewrite.rs`, `port_preview/runtime.js`), `web_preview.rs`, & `trajectory_image.rs` — Login- and session-bound sandboxed HTML file previews (`/preview/{session_id}/{grant}/*`), remote Docker loopback demo port previews (`/api/sessions/{id}/ports/{port}/open`, `/port-preview/{port}/{grant}/*` with stage-specific failure reporting), and Codex View Image trajectory previews (`/api/trajectories/{turn_id}/events/{event_id}/image`).
- `mcp_bridge.rs`, `pty.rs`, `ws.rs`, `auth.rs` (with `auth/devices.rs`, `auth/throttle.rs`), `privilege.rs`, `release.rs`, `tray.rs`, `main.rs` — Scoped loopback MCP bridge, reconnectable PTY and chat WebSockets, remote container HTTPS and session/device/cooldown authentication, optional backend RAM guard (`--max-backend-memory-mib` / `MH_MAX_BACKEND_MEMORY_MIB`), privilege check, GitHub updates, OS tray, and CLI entrypoint (including hidden `worker-scope` and `pty-child` subcommands on Linux).

---

## 3. Frontend (`web/src/`) & Electron (`desktop/`)

- `api/client.ts` and `types/api.ts` implement the typed browser API with same-origin session credentials. `WsHubClient` restores session and turn subscriptions on reconnect.
- `store/useAppStore.ts` & `store/chatStore.ts` — Normalized Zustand state (`useAppStore.ts`: theme, sidebar, projects, sessions, members, deltas, trajectories, quotas, memory, whiteboards, skills, storage, WS dispatch) and `ChatStoreContext` (`chatStore.ts`) allowing `ChatPane` reuse inside read-only side chats. `sketchboardLinks.ts` resolves quoted Sketchboard/card pills in chat.
- `components/SignIn.tsx` — Remote pairing-token and passkey sign-in screen with optional 30-day remembered device login.
- `components/sidebar/Sidebar.tsx` & `WorkspaceMenu.tsx` — Project switcher, session actions (pinning, forking, renaming, archiving, deleting), and bottom-left **Workspace** menu (subscription usage preview, Settings, remote Log out).
- `components/common/` — `WorkspaceTabs.tsx` (shared header and chat, draft, shell, file/demo preview, Sketchboard, and side chat tabs + resizable split pane for Sketchboard, side chats, and Web Shell), `AccessScopeFields.tsx` (workspace read-only/writable path globs), `HelpBubble.tsx` (responsive help bubbles for optional explanations), `FileDownload.tsx` (iOS share-sheet exports/downloads), `workspaceViewport.ts` (mobile visual-viewport handling).
- `components/drawer/` — `TrajectoryRow.tsx` & `trajectory.ts` (grouped turn steps, tool calls, terminal output, clickable Sketchboard updates, and Codex View Image previews).
- `components/whiteboard/` — `WhiteboardPane.tsx`, `WhiteboardCanvas.tsx`, `WhiteboardCard.tsx`, `WhiteboardToolbar.tsx`, `HistoryPopover.tsx`, `MermaidDiagram.tsx`, & `MermaidEditor.tsx` (infinite pan/zoom Sketchboard canvas with touch pinch/long-press, Markdown notes, checklists, code refs, Mermaid flowchart editor + live preview, group frames, labeled connectors, named revision history/restore, export, and memory promotion).
- `components/chat/`:
  - `Composer.tsx` & `MentionEditor.tsx` — ContentEditable pills for `@handles`, workflow/action `/commands` (including `/sketchboard`, `/whiteboard`, `/btw`, `/side`), and `/skills`, browser-persisted per-chat model/effort controls, approval-mode selection, quota and context rings.
  - `MessageRow.tsx`, `TurnActivityTimeline.tsx`, `PostMergeCheckCard.tsx`, & `UserQuestionCard.tsx` — Virtualized messages with Copy/Reply/Fork-from-here actions, Dispatch/Permission/Question/Post-Merge Check cards, collapsible `Sync Consult` threads (Markdown questions), and `Worked · N steps` timelines (including skill, trajectory-read, and Sketchboard edit steps).
  - `SideChatPane.tsx` — Read-only side-chat pane and **Side chats** header menu (`GET/POST /api/sessions/{id}/side-chats`) reusing `ChatPane` over an isolated store instance.
  - `ChatPane.tsx` renders the welcome screen and virtualizes the chat transcript. `FirstRunDoctor.tsx` provides Git and harness checks and shortcuts to settings and workspace actions.
  - `WebShellPane.tsx`, `TerminalKeyboard.tsx`, `terminalKeys.ts`, `promptEcho.ts`, & `terminalRenderer.ts` — Unified terminal toolbar, session-scoped xterm.js PTY terminals with 2-minute reconnection, clipboard controls, desktop OS shortcuts, touch in-app keyboard, and Docker Bash local prompt echo.
- `components/modals/` — `SettingsDialog.tsx` (`Session` -> `SessionBehaviorSettings.tsx` + `GitCheckSettings.tsx` + `WorkspaceBackendPicker.tsx`, `Harnesses & Models` -> `HarnessMaintenance.tsx` + `HarnessConfigEditor.tsx`, `Global Personas` -> `GlobalPersonas.tsx`, `Skills` -> `SkillsSettings.tsx`, `GitHub` -> `GitHubSettings.tsx`, `Network` -> `NetworkSettings.tsx`, remote-only `Authentication` -> `AuthenticationSettings.tsx` + `DeviceSessions.tsx` & `Packages` -> `PackagesSettings.tsx`, `Appearance`, `Notifications` -> `NotificationSettings.tsx`, `Storage & Data` -> `SettingsBackup.tsx`, `About` -> `AboutUpdates.tsx`), `DiffReviewModal.tsx`, `FilePreviewModal.tsx`, `FolderPickerModal.tsx` (browse, create folder, SSH remote browse/init, clone Git repo via URL or `GitHubRepositoryPicker.tsx`), `MemoryModal.tsx`.
- `desktop/` — Electron main/preload scripts spawning `meta-harness --desktop-child` with ephemeral `MH_DESKTOP_TOKEN` passed securely via environment (stripped before spawning child agents/shells).
