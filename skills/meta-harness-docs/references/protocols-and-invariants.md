# Protocols & Hard Architectural Invariants

Any code change to Meta-Harness **must preserve every invariant** defined in `AGENTS.md` and `docs/SPECIFICATION.md`.

---

## 1. Agent Client Protocol (ACP) Discipline

- **Structured JSON-RPC 2.0 Only:** Never scrape raw PTY terminal text for agent turns. Communicate exclusively via ACP methods: `initialize`, `session/new`, `session/load`, `session/set_config_option`, `session/prompt`, `session/cancel`, `session/update`, `session/request_permission`, `fs/*`, and `terminal/*`.
- **Stream Coalescing & Child-Session Isolation:** Batch rapid `session/update` text deltas (~25 ms window) before broadcasting WebSocket `chat.message_delta` events and persisting to SQLite. Subagent/child `sessionId` notifications (`params.sessionId != root_acp_session_id`) must NOT overwrite the parent member's `last_usage` or transcript.
- **Resumption Safety:** Only reuse `acp_session_id` via `session/load` when both the resolved working directory (`worktree_path`) and normalized `profile_dir` match (`resume_profile_session`), avoiding stale cross-profile/cross-worktree session leakage.

---

## 2. Single-Binary MCP Switch & Loop / Deadlock Guards

- **Zero External Script Runtimes:** `meta-harness mcp-bridge` runs inside the Rust binary and forwards stdio JSON-RPC to a separate loopback listener (`POST /internal/mcp`). Its `MH_BRIDGE_TOKEN` is scoped to the active session member. Keep the bridge off the public listener.
- **Tool scope** Apply the same role, isolation, read-only side-chat (`is_side_chat`), and project-memory rules to tool discovery and execution. Use the active turn role when available. Side chats run read-only in the parent's integration checkout and expose only read-only inspection tools (`chat_list_peers`, `chat_read_messages`, `trajectory_list`, `trajectory_read`, `whiteboard_list`, `whiteboard_read`, `memory_recall`, `skill_list`, `skill_read`, `quota_get_status`) scoped to parent chat and trajectories.
- **Runtime lifetime.** Reserve queued chain work before spawning it. Reclaim idle session state under the registry lock with sole ownership and after checking pending work, live clients, open terminals, and recovery state. The supervisor owns detached worker scopes independently. Wait for terminal exit and SSH cleanup before pruning worktrees.
- **Turn lifetime** Fence mutating MCP calls, activity records, and post-turn Git changes with the active turn and cancellation epoch. Close finished chat segments to late deltas. Pause the stream watchdog during permissions, user questions, peer consultations, and ACP terminal exit waits. Track member chat deltas via publication-order `messages.context_seq` so out-of-order streaming placeholders cannot skip newly published messages.
- **Sketchboard (Whiteboard) invariants** Enforce optimistic `expected_revision` checks on mutations (HTTP 409 on conflict), reject archival of the last active board in its scope (HTTP 409), suppress no-op revision entries and broadcasts (`revision_entry.id == 0`), protect human-created/human-edited cards from silent agent overwrites or deletes in `whiteboard_mutate`, record agent board updates as clickable trajectory Steps (`kind: "sketchboard_update"`) rather than chat `ActivityPill`s, inject zero whiteboard tokens into prompts when boards are empty or unchanged since `member_whiteboard_cursors.last_seen_revision`, and cap append-only `whiteboard_revisions` snapshots at 100 per board.
- **Post-merge checks** Read configured commands from SQLite. Hold the merge lock only for Git operations. Supersede older checks when integration advances and sync idle peers after a successful check for the current commit.
- **Workspace access** Intersect persona and dispatch writable globs and apply every read-only list. Carry restrictions from prior personas through quota failover and resume. A temporary read-only review shares integration without assigning it as the executor checkout. Keep rollback copies in server-private storage. Preserve pre-existing edits, including protected ignored files, and integration merge parents. Enforce container file policies in the broker even under Full access.
- **Hop Guard (`max_hops`):** Every user message creates a `chain_id` with `max_hops` (default `6`, tunable `2–16`). Agent-initiated `@mentions`, `chat_send_message`, and `peer_consult` increment `hops_used`; reaching `max_hops` pauses further routing and emits `switch.hop_limit_paused` so the UI offers **Continue**.
- **Wait-For Graph Deadlock Prevention:** Before blocking on `peer_consult(caller -> target)`, check `WaitForGraph::would_create_cycle(caller, target)`. Reject cycles immediately with structured MCP guidance advising asynchronous `chat_send_message` instead.
- **Prompt Cancellation:** `POST /api/sessions/{id}/cancel` advances the cancellation epoch, stops active chains, closes pending permissions and user questions, and clears the consult graph. Active prompt cleanup signals ACP `session/cancel` within its cancellation budget.

