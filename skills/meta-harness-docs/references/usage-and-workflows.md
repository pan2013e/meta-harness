# Meta-Harness Usage & Multi-Agent Workflows

## 1. Workspaces: Git Projects, Shared Folders, & Quick Sessions

Use **First-Run Doctor** to check Git and harness availability on the machine running Meta-Harness. Open **Harnesses & Models** for sign-in and choose **Re-check** after setup. The welcome screen always shows the checklist while no harness is ready. An empty first-run workspace offers **Dismiss** once a harness is available. **Open Project** opens the folder picker and **Start Quick Session** creates a draft.

Use **Pin** in the session menu to keep a chat at the top of its project. **Fork chat** copies the transcript, worktrees, and native contexts of an idle Git-backed project chat. Participants without ACP fork support start fresh native conversations from the copied chat. **Settings → Session → Direct guidance** selects queueing or targeted interruption for messages with leading mentions.

- **Git-backed projects:** Open the repository or linked-worktree root from the sidebar. Desktop uses a native folder picker; the browser UI browses folders on the server and can create new child folders directly (`POST /api/fs/mkdir`). **Clone repository** (`POST /api/projects/clone`) clones a Git URL or GitHub repository into a new or empty directory and opens it as a project. **Pull from upstream** (`POST /api/projects/{id}/git-pull`) fetches and fast-forwards a clean local project checkout while keeping existing session worktrees on their own branches and baselines. Projects can be removed from recents (`DELETE /api/projects/{id}/recent`) without deleting their transcripts. Each session branches into `mh/<session_id>/integration` under `<repo>/.meta-harness/worktrees/<session_id>/_integration`. Executor worktrees are created on demand.
- **Non-Git folders.** **Shared Working Directory** mode serializes turns in the selected folder. Use **Initialize Git** in the sidebar or welcome screen to enable isolated worktrees when Git is installed.
- **Quick Sessions:** Leave **Quick Sessions** selected in the project dropdown to work outside any repository. Checkouts live under `~/.meta-harness/workspaces/<session_id>` (overridable via `MH_WORKSPACE_DIR`), initialized with Git when it is installed.
- **Session menu:** Right-click a session for **Rename**, **Archive**, **Delete**, **Export**, and **Copy Session ID**. Pasting an ID links to the session by title while preserving the ID in the message.
  - **Archive** closes shells, checkpoints dirty edits, and removes the managed checkout directories. Git branches and chat history remain under **Archived (N)**.
  - Open an archived chat to read its transcript. **Restore** recreates the integration worktree.
  - Keep recovery refs and file locations from cleanup notices. Work from a separate checkout to inspect a recovered commit or to apply a stash at the indicated revision. Run SSH Git recovery commands on the SSH host.
  - On Codex App Server and compatible Claude Code ACP adapters, archiving/restoring/deleting also synchronizes linked native CLI conversations. Antigravity archive and restore keep native history. Deletion cleans linked conversation IDs in their original profiles.

---

## 2. Routing, Orchestration, & Inter-Harness Collaboration

### Mention & Orchestrator Routing

| Prompt Pattern | Routing Behavior |
| :--- | :--- |
| Unmentioned prompt *(e.g. `Refactor auth.ts`)* | Sent to the session **Orchestrator** (`orchestrator_member`) with `<orchestrator_telemetry>` containing live quota headroom, discovered models/efforts, FTS5 **Project Memory** matches, and `<available_skills>`. |
| `@codex <task>` | Routed directly to `@codex` in its isolated executor worktree. |
| `@codex @claude <task>` | Runs both agents in parallel in an isolated Git session. Clean edits integrate automatically when enabled. |
| `@codex say hello to @antigravity` | The leading mention routes to `@codex`. Codex sees `@antigravity` in the instruction and can hand off. |
| `Ask @codex to greet @antigravity` | Separated inline mentions trigger a short hidden low-effort orchestrator disambiguation pass constrained to those candidate handles. |
| `@orchestrator ...` / `@all ...` | `@orchestrator` takes precedence; `@all` broadcasts to all available non-orchestrator-only members. |
| `@handle[model:effort]` | Inline model/reasoning override syntax (e.g. `@codex[gpt-5.4:high]`). |

### MCP Collaboration Tools (`meta-harness-switch`)

