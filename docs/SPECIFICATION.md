# Meta-Harness Technical Specification

This reference covers architecture, storage, and client/server contracts. See the [developer guide](DEVELOPMENT.md) for setup and verification or the [usage guide](USAGE.md) for workspace workflows.

## 1. System Overview

**Meta-Harness** coordinates Codex, Claude Code, and Antigravity over the Agent Client Protocol (ACP) in project group chats and standalone Quick Sessions. The same React frontend runs in a browser or in the Electron desktop app.

Meta-Harness combines four architectural layers inside a single low-footprint Rust binary + virtualized React SPA:
1. **Git worktree isolation.** Git-backed sessions combine `mh/<session_id>/integration` with per-executor branches at `mh/<session_id>/exec-<handle>`. Harnesses can work in parallel while the original checkout stays separate until promotion. Shared-folder sessions serialize their turns.
2. **ACP client.** The supervisor speaks JSON-RPC 2.0 over stdio to local CLI harnesses. Native adapters use the ordinary CLI profile or a separate profile. Docker uses the managed profile under the data directory for each adapter.
3. **Session switch.** The embedded MCP bridge (`meta-harness mcp-bridge`) supports asynchronous handoffs, cycle-checked synchronous consults, and trajectory inspection.
4. **Orchestrator and project memory.** The orchestrator receives quota, model, and memory context for routing decisions. Executors get the first attempt at their own merge conflicts. The orchestrator handles escalation and can curate job summaries in SQLite with FTS5.

```mermaid
flowchart TB
    subgraph Browser["Web Frontend (Loopback Locally / Remote Container HTTPS)"]
        ChatUI["Group Chat, Collapsible Consults & @Mention Composer"]
        GitBar["Session Header, Diff Review, Terminal & Promote"]
        Drawer["Turn Activity, Project Memory & Settings"]
    end

    subgraph Backend["Rust Backend (`meta-harness` single binary)"]
        WS["Axum REST + WS Hub (+ Remote Container Auth)"]
        Switch["Switch Router (Parallel Queue, Hop Guard, Wait-For DAG)"]
        Orch["Orchestrator Pipeline, Memory Curator & Quota Engine"]
        GitBroker["Git Worktree Broker (Zero-Token Clean Merge & Sync)"]
        Mem["Episodic Memory Store (SQLite WAL + FTS5)"]
        ACPSup["ACP Process Supervisor & Worktree-Smart Permission Broker"]
    end

    subgraph Worktrees["Isolated Session Git Worktrees"]
        WTInt["`_integration` (`mh/s_1a2b/integration`)\nOrchestrator CWD"]
        WTCodex["`_exec_codex` (`mh/s_1a2b/exec-codex`)"]
        WTClaude["`_exec_claude` (`mh/s_1a2b/exec-claude`)"]
    end

    Browser <-->|"HTTP + WS JSON"| WS
    WS <--> Switch
    Switch <--> Orch
    Switch <--> GitBroker
    Switch <--> Mem
    Switch <--> ACPSup
    ACPSup <-->|"ACP stdio + `mcp-bridge`"| WTInt & WTCodex & WTClaude
    GitBroker -->|"Auto-merge / Conflict Escalate"| WTInt
    WTCodex & WTClaude -.->|"Clean Merge / Rebase"| GitBroker
```

---

## 2. Core Domain Model: Adapters, Members & Worktrees

### 2.1 `HarnessAdapter` vs. `SessionMember`
To allow the **Orchestrator's harness brand to also execute coding tasks** (and let users create custom personas like `@codex-reviewer` even with a single subscription), Meta-Harness decouples adapters from group-chat participants:

- **`HarnessAdapter`** (built-in IDs `"codex"`, `"claude"`, and `"antigravity"`):
  - Defines the underlying ACP command/args, discovered `configOptions` (`models`, `reasoning_efforts`), static capability tags, and **shared Subscription Quota Bucket**.
- **`SessionMember`** (`handle`: `"codex"`, `"claude"`, `"codex-reviewer"`, etc.):
  - Belongs to a session and references an adapter. It stores a persona prompt, a role (`orchestrator`, `executor`, or `both`), model and effort settings, a profile-scoped ACP session ID, and `last_seen_msg_seq`.
  - *Example*: If the user sets `@claude` as the Session's **Orchestrator**, Meta-Harness maintains an orchestrator context in `_integration` **and** allows `orchestrator_dispatch(target = "claude", ...)` to run coding work in `_exec_claude`, accounting both turns against the `claude` adapter's quota snapshot.
- **Global persona** stores a reusable handle, adapter, display name, instructions, model, and effort. Session creation or **Add to session** copies these settings into a separate session member.
- Docker session rosters and routing require a detected sign-in or configured credentials for installed harnesses. Existing member records remain available when the adapter is signed in again.

### 2.2 Git Worktree Lifecycle & Integration Flow (`mh-acp::worktree`)

A persona or dispatch can set `read_only`, `writable_paths`, and `read_only_paths`. A read-only turn can share the integration checkout with other readers and keeps the member's executor checkout assignment for later work. If the first task is a temporary read-only review, the executor still gets its own checkout on its first writing turn. Reviews participate in chat routing and project memory.

On quota failover, the next executor inherits the task restrictions and the previous executor's persona restrictions. Each nonempty writable list must match independently. Any protected path or read-only restriction still takes precedence. Resume retains the inherited restrictions.

When both persona and task have writable globs, a write must match both. Either read-only list can deny it. Matching ignores case on Windows and macOS. The broker checks edits, moves, and deletions against the effective scope. The integration pipeline distinguishes changes made during the turn from existing local work and from files inherited unchanged from the integration parent during conflict resolution.

If a writable private Git turn starts dirty, the broker can checkpoint files left by a failed or cancelled turn from the same member. The previous turn must have started clean with unrestricted write access. The new turn must also have unrestricted write access, and its base, index tree, and worktree tree must match the recorded fingerprint. Explicit Resume reuses the previous private Git stage. Other dirty starts retain the existing changes and show a skip notice. Local managed worktrees can offer **Checkpoint these changes** with confirmation and a second fingerprint check.

Saved versions are scoped to a local isolated Git chat. The timeline shows named versions and a bounded window of recent integration and first-parent revisions. Accepted integration revisions and named checkpoints have session-scoped Git refs and SQLite metadata so promotion can advance the baseline without losing those versions. A historical copy checks out the selected revision with fresh ACP sessions. Standalone copies fetch the selected revision into their own repository without sharing objects or alternate paths.

Selective undo computes the first-parent inverse in a scratch index. Recorded integrations use the integration head from before the merge or fast-forward, so all commits accepted together form one reversal. It refuses later changes to any affected path, unsupported history or backends, and previews that cannot display the complete reversal. Confirming rechecks the exact head, idle session, clean checkouts, and interrupted Git stages. A Git ref transaction holds the expected head through checkout and publishes a new commit. The previous head remains its parent. Post-merge checks run on the published integration revision.

The broker stores temporary rollback copies and merge-repair indices under the server's data directory. Scope enforcement includes protected files that Git ignores. Large ignored directories can therefore increase the time and temporary space needed for a scoped turn.

```mermaid
sequenceDiagram
    participant U as User (Main Checkout: `main`)
    participant S as Switch & Rust Git Broker
    participant E as Executor @codex in _exec_codex
    participant O as Orchestrator in _integration

    U->>S: Create session from the current Git HEAD
    U->>S: "@codex implement JWT verifier" (or via Orchestrator)
    S->>E: Sync executor worktree to the integration branch and run ACP session/prompt
    E-->>S: Turn complete (files modified in `_exec_codex`)
    S->>S: Auto-commit executor edits and attempt integration merge
    alt Clean Merge (Zero Conflict)
        S->>S: Merge without an LLM and sync idle peer worktrees
        S->>O: Lightweight low-effort pass -> curate Episodic Memory entry
    else Merge conflict
        S->>E: Resolve the conflict in the executor worktree
        E-->>S: Commit the resolution and retry integration
        opt Executor attempt remains unresolved
            S->>O: Resolve in the integration worktree
            O-->>S: Commit the integration merge
        end
    end
    U->>S: Preview/Test in `_integration` -> Promote (FF/Merge | Squash | Patch) to `main`
```

1. **Workspace selection.** The folder picker can initialize a non-Git project. Shared-folder sessions serialize turns with a session-wide lock. Quick Sessions allocate a managed folder at `~/.meta-harness/workspaces/<session_id>` by default and initialize Git there when the executable is available. In Git workspaces, new sessions honor `git.isolation_mode` unless the creation request overrides it. Session and member rows are created in one SQLite transaction. A failed insert rolls back the new checkout and branch or managed Quick Session folder. Failed isolated-worktree setup returns HTTP 409. Non-Git folders default to shared mode.
2. **Worktree layout.** New Git projects use the repository or linked-worktree root. Checkouts live under `<repo_root>/.meta-harness/worktrees/<session_id>/`, excluded from Git through the common Git directory’s `info/exclude`. The `_integration` checkout tracks `mh/<session_id>/integration`. The `_exec_<handle>` checkouts track `mh/<session_id>/exec-<handle>` and are created on demand. With `git.auto_merge_clean_turns = false`, the broker commits executor edits on the executor branch and reports it for manual integration.
3. **Promotion.** Merge, squash, and unstaged patch promotion use the recorded base branch and require a clean project checkout. Commit-based promotion updates the session baseline and integration worktree. Promotion holds the same integration lock as automatic merges. Review includes the primary branch, its current commit, and any blocking checkout state. The browser supplies the reviewed target SHA on promotion. Git prepares the result against the current target and guards its update against a changed HEAD, conflicting worktree content, and ignored files in the way. Quick Sessions have their own Git history.
4. **Archive and restore.** Archiving checkpoints the worktrees and removes their checkouts while retaining session data and branches. Restoring recreates the integration checkout as needed. Deleting a session prunes its managed worktrees and branches. A detached or switched checkout requires separate recovery. Cleanup must preserve its work without committing to the unexpected branch. If preservation fails, keep the checkout and report the problem.
5. **Native copy-on-write.** When the source is clean and matches the target commit, Meta-Harness can clone tracked files using Linux reflinks, macOS clonefile, or Windows ReFS block cloning. Otherwise Git materializes the checkout. Projects may list dependency directories to seed by copy-on-write on supported filesystems.
6. **Idle checkouts.** With `git.dehydrate_idle_executors` enabled, hibernation can remove a clean executor checkout once its commits are integrated. After 72 hours by default, the server can also remove a clean integration checkout for an idle session with no open Web Shell. Set `git.idle_integration_ttl_hours = 0` to disable that scan. Branches and paths remain available. Opening the workspace recreates its checkout.
7. **Integration conflicts and checks.** The broker aborts its conflicting integration merge and gives the executor one resolution turn in its own worktree. An unresolved executor attempt falls back to the orchestrator when available. A saved post-merge command runs in the integration checkout, with superseded checks cancelled. Idle worktrees sync after the current check passes. **Fix** requests an explicit turn for a failed check.
8. **Virtual worktrees.** A project can choose the virtual backend and an isolated Git session can override it. Standalone Quick Sessions choose their backend directly. The backend loads Git manifests and fetches file contents on demand through a shared blob cache. Storage & Data reports the cache size. A sparse overlay records changes and exposes file timestamps to build tools. Local Git commands, including those in a Web Shell, can query the loopback filesystem monitor using a credential scoped to their mount. Release the mount before Git removes its checkout.
9. **SSH worktrees.** Migration 20 adds `kind`, `ssh_target`, and `ssh_remote_path` to projects. The authenticated `POST /api/projects/ssh-check` endpoint reports connection, Git repository, and local driver status. SSH projects use persistent shell and Git batch channels with strict host-key checks and batch authentication. A checkout loads its tree manifest by commit and shares the local blob cache with other mounts. Git operations use linked worktrees on the SSH host. Before a brokered command, session command, Web Shell, or post-merge check, send the sparse overlay's changes to the corresponding checkout. An open shell releases the command lock after its initial sync. When synchronizing back, include tracked changes and new non-ignored files. Advance the manifest when HEAD changes. Promotion verifies and updates the remote primary checkout using the reviewed SHA.

### Virtual mounts (Beta)

Local managed worktrees and SSH checkouts require Git's `files` ref backend. Checkout verification reads direct references and cannot interpret a `reftable` repository. Check the repository format before choosing the workspace.

The virtual backend requires WinFsp on Windows, FUSE-T on macOS, or an accessible `/dev/fuse` and mount helper on Linux. Linux containers also need permission to mount FUSE. SSH workspaces use the same local driver and require OpenSSH, a remote POSIX shell and Git, and explicit `MH_ALLOW_REMOTE_SSH=1` in containers. Web Shell also requires SSH terminal allocation.

