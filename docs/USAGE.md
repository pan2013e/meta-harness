# Meta-Harness Usage Guide

[Compare platform and deployment features](FEATURE-AVAILABILITY.md).

Use this guide to open a workspace, collaborate with agents, and review their work. See the [README](../README.md#install-and-launch) for native installation and the [remote deployment guide](REMOTE.md) for Docker.

Right-click a Markdown link in chat, or hold it on a touch screen, for options to open it or copy its address. Tap an attached or workspace image to zoom or download it. Use the arrow keys or swipe between images in the same attachment group.

---

## 1. Workspaces: Projects vs. Quick Sessions

On the welcome screen, **First-Run Doctor** checks Git and the harnesses on the machine running Meta-Harness. For Docker, that means the container. Use **Open Harnesses & Models** to configure sign-in, then **Re-check** to refresh both checks. A detected native CLI can still ask you to sign in on the first turn. The checklist stays visible whenever no harness is ready. On a first run with no projects or sessions, you can dismiss it once a harness is available. The app remembers that choice in this browser.

Use **Open Project** to work in an existing folder or **Start Quick Session** to begin without one.

Choose a workspace from the left sidebar (`Ctrl+B` / `Cmd+B` to collapse or expand):

- **Git-backed Projects.** Click **Open** in the sidebar to choose a local repository. The desktop app opens the system directory picker. A browser connected to the standalone or Docker server browses folders on the server and can create new child folders directly in the picker. Each session branches from the current `HEAD` into an isolated integration checkout (`mh/<session_id>/integration`) and creates executor checkouts (`mh/<session_id>/exec-<handle>`) as needed.
- **SSH workspaces (Beta).** In the desktop app, choose **Open SSH repository (Beta)** in the sidebar. In the browser, choose **Open**, then **Remote SSH**. Enter a system OpenSSH alias or `user@host`, then paste the repository’s absolute path or choose **Browse Remote Folders**. With a blank path, the navigator opens in the SSH account’s home directory. **Test Connection & Driver** checks non-interactive sign-in, the known host key, the repository, and the local virtual filesystem driver (FUSE on Linux, FUSE-T on macOS, WinFsp on Windows).
- **Non-Git folders.** Sessions in a folder without Git use **Shared Working Directory** mode and run turns in sequence. When Git is installed, choose **Initialize Git** from the sidebar or welcome screen to enable worktree isolation.
- **Quick Sessions.** Select **Quick Sessions** in the project switcher for scratch work. Each chat gets its own folder under `~/.meta-harness/workspaces/<session_id>`. Meta-Harness initializes a repository there when Git is installed. Set `MH_WORKSPACE_DIR` to choose another location.

Native Git worktrees are the default. For virtual worktrees or SSH workspaces on Docker, apply the [FUSE Compose override](REMOTE.md#enable-virtual-worktrees-in-docker) while keeping your existing transport and local overrides.

Managed Git worktrees require Git's `files` reference storage. If your repository uses `reftable`, use a separate checkout with `files` references for isolated sessions. Keep a copy of any local-only branches and uncommitted work when moving between repositories.

To start from a Git URL instead, choose **Clone repository** in the project folder picker (or alongside the native folder picker in the desktop project switcher). Enter the repository URL and choose a new or empty destination, or select **Use current folder** to clone directly into the directory you are viewing. Meta-Harness opens the checkout as a project when cloning finishes.

For an open local Git project, use **Pull from upstream** in the sidebar's **Files** toolbar. The current branch needs an upstream and a clean checkout. Meta-Harness fetches that upstream and fast-forwards the project checkout when possible. Existing session worktrees keep their branches and baselines. While Files is visible, the Git menu refreshes its tracking information on focus and about every five minutes. A 15-second cooldown groups repeated focus and visibility events. Background fetches update the tracked branch without moving the checkout.

When opening a Git project, select the repository root or the root of a linked worktree. If you choose a subfolder, the app shows the repository root to open. Git sessions include the full repository. If creating an isolated worktree fails, the first send reports the error. Check that Git can create a checkout under `.meta-harness/worktrees`, then retry.

SSH projects use the harness profiles on the machine running Meta-Harness. Configure a working identity and verified `known_hosts` entry for that machine's OpenSSH client before testing the connection. The Docker operator also enables SSH with `MH_ALLOW_REMOTE_SSH=1`. Workspace files open through local mounts. ACP terminal commands, Web Shell, and post-merge checks run on the SSH host with the SSH account’s permissions. Meta-Harness sends changed files and deletions before starting a command and pulls back tracked changes and new files that Git does not ignore when it exits. Use **Diff Review & Promote** to update the remote primary checkout. A harness needs unrestricted workspace access to launch an ACP terminal over SSH. [SSH workspace setup in Docker](REMOTE.md#connect-to-a-git-repository-over-ssh)

For an existing remote folder, choose **Initialize Git** if it has no repository or **Create Initial Commit** if Git has been initialized without a commit. Either action creates an empty first commit and preserves staged and untracked files. Commit the files you want to appear in session worktrees on the SSH host before starting the session.

### Connect GitHub

1. Open **Usage and settings → Settings → GitHub**. The account belongs to the operating-system user running the backend. If that user already signed in with GitHub CLI, check the displayed account. Docker includes `gh`. On a native installation, install [GitHub CLI](https://cli.github.com/) and make it available to the backend.
2. Choose **Connect to GitHub**. Follow the link to GitHub, enter the code for the sign-in you just started, and review the requested access. Finish authorization on GitHub. Keep the one-time code private.
3. Open **Clone repository**, choose GitHub, and search by owner or repository name. Select a repository and a new or empty destination, then clone it. You can also enter a URL manually. Organization policies, SSO, and your account's repository permissions still apply.
4. The picker uses GitHub CLI for the selected HTTPS clone. For subsequent pushes, pulls, and ordinary HTTPS Git operations, choose **Configure Git HTTPS** and confirm. This runs [`gh auth setup-git`](https://cli.github.com/manual/gh_auth_setup-git) for GitHub.com. It changes the Git credential helper for GitHub and Gist across that backend OS account. Existing SSH remotes keep their SSH authentication.

On Windows, install the native `gh.exe` for repository picker clones. Settings can also detect a PowerShell launcher, but the Git credential helper needs the native executable.

GitHub CLI manages the sign-in. It uses the system credential store when available and can fall back to a plaintext file in its configuration directory. Protect the Docker runtime volume and its backups. You can use `gh auth status` in the backend's local shell to check the active account and `gh auth logout` to remove a saved login. To revoke GitHub authorization, review **Settings → Applications** on GitHub. Signing out of a Meta-Harness browser session does not sign the backend out of GitHub.

**Allow container agents to use GitHub** starts off. You can use the repository picker and the owner's local Web Shell with it off. The switch applies across the deployment and persists across restarts. It covers unrestricted writable agent turns in local container workspaces. Read-only turns, turns with path restrictions, background utility prompts, and SSH workspaces stay outside this grant.

Turn it on only if you trust the agents and the code they run. They can exercise the connected account's permissions, including access to other private repositories and permission to push where the account can write. Turning access off can stop affected turns and their background services. If a credential has been copied elsewhere, revoke it on GitHub. Native desktop and CLI deployments use the local OS account's permissions. An SSH workspace uses the SSH host's own credentials for commands there.

An eligible container turn can use a conventional GitHub HTTPS `origin` in its private Git view. This lets `gh` identify the repository and lets Git fetch from it. Specify the intended destination and branch explicitly for a push. Custom remotes and push rules can require a separate explicit URL. A push to GitHub takes effect immediately, independently of local turn completion or promotion.

Private Git settings apply to the whole agent process, even if a command changes directories. For work in another repository, open it as a separate project. For tests that create their own Git fixtures, use the owner's local Web Shell. If direct commits need an author, configure the intended name and email in the project's local Git settings.

### Archiving, Restoring, & Deleting Sessions

Right-click any session (or click `...`) to **Rename**, **Archive**, or **Delete** it:

- **Archive** closes the session's shells, checkpoints dirty worktree edits, removes on-disk checkouts to save space, and keeps chat history and Git branches (`mh/<session_id>/*`) intact under the collapsible **Archived (N)** list.
- Open an archived title to read its transcript. Choose **Restore session** below the transcript, or **Restore** in the sidebar, to restore the integration worktree and continue the conversation.
- **Delete** closes the confirmation and continues cleanup in the background while the server runs. The sidebar shows when a session is being removed.

If you detached a checkout or switched it to another branch, read the recovery notice before continuing. Meta-Harness keeps recovered work separate from the session branch. It stops cleanup when it cannot verify that the work is safe to remove. Finish any interrupted merge or resolve the reported problem, then retry.

If an SSH checkout contains a separate untracked Git repository, move that repository and its working files to a safe location before retrying cleanup. A parent repository's commit cannot preserve the nested repository's local history or uncommitted edits.

For Git recovery, keep the reference and original revision shown in the notice. You can list saved refs with `git branch --list 'mh-recovered/*'`. Inspect a recovered commit in a separate checkout. If the notice gives a stash recovery command, start from its indicated revision in a clean checkout and use that command to restore staged and unstaged edits. For SSH projects, run the Git recovery commands on the SSH host.

File recovery copies can contain private or ignored files. Keep them private and inspect them before copying anything back. Local copies live under `workspace-recovery` in the app data directory. If deleting a Quick Session requires keeping its repository, look under `.mh-recovered` in the Quick Session workspace directory. The recovery notice identifies the saved location.

Storage totals include those recovered Quick Session files. Moving a repository there does not free its space. If the app reports incomplete accounting, check access to the database backup directory before relying on the displayed total.

- For **Codex** and supported **Claude Code** adapters, archiving, restoring, and deleting also synchronize linked conversations in the harness's native storage.
- **Antigravity CLI** keeps the native conversation available across archive and restore. Deleting the chat asks `agy conversations clean` to remove its linked conversation IDs in the profile that created them. Antigravity applies its own rules for subagent conversations and skips active trees. If another app still has a conversation open, Meta-Harness reports the incomplete cleanup. [Antigravity conversation management](https://antigravity.google/docs/cli/conversations/)

Use **Pin** in the same menu to keep a chat above unpinned chats. Choose **Export Markdown** for a readable transcript or **Export JSON** for recorded chat data and trajectories. **Copy Session ID** lets you paste a linked reference in another chat. **Fork chat** copies an idle Git-backed project chat into a new chat with separate worktrees and chat history. Commit worktree edits and finish any merge first. Select the original profile for each harness with saved context. Harnesses that advertise native ACP forking copy their conversations. The fork identifies agents that will start a fresh conversation with the copied transcript.

Use **Fork from here** below an agent reply in a Git-backed project chat to copy the conversation through that reply. The new chat uses the current committed worktrees and starts fresh harness conversations with the copied history.

Chat tabs share the workspace header with the chat controls. Use the close button or middle-click a tab to close it. Select a chat in the sidebar to reopen it. External web links in chat open in your browser.

Use **Filter sessions** in **Chats** to narrow the list by title. Press `Ctrl+F` or `Cmd+F` in the sidebar to focus its filter, or in the chat to search the current transcript. Use the command palette (`Ctrl+K` or `Cmd+K`) to search messages across chats and jump to a result.

**New** and `/new` open a draft tab. Meta-Harness keeps the draft input when you switch tabs. Closing the draft tab clears its input. The chat appears in the sidebar after the first message is sent.

### Import a native harness session

Choose **Import** beside **New chat**, or run **Import native harness session…** in the command palette. Search by title, message, or folder. The picker starts with the active Codex, Claude Code, and Antigravity CLI profiles. On native installations, select a harness to choose another saved profile. Use **Show already imported** to include history already associated with a Meta-Harness chat.

Select a transcript to inspect recent messages and Turn Steps. Choose the matched project, register the recorded folder or Git root, choose another existing project, or create a Quick Session. In a container, the recorded folder must be under the shared workspace to register or match it automatically. Choose the roster and orchestrator, then select **Import session**.

The import creates a separate chat with searchable messages and their recorded timestamps. The source harness uses a separate native fork when its ACP driver can create one. If the chat reports that it copied the transcript, the source member will receive that history in its first turn. Select the profile used for import to resume a native fork. Archive and delete only manage native conversations created for the imported chat. Antigravity import uses its readable CLI history logs. Conversations without readable transcripts are unavailable in the picker.

Choose **Upload trajectory file…** to import a Codex, Claude Code, or Antigravity CLI JSONL transcript up to 64 MiB. Choose an existing project or a Quick Session. The upload creates a fresh harness conversation that uses the copied transcript as context.

### Find requests in the Inbox

Open **Inbox** from the workspace header to find questions, permissions, dispatch confirmations and paused handoffs across your projects and Quick Sessions. Expand a chat to see its open requests, or choose **Next request** to return to the next waiting request. **Open request** takes you to its chat card. Snoozed requests have their own section and return to the waiting count and queue when they expire. Their snooze and read state follow the workspace across browsers. **Recent results** shows up to ten chats with completed turns from the past 24 hours.

The Inbox keeps the last known list while reconnecting and verifies requests before you open them. Choose **Open Inbox on startup** to start there in this browser.

When a chat has updates, open its recap above the messages. **Since you were away** is also in the chat actions menu for browsing older changes. The recap links pending decisions, recorded check failures, Git activity and agent reports to their messages. Reaching the latest message in a visible chat or choosing **Mark caught up** advances the read position. **Summarize with agent…** asks your selected harness to summarize the displayed evidence in a read-only side chat.

**Ready to review** lists settled integration changes in chats with a completed turn in the past 24 hours. The current check must have passed when a check is configured. Use **Mark reviewed** in the diff to record the displayed revision, or dismiss that revision from the Inbox. New changes can appear again. Dismissing an interrupted-work follow-up keeps the recovery data available.

## 2. Multi-Agent Group Chat & Routing

Use `/btw` or `/side` to start a read-only side chat. Add `@handle` after the command to pick an available agent, then optionally type a question. Use **Side chats** in the parent chat to open or delete its side chats. The agent can inspect the parent’s integration folder, current chat, and turn steps. The side chat keeps its own transcript. Open its **Model and reasoning effort** menu to switch agents or adjust the model. Use **Split beside chat** on a wide screen or **Return to chat** to go back to the parent.

In local workspaces, side-chat agents can run allowlisted Git inspection commands and utilities such as `ls`, `find`, `grep`, `rg`, `head`, and `wc`. The app checks every stage of a pipe or chain before running any stage. Rejections explain the allowlist. Redirection and background execution are blocked.

### Addressing Harnesses

In **Settings → Session**, set **Direct guidance** to **Queue after the current turn** or **Interrupt the addressed agent**. This applies to direct messages that start with an agent mention. Peer messages keep their existing queue behavior.

| Prompt pattern | How Meta-Harness routes it |
| :--- | :--- |
| `What does auth.ts do?` *(no `@mention`)* | Routes to the active **Orchestrator** (e.g., `@antigravity`), which can answer directly or delegate parallel tasks to other agents. |
| `@codex check token expiry` | Routes directly to `@codex` in its isolated executor worktree. |
| `@codex @claude review edge cases` | Dispatches `@codex` and `@claude` in parallel across separate worktrees; clean edits merge automatically into integration. |
| `@codex say hello to @antigravity` | Starts `@codex` first and preserves `@antigravity` in the prompt so Codex can hand off via `chat_send_message`. |
| `@all summarize open risks` | Broadcasts to all available session members. |

Choose the crown in the header to change the orchestrator. On mobile, open **Workspace actions** first. Before the first send, **Settings → Session** keeps the orchestrator, dispatch confirmation, approval mode, guidance and hop limit with the draft. Closing an unsent draft discards those choices.

Use `@orchestrator` to address the current coordinator and a handle such as `@claude` for an executor turn. **Reply** on a dispatched answer addresses its member and quotes the answer. Use distinct persona handles for independently addressable agents on the same harness.

After you address a member directly, the orchestrator reuses that member’s model and reasoning effort in the same chat. For example, if you run `@claude` with Opus and High, a later dispatch to `@claude` keeps both even if the orchestrator proposes Medium. Send another direct message with a different selection to change it. Editing that member’s model or effort in Session settings clears the remembered pair. Already proposed dispatches keep the settings shown on their cards.

When an unmentioned prompt reaches the **Orchestrator**, Meta-Harness supplies current subscription quota headroom, discovered model/effort catalogs, and top matches from **Project Memory** so the orchestrator can pick suitable harnesses, models, and reasoning efforts.

Turn on **Settings → Session → Confirm agent dispatch** to review the orchestrator's proposed assignments first. Choose **Confirm & Run** on the dispatch card to start them, or **Cancel** to decline. In an isolated Git session, parallel assignments can edit separate worktrees and contribute their changes to the same integration checkout.

In **Settings → Session**, use **This session** to choose **Use project check**, **Run a custom check**, or **Disable checks for this session**. The inherited option shows the current project command. A check such as `npm test` runs in the integration worktree after a successful integration. A failed check offers **Fix** in chat for that commit. Use **Save session settings** to apply edits or **Discard changes** to return to the saved settings.

Use **Project defaults** to set the default check and workspace backend for project sessions. Native Git uses a standard checkout. Virtual worktrees load files on demand and require FUSE on Linux, WinFsp on Windows, or FUSE-T on macOS. The backend selection applies the next time Meta-Harness prepares the worktree. Commit pending edits before changing it. A session that uses the project backend shows the inherited choice.

Copy-on-write seed directories can reuse dependencies or build caches such as `web/node_modules` when creating native worktrees. Enter one project-relative directory per line. Seeding requires filesystem support and applies to native worktrees only. SSH projects always use virtual worktrees.

After a failed or stopped turn, use **Resume** on the reply to continue with the saved task, attachments, and access scope. This also works for interrupted replies after a server restart when their saved state can be verified. A new user message supersedes earlier Resume actions in that chat. Dispatches awaiting your decision keep their **Confirm & Run** and cancel actions after restart.

Writable agents in container-hosted local Git worktrees commit into a private Git view during a turn. Meta-Harness publishes verified changes from a successful turn to the session branch. If **Resume** reports that it cannot verify an interrupted turn, keep copies of the checkout, private Git state, and any protected files or index records named in the error. Review those commits in a separate worktree before resetting or deleting the checkout. A detached service can keep running, with any later Git changes remaining in its private view.

### Following parallel work

When multiple agents take part in a request, open its **Parallel work** row for assignments, observed agent states, and links to replies and recorded outcomes. Check and integration failures stay visible alongside the agents’ replies. A Sketchboard plan shows its actual task count, assignees, and dependencies in the chat.

Use **Quiet** in the chat header on desktop, or in **Workspace actions** on mobile. Quiet folds adjacent routine updates in place and keeps tool steps available to expand. Questions, approvals, decisions, failures, final replies, and Stop remain accessible. The setting starts off and is saved in this browser.

### Setting a task mode

Select **Ask**, **Review**, or **Plan** in the composer to give that request read-only access. Choose **Build** in the same picker to allow edits under the chat's current permissions. Each chat keeps its own selection, which follows dispatches, handoffs, and resumes. Read-only tasks can still collaborate on the Sketchboard. In shared-folder chats, **Build** uses the shared project folder.

### Saving task guidance

Choose **Remember this** on a message to open editable guidance. Supply a topic and choose **This project** or **This chat**. Quick Sessions default to chat guidance. Open **Guidance** from the composer’s **More composer actions** menu to edit or remove saved entries and see which scope applies. Current task instructions take precedence over matching chat advice, and chat advice takes precedence over project advice. Requirements are carried across both scopes. Changes apply to future requests.

### Running a workflow

Open **Workflow** from **More composer actions** in the composer of an isolated Git group chat. Choose **Implement → Review → Test** or **Investigate → Explain**, then edit the task, step instructions and assignees. **Test** uses the check command in the preview. **Run workflow** saves those choices. Inspect progress and controls in the chat.

Implementation reviews use a distinct member. Personas on the same adapter share quota. A request for changes pauses the workflow. Choose **Fix and re-review** to send the findings back through implementation and review. The check and approval must match the current clean integration revision. Review & Promote shows unfinished workflow steps before you independently confirm promotion.

### Project instructions

Set **Read-only**, **Writable paths**, and **Read-only paths** in the global persona editor or a session member’s **Edit workspace access** panel. Enter one workspace-relative glob per line, such as `web/**`. Read-only paths override writable paths. A read-only persona works in the session’s integration checkout without creating an executor checkout.

Harnesses start from their assigned worktree or the shared workspace. Commit project instruction files so they are present in new worktrees. Codex and Antigravity CLI discover `AGENTS.md` in their workspace. Claude Code uses `CLAUDE.md`, which can import a shared file with `@AGENTS.md`. Personal instructions and installed tools follow the selected harness profile.

### Inter-Harness Collaboration & Activity Timelines

While working concurrently, harnesses collaborate through Meta-Harness's built-in switch:

- **Async Handoffs:** A harness can use `chat_send_message` to queue a follow-up turn, up to the session's hop limit. Mentions in an agent's final reply are displayed as text. Direct messages sent through the switch show a **To @handle** label. At the hop limit, the message is already posted. **View posted handoff** jumps to it. Choose **Continue** to run the queued work once, or **Stop** to cancel it. You do not need to relay the message. Agents see longer previews of recent handoffs and can retrieve the full text from chat when a preview is clipped.
- **Synchronous Consults (`Sync Consult`):** In isolated worktrees, an active harness can ask an idle peer a question mid-turn and receive the answer before continuing. The switch rejects deadlock cycles. Shared-folder chats use async handoffs.
- **Questions for you:** Agents can pause their turn to request a task decision. Answer the card in chat, decline it, or cancel it. Stop closes open questions for the session. Once resolved, the card closes and the outcome appears under **Question for you** in the turn's steps.
- **Trajectory inspection.** When an active harness reads a peer's recorded turn activity, the call appears in the reader's turn Steps.
- **Chronological replies:** An agent can post a progress update, another agent can reply, and the first agent can post its final result below that reply. Each part links to the same expandable turn steps. Tool calls, shell output, Codex image inspections, Sketchboard edits, and skills are shown in those steps. Completed agent replies also offer **Copy** (as Markdown), **Reply** (prefilling `@handle` in the composer), and **Fork from here** on Git-backed project chats.
- **Turn steps.** A collapsed active turn shows a short live summary. Expand the activity row to inspect recent steps. After a turn with recorded activity finishes, the row shows **Worked** and, when available, the elapsed time. Use **Load earlier steps** and **Latest steps** to move through the timeline. The session JSON export includes the complete recorded events.
- **Stop work.** Use **Stop** in the composer to cancel the active turns in the chat. To cancel one agent's turn, choose **Stop** beside that agent's live activity.

### Composer Controls & Slash Commands

Right-click selected chat text to copy it or choose **Quote in composer**. Each quote appears as a removable excerpt with its speaker's name. On send, quotes become blockquotes and their mentions and slash commands stay as reference text. Sessions, selected messages, the composer, text fields, and the terminal use the same themed menu. Switching sessions keeps each draft, including quotes and image attachments, for as long as the app remains open. The Windows title bar follows the selected theme.

On touch screens, hold chat text to use the browser’s selection controls. **Message options** on your message or an agent’s final reply opens the copy and quote actions. You can also hold an agent’s avatar to open those actions for a progress message. The **Workspace actions** menu includes **Open tabs** when multiple tabs are available. Settings opens full-height with a back button to return to its section list.

- **Atomic Pills:** `@mentions`, `/commands`, and `/skills` convert into indivisible pills (delete cleanly with a single `Backspace` or click `×`).
  - **Workflow pills** *(passed cleanly as directives)*: `/plan`, `/review`, `/test`, `/fix`
  - **Action pills** *(execute workspace actions immediately)*: `/compact` *(condense older chat context into working summary)*, `/diff`, `/shell`, `/sketchboard` *(or `/whiteboard`)*, `/btw` *(or `/side`)*, `/memory`, `/new`, `/archive`
  - **Skill pills** *(preload `SKILL.md` for that turn)*: Any enabled skill such as `/meta-harness-docs` appears in the `/` menu in a distinct skill color; harnesses can also discover and read enabled skills automatically during a turn.
- **Model & Reasoning Effort Selector:** Click the model chip at the bottom-left of the composer to override the model or reasoning effort for the active route—when addressing multiple agents (e.g., `@codex @claude`), each recipient gets its own tab. Explicit choices are remembered per chat and member in the current browser. Select the default options to follow the configured defaults again.
- **Spelling.** You can turn on **Check spelling in messages** under **Settings → Appearance → Composer**. The composer uses the browser or desktop spelling menu when this setting is on. Mention pills, slash commands, inline code, and technical fields keep spelling checks off.
- **Attachments.** Paste an image or use **Attach images or files**. A message can contain up to 12 PNG, JPEG, GIF, or WebP images of up to 5 MiB each and 12 other files of up to 20 MiB each. Other files have a combined limit of 40 MiB. You can send attachments on their own. Image input depends on the addressed harness.
- Start a message with `/compact` to summarize the conversation. Follow it with a task or an image to start the next turn from that summary. You can discuss or quote `/compact` elsewhere in a message.
- When an idle recipient’s context reaches 50% of its reported window, or 300,000 tokens without a reported window size, and its estimated prompt-cache lifetime has elapsed, the composer offers **Compact and send**, **Send without compacting**, and **Don’t ask again**. The regular send action still works. **Compact and send** uses the chat-wide `/compact` action before starting the requested ACP turn. It keeps a short chat summary and starts fresh agent context. The suggestion uses reported usage, so it clears when the latest report is small after a harness compacts its own context.
- **Approval Modes:**
  - **Require approval** allows workspace edits and asks before operations that require review.
  - **Approve for me** is the default for new chats and uses the harness's automatic review where available. Otherwise, the harness and broker approve routine local operations and can still ask for a decision.
  - **Full access** lets the harness edit files and use the network without routine prompts, subject to any provider or administrator restrictions.
  - The mode applies to each persona's next turn. Built-in Meta-Harness collaboration tools are approved automatically in every mode, subject to role and dispatch checks.
  - Use `Alt+A` to allow once or `Alt+R` to deny. The card disappears after the decision.
- **Context and quota.** Open the context ring to see window usage and token totals for each agent. Draft tokens are estimates. On mobile, the **…** workspace menu summarizes remaining subscription quota. Open **Usage and settings** for details.

---

## 3. Diff Review, Promotion, & In-App Previews

For a managed turn in the Linux container with Agent GitHub access enabled, ask the agent to publish a PR. The `git_publish_pr` tool accepts one commit (HEAD by default) or a list of workspace-relative paths, a base branch, a head branch, a title, a body, and an optional draft flag. It applies the selected change to the fetched GitHub base and records the PR link in chat. Choose a new head branch. The tool also accepts an existing branch at the exact commit it prepared so you can retry after an interrupted request. If preparing the change conflicts with the base, resolve the conflict before retrying. To push a prepared commit manually from a managed checkout, use `git push origin <commit>:refs/heads/<pr-branch>`.

Private worker commits use the agent’s identity by default. In **Settings → Session → Project defaults**, open **Advanced** and turn on **Use my Git author identity** to use the configured Git author for that project.

A failed Git handoff shows **What survived** with the commit Git could verify, staged, unstaged, and untracked file counts, and a recovery ref when available. Select **Interrupted Git work** in the report to inspect the retained state. Meta-Harness can checkpoint files left by the same agent’s failed turn when the checkout still matches. If the chat shows a skipped checkpoint, use **Checkpoint these changes** and confirm to save the current offer to the managed branch.

Use the chat’s **Interrupted Git work** action to inspect private commits from a cancelled or failed turn. The list is available during an active turn. Recovery actions become available after the chat is idle. An integration checkout that still matches the saved base and index can apply the retained work. **Save as branch** shows the branch name for confirmation and keeps the recovered commit for review. **Discard** removes the retained Git stage after confirmation. The live worktree files remain available. When a container executor switches to another local branch from a clean managed checkout, Meta-Harness can save its commits, staged changes, and uncommitted edits under `mh-recovered/` and restore the managed checkout. The turn completes with a warning and follows the usual integration policy for commits on the managed branch. The warning offers **Bring changes into session** or **Leave them out** for the separate recovered work. Both keep the recovery branch available for review. An older failed turn can offer **Restore session branch and resume**. Detached HEAD, unfinished operations, and checkouts with pre-existing edits may need manual recovery. Off-branch stages show their commits in **Interrupted Git work** and are exportable through the same recovery bundle. Archiving keeps pending stages with their original checkouts. Deleting a chat exports retained Git objects, index data and provenance into **Storage & Data → Advanced → Recovered workspaces**.

To recover a deleted turn from the host, open the saved `recovery.json` for the commit ID and object format. In a repository using that format, run `git index-pack --stdin --strict < /path/to/objects.pack` from a shell that supports input redirection. Then use `git branch recovered-turn <head>` with the recorded commit ID. The bundle’s index is saved separately. If the private stage could not be read by Git, the bundle keeps its raw stage files for manual inspection.

In **Project defaults → Advanced**, use **Suggest seed directories** to fill in copy-on-write candidates based on the local project’s manifests. Review the list before saving it. Linux container projects can set **Dependency cache sharing** to this project, explicitly share across opted-in projects, or choose per-agent isolation.


### Saved versions

Open **Saved versions** from the chat header, **Workspace actions** on a phone, or the chat’s sidebar menu. Isolated local Git chats, including Git-backed Quick Sessions, show saved integration revisions and commits from tracked-file saves. A reply can arrive before its files are integrated. Save interrupted edits through **Interrupted Git work** when a checkpoint is available.

- Select a revision and choose **Name version** to label it. **Try this version** opens an independent chat with those tracked files and fresh agent context. The new chat links back to the source and includes the task when recorded. **Fork chat (uses current files)** copies conversation history with the current checkout.
- **Undo this change** previews a recorded integration from its previous checkout revision, including all commits in a fast-forward. Individual Git entries can still be reversed when their history is clear. Older integrations without a recorded starting revision are available through **Try this version**. Confirm the preview while the session is idle and clean. Meta-Harness refuses a stale preview, later edits to the same paths, or history it cannot verify. Use **Try this version** in those cases. Local virtual workspaces support historical copies with native Git checkouts. Undo requires a native worktree.
- A reversal creates a commit in the session and runs configured checks. If a check fails, choose **Request fix** or **Undo reversal**. A previously promoted change can be reversed in the session when the saved revision and later paths still pass the same checks. Promotion and pushing are separate actions.
- The version timeline and copies cover tracked Git files. Chat history, ignored files, shared folders, external services, and the primary checkout stay outside these actions. Archived chats retain their saved versions. Deleting a chat removes its saved versions, and historical copies survive independently.

### Review & Promote Changes

After a merge or squash promotion, choose **Push** in the promotion notification, or use **Push to upstream** in the **Files** toolbar later. Set a remote upstream for the project branch first. The notification pushes the commit created by the promotion. If the checkout has moved, review it and push from **Files**.

When the session integration branch has changes, the header shows the net diff and **Review & Promote**. On narrow screens, look under **Workspace actions**.

![Diff Review and Promote](media/diff-review.png)

- Inspect individual files in the **Review & Promote** tab. Switch between unified and side-by-side views, mark files as viewed, or choose **Open in File Tab** to inspect the result. If the diff reaches its preview limit, review the full changes in the integration worktree before promoting.
- Check out the session’s original base branch in the project and commit or stash local changes before promoting. **Fast-Forward / Merge** preserves the session commits, **Squash Merge** combines the changes in a single commit, and **Apply Uncommitted Patch** leaves the changes unstaged for you to review and commit.
- Standalone Quick Sessions track their own integration history (`Review Diff`) without promoting to an external checkout.

### When another agent works directly on the base branch

Keep the Meta-Harness session open while the other agent works. **Review Changes** shows the session’s starting commit and the commit currently checked out in the project. The diff describes what the session changed since it started. If the other agent commits to the base branch, refresh the review to see the new target.

- If the primary checkout has staged or unstaged work, let the other agent finish, commit, or stash it. Promotion also waits for an in-progress merge or rebase.
- When the target is clean, promotion combines compatible changes with the current branch. A moved target after review, a rewritten baseline, a conflicting edit, or an ignored file that would be overwritten can block promotion. The dialog gives the reason. The session branch remains available for review and reconciliation.
- If Git reports a filesystem error partway through checkout, inspect `git status` and `git diff` in the primary checkout before retrying. An editor holding a file open on Windows can prevent Git from completing a multi-file update.

### Sandboxed HTML, Code, Image, & PDF Previews

Click a workspace file link in a harness message to open it in a preview tab.

![The dashboard preview shows HTTP 503 after simulating a cache outage](media/file-preview.png)

- **HTML & Static Web Apps:** Served through short-lived scoped grants in a sandboxed iframe. Use **View source** to inspect the code.
- **Markdown:** Open a Markdown file to read its rendered content. **View source** opens the same file in Monaco.
- **Running demos in Docker.** When `MH_PORT_PREVIEW_PORTS` is enabled, localhost links in chat open as authenticated, sandboxed workspace tabs. If a demo is unavailable, restart its server on the indicated port and retry the preview. The preview shows the listening checkout, commit, and any known difference from the integration checkout. It labels servers running outside the managed checkout and shows an unknown owner when attribution fails. A page missing from a running demo still uses the demo's own error response. [Preview a demo running in the container](REMOTE.md#preview-a-demo-running-in-the-container)
- **Source code, images, and PDFs.** Source opens in a syntax-highlighted viewer. Images and PDFs open in their own viewers.

### Browse and edit files

Open **Files** in the sidebar to browse the selected workspace. Press `Ctrl+P` or `Cmd+P` for **Quick Open** when you know part of the name. With an active chat, these controls show that session's files. With a local project selected and no active chat, they show the project checkout in read-only mode. Start a chat to browse an SSH project's files. **Pull from upstream** sits beside **Refresh files** for local Git projects.

Right-click an entry for actions such as **Open**, **Download**, and **Copy relative path**. In a local session, you can also create files or folders, rename entries, and delete files or empty folders. These operations make working-tree changes.

Open a text or HTML file from an active workspace and choose **Edit file** where workspace editing is available. Choose **Save** to apply it or **Discard** to leave the last saved contents in place. Saving a tracked file in a clean isolated Git workspace creates an integration checkpoint. If the file changed on disk while you edited it, choose **Reload file** or review your draft before choosing **Overwrite**. Auto-save is opt-in under **Settings → Appearance → Code Editor**.

---

## 4. Built-In Multi-Tab Terminal

Open a **Shell** tab from the chat header or enter `/shell` in the composer. Press `Ctrl` + backtick (`Cmd` + backtick on macOS) to switch between the shell and its chat. On wide screens, use **Split** to keep Web Shell docked beside the conversation.

![Web Shell showing the session integration branch](media/terminal.png)

- **Interactive shell.** Native Windows shells prefer PowerShell and fall back to Command Prompt. On macOS and Linux, the app uses `$SHELL` when it resolves to an executable and `/bin/sh` otherwise. SSH workspaces open the shell on the SSH host. The shell and its scrollback stay live when you switch tabs. Closing the shell tab ends its terminals.
- **Reconnection & Clipboard:** Web shells send heartbeats and can reconnect to the same live session for up to two minutes after a brief network interruption, replaying up to 512 KiB of missed output (use **Reconnect** to start a new shell after expiry or exit). Copy and Paste controls sit alongside standard terminal keyboard shortcuts.
- **Terminal locations.** Click `+` in the terminal toolbar and choose **Integration**, an individual **@member** worktree, or **Project checkout** to work in the project's primary folder. For SSH projects, **Project checkout** opens the primary repository on the SSH host. In shared-folder chats, **Workspace** already opens the project folder.
- **Closing a workspace.** Archive and delete end its shells, including shells still open in another browser or waiting to reconnect. Removing a member ends that member's shells. Save interactive work first. If a shell cannot finish shutting down, retry cleanup after it exits.
- **Terminal keys:** The keyboard button shares the unified toolbar with tabs, Copy, and Paste. On desktop, it opens shortcuts for the OS running the shell. On touch devices, it toggles the in-app keyboard, with special keys and shortcuts in its top strip. Tap the terminal to open the keyboard while a shell is connected.

---

## 5. Project Memory & Sketchboards

### Project Memory

Open **Memory** in the top header (or type `/memory`) to view and curate project-wide knowledge stored locally for the project:

![Project Memory with a completed job and a pinned architecture fact](media/memory.png)

- **Recent Jobs ("Who Did What"):** Automatically summarizes completed turns across sessions, including the responsible harness, model, touched modules, and outcome. Pin important entries to keep them prioritized.
- **Pinned Architecture & Rules:** Record durable team conventions, ownership notes, or API contracts. Use **Edit fact** to update a note in place or delete it when it no longer applies. Agents can revise their own and other agent-authored facts using the current revision. Search covers both current facts and historical jobs.

### Sketchboard

Open **Sketchboard** in the top header or type `/sketchboard`. Project chats share their project's boards, and Quick Sessions have their own boards.

![Sketchboard with notes for the normal and outage responses connected to a completed rollout checklist](media/sketchboard.png)

- **Workspace view:** Sketchboard opens in a full tab. On wide screens, use **Split** to keep it beside the chat. **Return to chat** takes you back to the conversation.
- **Rich visual cards & connections:** Pan and zoom across an infinite canvas with Markdown notes, interactive task checklists (with `@member` assignees), clickable file/line code references, Mermaid diagrams, group frames, and labeled connectors. Click a code reference card to jump straight to that file preview.
- **Live agent collaboration & lock protection:** Agents can use the board during their turns. Open a turn's **Steps** to see clickable board updates. Cards you create or edit are protected from agent overwrites and deletion.
- **Editing and sharing:** Right-click or touch and hold the canvas, a card, or a connection for editing actions. Drag a card by its header to move it. Drag an edge port onto another card to connect them. Pinch the canvas with two fingers to zoom. The last active board in a project or Quick Session stays available. The Mermaid editor includes controls for adding flowchart nodes and connections. Quote a board or card to insert a linked pill into the composer.
- **History, export, & promotion:** Review what each revision changed and restore an earlier snapshot. Export a board as Markdown or JSON, or promote a project board card into **Project Memory** as a pinned fact.

---

### Run a Sketchboard plan

Enable **Run Sketchboard cards as a plan** in **Settings → Application → Experimental**. In an isolated group chat, open a Sketchboard and choose **Preview plan**. Select a group or individual cards. A directed arrow from one task to another makes the second task wait for the first. The preview shows the order, estimated input tokens, and hop budget. Choose an assignee for a card or leave it on **Automatic**, then select **Run plan** to authorize the listed tasks.

Independent tasks can run in parallel. A dependent task waits for its prerequisites to reach the session integration branch. Check the task status and expand **Steps** to inspect its work. Retry or skip a failed task, or choose **Cancel plan** to stop the run. A run interrupted by a backend restart needs confirmation through **Resume plan**.

Open **Review & Promote** to apply the combined changes to the project checkout.


## 6. Settings, Separate Profiles, Global Personas, & Backups

Open **Usage and settings → Settings** in the bottom-left sidebar. The menu also displays subscription usage previews and **Log out** in remote deployments.

Settings groups controls under **Workspace**, **Integrations**, and **Application**. On a narrow screen, choose a section from the list and use **Back** to return. When an action can discard changes, a confirmation dialog describes what will happen. The cancel button has initial focus on destructive actions.

- **Session:** Reassign the session **Orchestrator**, manage active member models/personas, adjust approval policy, choose **Direct guidance** behavior, tune **Agent hop limit** (`2–32`, default 12, or **Unlimited hops** for long-running chains that never pause for confirmation; use **Stop** to end them), prune saved command allow-rules, and configure **This session** vs. **Project defaults** (post-merge check commands, **Workspace backend**, and native copy-on-write seed directories).
- **Harnesses & Models:**
  - Inspect CLI availability and live subscription usage windows. **Settings → About → Updates → Check all CLIs and ACP wrappers** shows installed and published versions for the vendor CLI and, for Codex and Claude Code, its ACP wrapper. A check reads the selected package manifest without installing it. Missing metadata appears as unavailable. Native installations offer **Upgrade CLI** and **Update ACP wrapper** where supported. Updating a wrapper that supplies the Codex CLI also updates that CLI. Wait for active turns to finish. Custom launchers without a supported update path stay read-only. Docker updates its bundled programs when the host replaces the image, and keeps signed-out harnesses out of group chat and routing while preserving their member settings and history for when they sign in again.
  - Set adapter-level **Default model** and **Default reasoning effort**. If the live list is unavailable, use the built-in choices or choose **Retry**. In a self-hosted container, workers have an app-managed home for tools and use the selected profile for sign-in. Keep project, profile, and app data paths outside the shared system temp directories.
  - **Profiles.** Docker stores one managed profile per built-in harness. Choose **Sign in** to connect an account. On native installations, click **Sign in to separate profile** to isolate a harness account directory. Codex offers **Sign in with browser** and **Use device code**. Choose **Switch account…** to sign in with another account. Codex and Claude Code offer a confirmed **Sign out** action for the active profile. Switch profiles with **Use default CLI profile** or **Use saved separate profile**, or configure `profile_dir` in `harnesses.toml`.
  - **Claude Code:** Meta-Harness asks Claude Code to renew expiring access before a turn, even with live usage checks off. Refreshing usage can also renew expired access. If the usage meter is unavailable, try a turn before repeating sign-in. If Claude Code still requests sign-in, check the selected profile and its connection. Claude usage checks share a five-minute cache. If Anthropic limits usage checks, the meter shows when checks can resume. Manual refresh respects this pause. You can still send Claude messages.
  - **Antigravity:** If the harness asks for authentication, open Harnesses settings and choose to sign in when ready. Open the Google link for that attempt and submit its code or full callback URL. The quota meter checks the selected profile. If the shared CLI requests sign-in, open `agy` in your terminal and sign in there, then refresh usage. For a separate profile, use its sign-in control in Settings. **Check shared CLI usage** queries the ordinary CLI profile separately. A failed probe shows its reason. [Antigravity CLI commands](https://antigravity.google/docs/cli/reference)
  - **Advanced · Harness configuration:** For supported CLIs, view and edit the active profile’s native configuration file directly in Meta-Harness. Review settings that can start commands or change permissions. Files edited here are included in Settings backups for the active profiles and may contain credentials.
- **Personas:** Define reusable specialist handles (e.g., `@codex-reviewer`) with custom instructions, adapter binding, and default model and effort. New sessions automatically include templates whose harness is installed, or click **Add to session** for an active chat.
- **Skills:** Enable/disable installed skills, inspect the versioned, read-only **Meta-Harness Docs** (`/meta-harness-docs`) guide, edit custom `SKILL.md` and `references/` files, or install additional `SKILL.md` bundles via **Install Folder…**, **Install from Git URL**, or **New Custom Skill**. The desktop app uses the system folder picker for **Install Folder…**. Repo-local `.agents/skills/` bundles are also discovered automatically.
  - When Meta-Harness replaces the installed guide with the bundled version, it saves the previous files under `<MH_DATA_DIR>/skills/.meta-harness-docs-backup-*/meta-harness-docs/` and retains the enabled setting.
  - **Git skill updates:** Use **Check for updates** on a Git-installed skill. Review any local-edit notice before applying an update, which replaces that skill’s files and preserves its enabled setting.
- **GitHub:** Sign in via GitHub CLI for **Clone repository**, optionally configure Git HTTPS credentials (`gh auth setup-git`), and (in Docker) manage the opt-in **Allow container agents to use GitHub** switch. [Connect GitHub](#connect-github)
- **Network:** Shows the current route, detected **Egress timezone** (when proxied), and a **Check now** button for an explicit proxy. Meta-Harness checks the proxy at startup and every minute by requesting HTTP 204 from `https://www.gstatic.com/generate_204`. On native desktop and CLI installs, a failed check falls back to direct connections (**Proxy not used**) unless fail-closed mode is enabled; remote Docker containers default to fail-closed automatically when an outbound proxy is configured (**Proxy active (fail-closed)** or **Proxy unreachable (fail-closed)**). When proxied, Meta-Harness aligns agent timezones with the proxy's egress region instead of using your browser's timezone. The desktop app validates and applies proxy changes immediately; standalone CLI uses `--proxy`, and Docker Compose supports outbound proxy, timezone, and egress-sidecar options ([Provider access and egress isolation](REMOTE.md#provider-access-from-the-container)).
  - **Browser to Meta-Harness** *(browser UI)*: Click **Test connection** to measure median round-trip latency between the browser and the server.
  - **Service latency:** Measures the time to response headers for ChatGPT, Gemini, and Claude from the server's current route. It reports the HTTP status of each public website response. **Measure latency** refreshes the readings.
  - New network requests and subprocesses follow the current route. ACP harnesses switch on their next turn. A running turn or an open shell keeps its launch environment.
- **Authentication** *(remote container)*: Enroll, name, or remove WebAuthn passkeys for the current HTTPS origin, inspect and **Revoke** **Signed-in devices**, or **Log out** of the current browser session. [Pairing, passkeys and logout](REMOTE.md#pairing-passkeys-and-logout)
- **Packages** *(remote container)*: Search and install approved conda-forge command-line tools (24 preconfigured developer tools by default) via Pixi into the persistent container volume. [Install development tools](REMOTE.md#install-development-tools)
- **Appearance.** Choose **Obsidian Studio** (default), **Tokyo Night**, **Catppuccin Mocha**, or **Paper Daylight**. **Follow System** uses Paper Daylight in light mode and lets you choose the dark theme. Under **Code Editor**, adjust the font size used by the workspace editor and diff viewer, or enable **Auto-save edited files**.
- **Background tasks:** Under **Harnesses & Models**, choose whether to save project memory automatically. Open **Advanced** to change the models and effort levels used for session titles, memory curation, and message routing.
- **Notifications:** Turn on **This browser** or **This desktop app** for approval requests and turn results while away from the chat. Each card has a **Send test** action. HTTPS container deployments also offer **Mobile push** with separate settings for chat alerts and scheduled jobs.
- **Storage & Data:**
  - Open **Advanced → Harness conversations** to review each harness’s conversation count and any storage size it reports. You can also choose **Manage** under the harness’s **Advanced** section in **Harnesses & Models**. On mobile, the manager opens as a scrollable bottom sheet. Review the selected conversations in the confirmation dialog before deleting. Outside history can be displayed on the default profile and stays protected.
  - View itemized disk usage across the session database (including upgrade backups), active project worktrees, Quick Sessions, archived sessions, blob cache, and orphan caches.
  - Review or discard **Private session recovery bundles**, and run **Clear Caches & Orphans** or **Delete Archived Sessions**.
  - **Settings backup:** Export/import versioned JSON containing your theme, harness model defaults, quota preferences, global personas, and active-profile harness configuration files edited in Meta-Harness *(store backups privately, as edited harness configs may contain credentials)*.
- **About.** Find the app version, short build revision, repository link, diagnostics export, and licenses. The macOS app also offers an update check. Choose **View shortcuts** or press `?` outside an input to see keyboard shortcuts. The command palette also has a **Keyboard shortcuts** action.

### Session settings

![Session settings showing direct guidance, the six-hop limit, and the selected approval mode](media/session-settings.png)

### Run a Sketchboard plan

Enable **Run Sketchboard cards as a plan** under **Settings → Application → Experimental**. Choose a group or a task card and select **Run as plan**. Review the numbered tasks and their assignees before running. The canvas shows each task’s progress, and the card menu offers retry, skip, and reassignment when a task needs attention. Use **Fit to content** to restore automatic sizing after resizing a card.

### Review project memory

Open **Memory** to browse completed jobs, accepted facts, and suggested facts. Accept, edit, or dismiss an agent’s suggestion in **Suggested**. To periodically consolidate exact duplicates and stale unpinned job entries, create a scheduled job and choose **Memory tidy** under **Who runs it?**.

### Update a session from its base branch

When the base branch advances, the chat shows the new commits. Choose **View commits** to inspect them and **Update session** to confirm. Git fast-forwards a session where possible and merges when the session has commits of its own. Dirty agent worktrees wait until they can update safely. Review & Promote uses the updated base so it shows the session’s changes.

Under **Settings → Session → Project defaults → Advanced options**, turn on **Keep idle sessions up to date** to fast-forward clean sessions without their own commits. You can also review multiple open sessions after pulling from upstream in **Files**.

### Background work inside a chat

Interactive turns usually wait up to two seconds after the first reply. Main-session or linked subagent updates during that grace period activate the full quiet window, including for Antigravity. If no tool or reported task is keeping the turn open, output that starts after more than two seconds of silence is lost. When background work is detected, the chat shows **Waiting for background work**. Late replies and chat actions during the window stay with that turn, and Git integration waits until the turn ends. When late activity or a background task is detected, the quiet window defaults to 20 seconds. Set it to zero in the server configuration to disable the quiet window. If Claude cannot confirm completion after one follow-up prompt, Meta-Harness ends the wait with a notice and preserves interrupted edits where available. Use **Stop** to cancel. Stopping a background wait or reaching its time limit closes the member’s worker scope so detached writers cannot keep changing the checkout. A timeout reports the limit and retains partial edits through interrupted-work recovery where available.

### Schedule a background job

In a Git project, open **Settings → Jobs → New job**. Enter the instruction and choose **Once** with a date and time in your local time zone, or select a recurring schedule. A one-off schedule disables itself when its single run is queued. **Advanced** holds custom schedules, time zones for recurring jobs, quota reserves, the draft pull request option, and **Max run time** (120 minutes by default). A queued run that misses its catch-up window is skipped. In the composer, you can also enter `/schedule weekdays 09:00 @codex` or `/schedule weekly mon,wed 03:00 @codex` followed by the instruction. The desktop and native CLI run jobs while Meta-Harness is open.

Ask an agent to follow up in the current chat, for example “Check this again in 20 minutes.” The agent can use `job_create` to wake itself even after its ACP process hibernates. A same-chat self follow-up within 24 hours can be scheduled directly, with up to three pending per member. It uses the chat’s current approval mode. The agent requests approval if the routing chain has used its hop allowance.

Recurring jobs and jobs that open another chat require your approval when proposed by an agent. Choose **Enable job** or **Discard** on the proposal card. Significant edits and immediate runs also require your approval. Use **Run now** on a recurring job or edit the date and time to reschedule a one-off.

Background jobs open a group chat from the current base branch. Same-chat follow-ups appear in the originating chat and resume the same member there. **View history** lets you cancel pending or active runs and open the associated chat. For a separate job chat, use **Review & Promote**, then mark the run reviewed to allow the next scheduled run. Opt in to draft pull requests from a local GitHub HTTPS checkout after signing in to GitHub CLI.

On an HTTPS Docker deployment, turn on **Mobile push** under **Settings → Notifications** on each device. On iPhone or iPad, use **Share → Add to Home Screen**, then open the installed app and enable push there. Home Screen Web Push requires iOS or iPadOS 16.4 or later. [WebKit setup and availability](https://webkit.org/blog/13878/web-push-for-web-apps-on-ios-and-ipados/)

New devices receive waiting and failure alerts by default. Enable **Ready to review** or **Finished replies** separately. Finished replies alert you once after all agents and handoffs for your request finish. A newer reply alert replaces the previous one for that chat. Existing scheduled-job subscriptions keep their preferences and can turn on **Chat alerts** separately. Quiet hours use the device time zone selected when saving them. Finished reply alerts are skipped during quiet hours. When quiet hours end, one catch-up alert can point to work that still needs you. Questions resolved or snoozed elsewhere do not trigger catch-up during their snooze.

Push previews show the event type. Tap a notification and choose **Open** to reach the current chat card or diff. If the device login that received the alert has expired, sign in and find the request in **Inbox**. For alerts about work that needs attention, **Snooze 1h** also works from the authenticated alert dialog on devices without push action buttons.

### Recovering paused chat work

After upgrading, new interactive turns pause when they hit a subscription limit, including dispatched turns in existing chats. Open **Inbox → Follow-up** or the original chat to see the affected quota pool, its reset if known, and the saved work and remaining steps. For expired access, choose **Sign in** to open harness settings.

**Wait** keeps the task paused. Turn on **Resume when available** to authorize one attempt while the backend is running. Review any recorded actions shown in the wait dialog before saving. The wait defaults to 24 hours and can be edited or stopped. A quota reset by itself doesn't start the task. The backend needs a fresh verified observation of usable quota, and some providers can supply that only after a normal quota refresh. If the wait expires, the task remains in Inbox. Review the task again after a restart, changed instructions, permissions, sign-in, or checkout.

Use **Resume** to review the evidence and continue with the same agent. **Hand off** shows eligible agents, quota, context, access, and the exact revision before confirmation. Inspect or integrate unrecovered private Git work before transferring a task. The new agent keeps the original restrictions and continues in the same chat.

For a chat that should switch agents automatically, enable **Hand off automatically on rate limit** in Session settings. The switch starts off. An automatic handoff requires verified read-only activity, usable quota in a different pool, and a matching clean revision. Possible side effects require review. It counts against the request's hop limit and doesn't trigger another automatic handoff. Use **Stop** on the handoff notice to cancel queued or active work.

### Sharing a diagnostics report

Use **Settings → About → Report a problem** to open a GitHub bug report with the app version, platform, deployment mode, and available built-in CLI versions. Review the form before submitting it. For a vulnerability, use the repository’s [private reporting form](https://github.com/pan2013e/meta-harness/security/advisories/new).

Choose **Usage and settings → Settings → About → Export diagnostics** to save `meta-harness-diagnostics.json`. The report includes platform and version details, Git and harness availability, driver and proxy status, memory and storage counts, and recent operational events. The backend keeps up to 500 of these events in memory. Restarting clears that history.

Review the file before attaching it to an issue. The app does not upload it. The report excludes conversation text, raw logs, paths, hostnames, and credentials. A settings export or a database backup can contain sensitive records. Keep those files private.

If a storage scan takes too long, the report can omit storage figures so you can still download the other diagnostics. An inconclusive Git check can mean the executable was slow to respond. Use **Re-check** to run the probe again.

### Database upgrade backups

Before upgrading an existing database schema, Meta-Harness creates a self-contained SQLite snapshot in the `backups` directory beside the database. It includes committed changes that are still in SQLite's write-ahead log. Creating a fresh database or restarting at the current schema does not trigger a backup.

Keep these files private. They can contain conversations, project paths, and authentication records. The app keeps the current upgrade snapshot and up to four earlier verified snapshots for that database. **Storage & Data** counts them with the database, and clearing caches leaves them alone. Allow enough free space for a snapshot before upgrading.

Each snapshot name includes the original and target schema versions and a UTC timestamp. Leave the matching hidden receipt in place so the app can recognize and rotate its own snapshots. You only need the `.sqlite` file for recovery. Copies made elsewhere remain yours to manage.

If the app cannot create and verify the snapshot, it stops before migrating. Check disk space, hard-link support on the database filesystem, and permissions. On Unix, the app creates the backup directory with mode `0700` and snapshot files with mode `0600`. The default database filename is `meta-harness.db` in the app data directory.

To recover, stop the app and backend first. Move the current database and its matching `-wal`, `-shm`, and `-journal` files, if present, aside together. Copy the snapshot to the original database path and start a compatible app version. Check the restored history and review signed-in devices before reopening remote access. A newer app may migrate the restored copy again.

These snapshots cover the database only. Keep separate backups of repositories, unpromoted work, configuration, and provider profiles. A settings export alone cannot restore session history.

### Disk use in large repositories

Each active Git session checks out one integration copy of the tracked files. An executor gets a separate checkout when it first needs one. The checkouts share the repository’s Git object database. Their working files and any dependencies or build outputs created inside them occupy additional disk space. Archive idle sessions to reclaim the managed checkouts while retaining the transcript and branches.

**Settings → Storage & Data → Recalculate** totals logical file sizes in the managed workspace directories. Files in your original project and its shared Git object store are outside these totals. For a managed Quick Session, its own repository is inside the workspace and is included. Filesystem compression, hard links, and allocation overhead can make the OS’s free-space change differ from this estimate.

**Build outputs** shows Git-ignored artifacts in common build directories of local native worktrees. Clean one worktree from the breakdown or use **Clean build outputs** for all listed worktrees. Cleanup waits for workspace access and stops idle agent services after confirmation. It keeps tracked files, ordinary untracked files, and other ignored directories.

**Private session recovery bundles** lists copies preserved from ignored files or a virtual worktree overlay. Review the saved path and its `recovery.json` before choosing **Discard** for a bundle. Cache cleanup keeps the bundles and reports both the space it reclaimed and the cache space still in use.

Chat loads changed-file and line totals first. Opening diff review requests up to 256 KiB of patch text along with the complete totals. A partial diff notice means there are additional changes to inspect in the integration checkout.

---

## 7. CLI Flags, Environment Overrides, & Remote Access

Launch Meta-Harness as a standard user. The app refuses Unix root and elevated Windows launches.

```sh
meta-harness [OPTIONS]
meta-harness serve [OPTIONS]
```

| Flag / Env Var | Description | Default |
| :--- | :--- | :--- |
| `--bind <ADDR:PORT>` | Listen on this address for web and terminal traffic (non-loopback binds require the isolated Linux remote container with TLS) | `127.0.0.1:4410` |
| `--tls-cert <PATH>`, `--tls-key <PATH>` | PEM certificate chain and private key for HTTPS | Required for a non-loopback bind inside the remote container |
| `--auth-token <TOKEN>` | Require pairing with a supplied token (24–256 printable ASCII characters without spaces) | Generated access token. The native CLI issues a single-use browser sign-in link |
| `--no-open` | Do not automatically launch a browser tab | Opens on loopback |
| `--no-tray` | Run in the foreground without system tray / menu bar icon | Tray enabled on Windows/macOS releases |
| `--config <PATH>` | Path to `harnesses.toml` configuration | Auto-discovered |
| `--proxy <URL>` | Outbound proxy for the server and its child processes. Failed checks switch to direct routing and successful checks restore the proxy. | Startup proxy environment or Windows manual proxy |
| `--data-dir <PATH>` | Override session database & app data directory | OS app-data dir |
| `--max-backend-memory-mib <MIB>` / `MH_MAX_BACKEND_MEMORY_MIB` | Optional backend resident memory guard in MiB (CLI flag takes precedence; backend exits if exceeded) | Disabled |
| `MH_CONFIG_DIR`, `MH_DATA_DIR`, `MH_WORKSPACE_DIR` | Override config, data, and Quick Session directories | OS standard dirs / `~/.meta-harness/workspaces` |
| `MH_PERSIST_PAIRING_TOKEN`, `MH_TRUSTED_PROXIES`, `MH_OUTBOUND_PROXY`, `MH_OUTBOUND_PROXY_FAIL_CLOSED`, `MH_PROMPT_TIME_ZONE`, `MH_PROXY_TIMEZONE_PROBE`, `MH_PORT_PREVIEW_PORTS`, `MH_PACKAGE_ALLOWLIST` | Docker remote container options for persisted pairing tokens, proxy CIDR trust, outbound proxy, fail-closed enforcement, prompt timezone policy (`auto`, `none`, or IANA zone), proxy timezone probing (`0` to disable), demo port previews, and custom package allowlists | Unset / defaults ([Remote deployment](REMOTE.md)) |
| `MH_ALLOW_REMOTE_SSH=1` | Allows the container to open SSH workspaces with its OpenSSH identity and verified host keys | Disabled |

The native app serves local clients. Use the isolated container for public or LAN access. The container requires HTTPS and authentication and uses a separate workspace and profile volume. Pair with the token printed in the container log or sign in with an enrolled passkey at the public HTTPS hostname. Remote browser sessions expire within 24 hours, or after 30 days when **Remember this device** is selected on HTTPS. **Workspace → Log out** (or **Settings → Authentication → Log out**) revokes the current browser session and closes its chat and terminal connections. API clients can send a bearer token over HTTPS. [Remote deployment and migration](REMOTE.md)

> [!WARNING]
> A remote Docker deployment is a **single-owner workspace**, not a multi-tenant service: every signed-in browser or bearer token has shell, workspace, and container runtime access (including signed-in harness credentials). Native desktop/CLI runs directly under your host OS user without Landlock worker isolation or network-enforced egress; use Docker (`compose.egress.yaml` / `compose.egress-mihomo.yaml`) for kernel-enforced filesystem, environment, and network/IP isolation. See [Deployment modes and security hardening](REMOTE.md#deployment-modes-and-security-hardening) and the [Web security audit](SECURITY-AUDIT.md).

For example, `meta-harness serve --proxy http://127.0.0.1:7890` configures outbound connections from the machine running the server. Browsers opening the web UI use their own network settings.

### Configure a harness

For the standalone server, pass `--config path/to/harnesses.toml` to select a file. Otherwise the server checks `configs/harnesses.local.toml` in its working directory, then `harnesses.toml` in the app config directory. Restart the server or desktop app after editing the file.

On native installations, override the settings you need for a built-in harness. This example gives Codex a separate profile directory and optionally pins an adapter-specific outbound proxy, timezone, and locale:

```toml
[adapters.codex]
profile_dir = "profiles/codex"
# outbound_proxy = "socks5h://egress-proxy:7892"
# timezone = "America/Los_Angeles"
# locale = "en_US.UTF-8"
```

Relative profile directories are resolved under the app data directory. Open **Settings → Harnesses & Models** to check discovery. To create a specialist that uses an existing harness and shares its quota, use **Settings → Global Personas**. [Full configuration example](../configs/harnesses.example.toml)

Under `[git]`, `isolation_mode = "shared_cwd"` selects shared-folder editing for new sessions. The default is `"worktree_per_member"` for Git projects. In isolated sessions, `auto_merge_clean_turns = false` keeps executor commits on their own branches for manual integration. The turn reports the branch to review.

### Shell and file actions on phones

Open **Workspace actions** in the header for controls such as diff review, Shell, and Sketchboard. The composer keeps the model, attachments, and Send on its main row. Open **Composer options** for approval mode, subscription, and context. Enter inserts a newline on a touch keyboard. In an installed iOS web app, export and download actions prepare a file in the workspace. Tap **Share file** and choose **Save to Files**.

In Docker web shells, the Bash prompt shows `Integration`, `@member` or `Workspace` followed by the current subdirectory. `pwd` and shell-tab directory reporting retain the full path. At the container’s Bash prompt, ordinary typing appears immediately while the server echoes it. Completion, history, password entry and full-screen programs use the regular terminal input path.

### Updates and removal

- **Windows desktop.** The Microsoft Store manages updates. Remove the app in **Settings → Apps → Installed apps**. To move from an older EXE installation to the Store build, install the Store package.
- **macOS desktop.** Open **Settings → About → Check for updates**. **Update and quit** automatically tries a smaller download when the previous installer is cached and a matching delta is available. Otherwise it downloads a full installer. It verifies the disk image and opens it. Drag the app into Applications to replace the existing copy. To uninstall, quit the app and move it to the Trash.
- **Docker deployment.** Update the image tag and recreate the services with Docker Compose. [Container updates](REMOTE.md#update-a-deployment)
- **Standalone binary built from source.** Build the desired tag and run the new binary with `install`, then restart. Use `meta-harness uninstall` to remove the installed copy. If you supplied `--bin-dir` during installation, supply the same directory for removal.

Removing the application keeps the session database, profiles, and settings. By default, config and data live under `meta-harness` in the OS config and local data directories. On Windows these are `%APPDATA%` and `%LOCALAPPDATA%`. On macOS both use `~/Library/Application Support`. On Linux they follow XDG conventions, normally `~/.config` and `~/.local/share`. Use **Settings → Storage & Data** to inspect workspace usage.
