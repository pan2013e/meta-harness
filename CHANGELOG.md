# Changelog

## Unreleased

- Show Antigravity quota diagnostics for the selected profile and provide a separate shared CLI usage check. Preserve native history on archive, clean linked IDs on delete, and allow transcript-based continuation when a harness cannot fork native context.
- Display the current project checkout in diff review. Guard promotion against a stale reviewed commit, local edits, and conflicts with work committed outside Meta-Harness.
- Load diff totals separately from patch text, cap previews while reading Git output, and avoid writing untracked file contents into temporary Git objects. Reduce repeated storage scans during cleanup.
- Align the sidebar and tab-bar dividers. Group Session settings for direct guidance, hop limits, and approval mode with consistent keyboard, touch, and theme behavior.
- Refresh the README walkthrough and all seven documentation screenshots from the current interface at 2880 × 1800.

- Preserve untracked files during archive, Git exclusion rules containing non-UTF-8 bytes, and Unicode and renamed paths in change reports. Apply patch promotions from older subfolder projects across the full repository.
- Report Git worktree setup failures before starting a chat. Honor configured isolation and automatic-merge settings, preserve built-in harness settings under partial overrides, and accept server options on either side of `serve`.
- Preserve terminal output through process exit, including the newest bytes when a harness requests a limit. Recognize PowerShell-only harness launchers on Windows.
- Keep failed chat loads retryable, preserve drafts across slow sends and navigation, and allow archived chats to be read before restoring them. Scope approval shortcuts to the displayed chat and show when a diff preview is partial.
- Keep quoted commands out of routing, carry attachments through `/compact`, cancel pending dispatch confirmations with Stop All, and deliver question answers to resumed harness conversations.
- Show the backend’s startup diagnostic in the desktop error dialog and keep a session’s orchestrator selection when a harness is temporarily unavailable.
- Roll back new worktrees and member records after a failed session creation. Preserve explicit member removals when reopening a chat, and cancel active sessions during project deletion.
- Reorganize installation and first-chat instructions, document custom adapters and promotion modes, and serve HTML preview assets through the Vite development proxy.
- Use one workspace header for tabs and chat controls. Add middle-click tab closing and keep session shells connected in their own tabs.
- Keep new chat drafts out of the sidebar until the first message is sent.
- Fix Windows Store startup on machines without MinGW and verify the backend loads with a system-only PATH during release builds.
- Use the Windows icon for the desktop window and open **Skills → Install Folder…** in the system folder picker.
- Pin chats in the project sidebar. Fork an idle Git-backed project chat, including its worktrees, transcript, and native conversations when all agents with existing context support ACP forking.
- Choose whether a message with a leading agent mention queues or interrupts that agent's current turn in **Settings → Session**.
- Open chats, file previews, and web pages in workspace tabs.
- Preserve unfinished question answers across session switches and group answered questions with Codex's matching tool calls.
- Report only the changes introduced by each automatic merge and wait for a fresh diff before enabling promotion.
- Recognize Codex permission frames for verified embedded switch calls by their current session and tool-call ID.
- Verify that an orchestrator actually merged the conflicting executor commit before reporting success. Preserve that commit when retrying conflict resolution.
- Keep composer drafts, quotes, attachments, and model choices when switching sessions. Enable quote-only sends and group resolved questions with their matching tool steps.
- Share the session menu style across chat, the composer, text fields, and the terminal. Show quoted selections in removable composer cards with speaker attribution.
- Show a loading state during session switches and move resolved question cards into the turn steps.
- Publish prebuilt packages for Windows x64 and Apple Silicon only. Intel Mac users can build locally from source.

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
