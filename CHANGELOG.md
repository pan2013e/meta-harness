# Changelog

## Unreleased

### Added

- Recover a stopped container Hub with a one-use link for passkey registration. Keep previous credentials inactive at the recovered address. Re-enabling pairing requires a separate offline command.

- Group helper replies with the turn that asked for them. Keep requests for attention and fallback results visible, with one expandable activity line on phones.
- Let consults and interactive read-only side chats inspect a bounded page of workspace text through the existing broker without starting a shell. Keep the Codex sandbox enabled.

- Queue a single report when the last helper finishes. Preserve the caller's access limits, spend one hop and suppress the report after Stop.

### Maintenance

- Check the sign-in status response at the temporary Hub's own address during recovery.

- Enforce the stored passkey-only policy across sign-in, verification, authenticated requests and preview grants. End old browser and bearer access and invalidate outstanding passkey requests on activation.

- Prepare the Hub sign-in checks against the reviewed-origin storage and current browser fixes.
- Store the reviewed Hub address and sign-in generation. Check the passkey list and revoke remembered logins in a single transaction when locking the Hub. Existing installations keep their login settings.

- Record assignments that could not start and settle the caller after a declined dispatch. Link clipped helper results to the turn that wrote the final report.

- Save pending recipients with their messages and claim each one when its helper starts. Preserve unconfirmed cards and mark interrupted work on restart.
- Name the requesting agents in helper briefs and keep helper replies out of other agents' automatic updates. Keep direct calls and single-agent routing addressed to the user.
- Preserve the calling turn on dispatch cards and link sequential and parallel assignments after confirmation, including after restart.
- Keep a separate handoff record for each message when a busy peer handles several messages together.
- Record the caller, helper and outcome of each consultation in its request, including interrupted turns. Keep full answers separate from the compact trajectory summary.
- Group request reservations, hop checks and Continue in the switch router.
- Keep pending peer handoff selection and recovery beside the peer message handler.

- Keep the switch tool catalog and per-turn visibility checks in dedicated modules. The available tools and permissions are unchanged.
- Record the reviewed HTTPS origin as the only sign-in address for passkey-only mode in the Hub design.

- Use one pairing-token check for API access, browser sign-in and proof of identity. Keep native launch codes limited to sign-in.

- Group pairing and native launch codes in the authentication module and cover the three uses of a pairing token on a temporary Hub.

- Keep browser pairing, passkey and remembered-device integration tests together for the Hub sign-in changes.

- Reuse the Windows fixture dependency cache in the subsequent Rust checks. Keep the same compiler, test suite and warnings policy.

- Keep Git publication preparation and journal creation together in the worktree broker.
- Check the integrated commit as well as the checkout in the late background tool test. Git can write the file before the branch advances.
- Check the Git merge notice against the integration checkout before reading the project memory entry in the browser test.
- Verify the completed schedule edit before checking persisted settings, so a queued edit cannot be mistaken for a completed one.
- Wait for the matching session check before scanning Git in the inbox browser test, and verify that its revision matches the checked commit.
- Split the Windows browser inventory across three shards in normal CI and nine in full runs. Preserve the tests assigned to every platform.
- Trial one browser worker per Windows CI runner to reduce contention. Keep two workers locally and on other platforms.
- Keep folder listing and its workspace boundary checks together in one route module.

### Fixed

- Keep the original request budget and Stop state across runtime cleanup and restarts. Save a plan dispatch or scheduled follow-up and its hop together.
- Keep queued peer handoffs with different access limits in separate turns, even when they share a request and recipient.
- Load Git markers when opening Files while the chat header is still loading. Reuse an active review and avoid a full review for a known clean checkout.
- Show the returning chat's unsaved diff while its Git review loads. Keep the draft read-only until the file list arrives.
- Serialize publication of a background Git check result with workspace saves, commits and discards. Keep the active-turn and file fingerprint checks in place.
- Give abandoned workspace checkpoints one owner for Git pack cleanup. A background release could race the removal of the temporary stage on Windows.
- Run folder and drive enumeration on the blocking thread pool so a slow volume does not hold up other requests.
- Share an in-flight Git review when a workspace edit reports the same commit in the branch event and the save response. Other revisions and manual refreshes still read the current checkout.
- Use the checked revision in the inbox browser test without repeating three Git scans.
- Check the background turn and Git integration together before reading the checkout. The Stop button can disappear while Git is still working.
- Launch the Linux worker environment check from the compiled test fixture. This avoids executing a newly written script while preserving the real supervisor and environment assertions.
- Check the current diff marker after loading the icon font. Switching layouts can replace the original marker.
- Load the diff editor alongside a text file's revision checks instead of waiting for all Git requests to finish first.

- Drop pending scroll adjustments when a question or approval is pressed. A later reply can otherwise move the button before the click lands.
- Decline a disallowed read-only Codex request when the adapter offers that choice. Report refusals and observed sandbox startup failures separately from Stop. Recognize the structured switch tool title used by codex-acp 2.18.0.

- Enable Preview after the editable file toolbar finishes loading. Keep job approval, permission and dispatch cards steady while a user presses a button.

- Refresh Source Control once after reverting a rename while still updating both affected file tabs.

- Keep file and diff toolbar actions in place when reopening a hidden tab. Test mobile editing with the sidebar drawer, use the browser's editor shortcuts, and restore Windows Firefox accessibility scans with Playwright 1.66.1.

### Changed

- Limit the macOS browser matrix to two simultaneous shards while retaining all six shards in full runs.

- Build the offline fixture once per system, then run browser shards alongside Rust checks. Balance shards by measured durations and verify each selection against Playwright's test list.

### Fixed

- Keep a question in place while you choose an answer, even if another agent replies between pressing and releasing the button.
- Restore file review and discard in Windows virtual worktrees. WinFsp checkouts now use the registered workspace for fingerprints, temporary files and rollback.

### Documentation

- Add the accepted design for running agents on several devices: the desktop app as a Hub client (ADR 0004), enrolled nodes (ADR 0005), every agent on a node (ADR 0006) and one agent answering each request (ADR 0007). Add a [roadmap](docs/ROADMAP.md) with the order of work.

## 3.0.0

### Breaking Changes & Removed

- Retire the standalone **Inbox** modal and **Since you were away** recap modal. Cross-project blockers, failed checks, and recovery items now surface via Sidebar live status dots and a compact **Attention** filter pill with Snooze and Dismiss actions; unread chat messages show a quiet inline hairline **New** divider.
- Move **Project memory** out of the top workspace bar into **Settings → Project memory** (`/memory` and the Command Palette still open it directly).

### Added

- Add a VS Code-style **Source Control (`Git`)** sidebar tab with branch/upstream sync, inline commit form (`POST /api/sessions/{id}/diff/commit`), changed-file list, per-file discard that only replaces the content you reviewed (`POST /api/sessions/{id}/diff/revert`), and `Apply to <branch>` / `Saved versions` actions.
- Support direct editable Monaco file tabs (preserving models, cursor position, and Undo/Redo history across edits and live Markdown/HTML `Preview` toggles) and ETag-guarded inline editing on the modified side of the Diff Editor.
- Allow **Shared folder** workspace mode (`shared_cwd`) alongside **Isolated worktrees** for local Git projects (on New session and Settings → Session), editing files directly on disk without auto-committing to the primary checkout branch.
- Isolate open workspace tabs (shells, files, diffs, side chats, Sketchboards) into independent per-group-chat tab groups so switching chats restores each chat's workspace without interrupting live terminals or losing unsaved drafts.
- Curate descriptive titles automatically for default side chats on first message, and display side-chat titles alongside member handles in tabs and menus.
- Add an optional **Other…** free-text input alternative (`allow_other: true` default in `user_ask_question`, `"x-allow-custom": true` / string `anyOf`/`oneOf` in ACP elicitation) on multiple-choice user questions.
- Bundle original-color SVG brand marks (from MIT-licensed Lobe Icons) for Claude, Codex, Antigravity, and Gemini, with two-character monogram fallbacks for custom personas.
- Add a pinned **Live agent activity** strip above the composer when agents run in parallel, with per-agent step peeks and stop controls that do not shift the reading scroll position.

### Changed