The standard Docker deployment uses native Git worktrees. The image bundles `fusermount3` and the opt-in `compose.fuse.yaml` override for virtual and SSH worktrees. Preserve the deployment's transport and other local overrides when enabling FUSE. The Docker host must expose `/dev/fuse` and allow the mount under its security policy. Apply any required confined AppArmor profile in the final override. [Enable virtual worktrees in Docker](REMOTE.md#enable-virtual-worktrees-in-docker)

On Windows, WinFsp creates the directory mountpoint. For a local linked checkout, Meta-Harness saves the backing `.git` pointer, exposes it through the virtual filesystem, and restores it when the mount closes. The mount uses the current user's ownership so Git can discover the worktree. Brokered access to registered Windows mounts resolves paths within the virtual workspace because ordinary Windows directory traversal can fail at the mount boundary.

If mount startup fails, cleanup waits for the driver to release the checkout. An unfinished teardown keeps the path reserved. Recovery checks saved pointers against the repository's worktree records and limits stale registration cleanup to the affected session. Session file previews retain their own path restrictions.

Closing a shell and deleting a project have different effects. Closing an SSH Web Shell ends its remote command and synchronizes the checkout. Deleting an SSH project prunes the managed checkouts and local project storage. The remote primary repository stays in place. Storage cleanup keeps cached SSH manifests in use by active sources.

### Review cost on large projects

Chat requests change totals. Opening the review requests the patch separately. To include untracked files, the broker copies the Git index and marks their paths as intent-to-add in that copy. It stops reading patch output at 256 KiB. Git still inspects file contents to calculate complete insertion and deletion totals.

In a Windows debug-build comparison against commit `ce1d1f1`, a fixture with 3,000 tracked files and 37.6 MiB of new text and binary files produced these results. Each build served four full review requests. Times are the median of the three warm requests. Temporary storage is the observed peak in the backend’s isolated temp directory, sampled every 25 ms.

| Full review | Before | After |
| --- | ---: | ---: |
| Median warm request | 1.34 s | 0.95 s |
| Peak temporary file bytes | 26.4 MiB | 0.38 MiB |

A second fixture had 12,000 tracked files totaling 111.4 MiB. One clean integration checkout used another 111.4 MiB in logical file sizes. A 16 MiB ignored build cache stayed in the original project. The storage scan excluded an external directory junction and archiving removed the managed checkout. Disk allocation and timings depend on the filesystem, Git configuration, and project contents.

---

### Updating from the project base

`GET /api/sessions/{id}/base-status` reports the recorded baseline, current base head, commit counts, and recent subjects. `POST /api/sessions/{id}/update-from-base` requires the observed `expected_base_head`. The broker reserves the integration and member checkouts under the session lifecycle lock, verifies the base again, and fast-forwards or merges the integration branch without rebasing it. The recorded baseline advances only after integration contains the reviewed base commit. Clean member worktrees sync from integration, while dirty ones retry on turn start. SSH linked worktrees update through the SSH checkout broker.

The broker publishes `session.base_status` for sidebar counts and refreshes after Git pull, promotion, and on a periodic check. With the project’s **Keep idle sessions up to date** setting on, it can only fast-forward a clean session without session commits. An orchestrator’s update request requires a separate owner decision even when this setting is on.

## 3. ACP Client Lifecycle & Worktree-Smart Permissions (`mh-acp`)

### 3.1 Lazy Spawning, Hibernation & Cross-Platform Process Supervision
1. Subprocesses spawn lazily on the first turn in a session. They inherit ordinary OS profile and executable-discovery variables such as `HOME` and `PATH`. Direct worker and helper CLI launches strip known ambient credentials and ambient `MH_*` server variables, and filesystem-scoped Linux container workers clear unknown server environment variables via an explicit non-secret allowlist before applying per-turn, profile, proxy, and adapter identity settings (`TZ`, `LANG`, `LC_ALL`). Configure a CLI sign-in or an adapter profile for account access.
   - The default Codex launcher prefers an installed `codex-acp` or a matching entry in the local npm exec cache. A fresh setup falls back to `npx --prefer-offline`. Custom launch commands and version pins follow their configured path.
2. Process tree cleanup is enforced natively on every OS: Win32 Job Objects (`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`) on Windows, dedicated process groups (`process_group(0)` + `killpg(SIGTERM -> SIGKILL)`) on macOS & Linux, and `prctl(PR_SET_PDEATHSIG, SIGTERM)` on Linux. In Linux remote containers, each session member runs under a persistent Landlock ABI 6 `worker-scope` subreaper (`mh-acp::worker_scope`) so detached background services (such as demo servers) remain controllable by the same session member across ACP hibernation and tear down cleanly when the member is removed, the session is archived, or the server exits.
3. Config and data directories follow platform conventions. `MH_CONFIG_DIR`, `MH_DATA_DIR`, and `MH_WORKSPACE_DIR` override the configuration, data, and Quick Session locations. An explicit `--config` selects one required file. Otherwise the server uses the first available file from `configs/harnesses.local.toml` and `harnesses.toml` in the resolved OS config directory. Partial built-in adapter tables inherit the launch command, quota provider, and other unspecified settings. Adapters can also set per-adapter `outbound_proxy`, `timezone`, and `locale` (applied across turns, brokered terminals, probes, archive helpers, and sign-in, with proxy credentials redacted in `GET /api/adapters`). An explicit array replaces the entire default array. If the executable changes, its arguments and fallback list default to empty. Custom adapters default to manual quota accounting. See the [example configuration](../configs/harnesses.example.toml).
4. Processes idle beyond `idle_process_ttl_secs` (default 900 seconds) hibernate. Resume uses ACP `session/load` when the adapter supports it and the worktree and profile match. Fresh sessions receive a bounded transcript and the working summary.
5. On native installations each adapter can use a `profile_dir` relative to the data directory or an absolute path, plus optional `outbound_proxy`, `timezone`, and `locale` settings applied uniformly across ACP turns, brokered terminals (blocking agent-supplied proxy env overrides), quota probes, model probes, archive helpers, and web sign-in. The app can also create and switch web-managed profiles. A profile change retires the adapter's processes and invalidates its model and quota caches. Outbound proxy settings default to fail-closed inside remote containers (`MH_REMOTE_ROOT`, opt out with `MH_OUTBOUND_PROXY_FAIL_CLOSED=0`; opt in elsewhere with `=1`), probe the active proxy's egress timezone (unless `MH_PROXY_TIMEZONE_PROBE=0`) so prompt `<client_time_zone>` and worker `TZ` align with the proxy region without leaking browser timezones (`MH_PROMPT_TIME_ZONE` overrides with `auto`, `none`, or an IANA zone), and Docker deployments provide `compose.egress.yaml` / `compose.egress-mihomo.yaml` `internal: true` network overrides.
6. The stream-inactivity watchdog retires a harness after `switch.stream_inactivity_timeout_secs` of ACP inactivity. The default is 300 seconds, and zero disables it. The timer pauses while waiting for permissions, user answers, synchronous peer consultations, an ACP terminal to exit, or post-prompt background work. Overlapping waits must all finish before the timer resumes. After a prompt response, an interactive turn keeps its ACP stream, tool permissions, and checkout for up to two seconds while looking for late activity. A main-session update, a linked subagent update, or a reported background task switches the turn to `switch.background_work_quiet_secs` (20 seconds by default). The response clears foreground tool statuses. Tools started after it and structured tasks keep the turn active until they settle. Claude legacy task reports can trigger one continuation prompt. When the continuation leaves only unconfirmed legacy tasks, the quiet window ends the turn with a notice and interrupted-work recovery. Setting the quiet window to zero disables it while preserving waits on reported background tasks. A separate `switch.background_work_timeout_secs` cap defaults to 1800 seconds. Reaching it with outstanding or recently active work retires the worker and uses interrupted-work recovery for partial edits. Once the turn closes, updates cannot use its permissions.
7. When the server opens its database, it marks running trajectories failed and marks streaming chat segments interrupted and resumable. Dispatches interrupted during launch or paused at the hop limit are marked failed. Cards awaiting confirmation can be confirmed or cancelled after restart, and each decision is claimed once in SQLite. Cards copied into fork history cannot launch work.

### 3.2 ACP Handshake, MCP Injection & `session/set_config_option`
1. **`initialize`** -> negotiates `fs` (`readTextFile`, `writeTextFile`) and `terminal` capabilities.
2. **`session/new`** -> sets `cwd` to the member's assigned worktree (`_integration` for orchestrator turns, `_exec_<handle>` for executor turns) and injects `meta-harness-switch` into `mcpServers`:
   ```json
   {
     "cwd": "/path/to/project/.meta-harness/worktrees/s_01/_exec_codex",
     "mcpServers": [
       {
         "name": "meta-harness-switch",
         "command": "C:/path/to/meta-harness.exe",
         "args": ["mcp-bridge", "--url", "http://127.0.0.1:49152/internal/mcp", "--session", "s_01", "--caller", "codex"],
         "env": [{ "name": "MH_BRIDGE_TOKEN", "value": "<session_member_token>" }]
       }
     ]
   }
   ```
3. **`configOptions` & `session/set_config_option`**:
   - Indexes advertised `model` and `thought_level` / `reasoning_effort` selectors from `session/new`.
   - Applies target `model` and `reasoning_effort` via `session/set_config_option` prior to `session/prompt`.

### 3.3 Permission Modes

The ACP broker resolves file paths against the member worktree and checks canonical containment. Brokered reads inside the project or member worktree are allowed. External file access can require a permission request.

| UI label | Wire value | Broker behavior |
| :--- | :--- | :--- |
| Require approval | `require_approval` | Allows workspace writes and prompts for external access and unapproved shell commands. |
| Approve for me | `approve_for_me` | Default for new group chats. Uses native automatic review when offered by the harness. The broker also allows simple local commands and prompts when an operation needs manual approval. |
| Full access | `full_access` | Uses the harness's full-access mode. Workspace scopes and container file policies still apply. Scoped turns can require approval for commands and tools with unknown effects. |

Native approval settings are applied per persona before the next turn starts. Codex uses `workspace-write`, `agent`, and `agent-full-access`. Claude Code uses `acceptEdits`, `auto` when available, and `bypassPermissions`. Antigravity CLI uses its sandbox for the first two choices and skips permission prompts in Full access. The Gemini CLI fallback uses `default`, `auto_edit`, and `yolo`. Provider or administrator policy can impose additional controls. The older values `worktree_smart` and `strict` map to Require approval, and `autonomous_sandbox` maps to Approve for me.

For container-hosted local Git worktrees, the public session branch names remain available as aliases. The broker manages the backing branch under `mh/<session_id>/worktrees/<role>/head`. A writable worker uses a [private Git view](adr/0001-private-worker-git-state.md) and requires Git's `files` ref backend. The broker checks checkout identity, verifies the sealed result, imports accepted objects, and advances the expected ref. Interrupted state stays available for explicit Resume. Post-merge checks use private Git state and publish only their check results. See [remote deployment](REMOTE.md) for the filesystem grants and shared-folder limitations.

In remote containers, workers use a writable synthetic HOME under `<data>/harness-homes/<adapter>/`, including their XDG config, cache, data, and state directories. The selected harness profile remains an explicit grant. For the default Claude Code profile, the worker sets `CLAUDE_CONFIG_DIR` to the real Claude profile and keeps the worker's state file there.

`/tmp` and `/var/tmp` are shared across sessions. Configure project roots, app data and profiles outside both directories. A worker refuses to start when a protected path overlaps either directory. Workers can use shared memory at `/dev/shm`, terminal I/O at `/dev/tty`, and their own UID's runtime directory when present.

Brokered reads include sibling worktrees of the same repository. Treat untracked files in those worktrees, including local environment files, as visible to other agents on the same repository. Worktree writes remain scoped to the assigned checkout. Other repositories and private service data remain outside the worker grants.

The Claude model probe starts in `<data>/harness-scratch/<adapter>/`. The adapter API's catalog sets `live_catalog` when a probe supplied choices. Built-in choices set it to false, including a summary-only API request. Claude uses `opus`, `sonnet`, `haiku`, and `fable` when discovery fails. The backend logs the probe error and available stderr.

Permission cards use the adapter's ACP options and disappear when resolved. A saved command pattern is scoped to the session. The broker selects one-time ACP approval for registered embedded-switch tools for every active session persona in every mode. Dispatch confirmation and the switch's routing and authorization checks still apply.

