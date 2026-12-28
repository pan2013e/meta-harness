# Run every agent on a node, including on one computer

Status: accepted on 2026-12-28, not yet implemented. Builds on [ADR 0005](0005-distributed-agent-nodes.md). See the [roadmap](../ROADMAP.md) for the order of work.

ADR 0005 added nodes beside the current design, so an agent could run either on the Hub or on a node. Keeping both would mean two ways to start a turn, read a file and use Git. Instead, **the Hub never runs agents or touches project files. Every agent runs on a node.** One computer and one container become setups in which the Hub and a node are in the same process.

| Setup | Hub | Agents |
| --- | --- | --- |
| Desktop app or native CLI | On this computer, loopback only | Built-in node |
| Single container, as today | In the container | Built-in node |
| Separate containers | In its own container | A node in another container |
| Several devices | In a container | Any mix of the above and enrolled devices |

The first two setups keep their current behavior, commands, data and defaults. They are not a legacy mode with separate code.

## One contract, two transports

The Hub reaches every node through one contract: turns, workspaces, files, Git, terminals, previews, harness sign-in, models and usage. The built-in node receives these calls in memory. Other nodes receive the same calls over the connection in ADR 0005.

Every feature is built from four kinds of message, each with its own typed content:

| Kind | Example | Rule |
| --- | --- | --- |
| **Command** | Start a turn, publish work | Changes something. It has an ID. The node saves the command before acting on it and the result afterwards. Sending the same ID again never repeats the action. |
| **Query** | List files, show a diff | Changes nothing. It is paged, and is simply repeated if it fails. |
| **Event** | Agent output, turn ended | Numbered and saved by the node before it is sent, and acknowledged by the Hub after it is saved there. |
| **Stream** | Terminal, port preview | Live bytes with their own limits. A slow stream never delays commands, events or heartbeats. |

The built-in node lives and stops with its Hub. It needs no enrollment, network lease or offline period, and it cannot be revoked. It does not save events a second time, because the Hub saves them in the same process. It has no recovery code of its own. When the Hub restarts, the built-in node restarts too, and its turns end as they do on any node that restarts.

**A turn's workspace is one transaction on the node.** The node prepares the checkout, locks it, runs the turn, saves the work and merges it. Locks and private Git state never leave the node, and the Hub never opens a path that a node reports. The Hub decides whose turn is next and what happens after a conflict, including whether to ask the orchestrator.

- The Hub refers to a workspace by an ID and the revision it expects. The node answers with a defined result, such as published, nothing to publish, conflict, or changed since.
- One moment decides between Stop and publishing: the Hub records its permission to publish. A Stop recorded earlier prevents the change. A later Stop does not. Permission is not success. The node still checks the expected revision, and the chat shows the work as published only after the node confirms it. Changed since, failed and unknown are shown as such.
- If an answer is lost, the Hub asks for the recorded result by ID. If the node stopped after acting but before saving the result, it checks what it can, such as the branch. If it still cannot tell, the result is "unknown" and says what to check. This also covers a push to a Git host that may or may not have arrived, as it does today.

The program has three roles in one binary. `meta-harness` runs a Hub with a built-in node and stays the default. `meta-harness hub` runs only the Hub. `meta-harness node` runs only a node.

The build enforces the boundary. Hub libraries may depend on the contract but not on the crates that start processes or use Git, directly or through another crate. Only the program's entry point puts a Hub and a built-in node together. When a feature moves to the contract, the old path is deleted in the same change.

## Separate containers

The Hub container holds the database, sign-in and web app. It has no project files, harness profiles or agent processes. An agent that breaks out of its limits in the node container cannot reach the Hub's database or keys.

Today one setting, `MH_REMOTE_ROOT`, allows a public listener, turns on passkeys, chooses the workspace folder and requires worker isolation. These become separate. The Hub's deployment type is set explicitly when it starts and controls the listener and passkeys, even with no workspace folder. The workspace folder and worker isolation belong to the node. A native Hub still listens on loopback only, and the deployment type is never guessed from the address of a request.

The two containers use separate volumes and keys. They share no runtime directory, host socket or process namespace.

