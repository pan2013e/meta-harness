# Meta-Harness v2.19.0 screenshots

These offline fixtures cover desktop and mobile in Obsidian Studio, Tokyo Night, Catppuccin Mocha, and Paper Daylight. Each manifest records the viewport and image inventory. The chats, provider responses, and repository details are synthetic.

| Gallery | Coverage | Inventory |
| --- | --- | --- |
| [Workbench](workbench/index.html) | Group chat, draft routing, files, terminal, Sketchboard, Settings, jobs, recovery, compaction, and handoffs | [Manifest](workbench/manifest.json) |
| [UI fixes](ui-fixes/index.html) | Reviewed desktop and iPhone captures for the 2.19.0 fixes | [Manifest](ui-fixes/manifest.json) |
| [iPhone header comparison](headers/index.html) | Workspace, Settings, and sidebar under a simulated 59 px top safe area in WebKit | [Manifest](headers/manifest.json) |
| [Notifications](notifications/index.html) | Per-device mobile push and browser notifications | [Manifest](notifications/manifest.json) |
| [Session base updates](base-update/index.html) | Review and apply incoming base commits | [Manifest](base-update/manifest.json) |
| [Storage and caches](storage-caches/index.html) | Cache accounting and cleanup | [Manifest](storage-caches/manifest.json) |

## Reviewed UI changes

The links show Obsidian unless a theme is named. The same views are available in each theme through the galleries.

| Review item | Screenshot |
| --- | --- |
| 1. Settings titles and long skill descriptions | [iPhone Skills](ui-fixes/obsidian/iphone-skills.png) |
| 2. Personas follows the Jobs list layout | [iPhone Personas](ui-fixes/obsidian/iphone-personas-populated.png) · [iPhone Jobs](ui-fixes/obsidian/iphone-jobs-populated.png) |
| 3. Harness account cards | [iPhone](ui-fixes/obsidian/iphone-harnesses-models.png) · [Desktop](ui-fixes/obsidian/desktop-harnesses-models.png) |
| 4. Hop-limit stepper | [Session](ui-fixes/obsidian/iphone-session-hop-limit.png) · [Draft](ui-fixes/obsidian/iphone-draft-hop-limit.png) · [App default](ui-fixes/obsidian/iphone-app-hop-default.png) |
| 5. Full-height Container tools | [iPhone](ui-fixes/obsidian/iphone-packages.png) · [Desktop](ui-fixes/obsidian/desktop-packages.png) |
| 6. Settings type and layout | [Code editor](ui-fixes/obsidian/iphone-appearance.png) · [Mobile push](ui-fixes/obsidian/iphone-notifications.png) |
| 7. Chat deletion and recovery files | [Deletion warning](ui-fixes/obsidian/iphone-delete-interrupted.png) · [Storage bundles](ui-fixes/obsidian/desktop-storage-bundles.png) |
| 8. Restored composer | [iPhone](ui-fixes/obsidian/iphone-composer.png) · [Desktop context usage](ui-fixes/obsidian/desktop-context-usage.png) |
| 9. Inbox and unread indicators | [Desktop Inbox](ui-fixes/obsidian/desktop-inbox-menu.png) · [Collapsed sidebar](ui-fixes/obsidian/desktop-sidebar-collapsed-inbox.png) · [iPhone menu](ui-fixes/obsidian/iphone-inbox-menu.png) |
| 10. iPhone top bar and safe area | [Obsidian comparison](headers/obsidian/header-comparison.png) · [Daylight comparison](headers/daylight/header-comparison.png) |
| 11. Cancellable base-update approval | [iPhone](ui-fixes/obsidian/iphone-base-update-pending.png) · [Desktop](ui-fixes/obsidian/desktop-base-update-pending.png) |

Native iOS Home Screen status-bar rendering still needs a physical-device check.