Read-only turns cannot launch arbitrary brokered terminals. In local workspaces, read-only side chats allow an inspected set of read-only commands (`mh-acp::read_only_command`: allowlisted Git inspection subcommands, `rg`, `find`, `ls`, `grep`, `head`, `wc`, etc.), validating every stage of pipes and command chains and blocking redirection or background execution; kernel-isolated Docker side chats open their read-only workspace without taking a rollback snapshot. For path-scoped turns, the broker checks all affected entries on moves and deletions, including the link's own location for a symbolic link. A command outside the assigned checkout cannot use Full access to override these restrictions.

---

### Harness conversation lifecycle

Disposable utility runs and catalog probes use stable harness scratch directories. New native conversation IDs are recorded before the utility prompt completes. The supervisor attempts native deletion on the current connection and clears the cleanup record on success. A retry worker uses the same profile reference and obtains exclusive access to the adapter before running a queued operation. Failed archive, restore, or delete requests retry with backoff, and exhausted retries remain visible in Settings.

Owners can list and manage conversations through `/api/adapters/{id}/conversations`, `/conversations/actions`, and `/conversations/retention`. The inventory uses the harness’s list method and can fall back to a separate profile created by Meta-Harness. Managed profile sizes come from file metadata for known conversation IDs when the harness omits them. Actions require a linked conversation or a durable cleanup record. Outside conversations can be viewed on the default profile and remain protected from mutations.

Popup dialogs and confirmations center within the visible viewport and keep their edges inside the mobile safe area. The Conversations manager and scheduled job editor declare a bottom sheet presentation on mobile. Confirmations opened over a sheet remain centered. Centered dialog actions use the dialog radius. Buttons and selectors in side panels and mobile sheets use the platform control radius.

Advanced disclosures keep their open state while mounted. Settings starts with its optional sections collapsed each time it opens. Chat link actions reuse the workspace navigation of the underlying link. Inline workspace and attached images open in a full-window viewer, using the original image URL when a smaller preview was displayed.

## 4. Network Switch, Parallel Routing & Inter-Harness Tools (`mh-switch`)

### 4.1 Mention Routing & Delta Context Envelopes
1. Mention parsing masks blockquotes, fenced code blocks, and inline code spans. Email addresses and scoped package names do not route messages. The parser recognizes `@<handle>`, optional `@<handle>[<model>:<effort>]`, `@all`, and `@orchestrator`.
2. A leading address list, such as `@codex @claude review this`, identifies initial recipients. In `@codex say hello to @antigravity`, Antigravity remains a task reference until Codex hands off. Inline mentions separated by prose can use a bounded low-effort orchestrator pass. The pass uses a standalone ACP prompt, validates its output against the mentioned roster handles, and leaves the message list untouched. If it cannot resolve recipients, the first mentioned member is used. Both this prompt and automatic session naming request read-only access on every platform.
3. Within an addressed list, `@orchestrator` takes precedence over the other targets. An unmentioned message goes to the available orchestrator, with an available-member fallback. `@all` addresses eligible available members. Multiple explicit members can work concurrently in isolated worktrees.
4. The first ACP message in a session introduces Meta-Harness, and every turn includes the member's current role and caller context. A reused ACP session receives unseen messages in `<group_chat_updates>`, excluding the recipient’s own text messages. The enabled skill catalog is injected on the first prompt, after an ACP reset, and when its contents change. Explicitly invoked skill instructions are still preloaded on the applicable turn. If a user answers a question after the member has read past it, the next update also includes that answer. The question stays at its original position in chat. A new ACP session receives a bounded recent transcript. Agent context excludes open text streams and empty recovery anchors. Completed segments receive a context cursor at publication, while their original sequence still determines their chat position. The prompt can also include persona instructions, a compacted summary, and orchestrator telemetry.
5. Chat updates have a combined message-body budget of 6,000 characters. The newest substantive handoff from another sender can use up to 3,000 characters. Empty or cancelled text replies do not take that slot. Other messages can use up to 800 each, with newer messages using the remaining budget first. A shown excerpt includes at least 200 characters or the full message if it is shorter. One bounded notice gives the count and retrieval cursor for omitted earlier messages. Each clipped entry includes a `chat_read_messages` pointer with `before_seq` set to the message's sequence plus one and a `trajectory_read` pointer when it has a turn ID.

Agent replies can mention peers in prose. Use `chat_send_message` to request an asynchronous handoff. Pending sends to a given recipient can share a turn only within one request and with identical access limits. Each message keeps a separate handoff record. Reading chat leaves queued work pending. A peer follow-up uses the recipient’s most recent explicit turn overrides from that request and falls back to its configured settings for unspecified options.

The request stores its hop budget and Stop state. When a caller has finished and its last asynchronous helper ends, the same transaction can queue one report for that caller. Consult answers already returned to the caller and complete results the caller read during its own turn do not require a report. Nested helpers report to their own callers first. A report consumes one hop and carries the original access restrictions into the current member's workspace. Stop prevents further reports. Results remain available in chat when the caller is unavailable, has no quota or has exhausted the request budget.

The chat snapshot and older message pages include `request_turns` for the requests on that page. The session-scoped `chat.request_turns` event updates the same map by turn ID. It carries the role, status, callers, reporting relationship and visibility of direct results. Message bodies and access limits stay out of this projection. Historical messages without stored turn relationships retain their existing layout.

### 4.2 Synchronous `peer_consult` & Deadlock Detection
In an isolated worktree session, an active harness can call `peer_consult(target, question, context_turn_id?)`. The consult brief asks for a direct answer without a plan. Claude still runs the consult in plan mode. Shared-folder sessions use asynchronous `chat_send_message` handoffs.
1. **Wait-For DAG Check**: `SwitchState` maintains directed edges `caller -> target` for all in-flight `peer_consult` RPCs. If adding `caller -> target` creates a cycle (e.g., `@claude` consults `@codex` while `@codex` is directly or transitively waiting on `@claude`), `mh-switch` immediately rejects the tool call with a descriptive guidance string (`"Cycle detected: @codex is currently waiting on @claude; post an async @codex message via chat_send_message instead"`).
2. **Hop & Timeout Guard**: Consumes 1 hop from `chain.hops_remaining` and enforces `peer_consult_timeout_secs` (default `180s`).
3. **Execution and chat visibility.** A managed task runs a focused prompt on the target. The caller receives its answer synchronously, and chat shows a collapsible consult thread. If the caller disconnects, the task can cancel the prompt and finish recording the outcome.
4. **Checkout coordination.** A dependent consultation can share the caller's existing integration reservation. When that reservation could prevent a busy target from finishing, the switch returns promptly and suggests `chat_send_message`. Independent integration writers, merges, and promotions wait for exclusive access.

### 4.3 Switch MCP Tools Summary

The canonical tool schemas are declared in [the switch catalog](../crates/mh-switch/src/mcp/catalog.rs). The bridge advertises and authorizes tools using the session's isolation mode, project association, read-only side-chat status, and the caller's current turn role. A configured orchestrator taking an executor turn uses the executor catalog. Outside a turn, the catalog uses the session's configured orchestrator. Read-only side chats (`side_chat_parent_id IS NOT NULL`) restrict the catalog to read-only inspection tools (`chat_list_peers`, `chat_read_messages`, `trajectory_list`, `trajectory_read`, `attachment_read`, `whiteboard_list`, `whiteboard_read`, `memory_recall`, `skill_list`, `skill_read`, `quota_get_status`) and read parent chat and trajectories from the parent session. Mutating switch actions require an active turn in the current cancellation epoch. Post-turn Git writes recheck cancellation after acquiring the integration lock.

| Tool Name | Caller | Description & UI Visibility |
| :--- | :--- | :--- |
| `chat_list_peers` | All | Lists available session members, adapters, roles, status, worktree branches, and configured member defaults alongside effective model and effort for the live turn. |
| `chat_read_messages` | All | Paginated read of group chat messages (`limit`, `before_seq`). |
| `user_ask_question` | Active chat turns | Shows a task question with optional choices (plus an optional custom free-text `Other` alternative enabled by default via `allow_other: true`) and waits for the user to answer, decline, or cancel. ACP clients also accept session-scoped scalar forms through `elicitation/create`, supporting `"x-allow-custom": true` or a free-string `anyOf`/`oneOf` branch alongside choices. |
| `session_read` | All | Paginated transcript read by session ID. Cross-session reads require the user to share the ID in the requesting chat. |
| `chat_send_message` | All | Posts a visible message labeled with its peer recipients and source turn. The `to` list and peer addresses in the tool’s content queue recipient turns asynchronously. Each send consumes one hop. |
| `peer_consult` | Isolated worktrees | Synchronous mid-turn question to a peer with DAG deadlock prevention. Renders as a compact collapsible thread in Group Chat (consumes 1 hop). |
| `trajectory_list` | All | Lists recent turns with `turn_id`, `member_handle`, `summary`, `touched_files`, `diff_stat`, and `status`. The optional `member` filter takes a handle. |
| `trajectory_read` | All | Reads a session turn with `detail` set to `summary`, `tool_calls`, `diffs`, or `full`. The zero-based `page` uses a 16 KiB event budget. Calls appear in the reader's turn steps. |
| `attachment_read` | Active turns, including read-only side chats | Reads up to 16 KiB of a file shared in the current chat and returns Base64 with the next byte offset. |
| `workspace_read_text` | Active peer consults and interactive read-only side chats | Reads [a bounded page of workspace text](READ-ONLY-FILES.md) from a checkout-relative path. The switch checks the current role and turn. Steps record the relative path and requested range. |
| `memory_recall` | Project sessions | Searches historical jobs using FTS5 and active project facts by category or summary. |
| `memory_record_fact` | Project sessions | Records a project fact, or revises an agent-authored fact in place using `fact_id` and `expected_updated_at` from recall. User-authored facts are edited in Project Memory. |
| `quota_get_status` | All | Returns adapter-level subscription quota headroom snapshots. |
| `skill_list` | All | Lists enabled global (`<MH_DATA_DIR>/skills/`) and repo-local (`.agents/skills/`) skills available to the session. |
| `skill_read` | All | Reads a skill's `SKILL.md` or supporting file and records it in the current turn's activity. |
| `models_list_catalog` | Orchestrator | Returns live ACP `configOptions` (`models`, `efforts`) + adapter capability metadata. |
| `orchestrator_dispatch` | Orchestrator | Takes `rationale` and a `dispatches` array. Each task requires `target` and `task_brief` and accepts `model`, `effort`, `mode`, and optional access restrictions. The dispatch appears in chat. |
| `memory_curate_job` | Orchestrator in a project session | Saves a curated `EpisodicJob` record and accepts an optional `project_fact` string. |
| `job_list`, `job_get` | Project session | Lists upcoming scheduled jobs and reads their latest results and run history. |
| `job_create`, `job_update`, `job_run_now` | Active turns in a project session | Proposes a job, changes its settings, or requests an immediate run. New jobs, substantive edits, and immediate runs require the owner to approve a chat card. |
| `job_delete`, `job_cancel_run` | Active turns in a project session | Deletes a job without active or unreviewed work, or cancels a queued or active run in the current project. |
| `session_update_from_base` | Active orchestrator in an isolated project chat | Requests owner approval of a pinned base commit. Approval waits for occupied checkouts and revalidates the reviewed commit before applying it. The queued card can be cancelled before the broker claims the idle checkouts. A restart reopens a waiting card for approval. |
| `whiteboard_list` | All | Lists non-archived whiteboards for the current project or Quick Session with revision and card counts. |
| `whiteboard_read` | All | Reads a whiteboard (defaults to the active board at summary detail without layout coordinates) and advances the member's revision cursor. |
| `whiteboard_mutate` | Active chat turns | Batch-creates, updates, connects, annotates, or arranges whiteboard cards with optimistic revision checks and human-card lock protection, recording a clickable update in the agent trajectory. |
| `whiteboard_create_board` | Orchestrator (active turns) | Creates a new named whiteboard for the project or Quick Session and optionally sets it as the session's active board. |

---

## 5. Orchestrator Pipeline & Subscription Quota Engine