For port previews, the Hub checks that the owner may open the preview. The node finds the program that is listening and the checkout it belongs to. Each stream is tied to one device, workspace, port and permission. The node connection never becomes a general proxy.

The existing protections move with the agents: Landlock, private Git state, environment filtering, worker scopes and egress rules. Only containers that run agents need the kernel features that these use. Isolating agents remains the owner's choice for each node. A native node is supported with the limits described in ADR 0005.

A node in the same Compose project is enrolled like any other device. The Hub must be in passkey-only mode first, with no exception. Passkeys are currently refused on `localhost`, so a Hub used only at that address stays in a single container.

Moving from one container to two is optional and uses the normal backup. With everything stopped, the owner restores the Hub's data into a new Hub volume and the harness profiles into a new node volume, and gives the workspace volume to the node. Today one volume holds both the Hub's data and the harness profiles, so neither new container may mount the old one. It stays offline as a backup. After enrolling the node, the owner assigns the existing workspaces to it, and the node checks each worktree before use.

There is no tool for moving back. The guide says that the old volume lacks anything written after the move, and that the old container must not be started again beside the new one.

A Hub with no node online still shows chats and accepts messages. Turns, routing by an orchestrator and memory curation wait for a node.

## Projects without a path

Today a project is a folder on the Hub, so creating one starts with a folder picker. Agents in one chat can now use different directories, so the folder belongs to the agent's placement.

- A **project** is a codebase known to the Hub. It has a name, memory, whiteboards and chats. It has no path.
- A **workspace** is a directory on a node, optionally linked to a project. The node and the directory's real path identify it. Settings that describe files, such as the check command, seed directories and worktree type, belong to it.
- A **chat** has members, each placed in a workspace. It can have a home project.

This replaces the separate project and repository records proposed in ADR 0005. Its rules for confirming a link, for memory and for deletion apply to projects.

A chat uses a workspace in one of two modes:

| Mode | Behavior |
| --- | --- |
| **Managed** | The current flow: an integration worktree, a worktree for each member, automatic merges, checks and promotion. All its members are on the same node. |
| **Direct** | Agents work in the directory as it is, one writable turn at a time. Meta-Harness does not commit, merge or promote there. |

A chat has at most one managed workspace and any number of direct ones. Members that share a direct directory cannot consult each other, as in shared-folder chats today, because each would wait for the other's turn to end. An orchestrator that integrates work must be on the node with the managed workspace. Managed is the default for a Git project on a built-in node. Direct is the default on other devices.

**Choosing directories.** The person at the device chooses which directories it offers when setting up the node, and can change them there later. The desktop app shows the native folder picker. In the Hub, starting a chat means choosing agents and, for each one, a device and a directory inside what that device offers. The Hub suggests the project from the directory's Git remote. The last choices are remembered.

On one computer, **Open folder** remains as a shortcut. The person is already at the device, so it offers the folder and starts a chat there in one step. It finds an existing workspace by node and real path. A matching Git remote is only a suggestion for the project. In a container, the shared workspace root is offered from the start.

### Existing chats

An upgrade never changes how a chat uses its files. The mode belongs to the chat, because one project can have chats of both kinds today.

| Today | After the upgrade |
| --- | --- |
| Git project, separate worktrees | Managed, with the same worktrees, branches and base |
| Git project, shared folder | Direct, in the project folder |
| Folder without Git | Direct, in that folder |
| Quick Session, separate worktrees | Managed, in its own folder on the built-in node, without a project |
| Quick Session, shared folder | Direct, in its own folder, without a project |
| Side chat | Uses its parent chat's workspace with its current limits |
| SSH project | Read-only, as described below |

IDs, chat history, memory, whiteboards, access limits and settings are kept. Turns in a shared-folder chat still run one at a time. The new directory lock also stops two chats from writing to the same folder at once. That is a change, and the release notes must say so. An upgrade that finds a Git operation half finished leaves it for the existing recovery to complete.

## Rules that keep the code simple

