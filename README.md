# Meta-Harness

Work with Codex, Claude Code, and Antigravity in one local group chat. Ask one agent to investigate a file, or let an orchestrator divide a task among several agents. In a Git project, agents can edit in parallel in separate worktrees. Review their combined changes before bringing them into your checkout.

![The user approves an orchestrator dispatch to Codex and Claude, reviews their combined changes, tests the outage preview, and completes the Sketchboard checklist](docs/media/demo.gif)

In the `pulse-api` demo, the orchestrator assigns the dashboard to Codex and the HTTP contract to Claude. Confirm the dispatch, review their combined changes, then simulate an outage and check it off on the shared Sketchboard. [Open the full-size animation](docs/media/demo.gif)

## Install and launch

| Platform | How to start |
| --- | --- |
| Windows x64 | Install the desktop app from the [Microsoft Store](https://apps.microsoft.com/detail/9NJWR5NG65RC). You can also install the signed AppX from a GitHub release once it is attached. |
| Apple Silicon Mac | Download the unsigned ARM64 disk image and follow the [Mac installation and Gatekeeper steps](#install-on-apple-silicon). |
| Docker on Linux ARM64 or AMD64 | Pull the versioned image from GHCR and copy its Compose files. [Remote deployment](docs/REMOTE.md) |

[Compare features across native Windows, macOS, Linux and Docker](docs/FEATURE-AVAILABILITY.md).

Launch Meta-Harness from a standard user account. [GitHub Releases](https://github.com/pan2013e/meta-harness/releases)

Install Git for worktree isolation and sign in to at least one harness on the machine running Meta-Harness. The default Codex and Claude Code launchers need Node.js and `npx`. For Antigravity, install the Antigravity CLI (`agy`). [Example harness configuration](configs/harnesses.example.toml)

Native Git worktrees are the default. **Virtual worktrees (Beta)** fetch file contents on demand. **SSH workspaces (Beta)** keep harnesses and sign-in on the Meta-Harness backend while Git and workspace commands run on the SSH host. Both options need a filesystem driver on the backend machine (WinFsp, FUSE-T, or Linux FUSE). See [workspace setup](docs/USAGE.md#1-workspaces-projects-vs-quick-sessions).

### Install on Apple Silicon

The Mac build is unsigned and has no Apple notarization. Download `meta-harness-desktop-macos-arm64.dmg` from the [official releases](https://github.com/pan2013e/meta-harness/releases). If you saved it in Downloads, check its SHA-256 in Terminal.

```sh
shasum -a 256 "$HOME/Downloads/meta-harness-desktop-macos-arm64.dmg"
```

1. Compare the result with the digest for that exact release asset. Stop if it differs. A matching digest verifies the download, but Apple has not reviewed the app.
2. Open the disk image, drag **Meta-Harness** into **Applications**, eject the image, and try opening the installed app.
3. If macOS says it cannot verify the developer and you trust this release, dismiss the message. Open **System Settings → Privacy & Security**, scroll to **Security**, and choose **Open Anyway** for Meta-Harness. Confirm the app name and authenticate if prompted. If the option has disappeared, try opening the app again first.
4. Launch normally from Applications on later runs. If macOS reports malware or damage, stop and check the download. On a managed Mac, follow your administrator's installation policy.

These steps approve only this app. See [Apple's guide to opening downloaded apps](https://support.apple.com/en-us/102445).

## Public web access

> [!WARNING]
> **Give access only to the workspace owner.** A paired browser or app bearer token can use an interactive shell as the container's runtime account (`node`). That includes access to workspace files, SQLite history, and signed-in harness credentials.
>
> Prefer [Tailnet-only access](docs/REMOTE.md#tailnet-only-access) or an authenticating reverse proxy. If you publish the app over HTTPS, keep pairing URLs private, avoid mounting sensitive host folders into `/workspace`, use **Require approval** for untrusted repositories, and update the image regularly. Review the [web security audit](docs/SECURITY-AUDIT.md) for deployment limits and third-party dependencies.

Use a versioned Linux image from GHCR on a host or VM with Landlock ABI 6 (introduced in Linux 6.12). The image includes Codex, Claude Code, Antigravity, and their ACP launchers. Pair in your browser, then manage passkeys and devices in **Settings → Authentication**. [Docker setup, updates, and deployment options](docs/REMOTE.md)

## Your first chat

1. On the welcome screen, use **First-Run Doctor** to check Git and harness availability. Open **Harnesses & Models** to configure a profile, then choose **Re-check**. You can return to the same settings through **Workspace → Settings**.
2. Select **Open** in the sidebar to choose a project, or choose **Quick Sessions** for a scratch workspace. A folder without Git can use a shared working directory, where agents take turns editing the same files.
3. Send a message such as `@codex explain how this project starts`. A leading list such as `@codex @claude` addresses both agents. Leave off the handles to let the session orchestrator answer or delegate. **New** starts a draft and the chat appears in the sidebar after your first send.
4. Expand **Worked** when it appears under an agent reply to inspect its steps. Open **Files** in the sidebar or follow a file link in chat to preview the result.
5. When a Git project session has changes, open **Review & Promote** in the header. Inspect individual files, then merge, squash, or apply an unstaged patch to your project checkout. [Review and promotion workflow](docs/USAGE.md#review--promote-changes)

![The orchestrator proposes two parallel tasks for Codex and Claude and waits for confirmation](docs/media/workspace-chat.png)

Use the tabs in the header to return to chat or revisit an open file, diff, Sketchboard, side chat, or shell. On narrow screens, open **Workspace actions** for secondary controls.

### Connect GitHub

Open **Settings → GitHub** to sign in with [GitHub CLI](https://cli.github.com/). Docker includes the CLI. For a native installation, install it on the machine running Meta-Harness. Choose **Clone repository** to search repositories your account can access, including private and organization repositories. You can also paste a Git URL.

Container agents have a separate access switch that defaults to off. Review the [GitHub account and permission details](docs/USAGE.md#connect-github) before enabling it. An SSH workspace uses the SSH host's own Git credentials.

Read the [usage guide](docs/USAGE.md) for file editing, side chats, approvals, Sketchboards, and shortcuts. For storage locations, updates, and removal, see [installation maintenance](docs/USAGE.md#updates-and-removal).

### Upgrades and support

Back up your projects and app data before upgrading. When the database schema changes, Meta-Harness also saves a [private SQLite snapshot](docs/USAGE.md#database-upgrade-backups). Keep enough free space for that copy on a filesystem that supports hard links.

To report a problem, reproduce it and choose **Settings → About → Export diagnostics** before restarting. Review the [diagnostics report](docs/USAGE.md#sharing-a-diagnostics-report) before sharing it. Keep settings exports, pairing links, and database backups private.

## Build from source

Use Node.js 24, npm, Git, stable Rust, sccache, and a native C/C++ toolchain. From the repository root, run `node scripts/build.mjs --cli-only` for the standalone server or `node scripts/build.mjs` to build Electron too. [Toolchain and packaging instructions](docs/DEVELOPMENT.md)

### Local development

- Contributors can find setup and hot reload in the [developer guide](docs/DEVELOPMENT.md#local-development), and build, test, and screenshot commands in the [helper script guide](docs/SCRIPTS.md). For architecture, see the [technical specification](docs/SPECIFICATION.md).
- Coding agents working on this repository start with [AGENTS.md](AGENTS.md). Agents working inside the app can load the bundled [Meta-Harness Docs skill](skills/meta-harness-docs/SKILL.md).
- To see where agent tokens go and how prompt caching affects cost, read [token economics](docs/TOKEN-ECONOMICS.md).
- See the [changelog](CHANGELOG.md) and [manual release checklist](docs/RELEASE-CHECKLIST.md) for release history and verification.