- Redesign the visual system around a calm native-app aesthetic inspired by Claude Desktop: AA-verified warm charcoal (`Obsidian`) and warm paper (`Daylight`) palettes, harmonized `Tokyo Night` and `Catppuccin` themes, matched custom Monaco and xterm themes, concentric segmented controls, uniform menus, and tonal layering instead of heavy `1px` box outlines (keeping `Plus Jakarta Sans` + `JetBrains Mono` typography and right-aligned user bubbles).
- Simplify the workspace header and Diff Review toolbar: slim `40px` desktop header with icon-only utility actions and a unified **Session actions** menu, single-header mobile tab switcher, inline multi-agent **Context usage** breakdown, and a single-row Diff Review toolbar with narrow-viewport overflow menus.
- Quiet multi-agent chat flow: aligned agent header metadata, borderless step disclosures, a balanced composer with 44px mobile touch targets, and default run-level folding of routine peer handoffs, answered consults, and clean merge notices while keeping final replies, warnings, conflicts, and open user decisions visible.

### Fixed

- Stop Discard when Git hides local edits or a safe rename is unavailable. Report saves made through an old file handle and keep recovery copies out of workspace commits.
- Prevent Claude Code OAuth refresh-token revocation races by coordinating active `claude-agent-acp` worker leases, passive quota probes, cross-process advisory file locking, full turn-startup refresh waits, redacted failure diagnostics with cooldown, and immediate retirement of wedged workers on `AuthenticationRequired`.
- Fix `ContextMenu` anchor click-reopen races, top-layer popover stacking behind `<dialog>`, keyboard-only initial item focus, `Select` positioning and scrolling, and `ModalDialog` focus restoration.
- Bound the wait for another Meta-Harness process that is refreshing the same Claude Code profile, and keep workers that are about to start a turn.
- Broadcast `GitBranchUpdated` after File Tree mutations and untracked file saves so Source Control and diff counts stay live.

## 2.19.1

### Fixed

- Extend the iPhone sidebar drawer and its backdrop across the safe areas. The workspace header, composer area, Settings, and sheets paint their own edges.
- Use opaque headers for the iOS Home Screen status-bar tint, including while live updates are disconnected.