### Trajectory REST and WebSocket contract

`GET /api/trajectories?session_id=<id>` lists turn summaries. `GET /api/trajectories/{turn_id}` returns a bounded page in ascending event ID order. The default is the newest 150 events. `limit` accepts up to 500, subject to a 512 KiB event data budget. Large individual payloads are shortened for the interactive view at 16 KiB.

| Query | Rows returned |
| --- | --- |
| Omit both cursors | The newest events |
| `before_id=<id>` | The nearest older events, excluding the cursor |
| `after_id=<id>` | The next newer events, excluding the cursor. Use `after_id=0` to start from the beginning. |

Supply a single cursor per request. The response retains `trajectory`, `events`, and `resolved_questions`, and adds `oldest_id`, `has_more`, and `total_events`. `oldest_id` is null for an empty page. `has_more` refers to the direction queried. Continue backward from `oldest_id` or forward from the last returned event ID.

Set the active session when opening `/api/ws?session_id=<id>` or send a `set_session` command. Changing the active session clears trajectory subscriptions. `subscribe_trajectory` replaces the subscription with up to 128 turn IDs. The existing `turn_id` form still subscribes to a single turn. Use `turn_ids: []` or `turn_id: null` to clear it. A supplied `request_id` is echoed as `trajectory.subscription` after the server applies the subscription.

The active session receives `trajectory.counters` with optional `latest_activity` previews up to 160 characters. `trajectory.event` is sent only for subscribed turns in that session. On reconnect, restore subscriptions, catch up with `after_id`, and deduplicate events by ID before grouping tool calls. The session JSON export includes the full persisted event payloads. MCP `trajectory_read` keeps its existing `detail` and zero-based `page` contract with a 16 KiB page budget.

---

## 3. Mention Parsing & Leading Slash Commands

- **Markdown Masking:** `mh-core::mention::mask_code_regions` masks blockquotes, fenced code blocks, and inline code spans before extracting mentions or skill directives. Email addresses and scoped package names stay out of routing.
- **Recipient Separation:** Leading slash commands/skills (e.g., `/plan /meta-harness-docs @codex ...`) strip trailing punctuation before parsing leading `@recipients`; body references (`@codex say hello to @antigravity`) stay in the prompt rather than spawning extra targets simultaneously.

---

## 4. Git Worktrees, Permissions, & Skill Sandboxing