### 5.1 Layered Subscription Usage Tracker (`mh-acp::quota`)
Tracked per `HarnessAdapter` (so multiple personas of the same CLI share one quota pool):
1. **Default Live Provider Quota APIs (`exact_quota_probe_opt_in = true`)**:
   - **Codex (`codex_local`).** Queries `codex app-server` with `account/rateLimits/read` and can fall back to the provider usage endpoint with the selected profile's OAuth credentials. Counts, reset times, and plan labels depend on the provider response.
   - **Claude Code (`claude_local`).** Uses selected-profile OAuth credentials or the macOS Keychain for the ordinary profile to query the provider usage endpoint. Before a turn, access within five minutes of expiry triggers a bounded, restricted Claude Code startup with closed input, no tools, and no session persistence when the profile has a usable refresh token. A live usage probe can request the same refresh on expiry or a 401/403 response. Concurrent requests share the check per profile. Claude Code owns credential rotation. The probe rereads the profile and retries once only with a changed token. An in-memory access-token fingerprint prevents reusing a stale ACP worker after rotation. Live usage checks share a five-minute cache per Claude profile, including manual and post-turn requests. A usage 429 pauses checks for at least ten minutes, doubling on repeated limits up to one hour and honoring longer `Retry-After` delays. A successful usage response clears the backoff. This pause does not affect turn routing.
   - **Antigravity (`google_local`).** The adapter reads windows with the headless `/usage` command in the selected profile. A separate-profile session can request the ordinary CLI profile’s windows via `POST /api/adapters/{id}/shared-usage`. Authentication, timeout, and unreadable reports produce distinct status messages. The legacy fallback and profiles without usage data expose account or availability status.
   - **Caching and cooldowns.** Successful live results generally cache for five minutes. Provider probe rate limits back off. An interactive rate-limited turn marks its adapter cooldown and records a pause. An optional per-session handoff uses verified read-only activity and a revision-bound recipient preview. Scheduled jobs keep their quota waits and deadlines.
2. **Manual Calibration & Offline Mode**:
   - Users can disable live probes per adapter (`exact_probe_opt_in = false`). Saved preferences take precedence over adapter defaults. Meta-Harness reports its local turn usage and accepts manual calibration percentages. Offline integration tests use deterministic `quota_provider = "manual"` accounting.

### 5.2 Orchestrator Decision Modes & Self-Brand Dispatch
When an unmentioned user prompt arrives:
1. `mh-switch` injects `<orchestrator_telemetry>` with executable availability, cached quota data, discovered model and effort options, and up to five FTS5 memory matches. Live quota refreshes run independently of prompt setup.
2. The orchestrator can answer directly or call `orchestrator_dispatch` with target, model, effort, task brief, and requested execution mode for each task. For members with no direct user turn, it recommends choices based on workload complexity and quota headroom. For each directly addressed executor, the switch saves the effective model and effort on the session member after ACP configuration. The next direct turn replaces the pair. Editing member model settings or changing the adapter clears it. An in-flight turn cannot restore settings cleared by a later edit. Utility, orchestrator and unmentioned fallback turns leave the pair unchanged.
3. Dispatch applies the saved pair before creating the card and validates target availability. Confirmation and recovery use the choices recorded on that card. An orchestrator handoff through `chat_send_message` also uses the saved pair when the chain has no explicit overrides for that target. With `confirm_before_dispatch` set through the session API, the card waits for **Confirm & Run** or cancellation. The composer exposes `/plan` as a planning prompt. `GET/PUT /api/settings/session-defaults` reads or updates the default hop limit for new chats. Existing chats can reset their limit to the current default.

---

## 6. Curated Episodic Memory & SQLite Schema (`mh-store`)
Deterministic fallback records use the task brief, the Git commit subject when available, and up to eight module directories. The curator keeps durable decisions, conventions, ownership, and rationale. New agent facts enter the Suggested inbox, where the owner can accept, edit, or dismiss them. Search ranks matching jobs by text relevance, recency, and pinning. The owner can opt in to a scheduled Memory tidy job that removes exact duplicates and stale unpinned job records and suggests recurring curated findings for review.

### 6.1 Orchestrator LLM Memory Curation Pass
To keep memory high-signal without low-level clutter:
- Project sessions share curated job summaries and durable project facts.
- Conflict-resolution prompts ask the orchestrator to curate memory in the same turn. Other completed project jobs can send a low-effort curation turn when `curation_mode = "orchestrator_llm"` and an orchestrator is configured. The execution budget starts after acquiring the reservations for the turn. The server logs the reason when an attempted curation falls back.
- The curator can explicitly skip greetings and other low-value exchanges. An explicit skip creates no record. Deterministic curation and fallback record jobs with touched files.

### 6.2 SQLite and FTS5

[The migrations](../crates/mh-store/src/migrations.rs) define the exact SQLite schema. The store uses WAL, normal synchronization, and foreign keys.

