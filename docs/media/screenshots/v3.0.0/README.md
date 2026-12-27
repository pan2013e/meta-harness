# Meta-Harness v3.0.0 screenshots

Open a gallery locally to filter by workflow and compare the four themes. The offline fixture uses synthetic projects, conversations, terminal output, account settings, and storage figures. Each manifest lists the browser, theme, viewport, and file for each capture.

| Gallery | Coverage | Inventory |
| --- | --- | --- |
| [Workbench](workbench/index.html) | Editor, Git, parallel chat, terminal, Sketchboard, settings, scheduled jobs, and recovery | [Manifest](workbench/manifest.json) |
| [Session base updates](base-update/index.html) | Review incoming commits before updating a session | [Manifest](base-update/manifest.json) |
| [Storage and caches](storage-caches/index.html) | Disk usage, shared dependency caches, and cleanup | [Manifest](storage-caches/manifest.json) |
| [Notifications](notifications/index.html) | Browser notifications and mobile push preferences | [Manifest](notifications/manifest.json) |
| [iPhone safe areas](headers/index.html) | Workspace, drawer, Settings, Saved versions, and connection status | [Manifest](headers/manifest.json) |

## Explore the new workspace

[View eight close-ups of the updated menus, composer, notices and navigation](controls.png)

The app bundles Plus Jakarta Sans for conversations and controls and JetBrains Mono for code. [Appearance settings](workbench/obsidian/20-settings-appearance.png)

| Workflow | Desktop | Mobile |
| --- | --- | --- |
| Choose a workspace mode | [Draft settings](workbench/obsidian/77-draft.png) | [New chat](workspace-mode.png) · [Settings](workbench/daylight/78-mobile-draft.png) |
| Switch tabs within a chat | [Workspace tabs](workbench/daylight/08-multi-tab-header.png) | [Open tabs on a phone](mobile-tabs.png) |
| Find session tools | [Session actions](workbench/daylight/88-session-actions.png) | [Workspace actions](workbench/daylight/24-mobile-actions-menu.png) |
| Read a conversation | [Chat](workbench/obsidian/02-chat-workspace.png) · [Expanded steps](workbench/obsidian/03-chat-steps-expanded.png) | [Chat](workbench/obsidian/23-mobile-chat.png) · [Harness logos](harness-logos.png) |
| Compare member context | [All members](workbench/obsidian/79-context.png) | [Compact usage list](workbench/daylight/80-mobile-context.png) |
| Track parallel work | [Two active agents](workbench/daylight/81-parallel.png) | [Live activity above the composer](workbench/daylight/82-mobile-parallel.png) |
| Find pending decisions | [Attention, unread messages and a custom answer](workbench/obsidian/86-attention.png) | [Filtered chats](workbench/daylight/87-mobile-attention.png) |
| Edit a session file | [Files and Monaco](workbench/tokyo-night/04-sidebar-files-and-edit.png) | [Editor](workbench/tokyo-night/85-mobile-editor.png) |
| Review changes | [Source control and diff](workbench/catppuccin/07-diff-review.png) | [Git tab](workbench/catppuccin/83-mobile-git.png) · [Diff actions](workbench/catppuccin/84-mobile-diff.png) |

[Side chats and agent names](workbench/daylight/05-side-chats-menu.png) · [Project memory in Settings](workbench/obsidian/10-project-memory.png) · [Queued handoff](workbench/daylight/67-queued-review.png) · [Mobile recovery](workbench/tokyo-night/62-mobile-recovered-branch.png)

## iPhone safe areas

[Compare the top and bottom edges](safe-area-edges.png) · [Connection status at startup](headers/daylight/safe-area-connection-status.png)

The WebKit fixture simulates a 59 px top inset and a 34 px bottom inset.

| Theme | Workspace | Drawer | Settings | Saved versions |
| --- | --- | --- | --- | --- |
| Obsidian Studio | [Workspace](headers/obsidian/safe-area-workspace.png) | [Drawer](headers/obsidian/safe-area-drawer.png) | [Settings](headers/obsidian/safe-area-settings.png) | [Saved versions](headers/obsidian/safe-area-sheet.png) |
| Tokyo Night | [Workspace](headers/tokyo-night/safe-area-workspace.png) | [Drawer](headers/tokyo-night/safe-area-drawer.png) | [Settings](headers/tokyo-night/safe-area-settings.png) | [Saved versions](headers/tokyo-night/safe-area-sheet.png) |
| Catppuccin Mocha | [Workspace](headers/catppuccin/safe-area-workspace.png) | [Drawer](headers/catppuccin/safe-area-drawer.png) | [Settings](headers/catppuccin/safe-area-settings.png) | [Saved versions](headers/catppuccin/safe-area-sheet.png) |
| Paper Daylight | [Workspace](headers/daylight/safe-area-workspace.png) | [Drawer](headers/daylight/safe-area-drawer.png) | [Settings](headers/daylight/safe-area-settings.png) | [Saved versions](headers/daylight/safe-area-sheet.png) |

The WebKit captures show page paint at 390×844. The native status-bar tint and blur still need a physical iPhone check.
