# Meta-Harness

Work with Codex, Claude Code, Antigravity, Gemini CLI, or a custom ACP agent in one local group chat. Ask one agent to investigate a file, or let an orchestrator divide a task among several agents. In a Git project, agents can edit in parallel in separate worktrees. Review their combined changes before bringing them into your checkout.

![A group chat about a health endpoint, a peer consult, the resulting Git diff, and the running HTML preview](docs/media/demo.gif)

In the `pulse-api` demo, Codex asks Claude which HTTP status to return when a dependency fails. Follow their decision into the Git diff and the service dashboard. [Open the full-size animation](docs/media/demo.gif)

## Install and launch

| Platform | How to start |
| --- | --- |
| Windows x64 | Install the desktop app from the [Microsoft Store](https://apps.microsoft.com/detail/9NJWR5NG65RC). You can also install the signed AppX from a GitHub release once it is attached. |
| Apple Silicon Mac | Download the unsigned ARM64 disk image and follow the [Mac installation and Gatekeeper steps](#install-on-apple-silicon). |
| Docker on Linux ARM64 or AMD64 | Pull the versioned image from GHCR and copy its Compose files. [Remote deployment](docs/REMOTE.md) |

Launch Meta-Harness from a standard user account. [GitHub Releases](https://github.com/pan2013e/meta-harness/releases)

Install Git for worktree isolation and sign in to at least one harness on the machine running Meta-Harness. The default Codex and Claude Code configurations use npm ACP adapters, so have Node.js and `npx` available when using those launchers. Antigravity runs `agy acp` with `gemini --acp` as its fallback. [Example adapter configuration](configs/harnesses.example.toml)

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

Pull the versioned multi-architecture image from GHCR. The image includes the Compose files, update helper, and deployment guide. It runs as an ordinary Linux user and publishes HTTPS on host loopback port 4411 for your reverse proxy. The Docker host or VM needs Landlock signal scoping (ABI 6, introduced in Linux 6.12). Pair once with the printed pairing token, then add a passkey or manage signed-in devices in **Settings → Authentication** (**Log out** is available there and in the bottom-left **Workspace** menu). The image includes Codex, Claude Code, Antigravity, their ACP launchers, Bubblewrap, Git, a C/C++ toolchain, Python, uv, Node.js and npm. [Mac mini over Tailscale with Linux Caddy, folder sharing and custom tools](docs/REMOTE.md)

Set `MH_MAX_BACKEND_MEMORY_MIB` before launch or pass `--max-backend-memory-mib` to the standalone CLI to configure the optional backend RAM guard. The CLI flag takes precedence. [Docker configuration and memory scope](docs/REMOTE.md#backend-ram-guard)

## Your first chat

1. On the welcome screen, use **First-Run Doctor** to check Git and harness availability. Open **Harnesses & Models** to configure a profile, then choose **Re-check**. You can return to the same settings through **Workspace → Settings**.
2. Select **Open** in the sidebar to choose a project, or choose **Quick Sessions** for a scratch workspace. A folder without Git can use a shared working directory, where agents take turns editing the same files.
3. Send a message such as `@codex explain how this project starts`. A leading list such as `@codex @claude` addresses both agents. Leave off the handles to let the session orchestrator answer or delegate. **New** starts a draft and the chat appears in the sidebar after your first send.
4. Open a reply’s turn steps to inspect tool calls, follow a file link to preview the result, or use **Shell** to try it. When a Git project session has changes, open the diff in the header. If someone else has committed to the base branch, the review shows its current commit alongside your session’s starting commit. Promote by merge or squash, or apply an unstaged patch to the checked-out base branch. [Working alongside another agent](docs/USAGE.md#when-another-agent-works-directly-on-the-base-branch)

![Example group chat with an orchestrator dispatch and a conversation between agents](docs/media/workspace-chat.png)

Use the tabs in the header to switch between a chat, its previews, its Sketchboard, side chats, and its shell.

### Connect GitHub

Open **Settings → GitHub** to sign in with [GitHub CLI](https://cli.github.com/). Docker includes the CLI. For a native installation, install it on the machine running Meta-Harness. Choose **Clone repository** to search repositories your account can access, including private and organization repositories. You can also paste a Git URL.

Container agents have a separate access switch that defaults to off. Review the [GitHub account and permission details](docs/USAGE.md#connect-github) before enabling it. An SSH workspace uses the SSH host's own Git credentials.

The [usage guide](docs/USAGE.md) covers approvals, side chats, follow-up questions, Sketchboards, skills, memory, quotas, session recovery, and shortcuts. For storage locations, updates, and removal, see [installation maintenance](docs/USAGE.md#updates-and-removal).

### Upgrades and support

Back up your projects and app data before upgrading. When the database schema changes, Meta-Harness also saves a [private SQLite snapshot](docs/USAGE.md#database-upgrade-backups). Keep enough free space for that copy on a filesystem that supports hard links.

To report a problem, reproduce it and choose **Settings → About → Export diagnostics** before restarting. Review the [diagnostics report](docs/USAGE.md#sharing-a-diagnostics-report) before sharing it. Keep settings exports, pairing links, and database backups private.

## Build from source

You can develop Meta-Harness inside its own Docker workspace. The image includes GitHub CLI, Node.js, npm, a C/C++ compiler, and stable Rust with Cargo, rustfmt, and Clippy. [Develop inside the container](docs/REMOTE.md#develop-meta-harness-in-its-own-workspace)

Use Node.js 24, npm, Git, stable Rust, and a native C/C++ toolchain. Windows supports Visual Studio C++ Build Tools or WinLibs MinGW-w64. On macOS use Xcode Command Line Tools. On Linux install your distribution’s build tools. [Toolchain setup](AGENTS.md#3-environment--toolchain-bootstrap-notes-windows-macos--linux)

```sh
git clone https://github.com/pan2013e/meta-harness.git
cd meta-harness
node scripts/build.mjs --cli-only
```

The standalone binary is in `dist/cli`. To build the Electron app as well, run `node scripts/build.mjs` and look in `dist/desktop`. [Packaging, signing, and publishing](docs/SPECIFICATION.md#74-build-and-versioning)

### Local development

From the repository root, install the web dependencies, build the assets, and start the Rust server.

```sh
npm --prefix web ci
npm --prefix web run build
cargo run --locked --bin meta-harness -- --no-open --no-tray
```

Open `http://127.0.0.1:4410` to use the built frontend. For hot reload, leave the backend running and run `npm --prefix web run dev` in a second terminal. Open the URL printed by Vite (normally `http://localhost:5173`).

After building the web assets, run the browser suite from the repository root.

```sh
cargo build --locked --bin mh-test-fixture
npm --prefix web exec -- playwright install chromium firefox webkit
npm --prefix web run test:e2e
```

On Linux, add `--with-deps` to the browser installation command to install the required system libraries. CI runs the suite on Ubuntu, macOS, and Windows. The projects cover desktop Chromium, Firefox, and WebKit, plus Chromium with an Android profile and WebKit with an iPhone profile. Each test starts an isolated local Meta-Harness fixture with a mock agent. The suite exercises chat, sandboxed file previews, Project Memory, side chats, worktree settings, and Sketchboard navigation. All profiles check accessible controls. Chromium and WebKit also run axe in the settings dialog. The mobile profiles simulate the viewport and touch input. Physical-device checks remain part of manual release testing.

- [Technical specification and API reference](docs/SPECIFICATION.md) *(developers)*
- [Engineering contract and verification gates](AGENTS.md) *(contributors and coding agents)*
- [Manual release checklist](docs/RELEASE-CHECKLIST.md)
- [Changelog](CHANGELOG.md)