After updating on iPhone, delete and re-add the Meta-Harness Home Screen icon to pick up the new status-bar settings. Close and reopen the app if the status-bar tint persists after a theme change. [2.19.1 screenshot gallery](https://github.com/pan2013e/meta-harness/blob/v2.19.1/docs/media/screenshots/v2.19.1/README.md)

## 2.19.0

### Removed

- Restore the pre-2.18 composer and its direct Context usage control. Remove the task-mode selector, saved task guidance, and composer workflows. Existing guidance and workflow records stay in the database.

### Changed

- Move Inbox to Usage and settings on desktop and Workspace actions on mobile. The menus show when requests are unread.
- Discard ignored recovery files when deleting a chat and reclaim legacy ignored bundles during cache cleanup.

### Fixed

- Unify Settings headers, numeric controls, notifications, and harness account layouts across desktop and mobile.
- Keep the workspace header and iOS Home Screen safe area on one opaque surface.
- Apply approved base updates once active turns release their checkouts. Show the blocker and let the owner cancel the update while it waits.

## 2.18.7

### Added

- Keep interactive turns open for late updates from any harness. Late replies and chat actions stay in the same turn, and Git integration waits for reported background work and a configurable quiet window.
- Add an **Unlimited hops** option to the session and draft hop limit for long-running agent chains.
- Browse and name saved Git revisions, open independent historical chats, and preview a selective reversal without changing the primary checkout.
- Add Ask, Review, Plan, and Build task modes, editable chat and project guidance, and workflow previews with revision-bound review and test gates.
- Show request-level progress for parallel work, with linked assignments, check results, and replies. Add a device-local Quiet toggle for routine chat updates.
- Pause interactive rate-limited chat work with recovery in Inbox, an opt-in wait, and a revision-bound handoff preview. A session setting enables one automatic handoff after verified read-only activity.
- Extend HTTPS Docker mobile push to chat blockers, failures, review-ready changes, and replies, with per-device quiet hours and authenticated tap-through.
- Show a deterministic chat recap and a Ready to review Inbox group. Review decisions apply to the exact integration revision.
- Open the workspace Inbox to find pending permissions, questions, dispatch confirmations, and paused handoffs across projects.
- Import Codex, Claude Code, and Antigravity JSONL trajectories as transcript copies. Hide internal harness sessions from local import.
- Switch signed-in harness accounts from Settings and sign out of supported CLI profiles after confirmation.

### Changed

- **Settings → Appearance → Code editor → Code ligatures** turns on JetBrains Mono programming ligatures in code, diffs and the editor (off by default). The file editor, diff viewer and terminal now use the app's code font.
- The default agent hop limit is 12 (was 6), and sessions can raise it to 32 (was 16). Existing sessions keep their saved limit.
- Replying to a message still shows the longer excerpt in chat, but agents now receive only the source and the first 150 characters, with a pointer to the full message. This saves tokens on every reply.
- Non-image chat attachments can be up to 20 MiB each and 40 MiB combined (was 5 MiB and 15 MiB). Images stay at 5 MiB each.

### Fixed

- Retry Git staging-directory removal briefly on Windows, where a just-exited Git process can still hold handles. Abandoned workspace checkpoints are now cleaned up reliably.
- Run check and terminal commands with double quotes correctly on Windows. cmd.exe now receives the command line verbatim instead of with backslash-escaped quotes.
- Compare saved-version file contents independently of Windows CRLF checkouts in browser tests, and give those multi-integration tests and their checks more time on slow runners.
- Stabilize the requested-changes workflow and Inbox browser tests on slower macOS runners.
- Keep turns open for linked subagent updates and late tool calls whose status is omitted. Respect the configured Gemini home environment when detecting Gemini CLI and Antigravity sign-in.
- Update browser fixtures for the current Mobile push section and session defaults.
- Read account labels through aliases of the selected profile directory, including macOS system paths, while protecting the profile files against symlink substitution.
- Make WebSocket tests handle asynchronous Inbox activity updates when checking pong and subscription ordering.
- Finish ordinary replies after a short grace period. Ignore stale foreground tool reports and end an unconfirmed Claude background wait after one continuation.
- Ask agents to finish background commands before replying. The turn records late output until it closes.
- Reverse the full range of a recorded fast-forward integration, mark the current saved version, and limit the timeline to recent and named versions.
- Accept formatted workflow verdicts and pause on conflicting verdicts. Keep task mode with its chat, put task controls in the composer toolbar, and allow read-only tasks to collaborate on the Sketchboard.
- Increase touch targets in chat progress and use a mobile Quiet switch. Keep single routine updates visible.
- Keep authorized quota waits queued and let verified read-only activity qualify for automatic handoff in writable chats.
- Keep mobile chat alert intake responsive during slow push delivery. Send one finished-reply alert after a request's queued turns and handoffs settle.
- Limit Inbox review inspections to recent work, add per-revision dismissal, and keep pinned file diffs tied to their reviewed commits.
- Move snoozed Inbox requests out of the waiting badge and queue. Refresh the Inbox on live activity and cap recent results at ten chats from the past day.
- Group repeated harness connection failures and saved-work notices into one chat status per member, with recovery details available on demand.
- A Claude Code credential refresh is no longer interrupted when a turn is stopped or its startup times out. Interrupting it could discard a rotated refresh token and force a new sign-in.
- Keep Sketchboard cards and arrows proportional when zoomed out.
- Close the orchestrator menu when its trigger is tapped again. Align the mobile Settings header and make composer actions easier to tap.
- Report upload progress and show completion feedback for long workspace actions.

## 2.7.0

### Added

- Import a harness conversation directly beside **New chat**. Switch the orchestrator from the chat header and set routing and approval preferences before the first message.
- Check installed harness CLIs and ACP wrappers together in **Settings → About**.

### Changed

- Docker uses one managed profile per built-in harness under the app data directory. Existing default or custom profile users may need to sign in again. Native profile options remain available.
- Show a compact context total, put mobile quota summaries in the workspace menu, and open touch menus beside their controls. Rotate quick starts when opening a fresh draft.
- Identify orchestrator and dispatched replies in chat. Reply uses the current orchestrator alias or the original member and includes context for dispatched work.
- Include the app version in the bundled Meta-Harness Docs guide. Built-in skill files are read-only in Settings and the API. Startup backs up previous files under `skills/.meta-harness-docs-backup-*/` before replacing them.

### Fixed

- Keep the orchestrator shown in a new chat in sync with the available members when an adapter signs out, including first-send retries.
- Verify Git isolation and nested worker startup in Docker development checkouts. Report startup errors and unavailable host tools separately.
- Preserve each executor’s model and reasoning effort from the latest direct user turn when the orchestrator delegates work in the same chat.
- Refresh mobile header touch targets on rotation, align notifications to the viewport and add dismissal controls for feedback.
- Give Antigravity explicit tool instructions for saving project memory.

## 2.6.1

### Fixed

- Ask Claude Code to renew expiring OAuth access before turns and during live usage checks. When the selected profile rotates its token, resume the conversation with a fresh worker.
- Share Claude usage checks across adapters using the same profile. Honor provider retry delays across turns and manual refreshes while keeping Claude available for chat.

## 2.6.0

### Added

- Show separate CLI and ACP wrapper versions for Codex and Claude Code. Supported native installations can update the wrapper directly.
- Link paused review handoffs to their posted messages. Continue starts the queued work without a resend.
- Compare native Windows, macOS, Linux and Docker capabilities in the [platform guide](https://github.com/pan2013e/meta-harness/blob/v2.6.0/docs/FEATURE-AVAILABILITY.md).

- Keep managed Git metadata scoped to the agent checkout when agents work in other repositories.
- Give private worker commits per-agent authors and add a project setting for the configured Git author.
- Publish a pull request from a managed commit or selected paths through the agent’s GitHub access.

- Seal reachable worker Git objects so unrelated shallow fetches no longer fail publication or recovery.
- Checkpoint matching worktree changes from a failed turn and offer a confirmed checkpoint for other dirty starts.
- Show what survived a failed Git handoff, including a recovery ref when Git can preserve the work.
- Complete lossless off-branch restores with a warning. Integrate managed commits normally and keep the recovered branch available for review.

- Show which checkout and commit serve a Docker demo preview, with a warning for differences from the integration checkout.
- Preserve readable excerpts in chat context and summarize earlier messages that exceed the prompt budget.
- Ask consulted agents for a direct answer while retaining Claude’s read-only plan mode.

- Bundle CJK and color emoji fonts in the AMD64 and ARM64 Docker images, map common browser font names to sans-serif, and check bold title spacing in the release smoke test.

### Fixed

- Validate ACP initialization and staged harness capabilities, keep unrecognized quota windows unavailable and check WebSocket payloads across Rust and TypeScript.
- Keep composer actions stable during a touch, dismiss touch help automatically and remove redundant tooltips.
- Keep executor test fixtures and Cargo output in the reviewer’s checkout, including deep Linux paths.

- Show Markdown text above the tasks on Sketchboard checklist cards, including cards with no tasks.

## 2.4.1

- Bundle Chromium Headless Shell and basic English fonts in the AMD64 and ARM64 Docker images.
- Offer optional compaction before resuming an idle agent at 50% of its reported context window, or 300,000 tokens when the window size is unknown. Keep the regular send action available.
- Skip recipients’ own messages in resumed chat updates and refresh the enabled skill catalog only when needed.
- Remind Antigravity to use the switch tools for peer handoffs and to retry the MCP wrapper after a previous tool error.
- Save off-branch executor work under a recovery branch, restore eligible managed checkouts, and let the user decide whether to integrate the saved work.

- Document where turn tokens come from and how to measure prompt-cache use, with a worked Claude Code example.
- Keep chat text selectable on touch screens, move open tabs into the mobile workspace menu, and open Settings as a full-height sheet.
- Simplify zoomed-out Sketchboard cards, reveal connection labels on demand, and enlarge controls for touch and keyboard access.
- Open skill installation and creation from Add skill, clarify quota and agent controls, and add an optional spelling check for the chat composer.

- Schedule one-off jobs and let same-chat follow-ups wake the original agent after hibernation.
- Show one-off jobs and their run history in the browser’s time zone, and reject past dates before asking for schedule approval.
- Refresh project Git tracking counts while Files is open and make session base update confirmations dismissible.
- Keep Claude quota probes separate from sign-in failures and allow dependency cache cleanup with idle agents.

- Keep Interrupted Git work available while agents run. Recovery waits for an idle chat and asks before saving a recovery branch.
- Preserve same-length edits when sealing a worker's private Git index for publication or recovery.
- Use the task and completed work in automatic commit subjects and fallback project memory entries.
- Isolate browser test and screenshot repositories from the executor's Git environment.

## 2.2.1

- Make the offline Cargo and npm checks work inside the packaged Linux container.

## 2.2.0

- Report and clean Git-ignored build outputs per managed worktree in Storage & Data.
- Measure known transcript sizes from separate profiles when the harness omits them.

- Preserve retained private Git stages when deleting a chat, keep resumable checkouts on archive, and expose interrupted Git work in chat actions and Storage & Data.
- Share dependency downloads across local agent worktrees in a Linux container while keeping package-manager credentials private. Show cache usage by tool and the idle eviction limit in Storage & Data.
- Preserve timestamps in copy-on-write build seeds. Session deletion reclaims recognized build outputs and preserves other ignored files in a private recovery bundle.
- Show separate integration and agent-worktree phases for base updates and explain how Project Memory search entries were selected.
- Add opt-in retention for recorded orphaned harness conversations, lightweight harness counts and direct navigation to advanced settings.

- Clarify quota windows and account details, keep workspace actions available on the Sketchboard tab, and make crowded tabs easier to navigate. Enlarge small controls and improve keyboard access to checklist items.
- Give Settings more room on desktop. Keep primary controls and network diagnostics visible, and group secondary settings in single-level disclosures that start closed.
- Give controls, cards, menus and dialogs consistent platform corner radii. Dock larger dialogs at the bottom of narrow iPhone screens.
- Use in-page tooltips on workspace controls and improve the contrast of primary actions across themes. Show catalog model names and align actions on user and agent messages.
- Allow up to 12 images and 12 other files per chat message, and show Claude reasoning effort in the composer when the adapter advertises it.
- Improve composer button labels, avatar contrast, and selected states. Keep session menus compact and clear the previous section highlight on the mobile Settings list.
- Keep Sketchboard arrows connected to collapsed cards, suppress empty merge notices, and distinguish mobile push network errors from settings errors.
- Reduce Rust debug artifacts, reuse compiled dependencies in CI, and require sccache for local builds with a capped cache shared across worktrees.

## 2.1.0

- Keep Plan preview buttons and dropdowns on the same platform control radius, with larger corners reserved for the sheet.
- Expire waiting jobs, surface invalid schedules for repair, cap run duration, discard stale reminders, and require explicit review or retry for interrupted plan tasks.
- Use small-model families for background tasks and expose model, effort, and memory settings under Harnesses & Models.
- Keep less common Settings controls under remembered Advanced disclosures.
- Open chat link actions on right-click or hold and preview images in a full-window viewer.

- Give browser alerts and scheduled-job mobile push separate controls, status, and test actions.
- Apply the platform radius scale to the composer, chat bubbles, code blocks, menus, and modal actions.
- Size and place new Sketchboard cards from their content and dependencies. Preview task order on the canvas and stream plan progress over WebSocket.
- Improve Project Memory summaries and recall ranking, add a suggested-facts inbox, and offer a scheduled Memory tidy job.
- Clean up disposable harness conversations, retry lifecycle failures, and let owners review and manage conversation storage from Settings.
- Center popup dialogs and nested confirmations on the available mobile screen. Keep the Conversations manager as a mobile bottom sheet.
- Use a consistent corner-radius scale for controls, cards, menus, dialogs, and sheets on Windows, macOS, Linux, iOS, and Android.
- Let owners update open sessions from their base branch while preserving session commits. Add an opt-in setting to fast-forward clean idle sessions.
- Add an easy schedule editor, a three-run preview, job cards with run history, and in-chat owner approval for agent job proposals.
- Add owner endpoints to run a scheduled job on demand and to cancel queued or active runs.
- Simplify mobile Settings and Sketchboard navigation, group Git upstream actions and counts in the Files toolbar, and add touch hold actions.
- Align quota usage rows and shorten Project Memory entries with expandable summaries and paths.

### Removed

- Retire Status Page and the background progress monitor. The upgrade backs up the database before removing the feature’s tables and stored pages.

### Changed

- Label both composer meters with what remains. Show the harness-reported default model and offer a retry when built-in model choices are in use.

- Standardize the theme colors, type scale, action buttons, and confirmation dialogs. Give touch context menus a full-width bottom sheet.

- Fix Claude model discovery in fresh Linux containers. The adapters API identifies built-in catalogs and Claude falls back to the short model aliases.
- Give sandboxed harnesses a writable home and access to standard temp and shared-memory directories. Surface filesystem launch errors and allow brokered reads of sibling worktrees in the same repository.

- Make Sketchboard plan execution opt-in under **Settings → Application → Experimental** and center its preview dialog.
- Keep Settings navigation groups from overlapping on narrow screens.

## 2.0.0

Meta-Harness 2.0.0 adds scheduled jobs with mobile approvals, executable Sketchboard plans, and an explicit push action after promotion. The native CLI now authenticates owner API requests.

### Changes that affect existing clients

- **Native CLI access.** Open the single-use sign-in link issued by the CLI or tray. Scripts that call owner APIs need a configured `--auth-token` and an `Authorization: Bearer` header.
- **Workspace file saves.** Read the editable file with `?edit=true` and include its returned `etag` as `expected_etag` in the save request. A save without that field returns HTTP 428.
- **HTML previews.** Keep styles, scripts, and other supported assets in the entry page’s directory tree. Relative links to assets outside that tree return an error.

### Install or upgrade

- **Apple Silicon.** Use **Update and Quit** in the desktop app or download the unsigned DMG. [Installation instructions](https://github.com/pan2013e/meta-harness/blob/v2.0.0/README.md#install-on-apple-silicon)
- **Linux AMD64 and ARM64.** Use `ghcr.io/pan2013e/meta-harness:2.0.0`. Back up your workspace and runtime volumes, then use the host update helper to check Landlock before replacing the container. [Docker upgrade instructions](https://github.com/pan2013e/meta-harness/blob/v2.0.0/docs/REMOTE.md#update-a-deployment)
- **Windows x64.** The Microsoft Store update becomes available after certification. [Microsoft Store listing](https://apps.microsoft.com/detail/9NJWR5NG65RC)

### Changes

- Schedule Git-backed jobs with approval timeouts, review history, and optional mobile push on HTTPS Docker deployments.
- Preview and run dependent tasks from Sketchboard cards. Review the combined work through **Review & Promote**.
- Push the resulting commit from the promotion notification or push the project branch from the **Files** toolbar.
- Open a Web Shell tab in the project's primary checkout alongside session and member worktrees.
- Check Docker’s Landlock support before deployment and updates.
- Open a prefilled GitHub bug report from **Settings → About**. Use GitHub private vulnerability reporting for security reports.
- Record the CLI and ACP launcher versions checked on Linux AMD64 and ARM64.
- Preserve the hop budget when a consult is rejected, and display Mermaid diagrams as images in the Sketchboard.
- Refresh the full diff after promotion and record the new project base if the session checkout still needs to sync.

## 1.7.2

Meta-Harness 1.7.2 adds native session import and a background progress monitor, and fixes Claude Code model discovery.

### Install or upgrade

- **Apple Silicon**. Use **Update and Quit** in the desktop app or download the unsigned DMG. [Installation instructions](https://github.com/pan2013e/meta-harness/blob/v1.7.2/README.md#install-on-apple-silicon)
- **Linux AMD64 and ARM64**. Use `ghcr.io/pan2013e/meta-harness:1.7.2` or update your deployment with `node scripts/update-container.mjs 1.7.2`. [Docker deployment guide](https://github.com/pan2013e/meta-harness/blob/v1.7.2/docs/REMOTE.md#update-a-deployment)
- **Windows x64**. The Microsoft Store update becomes available after certification. [Microsoft Store listing](https://apps.microsoft.com/detail/9NJWR5NG65RC)

### Changes

- Discover Claude Code models from the selected profile so Settings and chat offer the choices returned by Claude Code.
- Import local Codex, Claude Code, and Antigravity CLI sessions into new group chats with searchable history and Turn Steps.
- Enable a background progress monitor to maintain a versioned Status Page alongside a group chat. Review past revisions, export a page, and receive alerts when the monitor needs your attention.
- Keep text inserted by **Re-run message**, **Reply**, and **Send selection to chat** in the intended chat draft when switching workspaces.

## 1.6.0

Meta-Harness 1.6.0 adds container proxy controls and restores development tools for unmentioned orchestrator messages.

### Install or upgrade

- **Apple Silicon**. Use **Update and Quit** in the desktop app or download the unsigned DMG. [Installation instructions](https://github.com/pan2013e/meta-harness/blob/v1.6.0/README.md#install-on-apple-silicon)
- **Linux AMD64 and ARM64**. Use `ghcr.io/pan2013e/meta-harness:1.6.0` or update your deployment with `node scripts/update-container.mjs 1.6.0`. [Docker deployment guide](https://github.com/pan2013e/meta-harness/blob/v1.6.0/docs/REMOTE.md#update-a-deployment)
- **Windows x64**. The Microsoft Store update becomes available after certification. [Microsoft Store listing](https://apps.microsoft.com/detail/9NJWR5NG65RC)

### Changes

- Default outbound proxy routing in remote Docker containers (`MH_REMOTE_ROOT`) to fail-closed whenever `MH_OUTBOUND_PROXY` is set (`MH_OUTBOUND_PROXY_FAIL_CLOSED=0` to opt out, `=1` to enforce everywhere), propagate `ALL_PROXY`, and surface fail-closed status and detected egress timezones in **Settings → Network** and diagnostics.
- Align prompt `<client_time_zone>` and worker `TZ` with explicit adapter timezones or the active proxy's detected egress region (never falling back to the browser's timezone when proxied; configurable via `MH_PROMPT_TIME_ZONE` and `MH_PROXY_TIMEZONE_PROBE`).
- Add per-adapter `outbound_proxy`, `timezone`, and `locale` configuration in `harnesses.toml` across ACP turns, brokered terminals (blocking agent-supplied proxy env overrides), quota probes, model probes, archive helpers, and web sign-in, with proxy credentials redacted in `/api/adapters`.
- Enforce a strict non-secret environment allowlist for filesystem-scoped Linux container workers (`mh-acp::worker_scope`), and strip ambient `MH_*` server variables on direct worker and helper CLI launches.
- Add Docker Compose internal-network egress proxy overrides (`compose.egress.yaml` with Squid and `compose.egress-mihomo.yaml` with multi-port Mihomo), deployment bundle verification, and a deployment-mode hardening matrix in `docs/REMOTE.md`.
- Fix Settings modal heading hierarchy and streamline **Settings → GitHub** with contextual help tooltips, collapsible CLI switch/logout commands, and unified Git HTTPS and agent-access controls.
- Give writable local container turns started by unmentioned orchestrator messages isolated Cargo and npm caches. Eligible turns also get GitHub CLI access and a conventional GitHub HTTPS `origin` in the private Git view when agent GitHub access is enabled.

## 1.5.0

Meta-Harness 1.5.0 shortens harness startup work and improves file browsing, previews, and chat navigation.

### Install or upgrade

- **Apple Silicon**. Use **Update and Quit** in the desktop app or download the unsigned DMG. [Installation instructions](https://github.com/pan2013e/meta-harness/blob/v1.5.0/README.md#install-on-apple-silicon)
- **Linux AMD64 and ARM64**. Use `ghcr.io/pan2013e/meta-harness:1.5.0` or update your deployment with `node scripts/update-container.mjs 1.5.0`. [Docker deployment guide](https://github.com/pan2013e/meta-harness/blob/v1.5.0/docs/REMOTE.md#update-a-deployment)
- **Windows x64**. The Microsoft Store update becomes available after certification. [Microsoft Store listing](https://apps.microsoft.com/detail/9NJWR5NG65RC)

### Changes

- Reduce Git checks before ACP startup in group chats. Kernel-isolated Docker side chats open their read-only workspaces without taking a rollback snapshot.
- Run allowlisted Git commands, `rg`, `find`, and other inspection commands in local side-chat workspaces. Every stage of a pipe or command chain is checked before execution.
- Use **Find** to focus the sidebar filter or search the active group chat. **Pull from upstream** is now in the Files toolbar. Closing a new-session tab clears its composer draft.
- Preview Markdown, switch HTML previews to source, and use broader syntax highlighting in Monaco for files and diffs.
- Right-click workspace files to open or download them and copy their paths. Local session workspaces also support creating and renaming entries and deleting files or empty folders.

## 1.4.0

Meta-Harness 1.4.0 adds project file browsing without an active chat, refines the workbench and editor controls, and makes updates smaller on Apple Silicon and Docker.

### Install or upgrade

- **Apple Silicon**. Use **Update and Quit** in the desktop app, or download the unsigned DMG from the release assets. [Installation instructions](https://github.com/pan2013e/meta-harness/blob/v1.4.0/README.md#install-on-apple-silicon)
- **Linux AMD64 and ARM64**. Use `ghcr.io/pan2013e/meta-harness:1.4.0`. The deployment bundle includes the host update helper. [Docker deployment guide](https://github.com/pan2013e/meta-harness/blob/v1.4.0/docs/REMOTE.md#update-a-deployment)
- **Windows x64**. Install from the Microsoft Store. The update becomes available after certification. [Microsoft Store listing](https://apps.microsoft.com/detail/9NJWR5NG65RC)

### Changes

- Refresh the README walkthrough and update the user, contributor, and bundled agent guides for the current workbench.
- Load the Monaco diff marker font and keep each agent's Stop action on the same row as its live activity.
- Unify workbench form controls (`Select`, `Switch`, `Checkbox`, `SearchInput`, `Disclosure`), group Settings navigation, slim down file and side-chat headers, show full code block language labels, add desktop tab-bar separation, fold mobile header controls into a menu, optically center the mobile Send button, and streamline browser project actions.
- Keep `Files` browsing and `Ctrl+P` Quick Open accessible in read-only mode when a local project has no active chats (`/api/projects/{id}/tree`, `/files-index`, `/files/{*path}`).
- Add Monaco editor font-size configuration, opt-in auto-save for edited workspace files, selectable dark themes for **Follow System** appearance, remaining-quota subscription rings, a Keyboard Shortcuts cheatsheet modal, and an automated Playwright UI screenshot review script (`scripts/capture-ui-screenshots.mjs`).
- Use smaller macOS update downloads automatically when a matching cached installer is available.
- Reuse Docker runtime and harness layers across app releases.
- Refresh bundled Docker harnesses under an existing version tag. Detect changed images by ID and restore the prior image if replacement fails.
- Preserve existing package IDs when updating or resuming a Microsoft Store submission.
- Encrypt detailed Partner Center validation errors when diagnosing a rejected Store update.
- Resume a Microsoft Store submission with its verified AppX and receipt. Update the Partner Center draft before uploading the package archive.

## 1.3.0

Meta-Harness 1.3.0 adds workspace file editing, dockable diff review, transcript search, and more control over agent turns. It also lets Antigravity open pseudo-terminals in Docker.

### Install or upgrade

- **Apple Silicon**. Download the unsigned `meta-harness-desktop-macos-arm64.dmg` from the release assets. [Installation instructions](https://github.com/pan2013e/meta-harness/blob/v1.3.0/README.md#install-on-apple-silicon)
- **Linux AMD64 and ARM64**. Use `ghcr.io/pan2013e/meta-harness:1.3.0` and back up persistent volumes before upgrading. [Docker deployment guide](https://github.com/pan2013e/meta-harness/blob/v1.3.0/docs/REMOTE.md)
- **Windows x64**. Install from the Microsoft Store. The update becomes available after certification, and the signed AppX is attached to the GitHub release after Store publication. [Microsoft Store listing](https://apps.microsoft.com/detail/9NJWR5NG65RC)

### Changes

- Allow Antigravity and other Docker workers to open pseudo-terminals while retaining workspace file restrictions.
- Keep attachments available in attachment-only messages, forked chats, and read-only side chats.
- Preserve file edits and review selections during background saves and refreshes. Index chat replies for search when streaming finishes.
- Keep the default reasoning effort selectable, dismiss Sketchboard menus from the keyboard, and update open code previews and Web Shell when the device appearance changes.
- Harden Git review, desktop IPC, skill reads, SSH opt-in, workspace capabilities, preview paths, and read-only turns.
- Search messages across chats and jump to results. Browse workspace files, use Quick Open, and review individual changes in a dockable diff tab.
- Choose or switch the agent in a read-only side chat, confirm orchestrator dispatches, and cancel an individual agent turn.
- Checkpoint inline file edits, add downloadable non-image attachments, and export Markdown transcripts.
- Add system appearance, connection status, session activity indicators, and shortcuts for common workspace actions.
- Add a Windows Store submission script and GitHub Actions workflow with AppX validation, receipts for resuming uploads, and a read-only Partner Center credential check.
- Run Playwright checks for chat, side chats, file previews, Project Memory, worktree settings, and Sketchboard navigation in desktop and mobile browser profiles on all three CI platforms.

## 1.2.1

Meta-Harness 1.2.1 improves mobile workspace navigation, Sketchboard editing, and worktree settings.

### Install or upgrade

- **Apple Silicon** — Download the unsigned `meta-harness-desktop-macos-arm64.dmg` from the release assets. Follow the [installation instructions](https://github.com/pan2013e/meta-harness/blob/v1.2.1/README.md#install-on-apple-silicon).
- **Linux AMD64 and ARM64** — Use `ghcr.io/pan2013e/meta-harness:1.2.1` and follow the [Docker deployment guide](https://github.com/pan2013e/meta-harness/blob/v1.2.1/docs/REMOTE.md). Back up persistent volumes before upgrading.
- **Windows x64** — Install through the [Microsoft Store](https://apps.microsoft.com/detail/9NJWR5NG65RC). The signed AppX is attached after Microsoft publishes the matching Store version.

### Changes

- Keep the iOS workspace usable through rotation, wrap long Project Memory entries, center the mobile Send icon, and group Pull from upstream with project actions.
- Remember per-chat model and effort choices in the browser. Use group-chat message rows, model controls, and turn Steps in side chats.
- Let the memory curator skip casual exchanges. Keep deterministic job records for completed file work.
- Persist Sketchboard card moves, enlarge touch controls and connection ports, support pinch and long press, and protect the last active Sketchboard from archival.
- Separate session worktree settings from project defaults. Make inherited, custom, and disabled checks explicit and show when backend changes and seed directories apply.

## 1.2.0

Meta-Harness 1.2.0 improves Sketchboard editing and adds read-only side chats within group chats.

### Install or upgrade

- **Apple Silicon** — Download the unsigned `meta-harness-desktop-macos-arm64.dmg` from the release assets. Follow the [installation instructions](https://github.com/pan2013e/meta-harness/blob/v1.2.0/README.md#install-on-apple-silicon).
- **Linux AMD64 and ARM64** — Use `ghcr.io/pan2013e/meta-harness:1.2.0` and follow the [Docker deployment guide](https://github.com/pan2013e/meta-harness/blob/v1.2.0/docs/REMOTE.md). Back up persistent volumes before upgrading.
- **Windows x64** — Install through the [Microsoft Store](https://apps.microsoft.com/detail/9NJWR5NG65RC). The signed AppX is attached to the release after the matching Store version is public.

### Sketchboard and chat

- Call collaborative boards Sketchboards in the app. Open them in full tabs, edit flowcharts with diagram controls and a live preview, and use right-click actions on cards, connections, and the canvas. History names edit actions and omits no-ops. New cards avoid overlap, Arrange recenters the view, and wheel zoom stays on the canvas.
- Link or quote Sketchboards and cards in chat, and open agent edits from their turn Steps. Agents may use Sketchboard proactively for plans, diagrams, and checklists.
- Copy a completed agent reply as Markdown, reply with the agent already mentioned, or fork a Git-backed project chat from that reply.
- Start a read-only side chat with `/btw` or `/side`. Its agent uses the parent's integration folder and can read the latest parent messages and trajectories. Sketchboard, side chats, and Web Shell can split beside chat on wide screens.
- Use **Approve for me** as the default for new chats, regroup Settings, and keep browser-level pan and zoom from moving the app.

## 1.1.1

Meta-Harness 1.1.1 adds collaborative whiteboards and improves SSH project setup, agent handoffs, and workspace recovery.

### Install or upgrade

- **Apple Silicon** — Download the unsigned `meta-harness-desktop-macos-arm64.dmg` from the release assets. See the [installation instructions](https://github.com/pan2013e/meta-harness/blob/v1.1.1/README.md#install-on-apple-silicon).
- **Linux AMD64 and ARM64** — Use `ghcr.io/pan2013e/meta-harness:1.1.1` and follow the [Docker deployment guide](https://github.com/pan2013e/meta-harness/blob/v1.1.1/docs/REMOTE.md). Back up persistent volumes before upgrading.
- **Windows x64** — Install through the [Microsoft Store](https://apps.microsoft.com/detail/9NJWR5NG65RC). The signed AppX is attached to this release after Microsoft publishes the matching Store version.

Native Git worktrees remain the default. Virtual worktrees and SSH workspaces are **Beta**.

### Chat and agent coordination

- Combine queued peer handoffs from the same chat chain, preserve recipient model and effort overrides, and use explicit peer sends for routing. Deliver completed reply segments to agent context in publication order while keeping their original chat positions.
- Show live activity on the current reply segment and link peer sends to their source turn. Start the memory curation time budget once the orchestrator has acquired its turn reservations.
- Keep narration continuous through background tool status updates. Open external chat links in the browser and show trajectory reads in Steps.

### Workspaces and recovery

- Browse remote SSH folders from the repository picker. When a folder lacks Git or a first commit, the app can create an empty first commit while preserving existing files and staged changes.
- Fast-forward a clean local project from its configured upstream.
- Show private recovery bundles and cache eligibility in Storage & Data. Recovering files during successful cleanup now shows a notice. Discarding a private recovery bundle requires selecting and confirming it.
- Add an executor-safe fixture runner for Meta-Harness development in Docker. Preserve the executor's Git state while tests use an executable temporary directory.
- Retry SSH Web Shell cleanup when its first result arrives during archive or deletion. Report dispatch, turn, and curation state when the parallel-worktree fixture times out.
- Preserve virtual checkouts and their backing when mount rollback cannot remove them. Allow a skill uninstall to finish on retry after its files have already been removed.
- Keep a virtual worktree's blob cache pinned until a background write finishes, including when the request is cancelled.
- Harden SQLite concurrency and legacy JSON guards, offload blocking VFS/recovery/cache I/O from async worker threads, preserve original worktree rollback errors, document remaining `unsafe` blocks, and tighten frontend permission card and quota window handling.

### Collaborative Project Whiteboard

- Added a shared **Project Whiteboard** workspace (and local board support for Quick Sessions) featuring an infinite pan-and-zoom canvas, Markdown notes, interactive task checklists with member assignees, clickable workspace code references, lazy-loaded Mermaid diagrams, group frames, and labeled connections.
- Added token-conscious whiteboard MCP tools (`whiteboard_list`, `whiteboard_read` without coordinate bloat, `whiteboard_mutate` with semantic collision-free placement and human-card lock protection, and orchestrator-only `whiteboard_create_board`), injecting zero tokens when boards are empty or unchanged since a member's previous turn.
- Added SQLite persistence with append-only revision history and restore, Markdown and JSON export, on-demand promotion of cards to Project Facts, a resizable desktop split pane alongside Group Chat, clickable chat update pills, and `/whiteboard`.

## 1.0.0

Meta-Harness 1.0 is the first stable release. Bring multiple coding agents into one project chat, let them work in parallel, and review their combined changes before promoting them to your checkout. You can now connect GitHub, choose a private repository, and build Meta-Harness itself inside the Docker workspace.

### Install or upgrade

- **Windows x64** — Get the app from the [Microsoft Store](https://apps.microsoft.com/detail/9NJWR5NG65RC). Store availability follows certification. The signed AppX is attached to the GitHub release after Microsoft publishes it.
- **Apple Silicon** — Download `meta-harness-desktop-macos-arm64.dmg` from the release assets. The app is unsigned. Follow the [installation and Gatekeeper instructions](https://github.com/pan2013e/meta-harness/blob/v1.0.0/README.md#install-on-apple-silicon).
- **Linux AMD64 and ARM64** — Use `ghcr.io/pan2013e/meta-harness:1.0.0` and the [Docker deployment guide](https://github.com/pan2013e/meta-harness/blob/v1.0.0/docs/REMOTE.md). Back up persistent volumes before upgrading.

Native Git worktrees remain the default. Virtual worktrees and SSH workspaces are still **Beta**. See the [usage guide](https://github.com/pan2013e/meta-harness/blob/v1.0.0/docs/USAGE.md) for setup, recovery, and GitHub permissions.

### GitHub and development

- Connect GitHub from Settings using GitHub CLI. Choose an accessible public, private, or organization repository in the clone picker, or keep using a repository URL.
- Keep GitHub access for container agents off by default. The workspace owner can enable it in Settings for eligible agent turns.
- Include GitHub CLI, stable Rust, Cargo, rustfmt, and Clippy in the Docker image. Run the installed tools directly on the read-only filesystem. Test the packaged development environment on both Linux architectures.
- Let container build tools move files between writable checkout directories while preserving worker filesystem and signal restrictions.
- Show **Require sign-in** when an installed harness needs authentication.
- Update the HTML sanitizer used by the Monaco editor.
- Recognize GitHub CLI sign-in prompts that report copying the code to the clipboard. Retry a failed repository page even after clearing the search.

The Docker images include third-party packages with outstanding advisory matches. Review the [container inventory and limitations](https://github.com/pan2013e/meta-harness/blob/v1.0.0/docs/SECURITY-AUDIT.md#container-dependency-inventory) and the release workflow reports before deployment.

### Setup and upgrades

- Check Git, harness readiness, and workspace setup from the first-run screen. Add installation steps for the unsigned Apple Silicon app.
- Save a private SQLite snapshot before upgrading an existing database schema. Keep up to five verified migration backups separately from disposable caches. The database filesystem must support hard links for upgrades. Allow space for a snapshot.
- Export a local diagnostics report with bounded operational events and selected status fields. The export omits raw logs, conversation content, credentials, environment variables, and host paths.
- Require a real Linux FUSE mount and a loopback OpenSSH round trip in CI. Add a manual release checklist for live harnesses, native packages, containers, and Beta workspace testing.
- Align the Windows MSVC build with the tokenizer's static C runtime and record npm install-script choices for the pinned web build dependencies.
- Bundle the FUSE mount helper and an opt-in Compose override for Docker virtual and SSH workspaces. Verify the deployment files in CI and document how to retain existing network and AppArmor settings.
- Retain the snapshot from the current upgrade even if the system clock moves backward.

### Sessions and client compatibility

- Open SSH repositories initialized without Git templates, where the repository's `info` directory may be missing.
- Close affected Web Shells before archiving a chat, deleting a session or project, or removing a member. Cleanup waits for shell exit and SSH synchronization.
- Show a compact live activity summary in collapsed turns. Expand a turn to fetch its steps, then load older steps as needed. Session exports retain the full history.
- Reclaim completed routing chains and idle session runtimes while preserving queued work, pending decisions, and active shells.
- Deliver the first streamed reply to peers that already saw its empty placeholder. WebSocket clients should replace a placeholder when `chat.message_created` repeats its ID with a higher sequence and reorder the reply.
- Let Stop All signal other turns while an already accepted Git publication finishes. Retire obsolete in-memory recovery snapshots while preserving saved recovery records.
- **API change.** Trajectory detail reads default to the latest 150 events. Page backward with `before_id` and catch up with `after_id`. WebSocket clients must subscribe to receive detailed events and restore their subscriptions after reconnecting. The existing single-turn subscription still works.

### Workspaces and recovery

- Check for Git's required `files` reference format before creating managed worktrees.
- Put **Refresh** beside the **Skills** heading and keep the directory path and installation actions readable on small screens.
- Show the port and a retry action when a workspace preview cannot reach a stopped demo. Direct requests keep gateway errors and preserve the demo's own HTTP status when it responds.
- Give writable container workers private Git state. The broker verifies successful work before updating a session branch. Shared Git objects remain read-only to workers.
- Check the checkout's Git metadata before saving a turn. Preserve detached and switched-branch work separately during cleanup and stop if recovery cannot be verified.
- Handle incomplete tool permission requests and file replacements during scoped rollback more conservatively.
- Preserve Quick Session drafts hidden by Git status preferences and stop SSH cleanup when it would discard a nested repository.
- Keep SSH worktrees available when remote synchronization is still unconfirmed. Report recovery locations and count retained Quick Session files in storage.
- Respect repository-local Git exclusions in private checkouts and verify the branch while recovering an interrupted index update.
- Keep an already loaded demo visible when a background availability check fails. Refresh explicitly to reload it.

## 0.28.6

### Workspaces and Git

- Open an SSH Git repository from **Remote SSH**. Harnesses and sign-in stay local. Commands, checks, review, and promotion use linked worktrees on the SSH host. You can leave Web Shell open while agents work.
- Choose virtual worktrees to fetch Git file contents on demand. Check shared blob cache usage in **Storage & Data**. Virtual mounts support file timestamps, Git change tracking, and recovery of interrupted Windows checkouts.
- Keep the Git filesystem monitor working when Git identifies a local virtual mount as remote. The setting applies only to that worktree and takes effect on its next mount.
- Native worktrees can use copy-on-write and seed selected dependency directories. Idle clean checkouts can release disk space and reopen at their original paths.
- Executors get the first attempt at resolving their own merge conflicts. Configure a post-merge check and use **Fix** to follow up on failures.

### Agents and permissions

- Give personas and dispatches read-only access or restrict writes by path. Read-only reviews can run together. Resume and quota failover retain the original restrictions.
- Preserve existing edits, protected ignored files, and merge history when enforcing write scopes. Container workers use separate Git ref directories, and the file broker enforces container restrictions even in Full access mode.
- Recover interrupted turns and pending dispatch confirmations after restart. Cancel interrupted peer consultations and ignore late updates from closed turns.
- Detect silent harnesses while allowing long terminal commands, approvals, questions, and consultations to finish. Keep longer peer handoffs in context and provide links to retrieve clipped messages.

### Interface

- Create personas from the **Global Personas** header. Switch between local folders and SSH with the keyboard. Interface labels resist accidental selection while messages, code, and editable text remain selectable.

### Upgrade notes

- Native worktrees remain the default. Virtual and SSH workspaces need a local filesystem driver. Container operators must explicitly enable outbound SSH.
- Writable linked checkouts in the container require Git's files ref backend. Existing session branch names remain usable as aliases. See the [remote deployment guide](https://github.com/pan2013e/meta-harness/blob/v0.28.6/docs/REMOTE.md) for permissions and storage considerations.

## 0.24.1

- Retry interrupted sends without dispatching a second turn. Keep the terminal startup watchdog active until the shell responds.
- Match remembered approvals to the exact command, recheck access on active demo streams, and remove deleted project memory from the search index.
- Reject oversized text previews before downloading them, limit ACP frame sizes, and reduce repeated or oversized context sent to agents.
- Keep detached Docker demo servers controllable by the same session member after its ACP worker hibernates.
- Show Codex View Image results in expanded trajectories. Introduce Meta-Harness in the first ACP message and include the current agent role and caller on each turn.
- Bundle basic Linux network, process, and file utilities in Docker. Open forwarded demos in workspace tabs and report which stage of a loopback preview failed.
- Enlarge the touch targets on the in-app terminal keyboard.

## 0.23.0

- Clone a Git repository into a new or empty directory from the project folder picker.
- Combine the terminal tabs and controls into one toolbar. Add shortcuts for the shell’s OS and an in-app keyboard for touch devices.
- Move optional explanations into responsive help bubbles across settings, the folder picker, and chat context usage.
- Report Meta-Harness context overhead and show unattributed provider context. Render Markdown in consult questions and send the browser time zone to the turn.
- Check and apply upstream updates to Git-installed skills. Add advanced editing and backup for supported harness configuration files.
- Forward explicitly enabled demo ports in remote Docker through authenticated, sandboxed previews on the workspace hostname. Accept port ranges and give agents the filtered `MH_PORT_PREVIEW_PORTS` environment value.
- Reduce initial Git work and overlap Git inspection with ACP startup for agent personas.

## 0.21.0

- Restore the bundled Docker package catalog when an old allowlist mount disappears. Use the image catalog by default for new deployments.
- Reorder Settings to put harness and session setup first.
- Hide signed-out Docker harnesses in subscription usage and refresh sign-in status when opening the usage menu or mention picker.
- Adjust the composer and dialogs as soon as the mobile keyboard changes the visible viewport.
- Load the initial workspace in one authenticated request, show recent chats while refreshing them, and give immediate feedback when sending a message.
- Reduce Git setup for Quick Sessions and defer downloads for optional panels and the terminal until needed.
- Allow operators to configure a backend RAM guard before startup.

## 0.20.2

- Keep signed-out harnesses out of group chat and routing in Docker. Preserve their member settings and history for when they sign in again.
- Keep the mobile composer visible while the keyboard is open, including on a new session screen.
- Distinguish unavailable subscription usage from missing sign-in and allow an outbound proxy to be configured through Docker Compose.
- Keep web shells alive through short network interruptions, reconnect them in the same tab, and provide terminal clipboard shortcuts and controls.
- Show immediate press feedback and loading indicators for common workspace actions.
- Preinstall Bubblewrap in the Docker image.
- Create and select folders directly in the browser folder picker.
- Close the web terminal connection promptly while its shell process exits.
- Fix Mutagen agent installation in freshly created share helpers on Debian 13.

## 0.18.2

- Remove projects from recents and reopen their chat histories. Session creation, deletion and project changes reach other open browsers and reconcile after reconnecting.
- Add a workspace menu with quota previews and remote logout, searchable container packages, paged third-party notices and a browser-to-server latency test.
- Overlap shell startup with renderer loading. Docker Bash displays pending typing inline at an echo-enabled prompt. Refine phone notifications, safe areas, scrolling and reduced-motion loading states.
- Offer 30-day remembered remote sign-ins, a device list with revocation and a ten-minute cooldown after five failed sign-in attempts per device or source address.
- Harden browser and bearer authentication, passkey enrollment, preview revocation, file opens, and web command resource limits. Update bundled SQLite and affected npm dependencies. [Web security audit](https://github.com/pan2013e/meta-harness/blob/v0.18.2/docs/SECURITY-AUDIT.md)
- Move the container to Debian 13 and verified standalone uv binaries. Release builds retain vulnerability inventories for both Linux architectures.

## 0.17.0

- Refine phone navigation, chat typography and the composer. Installed iOS web apps can save exports and downloads through the system share sheet.
- Refresh the remote sign-in screen and manage enrolled passkeys in Authentication settings with identity verification for removal.
- Ship version-pinned Codex, Claude Code and Antigravity CLIs and ACP launchers. Each release resolves current vendor versions once for both image architectures. Docker Settings supports version checks and the host replaces the container to upgrade it.
- Open a chat with one bounded session-and-message snapshot. Load token counts, trajectory history and Git statistics in the background.
- Protect the container service from worker signals using Landlock ABI 6 (Linux 6.12+). Use the image’s UTF-8 locale and shorten Bash prompts. Optional local command entry reduces typing latency.
- Expand the optional container package catalog to 24 developer tools. Publishing now verifies that release notes are filed under the matching tag.

## 0.16.2

- Publish the unsigned macOS ARM64 GUI and the signed Windows x64 GUI through their respective workflows. Distribute Linux ARM64 and AMD64 Docker images through GHCR with the deployment files inside the image. Standalone CLI downloads and offline container archives end with v0.15.0.
- Clarify remote deployment setup, Mac loopback port selection, and how to update release files while preserving Docker volumes.
- Let remote deployments save the generated pairing token in the Docker runtime volume across restarts.

## 0.15.0

- Deploy from the release bundle with a versioned GHCR image or load a Linux ARM64 or AMD64 release archive. The bundle includes checksums and instructions for an existing Mac mini, private tailnet and Linux reverse proxy.
- Remote Settings has dedicated Authentication and Packages tabs. Install allowlisted conda-forge commands into the persistent container home. Operators can extend the package catalog without rebuilding the image.

- Public endpoints now run in an isolated container. Existing native reverse-proxy deployments need to move their upstream to the container when upgrading. Electron pins its backend to an ephemeral IPv4 loopback port.
- Pair a remote browser with the server key, enroll a passkey and log out of an individual browser session. Logout also closes its chat and terminal WebSockets.
- Touch devices get larger controls, native input selection, safe-area spacing and a multiline composer with a dedicated send button.

## 0.14.4

### Workspace and chat

- Open chats, file previews, web pages, and session shells in workspace tabs. Middle-click closes a tab. Switching tabs keeps the shell connected. The sidebar and tab bar now share a 48-pixel header.
- Pin chats in the sidebar, read archived transcripts, and fork an idle Git-backed project chat with its worktrees and transcript. Harnesses that support native forking copy their conversations. Other participants start fresh native conversations using the copied chat.
- Start a draft without adding a sidebar entry until the first send. Text, quotes, attachments, model choices, and unfinished question answers survive session switches. Failed chat loads offer a retry in place.
- Session settings group direct guidance, the agent hop limit, and approval mode. Choose whether a leading mention queues or interrupts a busy agent. Approval shortcuts act on the visible chat. Stop All also cancels pending dispatch confirmations.
- Quoted commands stay out of routing. A leading `/compact` can carry a follow-up task and images. Resumed harnesses receive answers to questions they have already read.

### Git and large projects

- Diff review shows the session’s base commit and the current project checkout. Promotion checks the reviewed target again before applying changes. It reports stale commits, local edits, and conflicts with another agent’s work. Patch promotion leaves the result unstaged.
- Chat loads change totals separately from the patch. Review reads up to 256 KiB of patch text and identifies partial previews. Untracked file contents stay out of temporary Git objects, and storage cleanup avoids walking active checkouts twice.
- Opening a project recognizes alternate paths to the same Git root, including macOS directory aliases and Windows short paths. Failed session creation rolls back the new checkout, branch, and member records. Archiving preserves untracked files hidden by Git status preferences. Change reports retain Unicode filenames and renames. Cleanup reports branches still held by another checkout.
- Honor the configured isolation and automatic-merge settings. Automatic merge notices report the changes from that merge, and conflict resolution verifies the executor commit reached the integration branch.

### Harnesses and desktop

- Antigravity quota checks use the selected profile and explain sign-in requests and timeouts. A separate profile can check shared CLI usage independently. Archive and restore preserve native Antigravity history. Deletion uses the linked conversation IDs in their recorded profile and reports incomplete cleanup.
- Partial harness configuration overrides preserve built-in settings. Reopening a chat preserves removed members and the chosen orchestrator when a CLI is temporarily unavailable. Codex permission requests for embedded switch calls are matched to the current session and tool call.
- Windows supports PowerShell-only harness launchers and Store startup on machines without MinGW. The desktop error dialog includes backend startup diagnostics. Terminal output retains the latest bytes through process exit.

### Downloads and documentation

- Prebuilt packages target Windows x64 and Apple Silicon. Intel Mac and Linux users can build from source. The Windows desktop package is distributed through the Microsoft Store after certification.
- The README starts with installation and a first chat. The usage guide covers custom adapters, working alongside another agent, and disk use. All seven screenshots and the looping walkthrough were recaptured from the current UI at 2880 × 1800.

## 0.11.1

- Show ChatGPT, Gemini, and Claude response-header latency in Network settings using the server's current route.
- Reduce allocations in trajectory pagination, preserve ordered chat and event updates, and limit store subscriptions to the state each panel reads.
- Preserve asynchronous Claude credential lookup on macOS.

- Let agents ask task questions in chat through ACP forms or the switch tool. Combine browser and device-code sign-in, simplify the memory panel, and estimate context components with local model-family tokenizers.

- Reconnect stale browser sockets after wake, retry temporary harness startup failures, and show Codex transport recovery in turn steps. Surface unrecovered connections as resumable turn failures.

- Keep dispatch cards and reconnecting chat in sync with paused, resumed, and cancelled work. Cancel queued turns promptly and retain unsaved integration edits.
- Preserve chat scroll position and expanded threads, isolate project memory searches, and improve keyboard navigation, dialogs, and file previews.

- Show the running tool or latest agent activity in the live timeline, with expandable steps available before the first reply.
- Export sessions from the sidebar and copy their IDs. Pasted IDs use session titles in the composer and link to those sessions in chat. Agents can read transcripts explicitly referenced by the user.
- Stop turns during harness startup, recover from stalled setup, and fix text and image paste from the desktop context menu.
- Display Antigravity subagent roles and tasks, with nested updates when supplied by the harness.
- Tighten workspace path and command approvals, keep trajectory reads scoped, and protect integration worktrees during agent edits and merges.
- Load earlier chat history, keep welcome-screen sends in their original project, and preserve IME composition and multiline drafts.
- Record Antigravity model-loading diagnostics as failures, reconnect its ACP process on the next turn, and show cancellations and errors as turn outcomes with expandable details.
- Resume a cancelled or failed turn in chat with its original task and attachments, without composing a new message.
- Detect missing Antigravity model choices during ACP startup, and keep the workspace sidebar below the title bar in a dismissible drawer on narrow windows.

## 0.10.1

- Validate and test desktop proxy URLs before saving. Apply proxy changes and restore automatic settings without a restart.
- Replace the abbreviated dependency list in About with the third-party license viewer entry.
- Verify Antigravity separate profiles through ACP so Windows Credential Manager sign-ins are recognized and the active profile's model catalog can load.

## 0.10.0

- Check explicit outbound proxies at startup, every minute, and on demand from Settings. Switch to direct routing when the check fails and resume proxy routing after recovery.
- Add a Windows Store AppX build with Store-managed updates. Attach the verified Store-signed AppX to its corresponding GitHub release and keep macOS disk images unsigned.
- Unify Settings layouts, open third-party notices in a read-only viewer, and show operation feedback in dismissible in-app notifications.
- Test explicit proxies with a real HTTPS request before using them. Antigravity background probes use a non-browser sign-in flow, and an authentication error offers a link to Harnesses settings.
- Use the desktop system proxy or an explicit desktop Network setting for the app and its harnesses. Add `--proxy` for the standalone server, keep loopback traffic direct, and fall back to a direct connection when an explicit proxy is unreachable.
- Improve Antigravity sign-in with complete provider links, support for callback URLs, and clearer separate-profile and exchange status.
- Add opt-in desktop and browser notifications for approval requests and finished turns.
- Use the native directory picker in the desktop app and keep session cleanup running in the background.
- Let users and agents revise project facts, hide duplicates, and search current facts alongside prior jobs.

## 0.8.0

- Render Antigravity replies with nested lists, deeper headings, and bold text containing inline code. Preserve workspace file previews and expandable code and detail blocks.
- Add Approve for me, Require approval, and Full access, and apply the session's mode to each persona's harness. Clear resolved approval cards from chat and automatically approve registered switch tools for every persona.
- Show agent replies in chronological segments, label messages sent to peers, and record skill use in the shared turn timeline.
- Paste or attach images in the composer and send them to harnesses that accept image prompts.

## 0.7.1

- Fix project folders hanging when opened in the Windows desktop app. Time out stalled folder-picker requests and allow navigation to continue.

## 0.7.0

- Refuse privileged launches in the desktop app and standalone CLI. Close browser-authenticated sockets at session expiry.
- Disable Git hooks and filesystem monitor callbacks in managed operations. Managed diffs use Git's built-in output.

- Require HTTPS for direct LAN access. Exchange fragment-based pairing links for expiring browser sessions and keep credentials out of API and WebSocket query strings.
- Keep the MCP bridge on loopback and bind its credentials to the session and member. Limit HTML preview grants to the opened site and static assets.

- Add desktop context menus for copying or quoting selected messages and for copying or pasting in the composer and terminal.
- Match the Windows title bar and native window controls to the selected app theme.

## 0.6.0

- Check for GitHub release updates in Settings → About. Verify desktop downloads and hand installation to the Windows installer or macOS disk image.
- Add `meta-harness update`, `install`, and `uninstall` for standalone release binaries. Stage and verify updates before replacing the installed binary.
- Build installer and standalone update assets for Windows x64 and macOS Apple Silicon and Intel. Publish the GitHub release after all platform builds succeed.

- Keep the composer and Skills settings in sync when switching projects or opening files quickly.
- Protect installed skills from duplicate imports and validate a bundle before installing its contents.
- Keep skill discovery within its designated directories and check every file in a brokered tool approval.
- Finish pending ACP requests when a harness shuts down. Clean up timed-out peer consultations before accepting another turn.
- Allow a brokered terminal to stop while another request is waiting for its exit. Keep the MCP bridge reachable on loopback when the web server binds to a LAN address.
- Preserve staged files when creating the first session worktree. Keep cache cleanup away from unrelated folders and workspaces being created.
- Restore partially streamed replies after reconnecting or returning to a session, without duplicating text.
- Cancel active turns before resetting harnesses during context compaction, and apply session metadata updates atomically.

## 0.5.0

- Add Agent Skills support across group chats (`SKILL.md` bundles in `<MH_DATA_DIR>/skills/` plus repo-local `.agents/skills/` discovery, `/skill-name` composer pills, auto-approved `skill_list` / `skill_read` MCP tools & read-only brokered file access, and inline skill activity pills).
- Add **Settings → Skills** to install skills from local folders, Git / GitHub URLs, or inline authoring, plus enable/disable toggles, file inspection/editing, built-in reset, and uninstall.
- Bundle and auto-synchronize the preinstalled **`Meta-Harness Docs`** (`/meta-harness-docs`) skill with full usage, crate architecture, ACP/worktree invariant, and contributor self-bootstrapping guides.

## 0.4.0

- Archive, restore, and delete linked Codex and compatible Claude Code conversations in their original profiles. Preserve conversation references across context resets and profile changes, and report when a harness keeps its own history.
- Distinguish harness-reported context usage from estimates and use the reported window for the active model.
- Open Project Memory with `/memory` even when a Quick Session or no harness is active.
- Summarize internal switch calls in the activity timeline and keep native child-session updates separate from the parent turn.
- Add an illustrated usage guide and a README walkthrough of multi-agent collaboration.

## 0.3.0

- Route leading recipient lists directly and resolve ambiguous inline references with a hidden orchestrator pass.
- Show shared Antigravity CLI usage by default with a note when a private profile is active.
- Give Worktree, Strict, and Auto their own approval-mode icons.
- Show one compact waiting indicator and display approval cards as soon as a request arrives.
- Automatically grant one-time approval to registered switch MCP tools during orchestrator turns. Session dispatch confirmation continues to apply when enabled.

## 0.2.0

- Render HTML files inside the file preview, including relative styles and scripts.
- Open the browser when the standalone CLI starts on loopback.
- Show connection, workspace, model catalog, and subscription loading status during startup.
- Show the GitHub repository and six-character build commit in About.
- Refresh the workspace documentation and retire the completed implementation plan.

## 0.1.0

- Added collaborative ACP sessions with worktree isolation, mention routing, trajectories, and project memory.
- Added provider quotas, separate harness profiles, global personas, and portable settings backups.
- Added Electron and standalone tray releases, in-page file previews, a persistent terminal drawer, and cross-platform CI.
