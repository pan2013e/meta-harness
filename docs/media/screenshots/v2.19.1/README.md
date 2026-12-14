# Meta-Harness v2.19.1 screenshots

The offline fixture captures desktop and mobile in Obsidian Studio, Tokyo Night, Catppuccin Mocha, and Paper Daylight. Each manifest records its viewports and image inventory.

| Gallery | Coverage | Inventory |
| --- | --- | --- |
| [Workbench](workbench/index.html) | Chat, files, terminal, Sketchboard, Settings, jobs, recovery, and routing | [Manifest](workbench/manifest.json) |
| [iPhone safe areas](headers/index.html) | Workspace, open drawer, Settings, and a bottom sheet with simulated 59 px top and 34 px bottom insets | [Manifest](headers/manifest.json) |
| [Notifications](notifications/index.html) | Mobile push and browser notifications | [Manifest](notifications/manifest.json) |
| [Session base updates](base-update/index.html) | Review and apply incoming base commits | [Manifest](base-update/manifest.json) |
| [Storage and caches](storage-caches/index.html) | Cache accounting and cleanup | [Manifest](storage-caches/manifest.json) |

## iPhone safe areas
[Compare the top and bottom edges](safe-area-edges.png) · [Connection status at startup](headers/daylight/safe-area-connection-status.png)

| Theme | Workspace | Drawer | Settings | Bottom sheet |
| --- | --- | --- | --- | --- |
| Obsidian Studio | [Workspace](headers/obsidian/safe-area-workspace.png) | [Drawer](headers/obsidian/safe-area-drawer.png) | [Settings](headers/obsidian/safe-area-settings.png) | [Sheet](headers/obsidian/safe-area-sheet.png) |
| Tokyo Night | [Workspace](headers/tokyo-night/safe-area-workspace.png) | [Drawer](headers/tokyo-night/safe-area-drawer.png) | [Settings](headers/tokyo-night/safe-area-settings.png) | [Sheet](headers/tokyo-night/safe-area-sheet.png) |
| Catppuccin Mocha | [Workspace](headers/catppuccin/safe-area-workspace.png) | [Drawer](headers/catppuccin/safe-area-drawer.png) | [Settings](headers/catppuccin/safe-area-settings.png) | [Sheet](headers/catppuccin/safe-area-sheet.png) |
| Paper Daylight | [Workspace](headers/daylight/safe-area-workspace.png) | [Drawer](headers/daylight/safe-area-drawer.png) | [Settings](headers/daylight/safe-area-settings.png) | [Sheet](headers/daylight/safe-area-sheet.png) |

The WebKit captures show page paint at 390×844. The native status-bar tint and blur still need a physical iPhone check.