- **Each fact has one owner.** The Hub owns chats, requests, routing, permissions and the state of each turn. The node owns files, processes, Git and locks, and reports what actually happened. A copy on the other side is only for display.
- **One state machine for turns.** A turn is queued, preparing, running, finishing or ended with a reason. The allowed changes are one pure function in `mh-core` with a table of tests. Stop, a restart, an expired lease and a lost answer are inputs to it, not special cases elsewhere. Three facts are stored beside it, because they can still be open when the state has changed: a Stop that the node has not confirmed, whether the node's processes have exited, and the result of publishing.
- **Differences stay behind one interface.** Managed and direct workspaces are two implementations of the same interface, and so are the two transports. Code in the Hub does not ask whether a node is built in or remote, or which mode a workspace has.
- **State that must survive a restart is in the database.** In v3.0.0, `router.rs` has 7,509 lines, and its `SessionRuntime` keeps about 25 fields in memory, many of them about turns. Turn state moves out of it, and the file is divided by responsibility as work moves.

### Size to design for

The design target is ten nodes and twenty agents working in one chat. v3.0.0 would reach these limits first:

- **Database writes.** All access shares one locked connection, and agent events are written one at a time. Events are grouped for a few tens of milliseconds and saved in one transaction by a single writer. The acknowledgment covers the whole group. Heartbeats are not written unless a lease changes.
- **Live updates.** All chats share one channel with 1,024 places, and a browser that falls behind must reconnect and reload. Each chat gets its own channel, and detailed steps go only to browsers that show them.
- **Noise.** Helper results go only to the agent that asked, as ADR 0007 describes. The interface groups members by node and shows a count instead of a label for every working agent.

## Retiring SSH workspaces

SSH workspaces (Beta) are removed. They keep the agent on one computer and its files on another, which adds a second file, Git and terminal path to every feature. A node on the remote computer replaces them.

Copy-on-write seeding and virtual worktrees (Beta) stay. They become features of a node's managed workspaces.

- One release announces the removal. SSH workspaces are then removed before their code would have to move to the new contract. This leaves a gap: between the removal and the first release of nodes, new versions have no way to work on another computer's files. The release notes call this a breaking change and name the last version that supports it.
- Before the removal, a release adds an export command. For each SSH chat it saves changes that may not have reached the remote computer, including untracked and ignored files, in a form that can be restored without the SSH feature. It works when the remote computer is unreachable, can be run again and deletes nothing. A database backup is not enough, because these changes are stored outside the database.
- The upgrade lists SSH chats that have not been exported and keeps their local files. It never deletes worktrees or branches on the remote computer.
- Chats, memory and whiteboards remain. The chats are read-only until their project is linked to a new workspace.
- Git remotes that use SSH are a different feature and stay.
- A computer that cannot run a harness, or cannot reach its provider, has no replacement.

## Considered Options

- **Keep the current local path and add nodes beside it.** Rejected. Every feature and fix would need two versions, and the local one would slowly become the old branch.
- **Always run the built-in node as a separate process.** Rejected for now. It would add another process and another failure to a single-computer setup without a security benefit, since both run as the same user. The contract allows it later.
- **Require separate containers.** Rejected. The single container is simpler, and its worker isolation already keeps agents away from the Hub's data.
- **Rewrite in a long-lived branch.** Rejected. Moving one feature at a time keeps each release usable and tested.
- **Let the Hub browse a device to choose a directory.** Rejected. It would show the whole device to anyone who controls the Hub.

## Consequences

- This is a large refactor. In v3.0.0, 50 files in `mh-switch` and `mh-server` use `mh-acp` directly, on 288 lines.
- The runner interface in ADR 0005 becomes part of the node contract. The contract lives in `mh-core`. `mh-node` implements it with `mh-acp` and `mh-vfs`. `mh-switch` no longer depends on `mh-acp`.
- Existing projects become a project and a workspace on the built-in node, and each chat keeps its mode. The database is backed up before the change, as it is for other upgrades.
- File previews, Web Shell and port previews must work as streams over the contract before the separate container setup can ship.
- `AGENTS.md`, `CONTEXT.md` and the specification change with each step that ships. The SSH rules are removed.
