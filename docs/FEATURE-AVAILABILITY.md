# Feature availability by platform

Choose the column for the machine **running the backend**. An iPhone connected to Docker uses the Linux container’s files, tools, and harness profiles. A browser connected to a local Windows server uses the Windows account that started it.

| Feature | Windows native | macOS native | Linux native | Linux Docker |
| --- | --- | --- | --- | --- |
| Distribution | Store desktop app or signed x64 AppX once attached | Unsigned Apple Silicon DMG | Build the standalone server from source | GHCR image for AMD64 and ARM64 |
| Interface | Desktop or local browser | Desktop or local browser | Local browser | Browser on desktop or phone |
| Folder picker | System picker in desktop app, server picker in browser | Same as Windows | Server picker | Server picker inside the mounted workspace |
| Network access | Loopback | Loopback | Loopback | HTTPS and authenticated access, including LAN or remote browsers |
| Git worktrees and promotion | Yes | Yes | Yes | Yes, native worktrees by default |
| Virtual worktrees (Beta) | WinFsp | FUSE-T | FUSE and mount helper | FUSE Compose override and host mount support |
| SSH projects (Beta) | OpenSSH and WinFsp | OpenSSH and FUSE-T | OpenSSH and FUSE | FUSE override and operator opt-in with `MH_ALLOW_REMOTE_SSH=1` |
| Web Shell for local projects | PowerShell or Command Prompt | User shell or `/bin/sh` | User shell or `/bin/sh` | Container shell |
| Harness installation | Local CLIs and adapters | Local CLIs and adapters | Local CLIs and adapters | Bundled Codex, Claude Code and Antigravity |
| Check CLI and ACP versions | Yes | Yes | Yes | Yes |
| Update harness components | Supported native launchers | Supported native launchers | Supported native launchers | Replace the image |
| GitHub repository picker | Install native `gh.exe` | Install `gh` | Install `gh` | Bundled `gh`, sign in inside the container |
| Agent GitHub permissions | Local account | Local account | Local account | Separate deployment-wide opt-in, off by default |
| Private worker Git, failed-handoff checkpoints and `git_publish_pr` | No | No | No | Eligible local managed turns only |
| HTML and file previews | Yes | Yes | Yes | Yes |
| In-app demo port previews | No | No | No | Allowed loopback ports via `MH_PORT_PREVIEW_PORTS` |
| Scheduled jobs | While running | While running | While running | While running |
| Notifications | Desktop app or browser | Desktop app or browser | Browser | Browser and opt-in mobile push for scheduled jobs |
| Application update | Store for desktop | **About → Check for updates** for desktop | Rebuild and install | Pull and recreate with the same volumes and overrides |

## What changes with the workspace

- **All deployments** support group chat, Quick Sessions, model and effort selection, permission prompts, the sidebar Attention list, Sketchboards, and project memory. Harness-specific features such as history import, session fork, live usage, and available models depend on provider support and sign-in. An unavailable usage window has no known remaining percentage.
- **Git projects** need Git with file-based refs for managed isolation. Review changes in the integration checkout and promote them explicitly. A non-Git folder uses serialized shared-folder work until you initialize Git. No optional filesystem driver is needed for ordinary local worktrees.
- **SSH projects** keep harnesses and credentials on the backend. Git worktrees, Web Shell, ACP terminal commands and checks run on the SSH host. Configure batch authentication and verify the host key on the backend before connecting. The remote account supplies its own Git credentials. Container agent GitHub grants do not travel over SSH.
- **Docker** is a single-owner deployment. The isolated Linux worker can preserve a failed turn’s Git state for review. Publishing a PR also requires an unrestricted writable managed turn, an eligible GitHub origin, and enabled agent access. A push is immediately visible on GitHub, independently of later promotion. Demo preview ownership can be unknown if the server cannot identify the listening process.

## Choosing a setup

Use a native installation for an existing local toolchain. Install Git, sign in with the same account that starts the backend, and make the CLIs available on its PATH. The standalone server can be built from source on each native OS and uses local browser access. For a phone or a second computer, deploy Docker and pair each browser. On iPhone, use the Home Screen app for scheduled-job push.

[Install and launch](../README.md#install-and-launch) · [Workspace and GitHub setup](USAGE.md#1-workspaces-projects-vs-quick-sessions) · [Remote deployment](REMOTE.md) · [Enable FUSE in Docker](REMOTE.md#enable-virtual-worktrees-in-docker) · [Source builds](DEVELOPMENT.md)