Before migrating a file-backed database from a known older schema, the store uses SQLite `VACUUM INTO` to save a consistent snapshot, including committed WAL changes. A backup failure stops the upgrade. New databases, in-memory stores, and ordinary restarts at the current version need no snapshot. The store retains the current upgrade snapshot and up to four previous verified snapshots per database under the adjacent `backups/` directory, even if the system clock moves backward. Storage totals include managed snapshots in `database_bytes`. Cache cleanup preserves them. See [recovery guidance](USAGE.md#database-upgrade-backups).

| Tables | Stored data |
| :--- | :--- |
| `projects`, `sessions`, `session_members`, `removed_session_members`, `session_harness_conversations` | Local and SSH workspaces, optional project ownership, integration branches, worktree and check settings, archive timestamps, read-only side-chat links (`side_chat_parent_id` with cascade delete, `side_chat_anchor_seq`), member state, and linked native harness conversation IDs. A null `project_id` identifies a Quick Session. Removed handles prevent automatic provisioning from re-adding a member. |
| `messages`, `message_images`, `turn_trajectories`, `trajectory_events` | Sequenced chat history (with publication-order `context_seq`), attached chat image blobs, turn metadata, and normalized trajectory events. |
| `session_permission_rules` | Session-scoped approvals. Brokered command approvals match the exact command and arguments inside the workspace, with no custom environment. |
| `messages_fts`, `message_attachments` | Searchable chat content and downloadable attachments scoped to the original message. |
| `episodic_jobs`, `episodic_jobs_fts`, `project_facts` | Project job summaries, searchable FTS5 entries, and durable facts with revision timestamps. |
| `whiteboards`, `whiteboard_revisions`, `member_whiteboard_cursors` | Project and Quick Session whiteboard graphs, append-only revision snapshots (capped at 100 per board), per-member seen-revision cursors, and optional `sessions.active_whiteboard_id` focus. |
| `adapter_quota_prefs`, `adapter_model_prefs`, `global_personas`, `notification_preferences`, `edited_harness_configs` | Adapter-level preferences, reusable persona templates, notification toggles, and paths of active-profile harness configuration files edited in Meta-Harness for settings backups. |
| `skill_states` | Enable/disable flags, install source/origin metadata, and embedded hash tracking for global and repo-local skills. |
| `passkeys`, `passkey_metadata` | Origin-scoped WebAuthn passkey credentials, optional labels, and creation/last-used timestamps for remote container sign-in. |
| `hub_login_policy` | One sign-in generation and the optional HTTPS origin reviewed for passkey-only mode. Upgrades preserve existing passkeys and remembered logins. |
| `remembered_devices` | Hashed tokens and device metadata for 30-day remembered remote HTTPS browser sessions. |

---

## 7. Server, Authentication, and Frontend

### Deployment behavior

| Path | Native CLI browser | Docker web app | Electron GUI |
| --- | --- | --- | --- |
| Chat, history, routing, ACP, worktrees, PTY and previews | Session workspace | Container workspace and runtime volume | Session workspace |
| Login and pairing | Local, optional token | Token or origin-scoped HTTPS passkey, per-browser logout | Owned loopback token with desktop reconnect |
| File selection | Server-side folder picker | Picker scoped to the shared root | Native OS picker through main-frame IPC |
| App updates | Native release check when available | Image check in About, replacement through host Compose | Verified macOS installer or Windows Store |
| Harness maintenance | Version checks, sign-in and supported upgrades | Version checks and sign-in, image-managed CLIs | Version checks, sign-in and supported upgrades |
| Package install | System/user shell | Container package catalog and user shell | System/user shell |
| Clipboard, notifications, file export | Browser APIs | Browser APIs including installed iOS share sheets | Desktop clipboard/notifications and Chromium downloads |

The server derives the update target from its startup mode. A client cannot select another mode's installer. Container workers enter kernel-enforced signal domains before user code runs. The trusted backend supervises and cancels them from outside those domains.

The web client opens `GET /api/sessions/{id}?view=chat` for session metadata and the latest 150 messages. It subscribes before the fetch and replays buffered WebSocket events after painting the snapshot. Trajectories, context estimates and diff statistics hydrate separately. The default session detail and paginated message endpoints remain available to other clients.

### 7.1 Launch and pairing

- The CLI and Electron use standard user privileges. Unix root and elevated Windows processes are refused before the server starts.
- The standalone binary defaults to `127.0.0.1:4410` and opens the browser when bound to loopback. `--no-open` or `server.open_browser_on_start = false` suppresses the browser. Windows and macOS releases use a native tray unless started with `--no-tray`.
- The native listener accepts local authorities. Public deployments run the backend, ACP agents and PTYs inside the remote container. Its HTTPS listener requires authentication and the project picker resolves paths within the selected workspace. Pairing and a verified WebAuthn assertion both issue a random, authority-bound browser session. Ordinary sessions expire within 24 hours. Remote HTTPS clients can opt into a 30-day session whose token hash and device metadata persist in SQLite. Device revocation closes authenticated sockets. Five failed sign-ins within ten minutes trigger a ten-minute device or source-IP cooldown. The cookie is HttpOnly and SameSite=Strict, with Secure on HTTPS. Logout revokes that session and signals its open WebSockets. Passkey registration requires recent owner verification and is bound to the requesting browser login. Public keys persist in SQLite, scoped to the HTTPS origin. The internal MCP endpoint listens separately on loopback with credentials scoped to a session member. [Remote deployment](REMOTE.md) · [Web security audit](SECURITY-AUDIT.md)
- Electron launches an owned backend on a dynamically allocated loopback port with its own token. The backend signals its listening URL to Electron, which opens the UI in an isolated renderer. Electron closes the child on quit.
- `GET /api/health` reports liveness publicly. Authorized clients also receive version, build, platform, process, and Git details. `GET /api/auth/status?view=workspace` exposes `git_available`, `git_inconclusive`, and nullable `git_version` in the authenticated workspace snapshot. **Re-check** refreshes harness discovery and requests `/api/health?refresh_git=true` to refresh the Git probe.
- `GET /api/diagnostics` uses the normal owner access rules and returns a JSON attachment with `Cache-Control: no-store`. It exports selected build, platform, process, Git, adapter, driver, proxy, storage, and database status fields. A tracing layer keeps the last 500 predefined operational events in memory. Each entry has only an event code and elapsed milliseconds. No arbitrary log fields, paths, hostnames, conversation data, or credentials are exported.
- `--max-backend-memory-mib` (overriding `MH_MAX_BACKEND_MEMORY_MIB`) enables an optional resident-memory guard for the backend process, sampling before readiness and every second afterward and exiting with an error if a sample exceeds the limit.

### 7.2 REST and WebSocket interfaces

The [Axum router](../crates/mh-server/src/lib.rs) lists the full routes. [Shared Rust DTOs](../crates/mh-core/src/domain.rs) and the [web API client](../web/src/api/client.ts) describe payloads.

For an open local project without an active chat, the frontend uses `GET /api/projects/{id}/tree?path=…`, `GET /api/projects/{id}/files-index?q=…&limit=…`, and `GET` or `HEAD /api/projects/{id}/files/{*path}` against the project checkout. The project file route supports previews and downloads through scoped reads. It grants no write access. SSH projects use the active session routes and their mounted checkouts.

`PATCH /api/projects/{id}` saves `check_command` and `cow_seed_dirs`. `PATCH /api/sessions/{id}` saves `check_command_override`, where `null` inherits the project command and an empty string disables it. The session exposes `last_check_status` and sends updates as `git.check_updated`. `POST /api/sessions/{id}/check-fix` accepts the current failed `commit_sha`.

`GET /api/vfs/status` reports the local filesystem driver and setup information. `PATCH /api/projects/{id}` accepts `workspace_backend` with `native` or `vfs`. `PATCH /api/sessions/{id}` accepts those values for `workspace_backend_override` and uses `null` to clear the override. `GET /api/storage` includes `blob_cache_bytes` and `recovered_workspace_bytes`. Recovered Quick Sessions remain in the storage total and are excluded from reclaimed space. Clearing caches keeps blobs pinned by a mounted workspace.

Storage also reports private recovery bundles and their sizes, estimated reclaimable cache bytes, and protected cache bytes. Deleting a chat, individually or in bulk, discards its ignored-file bundles and saves recoverable checkout edits in Git. Legacy ignored-file bundles for deleted chats count toward reclaimable cache space. Virtual overlay and interrupted Git bundles from older versions remain available for explicit discard. Cache cleanup reports the cache space reclaimed separately from database changes. The authenticated `DELETE /api/storage/recovery/{id}` route discards one published bundle by its listed ID.

`POST /api/projects/ssh-check` accepts `ssh_target` and `ssh_remote_path` and returns the normalized repository path and local driver status. `POST /api/projects/ssh-folders` browses remote directories (starting from the SSH account's home when the path is blank), and `POST /api/projects/ssh-init` initializes Git or creates an empty initial commit on the SSH host while preserving staged and untracked files. Send the verified target and path with `kind: "ssh"` to `POST /api/projects` to attach the project. SSH sessions always use isolated virtual worktrees.

| Area | Routes and behavior |
| :--- | :--- |
| Projects | `GET/POST /api/projects`, `POST /api/projects/clone`, `DELETE /api/projects/{id}`, `DELETE /api/projects/{id}/recent`, `POST /api/projects/{id}/git-init`, `POST /api/projects/{id}/git-pull`. Pull fetches the current local branch’s configured upstream and fast-forwards a clean project checkout. It returns the outcome in `message`. New Git projects require the root of a repository or linked worktree. Cloning populates a new or empty directory (restricted to `/workspace` and remote URLs in Docker) and opens it as a project. Deletion cancels session work, removes managed worktrees, and returns any cleanup warnings in `harness_warnings`. Removing a project from recents keeps its history intact when reopened. The selected project folder stays on disk. The web folder picker browses through `GET /api/fs/list` and creates a child folder with `POST /api/fs/mkdir`. |
| Sessions | `GET/POST /api/projects/{id}/sessions` for project sessions, and `GET/POST /api/sessions` for Quick Sessions. `GET/PATCH/DELETE /api/sessions/{id}` manages an individual session, including `pinned` and `guidance_mode`. `POST /api/sessions/{id}/fork` copies an idle Git-backed project session using separate worktrees and native ACP forks when advertised (or accepts optional `through_seq` to fork through a specific reply with fresh native contexts). Participants whose harness lacks native fork support get a fresh native context and a notice in the copied transcript. `GET/POST /api/sessions/{id}/side-chats` lists or creates read-only side chats sharing the parent's integration workspace (deleted via `DELETE /api/sessions/{side_id}`). `GET /api/sessions/{id}/reference` resolves display details. `PATCH /api/sessions/{side_id}/member` selects a ready member from the parent while the side chat is idle. `GET /api/sessions/{id}/export?format=json\|markdown` downloads a transcript. |
| Session members | `POST /api/sessions/{id}/members` adds a member. `PATCH /api/sessions/{id}/members/{handle}/config` changes model or effort. `DELETE /api/sessions/{id}/members/{handle}` removes a member and returns any cleanup warnings in `harness_warnings`. Reopening the session preserves that removal. An explicit add restores the handle. |
| Global personas | `GET /api/adapters` includes global templates. `POST /api/personas` saves a template, `DELETE /api/personas/{handle}` removes it, and `POST /api/sessions/{id}/personas/{handle}` adds a copy to a session. |
| Harnesses and quotas | Adapter listing and probing use `GET /api/adapters` and `GET /api/adapters/probe`. Version, active-profile native config editing (`GET/PUT /api/adapters/{id}/config`, 128 KiB limit with revision conflict check), profile, operation, defaults, and quota endpoints are grouped under `/api/adapters/{id}`. `GET /api/quotas` reads snapshots and `POST /api/quotas/refresh` refreshes them. |
| Settings and storage | `GET/POST /api/settings` exports or merges versioned preferences (including tracked `edited_harness_configs`). `GET/PUT /api/settings/notifications` reads or replaces notification preferences. `GET /api/settings/proxy` reads server proxy status, `POST /api/settings/proxy` checks the configured proxy, and desktop `PUT /api/settings/proxy` validates, checks, and applies a proxy setting. `HEAD /api/ping` supports browser-to-server latency checks (outside Electron) and `GET /api/licenses` serves paged third-party notices. Storage usage and cleanup use `GET /api/storage` and `POST /api/storage/cleanup`. |
| Authentication and passkeys | `GET /api/auth/status` reports whether authentication and remote mode are active. `POST /api/auth/session` pairs with the access token or a single-use native launch code and `POST /api/auth/logout` revokes the current browser session. Remote browsers list signed-in sessions at `GET /api/auth/devices` and revoke a login with `DELETE /api/auth/devices/{id}`. `POST /api/auth/verify/start` and `POST /api/auth/verify` refresh the five-minute owner-verification window before passkey enrollment. Authenticated clients list credential metadata with `GET /api/auth/passkeys`. Deletion uses `POST /api/auth/passkeys/{id}/remove/start` and `DELETE /api/auth/passkeys/{id}` with a fresh purpose-bound assertion or the pairing token. Remote HTTPS origins support WebAuthn registration and login under `/api/auth/passkey/{register,login}/{start,finish}`. |
| Skills | `GET/POST /api/skills` lists enabled/disabled skills or creates a custom inline skill. `POST /api/skills/install-folder` and `POST /api/skills/install-git` install bundles. `/api/skills/{id}`, `PUT /api/skills/{id}/content`, and `POST/PUT /api/skills/{id}/git-update` inspect, toggle, edit, delete, or check/apply upstream Git updates for a skill. Built-in files are read-only. Content writes and the legacy reset endpoint return 403 for built-ins. |
| Container packages | In the remote container, `GET /api/settings/packages` lists the image's default allowlist or the configured override and install state. A missing legacy mount uses the bundled catalog. An explicit `MH_PACKAGE_ALLOWLIST` path must load successfully. `POST /api/settings/packages/{name}` installs an approved conda-forge package via Pixi. |
| Chat and approvals | `GET/POST /api/sessions/{id}/messages` reads or sends chat (including the browser's IANA time zone for turn context when not overridden by proxy egress or adapter timezone). The composer can send `recipient_overrides` keyed by handle. `GET /api/search` runs FTS5 search across published messages (`messages_fts`, excluding in-flight streaming replies). `POST /api/sessions/{id}/cancel` stops all session activity and pending dispatch confirmations, or cancels a single member's active turn when passed `{ "handle": "..." }`. Use `POST /api/sessions/{id}/dispatches/{dispatch_id}/confirm` or `/cancel` to resolve a specific dispatch. `POST /api/sessions/{id}/messages/{message_id}/resume` resumes a failed or cancelled turn. `POST /api/sessions/{id}/permissions/{req_id}` resolves a request with `option_id` and optional `allow_pattern`. |
| Chat images & attachments | `POST /api/sessions/{id}/messages` accepts up to 12 `images` containing `mime_type` and base64 `data` (5 MiB each) and up to 12 non-image file `attachments` (20 MiB each, 40 MiB combined). `GET /api/sessions/{id}/messages/{message_id}/images/{image_index}` reads an image binary, and `GET /api/sessions/{id}/messages/{message_id}/attachments/{attachment_id}` downloads an attachment. Image bytes are passed to harnesses that advertise ACP image support; non-image attachments can be inspected in chunks via `attachment_read`. |
| Git and shells | `GET /api/sessions/{id}/diff` returns the integration diff (`?summary=true` returns totals only; full review caps patch text at 256 KiB). `GET /api/sessions/{id}/diff/file` returns a single file's diff for the dockable diff tab. In local sessions, each file in the full review has a `fingerprint` of the base, head, and the on-disk and staged state of the paths it affects. `POST /api/sessions/{id}/diff/revert` takes `path`, `old_path` for a rename, and that `fingerprint`. It returns HTTP 428 without a fingerprint and 409 when the files or their staged state changed after the review, when staged content differs from the file on disk, when Git flags hide edits or the filesystem lacks exclusive rename, when a folder or special file is in the way, or when Git cannot finish. The Git index stays locked throughout, and no step overwrites a file. A failed discard restores the files and leaves the index unchanged. If a file was edited meanwhile, that edit stays in place and the error names the `.mh-discard-*` file holding the reviewed version. A successful discard can include a `warning` with a `message` and workspace-relative `path` for late saves or cleanup problems. Bulk workspace commits skip recovery files named `.mh-discard-` followed by 32 lowercase hexadecimal digits. They remain visible in the checkout until recovered or removed. `POST /api/sessions/{id}/promote` accepts `merge`, `squash`, or `patch` and an optional `expected_target_sha` (HTTP 409 for a stale or blocked target). `POST /api/sessions/{id}/run-command` takes `command` and optional `cwd` and returns the selected directory, exit code, and bounded stdout and stderr. The legacy `open-terminal` POST returns HTTP 400 and directs the user to Web Shell. |
| Interrupted Git work | `GET /api/sessions/{id}/interrupted-git` reads retained stages without taking checkout locks. `POST /api/sessions/{id}/interrupted-git/{turn}` validates the stage, then reserves its checkout for recovery. It returns HTTP 409 while the chat is busy and leaves running turns active. The web client asks the user to confirm the branch name before saving recovered work to a branch. |
| Workspace checkpoint | `POST /api/sessions/{id}/checkpoint/{notice}` accepts a broker checkpoint offer from the original chat. It reserves an idle workspace and validates the base, index, and file fingerprint again before publishing a checkpoint. |
| Files and previews | `GET/POST /api/sessions/{id}/tree` browses workspace directories and (in local sessions) creates, renames, or deletes files and empty folders; `GET /api/sessions/{id}/files-index` feeds Quick Open. `GET/HEAD /api/sessions/{id}/files/{*path}` reads workspace files, and `PUT /api/sessions/{id}/files/{*path}` (13 MiB limit) saves edited files with version conflict checks (creating an integration checkpoint for tracked files in clean isolated Git workspaces). For HTML, an authenticated `?preview=true` request issues an `x-meta-harness-preview` grant; the sandboxed iframe loads from `/preview/{session_id}/{grant}/{*path}` to preserve relative assets. Grants cover read-only files in one session, enforce canonical path containment, and expire within 30 minutes (or on login revocation). Direct text previews have a 1 MiB limit; HTML, images, PDFs, and preview-grant files have a 24 MiB limit; downloads are exempt. |
| Demo ports | In Docker, `GET /api/sessions/{id}/ports/{port}/open` opens a preview through `/port-preview/{port}/{grant}/{*path}`. The server filters `MH_PORT_PREVIEW_PORTS` to exclude privileged and reserved ports and passes the resulting list to agent and command subprocesses. The preview uses Linux listener socket inodes, process file descriptors and the process working directory to identify the serving checkout. It reports the checkout and commit, with a warning for drift from integration or a listener outside the managed checkout. Ambiguous or unreadable ownership is shown as unknown. The proxy supports WebSockets and rewrites root-relative URLs. Responses that need rewriting must be uncompressed and fit within 16 MiB and a 15-second read timeout. Access ends after 30 minutes, logout, revocation, or session archive. |
| Trajectories and memory | `GET /api/trajectories?session_id=...` and `GET /api/trajectories/{turn_id}` list turns and read details. `GET /api/trajectories/{turn_id}/events/{event_id}/image` serves Codex View Image files with directory-handle-scoped containment and `Cache-Control: private, no-store`. Project memory is under `/api/projects/{id}/memory`. `PATCH /api/projects/{id}/memory/facts/{fact_id}` revises a fact with an `expected_updated_at` check. |
| Whiteboards | `/api/projects/{id}/whiteboards` and `/api/sessions/{id}/whiteboards` list and create boards. `/api/whiteboards/{board_id}` reads, updates metadata/archive state, or deletes a board. Archiving the last active board in its scope returns HTTP 409. `/api/whiteboards/{board_id}/mutate` applies batched graph edits with `expected_revision` (HTTP 409 on conflict). `/revisions` and `/restore` browse and restore snapshots, `/export?format=markdown\|json` exports boards, and `/nodes/{node_id}/promote-fact` promotes project board cards to Project Memory. `whiteboard.updated` and `whiteboard.list_changed` events stream over `/api/ws`. |
| Context | `GET /api/sessions/{id}/context` returns a per-member breakdown including Meta-Harness overhead and unattributed provider context. `POST /api/context/estimate` tokenizes a draft using the optional `model` field. ACP usage supplies the live count and limit when available. Local estimates use the known model window. |
| User questions | `POST /api/sessions/{id}/questions/{question_id}` answers a pending request with `accept`, `decline`, or `cancel`. Accepted fields are validated against the question. |
| Service latency | `GET /api/settings/service-latency` returns response-header timings and HTTP statuses for the public ChatGPT, Gemini, and Claude sites. It uses the backend's active outbound route with a bounded timeout and a short cache tied to the proxy generation. |

`/api/ws` carries typed events with a `type` discriminator. Connect with an optional `session_id` query parameter or send `set_session` with the new `session_id`. A null ID clears the active session. Changing the active session clears trajectory subscriptions. Chat, trajectory, and context events are scoped to the active session. Quota and other global updates share the same connection. The client uses `ping` and `pong` to detect stale connections and reloads the session snapshot after reconnecting. ACP streaming updates are coalesced at 25 ms.

#### GitHub connection and repository selection

These endpoints use the workspace's owner access rules. GitHub CLI runs on the backend under its OS account. The connection targets GitHub.com. The [usage guide](USAGE.md#connect-github) explains the account and Git configuration effects.

| Request | Behavior |
| --- | --- |
| `GET /api/settings/github` | Returns CLI/account status, the active login when available, and the container agent access state. |
| `POST /api/settings/github/login` | Starts one supervised GitHub CLI browser sign-in and returns its ID and a temporary ticket. |
| `GET` or `DELETE /api/settings/github/login/{id}` | Polls or cancels the initiating owner's job. Send the ticket in `X-MH-GitHub-Ticket`. Only the pending response contains the short user code for GitHub's device page. |
| `POST /api/settings/github/setup-git` | After explicit confirmation in Settings, configures GitHub CLI as the HTTPS credential helper for the backend OS user. |
| `PUT /api/settings/github/agents` | Sets the deployment's separate container permission using `enabled`. The response reports availability, the saved state, and whether revocation is pending. |
| `GET /api/github/repositories?page=1` | Lists accessible owner, collaborator, and organization repositories. Entries contain `full_name` and `private`. Continue with `next_page` until it is null. |

For a picker clone, `POST /api/projects/clone` accepts `github_repository` alongside the matching GitHub HTTPS `source` and local `destination`. The clone uses GitHub CLI for that operation. Manual URLs keep the ordinary clone behavior. GitHub CLI owns its credentials. The app keeps sign-in progress in memory and excludes it from chat, settings backups, and diagnostics.

Closing a sign-in attempt stops waiting for that attempt. GitHub CLI may already have saved the login. Refresh account status after cancellation. Use GitHub's account settings to revoke authorization.

#### Reading long turns

Collapsed turn cards use `trajectory.counters` and its short `latest_activity` summary. To receive `trajectory.event` rows, send `subscribe_trajectory` with the full set of expanded `turn_ids` (up to 128 per connection). Each command replaces the prior set. Send an empty list when all cards close. The legacy `turn_id` form selects a single turn when `turn_ids` is absent. Include a numeric `request_id` to match the server's `trajectory.subscription` acknowledgement. Restore subscriptions after reconnecting and fetch missed rows by event ID.

The trajectory detail endpoint returns the most recent 150 events by default. Set `limit` up to 500. Use either a positive `before_id` for older rows or a nonnegative `after_id` for catch-up. Both cursors are exclusive. Each page returns `trajectory`, chronological `events`, `resolved_questions`, `has_more`, `oldest_id` (null for an empty page), and `total_events`. Merge event pages by ID before grouping tool activity. Session export still includes the complete trajectory history.

By default, `total_events` is the exact count. Clients that need only the next page can request `omit_total=true`. This skips counting the full turn and returns `total_events: null`. The browser uses this option when catching up after reconnecting.

The interactive event list also has a 512 KiB page budget. An oversized event payload (over 16 KiB) is represented by a marked summary. A short page can therefore have more results. Follow `has_more` in the requested direction. The workspace keeps a bounded window of up to 300 events per expanded turn.

#### Workspace lifetime

The first text of a streamed reply can replace an empty recovery placeholder. In that case `chat.message_created` arrives again with the same message ID, a higher sequence, and the first text. Replace the placeholder by ID and reorder it by the new sequence. Ignore stale or duplicate creation events. The first text starts at revision zero. Subsequent `chat.message_delta` events append revisioned text. Resume checks use the original boundary retained in `metadata.resume_anchor_seq`.

Stop All signals active turns without waiting for already accepted Git publication to finish. The acceptance decision is fenced by the turn's cancellation state. Once accepted, the broker finishes the transaction or retains its recovery journal. Later work still requires an active turn.

The `/api/sessions/{id}/pty` WebSocket opens a shell and accepts an optional member `target`. With `resumable=true`, clients can reconnect as the same login with `terminal` and an `after` output cursor. `DELETE /api/sessions/{id}/pty?terminal=<uuid>` closes a matching resumable shell. The server tracks both resumable and nonresumable shells. Archive and deletion close the session's shells. Removing a member closes its shells. Cleanup waits for process exit and remote synchronization before removing affected worktrees. A timeout leaves the checkout available for a retry.

Every five minutes the switch checks for completed routing chains and idle session runtimes. Queued tasks, paused decisions, and pending Git checks keep their chains available. A runtime can be removed only while the registry is its sole owner and it has no pending work, live clients, open terminals, or required recovery state. The supervisor owns detached worker scopes independently. Reopening a session reads its durable history from SQLite.

HTML preview documents can load styles, scripts, and other supported assets from the entry document’s directory and its subdirectories. Their content policy blocks script-initiated network connections, forms, and nested frames.

With `embedded=true`, the authenticated port-open endpoint returns a JSON `status` of `ready`, `stopped`, `disabled`, `inactive`, or `invalid`. A ready response contains `src` and `expires_at` in Unix milliseconds. The availability check opens only a loopback TCP connection. The workspace offers a retry when the demo is stopped. A direct proxy request can return HTTP 502 if the service goes away. A running demo's HTTP 404 passes through. Omitting `embedded` serves an HTML wrapper with a sandboxed iframe.

### 7.3 Workspace UI

The Files toolbar groups upstream actions under **Git**. Counts compare the primary checkout with its upstream tracking ref. The Files view requests a throttled background fetch while it is visible and refreshes after workspace activity. On touch screens, hold a file, chat row, agent avatar, or Sketchboard card to open its actions. Moving more than 10 pixels or scrolling cancels the hold. Chat text uses native touch selection. Mobile Settings closes the workspace sidebar and opens a full-height section list with a back button from detail views. The mobile Sketchboard header keeps its board switcher, focus control, and actions menu on one row. Below 70% zoom, regular cards show one title line, status, and checklist progress, with connections following the rendered bounds. Connection labels below 60% zoom appear on hover or focus.

The composer labels both subscription and context meters with what remains. The context meter also shows the amount used. Harness model preferences show the adapter-reported default when available. If discovery returned a built-in catalog, Settings explains the fallback and can retry model discovery.

Use the shared action buttons, status badges, and confirmation dialogs. Text uses the theme's five steps (10, 12, 13, 15, and 18 px). Use platform corner roles for controls, cards, menus, the composer, messages, code blocks, dialogs, and sheets. Use pill corners for status badges. Use all four theme palettes for surface, text, action, and status roles. Use an informational pulse for ongoing work and a static outlined marker for permission requests, with a text status. Use sentence case and the single-character ellipsis. Use the shared tooltip for supplemental control labels. On touch screens, context menus are bottom sheets with 44 px rows.

- The left sidebar lists projects, Quick Sessions, active sessions, and archived sessions. Opening an archived chat shows its transcript with a restore action. `Ctrl+B` collapses it. Session deletion uses an in-app confirmation dialog. Archive, restore, and deletion (including archived-session cleanup) act on linked conversations in their original profiles through Codex App Server and compatible Claude Code ACP versions. Claude adapters that advertise the AIR archive extension use its archived-title convention. Antigravity archive and restore retain the native conversation. Deletion uses exact linked UUIDs in the recorded profile and checks which conversations remain. Other harnesses without supported lifecycle operations keep their own histories and the UI reports this.
- The project picker removes a folder from recents with `DELETE /api/projects/{id}/recent`. Reopening the folder restores its original project and transcripts. Connected browsers receive session and project changes and reconcile their lists on reconnect. Navigation, scroll position and unsent input belong to each browser.
- A session's context menu offers **Export JSON**, **Export Markdown**, and **Copy Session ID**. The JSON export includes the transcript, trajectories, and chat images. Pasting a session ID into the composer displays the referenced session's title while the message retains the raw ID. Clicking the reference in the timeline opens that session. The switch's `session_read` tool allows transcript reads when the user shares an ID in the requesting chat. `trajectory_read` stays scoped to the requesting session.
- The workspace header separates open tabs from workspace actions. Narrow layouts group secondary actions and the open tab list under **Workspace actions**. Diff review, Sketchboard, side chats, and Web Shell can dock in the resizable split pane beside chat on wide viewports. Switching tabs preserves the shell's PTY. The terminal sends heartbeats and can reconnect to the same PTY for two minutes using the same login, replaying up to 512 KiB of missed output. After expiry or shell exit, **Reconnect** starts a shell in the existing tab. Closing the shell tab or revoking its login ends its terminals.
- Sidebar Files and Quick Open target the active session or fall back to a read-only local project checkout. HTML, image, PDF, and source previews open in file tabs. Monaco workspace edits use the session write API and check the file version before saving. A tracked file save creates an integration checkpoint. Opt-in auto-save uses the same write and conflict checks as manual save. Diff tabs load a file on demand and support side-by-side and unified views.
- Chat renders CommonMark and GitHub Flavored Markdown (including in consult questions) with workspace preview links, Sketchboard/card links, right-aligned user messages, dispatch cards, pending approvals, and consult threads. Completed agent replies offer Copy (as Markdown), Reply (prefilling `@handle`), and Fork from here (on Git-backed project chats). Earlier messages can be loaded from the top of the chat. Each active turn has expandable steps above the composer before its first chat segment. When the segment appears, its timeline takes over with the same expanded state. Collapsed live timelines show the running tool or most recent activity. Each later segment links to the same turn trajectory. The timeline groups tool calls, terminal output, Codex View Image results, Sketchboard edits, and skill use, and summarizes switch calls in plain language. Antigravity subagent rows show the invoked role and task. ACP child-session updates linked to an invocation appear under that row and do not contribute to the parent transcript or context totals.
- The composer offers mention and slash-command autocomplete, a per-recipient model and reasoning-effort menu (remembering explicit per-chat and per-member choices in the current browser), a context ring and the session's approval modes. Context shows the reported total and window when available and marks estimates including drafts. The mobile workspace menu summarizes quotas. Optional explanations across settings, the folder picker, and context usage appear in responsive help bubbles. `/memory` opens Project Memory, with an empty state for Quick Sessions. `/sketchboard` (or `/whiteboard`) opens the Sketchboard as a full tab, `/btw` (or `/side`) starts a read-only side chat, and links in chat and trajectory Steps jump to the board or its changed cards.
- Agents can pause a turn for a task question. Chat displays pending questions. The turn's **Question for you** step shows the resolved outcome and any answers. `GET /api/trajectories/{turn_id}` returns these records as `resolved_questions`. Stop cancels an unanswered question. `/compact` is a Meta-Harness action that keeps a short transcript summary and resets ACP sessions. Each harness controls any automatic compaction of its own context. On an idle chat with a reusable ACP session, the composer can offer to compact before sending. SQLite stores the latest reported context and last prompt time for each conversation. The default threshold is 50% of the reported context window (`[switch].compact_resume_context_percent`). When the harness reports used tokens without a window size, the threshold is 300,000 tokens. The hint uses a one-hour estimate for Claude Code and 30 minutes for Codex and Antigravity. Set `prompt_cache_ttl_secs` on an adapter to override the estimate and `profile_prompt_cache_ttl_secs` to override it for the configured separate profile. Use zero to disable the matching hint. The Antigravity value is a heuristic for implicit caching. An absent usage report, a retired ACP conversation, or a context under the threshold suppresses the offer.
- Failed and cancelled turns show their outcome in chat. **Resume** starts a continuation for the same persona with the saved task and attachments. Sending a new message removes Resume from earlier outcomes in that chat. Each explicit resume opens a fresh routing chain and leaves the original turn in the transcript.
- Meta-Harness retries temporary connection failures during harness startup within the original startup deadline. Codex's WebSocket-to-HTTPS fallback appears in turn steps. If recovery stalls, the turn records a resumable failure and preserves prior work for an explicit continuation.
- Startup shows connection and harness checks first. Model, quota, and workspace lookups can finish with progress indicators while the main UI is available.
- Settings groups workspace, integration, and application controls. Remote deployments add **Authentication** and **Packages**. The browser stores the theme, the dark theme used by **Follow System**, the Monaco font size, the editor auto-save preference, and the opt-in composer spelling preference locally. The web client disables spelling checks on mention and slash pills, inline code, and technical fields. **Skills** manages the bundled `meta-harness-docs` skill along with local folder, Git URL, inline, and repo-local (`.agents/skills/`) skills.
- The composer and dialogs fit the visible viewport as the mobile keyboard opens. Focused text fields scroll into view when the keyboard covers them.
- The authenticated startup response includes the initial project and chat snapshot. Recent chats can display an in-memory transcript during revalidation. The composer shows a pending send immediately while workspace setup and routing finish.

#### Attention and read state

The sidebar shows an **Attention** filter with a count when chats need a decision or follow-up. `AttentionSync` keeps one `GET /api/inbox` subscription for the sidebar, the chat list badges, and the mobile drawer indicator. Rows can snooze open requests for an hour or dismiss a failed check or interrupted Git work.

`GET /api/inbox` indexes live questions and permission requests, durable dispatch confirmations, and paused routing chains by chat. It reports unavailable project folders separately and includes active chats, failed checks, and recent recovery links. `PATCH /api/inbox/{session}/{request}` verifies the request is still open before updating its workspace read or snooze state. Decisions use the existing chat endpoints. `follow_up` is the key `POST /api/inbox/{session}/dismiss` accepts for the current failed check or interrupted work. Fetching the Inbox does not start a turn.

Chat progress groups messages and observed live turns by their request chain. Resumes retain their source request. Post-merge notices record the chain, revision, outcome, and command hash when available. Structured review replies can supply `review_verdict` metadata with a full Git revision and a verdict of `approve` or `request_changes`. The chat flags conflicting verdicts from different reviewers on the same revision and links to each reply. Quiet is a browser display preference and leaves the transcript sent to agents intact.


`GET /api/inbox?details=true` also checks open integration worktrees for review readiness. `GET /api/inbox/{session}/recap` returns bounded evidence after the persisted read position. `PUT /api/inbox/{session}/seen` advances that position without moving past an unfinished streamed reply. Upgrades seed the position at the latest existing message. `PUT /api/inbox/{session}/review` verifies the expected base and integration commits, a clean settled checkout, and current check evidence when configured. The review receipt stores the exact revision. Explicitly applying that revision as a patch also clears its ordinary Inbox review item. Scheduled run approvals remain separate.

#### Native session import

`GET /api/import/sessions` discovers readable local transcripts in the built-in adapters' active profiles. It supports `adapter`, `profile=default|separate`, `q`, and `include_managed=true`. Codex uses rollout JSONL, Claude Code uses project JSONL, and Antigravity CLI uses readable trajectory logs and the workspace history index when present. Files over 64 MiB and sessions without a readable transcript are excluded. `GET /api/import/sessions/{adapter}/{native_id}/preview` returns recent messages and checks ACP's advertised fork capability without loading the source conversation.

`POST /api/import/sessions` provisions the target with the normal workspace flow. The source reference in `native_session_imports` controls discovery and is never used for native lifecycle operations. The new session, message and trajectory rows, optional fork link, and source cursor are committed together. Forking uses ACP `session/fork` and rejects a returned source ID. Failures create a fresh context and add a chat notice. An imported Git-backed project chat always provisions a dedicated integration checkout.

`POST /api/import/sessions/upload` accepts a raw JSONL body up to 64 MiB. An optional `project_id` selects an existing project. The default target is a Quick Session. Uploaded transcripts use the same workspace creation and history import flow with a fresh harness context and a generated source reference.

`GET/PUT /api/sessions/{id}/monitor` reads or saves opt-in monitor settings. `POST /api/sessions/{id}/monitor/refresh` queues a run immediately. The switch schedules a separate, read-only ACP client using the integration checkout, without a roster row, chat reply, routing chain, or worktree of its own. The default cooldown is 60 seconds and the default active-turn heartbeat is 300 seconds. Cancellation invalidates the monitor bridge caller before signalling ACP. Monitor preferences persist across server restarts and archives.

### 7.4 Build and versioning

Capture full screenshots in `docs/media/` from the current UI at a minimum of 2880 × 1800 pixels. For offline fixtures and capture commands, see [documentation media](DEVELOPMENT.md#documentation-media).

Run `node scripts/build.mjs` for local Electron packaging and `node scripts/build.mjs --cli-only` for a standalone build. The build generates the frontend assets and third-party notices before embedding them in the Rust executable. CI runs the version check first, then web checks and the web build, then Rust format, lint, and tests across Windows, macOS, and Linux. The Linux job checks the exported Docker deployment bundle and Compose configurations. Its runtime tests require a working FUSE mount and use an ephemeral loopback OpenSSH server.

On Windows MSVC targets, the [Cargo configuration](../.cargo/config.toml) selects the static C runtime to match the C++ tokenizer dependency. Keep that setting when supplying custom Rust flags. Windows GNU builds use their own toolchain defaults.

The [web manifest](../web/package.json) records npm install-script decisions for specific dependency versions. The pinned esbuild package checks its platform binary during installation. The pinned macOS fsevents package supplies its binary directly and needs no install script. Review these decisions when updating the packages.

`node scripts/version.mjs` updates the Rust, web, and Electron versions together. When Git metadata or a build revision is available, the native build records a short commit for About and `/api/health`. [The changelog](../CHANGELOG.md) records milestone changes.

#### Microsoft Store package

Start at [Microsoft Store developer registration](https://storedeveloper.microsoft.com/). After verification, reserve **Meta-Harness** in Partner Center and open its **Product identity** page. Copy the package name, publisher, and publisher display name exactly.

On Windows, set those three values and build the Store package:

```powershell
$env:MH_STORE_IDENTITY_NAME = '<Package/Identity/Name>'
$env:MH_STORE_PUBLISHER = '<Package/Identity/Publisher>'
$env:MH_STORE_PUBLISHER_DISPLAY_NAME = '<Package/Properties/PublisherDisplayName>'
node scripts/build.mjs --store
```

The build writes `dist/store/meta-harness-store-windows-x64.appx` on x64. Microsoft signs the package after certification and manages updates for the Store installation. Test the installed package before submission, including startup of the bundled backend, discovery and launch of locally installed harnesses, and file access in a selected project. Tell certification testers which external harnesses and sign-ins they need. [Microsoft Store readiness checklist](https://learn.microsoft.com/en-us/windows/apps/publish/store-readiness-checklist)

Use PowerShell 7.3 or later to validate a built package against the reserved Store identity and its four-part version.

```powershell
./scripts/submit-store-appx.ps1 -PackagePath ./dist/store/meta-harness-store-windows-x64.appx -ExpectedVersion 1.2.1.0
```

To submit for certification, associate a Microsoft Entra application with the existing Partner Center app, supply `MH_STORE_TENANT_ID`, `MH_STORE_CLIENT_ID`, and `MH_STORE_CLIENT_SECRET` through the environment, and add `-Submit`. Use `-MandatoryAfterUtc` to set a mandatory date in UTC or `-WhatsNewPath` to update the English release notes. The script writes a receipt beside the AppX. Keep both files to resume an upload. The receipt records the package digest and submission ID, and the script checks the status of an interrupted certification request before sending another one. Manage an API-created draft through the API throughout its lifetime. [Microsoft Store submission API](https://learn.microsoft.com/en-us/windows/uwp/monetize/manage-app-submissions)

On update or resume, the script preserves the IDs Partner Center assigned to existing packages. It marks an older x64 package for replacement only when its device families match the incoming package. A receipt for an interrupted run identifies the package and draft to resume.

The [Build and submit the Windows Store package workflow](https://github.com/pan2013e/meta-harness/actions/workflows/store-submit.yml) accepts a published stable GitHub tag. Its default run builds and verifies an unsigned AppX. Enable **Submit** to send that package to Microsoft, with the three credentials configured as secrets in the `microsoft-store` GitHub environment. Choose **Access only** to check the saved credentials against the Meta-Harness listing without a release tag, package build, or submission. Locally, run `./scripts/submit-store-appx.ps1 -CheckAccess` with the same environment variables. Rerun the original submission workflow to reuse its AppX and receipt while the artifacts are available. To resume with an updated workflow, supply the original run ID in **resume_run_id** and keep the original release tag, release notes, and update date.

#### Sign your own build

- **Windows.** Build an AppX with `node scripts/build.mjs --store`. For a local test build, use a unique package identity and set `MH_STORE_PUBLISHER` to the subject of your code-signing certificate, such as `CN=Meta-Harness Development`. Sign the resulting package with `signtool sign /fd SHA256 /sha1 <certificate-thumbprint> <package.appx>` from the Windows SDK. For a self-signed certificate, trust its public certificate in the test machine's **Local Computer → Trusted People** certificate store before installing the package. [Microsoft's AppX signing guide](https://learn.microsoft.com/windows/msix/package/sign-msix-package-guide)
- **macOS.** For a personal copy, drag the app into Applications and sign it locally with `codesign --force --deep --sign - "/Applications/Meta-Harness.app"`. For distribution, sign a source build with your Developer ID Application certificate and notarize the packaged app. [Apple's distribution signing guide](https://developer.apple.com/documentation/xcode/creating-distribution-signed-code-for-the-mac)

#### Publishing a release

Complete the [manual release checklist](RELEASE-CHECKLIST.md) on the cumulative candidate and record the owner's decision before tagging.

Run **Release build** from the unpublished `vMAJOR.MINOR.PATCH` tag with `publish` enabled. It attaches the unsigned Apple Silicon disk image to the GitHub release and publishes a versioned Docker image for Linux ARM64 and AMD64 to GHCR. With `publish` off, the workflow builds verification artifacts without publishing a release. The image contains the Compose files, host update helper and deployment guide. A release resolves exact CLI and ACP driver versions from npm and Google’s Linux manifests once for both architectures. Publication requires a matching, nonempty versioned changelog section and an empty Unreleased section. [Release build workflow](https://github.com/pan2013e/meta-harness/actions/workflows/release-build.yml) · [Remote deployment](REMOTE.md)

The release workflow prepares a compressed update image and, when the previous release provides a compatible base, a verified delta for macOS. The desktop updater authenticates downloads against GitHub’s asset digests and verifies the reconstructed disk image before opening it. The public DMG remains the installer for fresh installations and the fallback for unavailable or invalid update assets.

Remote releases reuse a system runtime image by OCI digest and package each harness in its own layer. The first application release in each UTC week refreshes the system runtime. Both architectures run the packaged checks before publication.

To refresh harnesses for a published version built with this layout, run **Release build** from its existing tag with **tools_only** and **publish** enabled. CI preserves the released application and system layers, reuses unchanged harness layers, and updates the existing version tag after testing both architectures. An unchanged set of harness packages leaves the published digest in place.

Submit the matching Windows AppX version to Partner Center. Once the Store listing is public, set the repository Actions variable `MH_STORE_PRODUCT_ID` to the 12-character public listing ID and make the listing available in the US market for catalog discovery. The [Store package workflow](https://github.com/pan2013e/meta-harness/actions/workflows/store-release-asset.yml) checks every six hours and can run manually. Its download job uses the public catalog client from the [Store package upload action](https://github.com/JasonWei512/Upload-Microsoft-Store-MSIX-Package-to-GitHub-Release). A separate Windows job checks the package identity, architecture, version, and signature before attaching it to the matching GitHub release.

---

## 8. Scheduled Background Jobs and Push Approvals

The Notifications settings group browser and desktop alerts separately from scheduled-job mobile push. The browser master preference preserves saved event choices. Mobile push status returns the enrollment time for the current signed-in device. `POST /api/job-push/test` sends only to that device and is independent of event subscriptions.

Queued and quota-waiting runs expire at the catch-up deadline. Disabling a job cancels pending runs, and a malformed schedule is disabled independently of other jobs. Runs default to a 120-minute limit, with a separate approval timeout. A plan paused by an interruption preserves task and turn IDs and requires explicit retry or skip for an interrupted card. Snoozed approval and review reminders are checked against current state before delivery.

Background tasks choose the newest advertised model in the configured small-model family, with built-in and harness-default fallbacks. Owner overrides are stored in SQLite, included in Settings backups, and take effect on the next background task. App config values provide defaults for installations with no saved override.

[ADR 0002](adr/0002-scheduled-jobs-and-web-push.md) records the design decisions.

Private worker Git recovery enumerates retained stages from verified managed checkout directories without reserving agent checkouts. Recovery validates the stage and must reserve an idle chat before closing workers or mutating Git state. It returns a conflict when a turn holds a checkout reservation. Applying a private integration stage reuses the normal publication journal, base and index checks, and ref transaction. Archiving retains the managed checkout when its Git stage is needed to resume. Chat deletion discards the stage after the deletion confirmation, while orphan cleanup and member removal can still export it to a recovery bundle. Local virtual checkouts mount their overlay before recovering tracked edits. Inactive SSH overlays can still produce a recovery bundle when their changes may be absent from the remote checkout. For a clean, unrestricted container executor whose private HEAD moved to another local branch, the broker stops its detached writers, checkpoints the private index and remaining worktree edits, and saves the verified snapshot under `mh-recovered/<session_id>/<turn_id>` before restoring the managed worktree. When restoration succeeds, the turn completes with a warning. Commits on the managed ref publish through the normal journal and follow the session’s integration policy. Integrating the recovered branch requires an explicit owner action and uses the ordinary merge and post-merge checks. A previous off-branch failure can restore and resume against the managed branch. Detached HEAD and unfinished operations remain available for review and export without automatic restoration.

Container workers put a scoped Git wrapper first on PATH. It clears private repository variables when a resolved target is outside the managed checkout and keeps the Git credential configuration. Managed targets and ambiguous commands keep the private view. Each private stage preflights the agent’s commit identity. The authenticated project patch API accepts `use_user_git_identity` to opt in to the configured Git author. Broker checkpoints use Meta-Harness as committer.

`git_publish_pr` requires a live, unrestricted private Git turn with an active GitHub grant and matching HTTPS GitHub fetch and push origins. It rebuilds one commit or a selected path change against the fetched base in broker-owned scratch storage. It pushes an explicit refspec and records the PR separately from integration. The managed branch and index do not move.

The broker repacks objects reachable from the verified HEAD, staged index entries, and retained operation markers. It preserves the managed ref as a second root during off-branch recovery. Unrelated fetch history and shallow boundaries do not enter the sealed view. The broker strictly validates the rebuilt pack before publication or recovery. When a handoff fails, chat reports the observed commit, staged, unstaged, and untracked paths and counts, and a durable recovery ref when Git can preserve the work. The report links directly to **Interrupted Git work**. Applying or discarding a stage, exporting it, or publishing the recovered changes retires its temporary recovery ref. An export includes the recovery commit so Git can restore it after the ref is removed.

Linux container workers separate private package-manager configuration from project-scoped dependency cache directories. Cargo registry and Git directories map into the project cache from private homes with shared package locks. npm, pnpm, Yarn, Bun, uv and Go opt into project sharing when the worker checkout has a corresponding lockfile. Workspace settings can widen the scope to opted-in projects or isolate the cache per worker. Landlock grants writable workers the selected cache directories and grants read-only workers read access to their selected download directories. Private credentials stay outside the shared roots. Weaker verification and shared compiler caches require explicit opt-in. Individual worktrees keep their own live output directories. Native seed copies preserve file modification times for build tools that track freshness.

### 8.1 Job definitions

- The owner creates a job in a project's **Jobs** panel or with the `/schedule` composer command (for example `/schedule weekly mon 03:00 @codex bump dependencies and run tests`). Jobs are stored in SQLite with the other project settings and can be changed through the authenticated API.
- A job records:
  - either a five-field cron schedule with an explicit IANA time zone or a one-off descriptor with `frequency: "once"` and an absolute RFC3339 `run_at` timestamp;
  - a target, either a pinned session member or persona, or the orchestrator, which routes as usual;
  - the instruction;
  - an approval timeout (8 hours by default);
  - an optional `git fetch` with fast-forward of the base branch;
  - an optional draft PR.
- The authenticated owner can queue a manual run of a recurring job with `POST /api/projects/{id}/jobs/{job_id}/run`. Manual runs can run a paused job, respect quota and active-run limits, and leave the next scheduled occurrence intact. Reschedule a one-off by editing its date and time.
- `POST /api/jobs/schedule-preview` validates the schedule and returns its description and up to three future occurrences. Existing custom cron schedules open in Advanced options.
- Project chats expose `job_list`, `job_get`, `job_create`, `job_update`, `job_delete`, `job_run_now`, and `job_cancel_run` according to the member's active tool scope. `job_create` accepts a relative schedule such as `"in 20 minutes"`. With target `{"kind":"self"}`, the switch binds a one-off to the caller and current chat, keeping the turn’s access restrictions. A run within 24 hours can skip owner approval, up to three pending follow-ups per member. An automatic follow-up consumes a routing hop and carries the remaining allowance into its run. Follow-ups without a remaining hop, longer delays, recurring jobs, other targets, substantive edits, and agent requests to run immediately require owner approval. `POST /api/sessions/{id}/job-actions/{action_id}/decision` accepts one owner decision for the originating session, and edits and run requests check the job generation at approval time.
- The job's time zone affects only when it runs. It is separate from the proxy-matched prompt `<client_time_zone>` and worker `TZ` ([Proxy-matched prompt and worker timezones](REMOTE.md#proxy-matched-prompt-and-worker-timezones)).

### 8.2 Run lifecycle

The owner can cancel an active run through `POST /api/projects/{id}/jobs/{job_id}/runs/{run_id}/cancel`. Cancellation fences the launch and signals the job session or the individual follow-up turn. Its workspace stays available for review.

The due-check transaction consumes a one-off schedule and saves the run with a settings snapshot. A queued one-off survives a restart and keeps its original settings. A same-chat follow-up posts a notice, queues for its original member in the same chat, and uses the chat’s current approval mode. The usual worktree and per-turn controls apply. The run completes with that member’s turn.

1. **Due check.** If the previous run of the same job is still active or awaiting review, the new run is skipped, the skip is recorded, and the `skipped` event is sent.
2. **Quota reserve.** The run starts only while every adapter it needs has remaining quota above the owner's per-adapter reserve, using the live probes and shared pools from §5.1. Otherwise it waits until the next quota window resets, then checks again.
3. **Fresh session.** The run creates a new Git-backed session from the base branch's current HEAD. With the fetch option on, it first runs `git fetch` and a fast-forward-only update of the base branch. It never merges or rebases. If the fast-forward isn't possible, it uses the local base and records a warning.
4. **Execution.** The run executes under the `unattended` permission policy (§8.3). The hop limit, Wait-For Graph, dispatch confirmation, and post-merge checks all apply as in interactive sessions.
5. **Completion.** A successful run marks its session **Needs review** for the normal Review & Promote flow and sends the `needs_review` event. For a local GitHub HTTPS checkout, an opted-in job pushes a dedicated review branch and opens a draft PR through the configured `gh` CLI. It never promotes into the project checkout automatically.
6. **Failure or timeout.** The run cancels its turn cleanly, keeps the worktree and any partial diff for inspection, marks the run `failed` or `timed_out`, and sends the `failed` event.

After downtime, the scheduler runs each missed job once at startup if the missed time is still within the catch-up window (6 hours by default). Runs missed beyond the window are recorded as skipped. Jobs on the desktop app and native CLI run only while the app is running, and the Jobs panel says so.

### 8.3 Unattended permission policy

- `unattended` is a broker permission mode used only by job runs.
- Brokered reads, and writes inside the run's own worktree, are allowed. External file access and any command that would need approval under **Require approval** create the usual permission card. The turn pauses, and the `needs_approval` event is sent.
- A pending approval that isn't answered before the job's timeout ends the run as `timed_out`. Stop All and session cancellation also cancel pending job approvals.

### 8.4 Notifications

- **Docker (HTTPS):** standard Web Push through a service worker. The server generates its VAPID key pair once and keeps the private key with the other private runtime state. iOS delivers Web Push only to the app installed on the Home Screen.
- **Desktop app:** the existing native notifier.
- **Native CLI (loopback HTTP):** notifications in an open tab.
- Each push subscription belongs to one device login. It is deleted when that device logs out or is revoked, or when the push service reports it expired.
- Each device chooses which of four events to receive: `needs_review`, `needs_approval`, `failed` (including timeouts), and `skipped`.
- Payloads carry only the event type, project ID, session ID, job ID, and permission request ID. They never include code, commands, paths, or chat text. The app loads details after authenticating.
- Tapping a notification opens the app on the session, or for `needs_approval`, on the permission card showing the exact request. The notification itself offers only low-risk actions (**Dismiss**, **Snooze 1h**). Approving or denying a request always happens in the authenticated app.

Ordinary HTTPS Docker chat alerts share the authenticated device subscription and transport with job push. Job preferences are stored independently. An ordinary push envelope contains an event type and an opaque device-bound notice ID. Open and Snooze revalidate the target in the authenticated workspace. Event receipts deduplicate ordinary pushes per device. Quiet hours use an IANA time zone and defer actionable alerts for one catch-up after rechecking the Inbox snooze and target states.

---

## 9. Sketchboard Plan Execution

The board estimates agent card geometry from title, body, and checklist content. Explicit dimensions lock the size until an owner chooses **Fit to content**. Batches use a saved activity anchor and dependency-aware placement. The mutation response includes final geometry for changed cards. Preview highlights the selected execution order and excludes completed cards. It opens as a side panel on desktop and a bottom sheet on mobile. `sketchboard.plan_updated` broadcasts run and task state changes to clients.

[ADR 0003](adr/0003-sketchboard-plan-execution.md) records the design decisions.

### 9.1 Plan model

- **Tasks.** Each `note` or `checklist` card in the selected group or selection is one task. Its checklist items are sub-steps of that task. `mermaid` and `code_ref` cards are context only.
- **Dependencies.** An arrow A → B means B runs after A succeeds. Group cards are optional phases.
- **Assignees.** A card can name an optional assignee (`@handle` of a session member or persona). Unassigned cards go through the orchestrator's normal routing when they start.
- **Authoring.** The owner can draw plans by hand. `/plan` and the orchestrator can write proposed plans as `draft` cards through `whiteboard_mutate`.
- **Statuses.** Card statuses gain `running` and `failed`, alongside `draft`, `agreed`, `blocked` and `done`.

### 9.2 Starting a run

The browser shows plan execution after the user enables **Run Sketchboard cards as a plan** in **Settings → Application → Experimental**. The preference defaults to off and is stored in that browser. Starting or resuming a plan still needs the existing explicit confirmation.

1. **Run plan** on a group card or selection opens a preview listing:
   - the tasks in dependency order;
   - the selected assignees and any cards with automatic assignment;
   - estimated card input tokens per adapter;
   - the plan's hop budget (number of tasks plus a small margin for consults and handoffs).
2. The preview rejects plans whose arrows form a cycle, and arrows that point outside the selection.
3. One confirmation approves the whole plan, including the hop budget. That confirmation also satisfies the session's `confirm_before_dispatch` for the plan's dispatches. Changing a card's status never starts a plan.
4. Each session can have only one running plan.

### 9.3 Running tasks

- **Scheduling.** A task starts when all its upstream tasks are `done`. Independent tasks run in parallel in their own executor worktrees, like ordinary dispatches, within quota and member availability.
- **Before a task starts,** its worktree syncs from the session integration branch, so it includes the merged results of its upstream tasks.
- **Task prompt.** Each task's agent receives:
  - the card's title, body and checklist;
  - short outcome summaries from its direct upstream tasks;
  - a link to the board for further reading with `whiteboard_read`.

  It does not receive the whole board or chat history.
- **When a task succeeds,** the broker merges its worktree into the integration branch (clean merge first, then the executor resolves any conflict), and the card becomes `done` with a link to the task's trajectory.
- **When a task or its merge fails,** the card becomes `failed` and the cards that depend on it become `blocked`. Independent branches continue. The owner can retry a failed card (optionally with a different assignee), skip it (which unblocks its dependents), or stop the plan.
- **Hop budget.** Reaching the plan's hop budget pauses the plan with the usual continuation banner.

### 9.4 Editing, cancellation and recovery

- During a run, `running`, `done` and `failed` cards are locked except for Cancel and Retry. Pending cards stay editable, and edits take effect when the task starts. Deleting a pending card blocks its dependents. Cards and arrows added during a run are not part of it.
- Stop All, or **Cancel plan** on the group card, cancels the plan's active tasks. Their cards go back to `agreed`, and `done` cards stay done.
- Plan runs and task states are stored in SQLite. After a restart, a running plan is paused. Interrupted tasks return to pending, and **Resume plan** needs explicit confirmation.

### 9.5 Completion

When every task is `done` or skipped:
- the group card becomes `done`;
- the orchestrator posts one chat summary listing each task, its outcome and its trajectory link;
- a project-memory job record is stored.

The combined changes are promoted only through Review & Promote.
