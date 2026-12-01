# Meta-Harness

Work with Codex, Claude Code, Antigravity, Gemini CLI, or a custom ACP agent in one local group chat. Ask one agent to investigate a file, or let an orchestrator divide a task among several agents. In a Git project, agents can edit in parallel in separate worktrees. Review their combined changes before bringing them into your checkout.

![A group chat about a health endpoint, a peer consult, the resulting Git diff, and the running HTML preview](docs/media/demo.gif)

In the `pulse-api` demo, Codex asks Claude which HTTP status to return when a dependency fails. Follow their decision into the Git diff and the service dashboard. [Open the full-size animation](docs/media/demo.gif)

## Install and launch

| Platform | How to start |
| --- | --- |
| Windows x64 | Install the desktop app from the [Microsoft Store](https://apps.microsoft.com/detail/9NJWR5NG65RC). You can also install the signed AppX from a GitHub release once it is attached. |
| Apple Silicon Mac | Download `meta-harness-desktop-macos-arm64.dmg`, open it, and drag Meta-Harness into Applications. The published disk image is unsigned. |
| Standalone on Windows x64 or Apple Silicon | Download the `meta-harness-cli-*` binary for your platform. On macOS, run `chmod +x ./meta-harness-cli-macos-arm64` first. Launch it to open the workspace in your browser. |
| Linux or Intel Mac | Build the standalone binary from source using the commands below. |

Release downloads are on the [GitHub Releases page](https://github.com/pan2013e/meta-harness/releases). Launch Meta-Harness from a standard user account. The standalone server opens at `http://127.0.0.1:4410`. For a foreground server without a browser or tray icon, pass both `--no-open` and `--no-tray`. [Remote access and pairing](docs/USAGE.md#7-cli-flags-environment-overrides--remote-access)

Install Git for worktree isolation and sign in to at least one harness on the machine running Meta-Harness. The default Codex and Claude Code configurations use npm ACP adapters, so have Node.js and `npx` available when using those launchers. Antigravity runs `agy acp` with `gemini --acp` as its fallback. [Example adapter configuration](configs/harnesses.example.toml)

## Public web access

Download the deployment bundle from a GitHub release and pull the versioned multi-architecture image from GHCR, or load its release archive with Docker. It runs as an ordinary Linux user and publishes HTTPS on host loopback port 4411 for your reverse proxy. Pair once with the printed access key, then add a passkey in **Settings → Authentication**. The same panel has **Log out**. The image includes Git, a C/C++ toolchain, Python, uv, Node.js and npm. [Mac mini over Tailscale with Linux Caddy, folder sharing and custom tools](docs/REMOTE.md)

## Your first chat

1. Open **Settings → Harnesses & Models** and check that your harness appears. This is also where you can choose a model, check usage, or sign in with a separate profile.
2. Select **Open** in the sidebar to choose a project, or choose **Quick Sessions** for a scratch workspace. A folder without Git can use a shared working directory, where agents take turns editing the same files.
3. Send a message such as `@codex explain how this project starts`. A leading list such as `@codex @claude` addresses both agents. Leave off the handles to let the session orchestrator answer or delegate. **New** starts a draft and the chat appears in the sidebar after your first send.
4. Open a reply’s turn steps to inspect tool calls, follow a file link to preview the result, or use **Shell** to try it. When a Git project session has changes, open the diff in the header. If someone else has committed to the base branch, the review shows its current commit alongside your session’s starting commit. Promote by merge or squash, or apply an unstaged patch to the checked-out base branch. [Working alongside another agent](docs/USAGE.md#when-another-agent-works-directly-on-the-base-branch)

![Example group chat with an orchestrator dispatch and a conversation between agents](docs/media/workspace-chat.png)

Use the tabs in the header to switch between a chat, its previews, and its shell.

The [usage guide](docs/USAGE.md) covers approvals, follow-up questions, skills, memory, quotas, session recovery, and shortcuts. For storage locations, updates, and removal, see [installation maintenance](docs/USAGE.md#updates-and-removal).

## Build from source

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

- [Technical specification and API reference](docs/SPECIFICATION.md)
- [Contributor instructions and verification commands](AGENTS.md)
- [Changelog](CHANGELOG.md)