- **Main Checkout Untouched** Keep the user's primary checkout untouched until explicit promotion. The integration lock protects merge, squash, and patch promotion. Clean merges integrate without a model call. Abort a conflicting merge and first ask the executor to resolve it in its own checkout, with orchestrator fallback.
- **Virtual checkout lifecycle** WinFsp needs an unused mount path. Preserve the linked checkout's Git pointer while mounted and restore the backing directory after teardown or startup failure. Unmount before pruning checkout storage. Keep SSH manifest caches while their sources are active. Only local virtual Git mounts have filesystem monitor credentials.
- **Checkout recovery** Verify the registered checkout and its Git metadata before accepting changes. A detached or switched checkout can belong to a session without being safe to commit. Preserve that work separately or stop cleanup and report what needs attention.
- **Container Git.** Writable workers on managed local Git checkouts use private refs, an index, and object storage. Keep shared objects read-only for workers. Check the checkout identity, verify the sealed successful result, import accepted objects, and check the expected previous revision before advancing its ref. Interrupted state can be retained for explicit Resume. A recovery error names the checkout, private Git state, and any protected baseline material to preserve. Post-merge checks publish their results, and background updates stay private. The design record is `docs/adr/0001-private-worker-git-state.md` in the source checkout.
- **SSH execution** Use verified OpenSSH host keys and batch authentication. The project stores only connection coordinates. The container needs operator opt-in. Keep ACP harnesses local, sync sparse edits before remote commands, and pull tracked changes and new non-ignored files when the command finishes. Keep diagnostics separate from file bytes. Release the command lock after the Web Shell's initial sync. Brokered SSH terminals require unrestricted access.
- **Managed Git:** Use the worktree broker for Git operations. Its commands suppress hooks and filesystem monitor callbacks. Diffs disable external diff tools and text conversion.
- **Canonical Path Containment:** Always resolve filesystem targets via `expand_user_path`, `dunce::canonicalize` / `normalize_for_create`, `is_path_within`, and directory-handle-scoped opens (`mh-core::scoped_file`) that reject substituted symlinks/links (preventing `..` traversal, symlink swap races, and Windows verbatim `\\?\` prefixes that break Git and Node).
- **Read-Only Skills Sandbox:**
  - `skill_read_roots` (`<MH_DATA_DIR>/skills`, `<worktree>/.agents/skills`, `<project_root>/.agents/skills`) permit **reads only** (`fs/read_text_file`, `kind == "read"` permission fast-path, `skill_list` / `skill_read` MCP tools) without user prompts.
  - Require approval and Approve for me gate brokered writes outside `member_worktree`. Full access is an explicit session setting. Registered switch tools receive one-time approval regardless of mode while their role and routing checks still apply.
- **Preview Security Boundary:** `/preview/{session_id}/{grant}/{*path}` validates a signed grant (valid up to 30 minutes) scoped to the host, session, opened HTML entry file, and originating browser login; logout or device revocation rejects subsequent preview requests. Canonical paths must remain inside the workspace, and shared previews enforce a 24 MiB limit and sandbox CSP. In remote Docker, `/port-preview/{port}/{grant}/{*path}` forwards only ports explicitly allowed by `MH_PORT_PREVIEW_PORTS` (always excluding `<1024`, `4410`, `4411`, `MH_REMOTE_PORT`, the running backend listener, and the internal MCP bridge port) into sandboxed workspace tabs under signed 30-minute grants bound to the session and originating login (invalidated on logout, revocation, or session archive) with stage-specific loopback error reporting; agent and command subprocesses receive the filtered `MH_PORT_PREVIEW_PORTS` value. App documents carry a fresh per-response CSP nonce and cannot be framed.

---

## 5. Cross-Platform Process & Error Hygiene

- **Privilege Boundary:** Check the current process credentials before starting the backend, opening data, or launching agents. Reject Unix root and elevated Windows tokens.
- **Remote Container & Authentication:** Native listeners accept local loopback clients only and reject non-loopback binds or proxied requests. Public or reverse-proxied access requires the isolated Linux remote container (`MH_REMOTE_ROOT`, single-owner trust model—see `docs/SECURITY-AUDIT.md`), HTTPS on direct non-loopback listeners, and authentication (pairing token or origin-scoped WebAuthn passkeys). Ordinary browser sessions use random in-memory session IDs in `HttpOnly; SameSite=Strict` cookies (with `Secure` on HTTPS) bound to the request authority for up to 24 hours; optional 30-day remembered logins persist hashed tokens and device metadata in SQLite (`remembered_devices`). Five failed sign-in attempts within ten minutes trigger a ten-minute per-device/source-IP cooldown (honoring `MH_TRUSTED_PROXIES`). Passkey enrollment requires a five-minute owner-verification window, and logout or device revocation closes open chat and terminal sockets and cancels active web commands.
- **Process Tree Isolation & Resource Bounds:** Every spawned CLI harness, MCP command, terminal command, and background `git` operation must go through platform isolation (`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` on Windows, `process_group(0)` + `killpg` on Unix, `PR_SET_PDEATHSIG` on Linux) and resolve executables via `which` (`mh-acp::platform`) so zero orphan processes remain on exit or cancel. Close web terminal connections promptly before child-process cleanup completes. In remote containers, workers enter a Landlock ABI 6 (Linux 6.12+) signal scope before user-influenced code or PTY shells run so they cannot signal the backend or sibling jobs, and apply Landlock filesystem grants (`mh-acp::fs_isolation`) to ACP workers and brokered terminals limiting writes to the applicable checkout, Git metadata, selected profile, and temporary directories; each session member runs inside a persistent `worker-scope` subreaper (`meta-harness worker-scope`) so detached services remain controllable by the same member across ACP hibernation and tear down cleanly when the member is removed, the session is archived, or the server exits. Web command execution bounds retained output to 256 KiB per stream and enforces concurrent command and PTY limits. When `--max-backend-memory-mib` or `MH_MAX_BACKEND_MEMORY_MIB` is set, the backend samples its RSS before readiness and once per second and exits on violation.
- **Directory Conventions:** Resolve paths via `AppPaths::resolve()` (`dirs` + `MH_CONFIG_DIR` / `MH_DATA_DIR` / `MH_WORKSPACE_DIR`). Clean worktrees cleanly (`git worktree remove --force`) on session archive/delete.
- **No Panics on Runtime Data** Use `thiserror` in library crates and `anyhow` at the main binary entrypoint. Propagate failures from runtime I/O, Git, SQLite, SSH, or third-party ACP JSON.