The bridge lists tools for the caller's current turn. The configured orchestrator gets executor tools when assigned an executor turn. Shared-folder sessions use `chat_send_message` for handoffs. Project memory tools require a project session. Tool calls that mutate state require a matching active turn.

The ACP session setup supplies `meta-harness mcp-bridge` to supported sessions.

- **All members:**
  - `chat_list_peers` — Member handles, roles, states, models, and worktree branches.
  - `chat_read_messages` — Paginated read of recent group-chat messages.
  - `session_read` — Read a transcript by ID once the user has shared that ID in the requesting chat.
  - `user_ask_question` — Ask one task question with optional choices and wait for an answer. The user can answer, decline, or cancel. Active harnesses can also use standard ACP session forms. Resolved questions appear under **Question for you** in the turn's steps.
  - `chat_send_message` posts `content` to chat and can queue follow-up turns through the optional `to` array. Agent-triggered routing spends from the chain's hop budget.
  - `peer_consult` — Ask an idle peer a question synchronously mid-turn (`target`, `question`, optional `context_turn_id`). Chat shows a collapsible **Sync Consult** thread. If the target is busy and waiting could block the checkout, use `chat_send_message` to queue the question.
  - `trajectory_list` returns recent turn summaries for the current session. `trajectory_read` accepts `turn_id`, optional `detail` (`summary`, `tool_calls`, `diffs`, or `full`), and optional zero-based `page`, with a 16 KiB page budget. Reads appear in the reader's turn steps.
  - `memory_recall` & `memory_record_fact` — Search historical jobs and current project facts. Revise an agent-authored fact in place using its `fact_id` and `expected_updated_at` from recall.
  - `quota_get_status` — Inspect adapter 5h/weekly quota windows and cooldowns.
  - `skill_list` & `skill_read` — List enabled skills and read `SKILL.md` / reference files with zero permission prompts.
  - `whiteboard_list`, `whiteboard_read`, & `whiteboard_mutate` — List non-archived whiteboards, read board summaries or details (advancing the member's seen-revision cursor), and batch-edit cards/edges during active chat turns with optimistic `expected_revision` checks and human-card lock protection (posting clickable update pills in chat).
- **Orchestrator additional tools:**
  - `models_list_catalog` — Live discovered ACP `configOptions` + static adapter strengths/latency tiers.
  - `orchestrator_dispatch` accepts a `rationale` and `dispatches`. Each task specifies `target` and `task_brief`. Optional fields cover model, effort, parallel or sequential mode, and workspace access. When `confirm_before_dispatch` is enabled, a user decision gates execution.
  - `memory_curate_job` — Persist curated high-signal summaries + optional `project_fact` entries.
  - `whiteboard_create_board` — Create a new named whiteboard for the project or Quick Session and optionally set it as the session's active board.

---

## 3. Composer Controls, Approvals, Diffs, Terminal, & Memory

- **Context menus:** Sessions, selected messages, the composer, text fields, and the terminal share the app's themed menu. **Quote in composer** creates a removable excerpt with the original speaker's name. It sends as a blockquote so quoted mentions and skill commands stay out of routing. The Windows title bar follows the selected theme.
- **Atomic Pills in Composer:**
  - `@handle` pills delete atomically on Backspace.
  - **Built-in workflow pills (green):** `/plan`, `/review`, `/test`, `/fix` (injected as structured `<slash_commands>` directives).
  - **Built-in action pills (amber):** `/compact`, `/diff`, `/shell`, `/whiteboard`, `/memory`, `/new`, `/archive`.
  - **Skill pills:** Typing `/` lists enabled skills (e.g. `/meta-harness-docs`). Selecting one preloads `SKILL.md` and records the skill in the turn's expandable steps.
- **Model, effort, and context:** The composer supports per-recipient overrides and forwards the browser's IANA time zone to turns. Local GPT, Gemini, and Claude tokenizers estimate the component breakdown and draft; context usage also reports Meta-Harness overhead and unattributed provider context alongside ACP-reported totals and windows. Start a message with `/compact` to save a short summary and reset ACP sessions. Follow it with text or an attachment to continue from the summary. Harnesses manage their own automatic compaction.
- **Turn recovery.** Resume continues a failed or cancelled turn with its saved task, attachments, and access restrictions. A newer user message supersedes earlier Resume actions. Codex transport recovery appears in turn steps. In container-hosted local Git worktrees, preserve the checkout and private Git state named in a recovery error before resetting anything.
- **Approval Modes & Shortcuts:**
  - **Require approval** (`require_approval`, default) permits workspace edits and asks for external access and unapproved shell commands. A direct command and its exact arguments can be approved for the session within the workspace when there is no custom environment.
  - **Approve for me** (`approve_for_me`) uses native automatic review where available and can prompt when needed.
  - **Full access** (`full_access`) runs without routine prompts, subject to provider restrictions. Each persona takes the selected mode on its next turn.
  - Pending approval card hotkeys: `Alt+A` (Allow once), `Alt+R` (Deny).
- **Diff Review & Promote:** Header badge shows integration diff stats (`+N -M Review & Promote`). Supports **Fast-Forward / Merge**, **Squash Merge**, or **Apply Uncommitted Patch** to the checked-out base branch. Patch mode leaves the changes unstaged. With `git.auto_merge_clean_turns = false`, executor commits stay on their own branches for manual integration.
- **Working alongside another agent:** Review the session base and current checkout commits. Refresh after a target change. A dirty checkout, an in-progress Git operation, or conflicting changes can block promotion.
- **Workspace tabs:** Chats, file previews, forwarded Docker demo previews, whiteboards, and shells open in tabs (external web links in chat open in the browser). Middle-click closes a tab. **New** keeps a draft until the first send. File links open Monaco, image, PDF.js or sandboxed HTML previews through `/preview/{session_id}/{grant}/{*path}`, and expanded turn trajectories render Codex View Image results via `/api/trajectories/{turn_id}/events/{event_id}/image`.
- **Turn context** The first ACP message introduces Meta-Harness. Every turn includes the current role and caller. If a chat update contains a truncation hint, use its exact `chat_read_messages(before_seq=...)` pointer for the original message or `trajectory_read(turn_id=...)` for more detail about the turn.
- **Restart recovery** Resume an interrupted streaming reply from chat. Dispatch cards awaiting a decision before restart can still be confirmed or cancelled.
- **Worktree settings** Configure project seed directories and the project or session post-merge command in **Settings → Session**. A failed check offers **Fix**. Clean and integrated executors can hibernate on disk and recreate their checkouts at the same path.
- **Workspace access** Edit global persona or session member settings to mark a turn read-only or specify writable and protected relative globs. Dispatch tasks can narrow those permissions. Ask the orchestrator for changes to shared paths outside your scope. If chat reports a skipped automatic checkpoint, review the edits in the assigned checkout alongside the changes that were already there.
- **Virtual worktrees (Beta)** Select the workspace backend in project or session settings. Standalone Quick Sessions choose their backend directly. Virtual checkouts need a host filesystem driver and keep shared cached blobs pinned while mounted. See **Storage & Data** for the shared blob cache size.
- **FUSE in Docker.** Native Git worktrees remain the default. Virtual and SSH workspaces use `compose.fuse.yaml` in addition to the existing transport and site overrides. The Docker host must provide `/dev/fuse`. Put any confined AppArmor profile override after the FUSE file. Follow `docs/REMOTE.md#enable-virtual-worktrees-in-docker`.
- **Turn steps.** Expand a turn to load its recent activity. Use **Load earlier steps** to page back and **Latest steps** to return to the current activity. Collapsed turns keep a short live summary. Session exports include the complete recorded events. Browser clients use bounded REST pages and per-turn WebSocket subscriptions. See [the trajectory protocol](protocols-and-invariants.md#trajectory-rest-and-websocket-contract).
- **Shell lifetime** Save interactive work before archiving or deleting a session. Those actions end its shells, including disconnected ones. Removing a member closes shells for that member's checkout.
- **SSH workspaces (Beta).** Choose **Remote SSH** in the folder picker. Enter an OpenSSH alias or `user@host` and paste an absolute Git repository path or use **Browse Remote Folders** (`POST /api/projects/ssh-folders`, defaulting to the SSH account's home when blank). For an uninitialized remote folder, choose **Initialize Git** or **Create Initial Commit** (`POST /api/projects/ssh-init`) to create an empty first commit without altering staged/untracked files. Use **Test Connection & Driver** to check the working identity, verified host key, repository, and local driver. The Docker operator enables access with `MH_ALLOW_REMOTE_SSH=1`. ACP harnesses read and edit mounted files on the Meta-Harness host. Session commands, ACP terminals, Web Shell, post-merge checks, and promotion use the remote repository. Leave a Web Shell open while agents work. Synchronization brings back tracked edits and new files that Git does not ignore while preserving newer overlapping local edits.
- **Running a local demo:** On the same machine as a bare CLI or desktop GUI, listen on loopback and share the usual localhost URL. In remote Docker, read `MH_PORT_PREVIEW_PORTS` from your process environment, for example with `printenv MH_PORT_PREVIEW_PORTS`. It contains comma-separated ports and inclusive ranges after reserved ports have been removed. Pick an unused port from that list and listen on container loopback. Post the ordinary URL, such as `http://localhost:9999/`, and Meta-Harness opens the authenticated preview in a sandboxed workspace tab. An empty value means no preview ports are enabled. Prefer relative assets and routing that works below a URL prefix.
- **Stopping a Docker demo:** A detached process can outlive ACP worker hibernation and remains in the launching member's signal scope. Keep track of your demo process so you can stop it when the user asks, even in a later turn.
- **Keeping a Docker demo responsive:** Give its detached process independent standard streams. Redirect stdin from `/dev/null` and stdout and stderr to a log outside the served directory. Check HTTP from inside the container with `curl --noproxy '*'` before sharing a preview and when a listening process returns an empty response.
- **Interactive PTY Terminal (`Ctrl` + backtick, or `Cmd` + backtick on macOS):** Opens a session's **Shell** tab. Shells stay connected while you switch tabs, can reconnect to the same live PTY for up to two minutes after a short network drop (replaying up to 512 KiB of output), and share one toolbar for worktree tabs (`+`), Copy/Paste, and keyboard controls (desktop OS shortcuts; touch in-app keyboard with a top shortcut strip).
- **Project Memory & Whiteboards:** **Project Memory** is shared across all sessions of a project (`episodic_jobs` + `project_facts` in FTS5). **Project Whiteboard** (`/whiteboard`) provides a shared pan-and-zoom canvas (tab or desktop split pane; local boards in Quick Sessions) with Markdown notes, checklists with member assignees, clickable code refs, Mermaid diagrams, group frames, labeled edges, revision history/restore, Markdown/JSON export, and card promotion to Project Memory. Unchanged or empty boards add zero tokens to prompts.

---

## 4. Settings, Profiles, CLI Options, & Remote Access

Open **Workspace → Settings** from the bottom-left sidebar (the **Workspace** menu also previews subscription usage and has **Log out** in remote deployments; secondary explanations live in `?` help bubbles):
- **Harnesses & Models:** Probe CLIs, refresh quotas, choose defaults, and manage separate profiles. Codex offers browser and device-code methods from the sign-in button. **Advanced · Harness configuration** (`GET/PUT /api/adapters/{id}/config`) edits supported CLIs' active-profile config files and includes edited files in Settings backups. In Docker, signed-out harnesses stay out of chat/routing until signed in while preserving member settings and history.
- **Global Personas:** Reusable specialist templates (e.g. `@codex-reviewer`) copied into new sessions or added via **Add to session**.
- **Skills:** View enabled/disabled global & repo-local (`.agents/skills/`) skills, install from **Local Folder** or **Git / GitHub URL**, check/apply upstream updates for Git-installed skills (`POST/PUT /api/skills/{id}/git-update`), author custom skills inline, inspect/edit files, reset built-ins, or uninstall.
- **Session:** Reassign orchestrator, tune `max_hops` (`2–16`), edit member models/personas, adjust approval mode, prune session command allow-rules.
- **Appearance:** `Obsidian Studio` (default), `Tokyo Night`, `Catppuccin Mocha`, `Paper Daylight`.
- **Notifications:** Opt in to approval and turn completion alerts. Electron uses system notifications and the standalone web app needs browser permission and an open tab.
- **Network:** Desktop proxy changes take effect immediately; Docker Compose accepts `MH_OUTBOUND_PROXY`. A failed explicit proxy check switches to direct connections and shows **Proxy not used**. A successful check restores proxy routing. Browser UIs include **Browser to Meta-Harness** (`Test connection`) alongside server-side **Service latency** for ChatGPT, Gemini, and Claude.
- **GitHub:** Connects GitHub CLI on the backend via device authorization. The clone picker can search public, private, and organization repositories. **Configure Git HTTPS** changes the backend account's GitHub and Gist credential helpers. Container agents need a separate owner opt-in to use this identity on eligible unrestricted local turns. Keep one-time codes and credentials out of chat.
- **Authentication** *(remote container)*: Name, enroll (within a 5-minute owner-verification window), and list passkeys for the current HTTPS origin, verify with a passkey or pairing token to remove one, inspect and **Revoke** **Signed-in devices**, or **Log out** of the current browser session.
- **Packages** *(remote container)*: Search and install approved conda-forge command-line tools (24 default tools from the image catalog, or an explicit `MH_PACKAGE_ALLOWLIST` override) via Pixi into the persistent container volume.
- **Storage & Data:** Itemized disk usage breakdown (including blob cache, recovered workspaces, and private recovery bundles with per-bundle discard), **Clear Caches & Orphans**, **Delete Archived Sessions**, and versioned JSON Settings export/import (including edited active-profile harness config files).
- **About** shows the app version, build commit, licenses, and update checks. **Export diagnostics** saves `meta-harness-diagnostics.json` with allowlisted status fields and recent operational event codes. Review the file before sharing. Keep settings exports and database backups private.
- Before migrating an older database schema, the app saves a self-contained SQLite snapshot in the `backups/` directory beside `meta-harness.db`. Storage totals count up to five retained migration backups with the database. Clearing caches preserves them.

### CLI & Environment Overrides
- Run as a standard user. Both app entry points refuse Unix root and elevated Windows launches.
- `meta-harness [serve]` flags include `--bind <ADDR:PORT>` (default `127.0.0.1:4410`), `--tls-cert <PATH>`, `--tls-key <PATH>`, `--auth-token <TOKEN>`, `--max-backend-memory-mib <MIB>`, `--no-open`, `--no-tray`, `--config <PATH>`, and `--data-dir <PATH>`.
- Env overrides: `MH_CONFIG_DIR`, `MH_DATA_DIR`, `MH_WORKSPACE_DIR` (defaults Quick Sessions to `~/.meta-harness/workspaces`), `MH_MAX_BACKEND_MEMORY_MIB` (CLI flag overrides). Docker Compose also supports `MH_PERSIST_PAIRING_TOKEN=1`, `MH_TRUSTED_PROXIES`, `MH_OUTBOUND_PROXY`, `MH_PORT_PREVIEW_PORTS`, `MH_PACKAGE_ALLOWLIST`, and `MH_ALLOW_REMOTE_SSH=1`.
- `--proxy <URL>` configures outbound connections from the standalone server and its harnesses. A browser uses its own network settings. Loopback remains direct.
- Native listeners serve local clients only. Public or reverse-proxied access requires the isolated Linux remote container (`MH_REMOTE_ROOT`, Landlock ABI 6 / Linux 6.12+, see `docs/REMOTE.md`), HTTPS (directly via `--tls-cert`/`--tls-key` or behind an HTTPS reverse proxy that forwards the original `Host` and WebSocket upgrades), and authentication.
- Pair in a browser with the printed pairing token (or sign in with an enrolled passkey at the public HTTPS origin); API clients can send `Authorization: Bearer <TOKEN>` over HTTPS. Ordinary browser sessions use random in-memory IDs in `HttpOnly; SameSite=Strict` cookies (`Secure` over HTTPS) for up to 24 hours; **Remember this device for 30 days** persists hashed session tokens in SQLite. Five failed attempts in ten minutes trigger a ten-minute cooldown. Logout or device revocation closes open chat/terminal sockets and invalidates browser-issued preview links.
- **Remote security reminder:** A Docker deployment is a **single-owner workspace** (not multi-tenant): any paired browser or bearer token gets shell, workspace, and container runtime access (including harness credentials). Prefer Tailnet-only access over direct public exposure, protect pairing URLs and the runtime volume, keep **Require approval** for untrusted repos, and review `docs/REMOTE.md` and `docs/SECURITY-AUDIT.md`.
- Microsoft Store manages Windows desktop updates. macOS desktop updates use the disk image from GitHub Releases. Docker deployments update via `node scripts/update-container.mjs <version>` or Docker Compose + GHCR. Local standalone builds provide `install` and `uninstall`. Uninstall keeps sessions and settings.
