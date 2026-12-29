# Run agents on other devices through enrolled nodes

Status: accepted on 2026-12-28, not yet implemented. Depends on [ADR 0004](0004-desktop-as-hub-client.md) only for the desktop experience. [ADR 0006](0006-every-agent-runs-on-a-node.md) extends it to every setup.

Agents often need to run where the work is: a Mac for an iOS build, a Windows PC for a driver, or a server with a private service. Today every agent process runs on the Hub's computer, and a group chat is tied to one project. A **node** is a copy of Meta-Harness that the owner installs and starts on another device. It connects to the Hub and runs agents in directories that the owner offers on that device. Those agents join group chats with the existing messages, consults, approvals and whiteboards.

SSH workspaces solve a different problem. They keep the harness on the Hub and send only files and commands to the other computer. With a node, the harness, its sign-in, its tools and its files are all on the device.

## Terms

- **Hub:** the backend that owns chats, routing, approvals and the database.
- **Node:** a Meta-Harness installation enrolled with a Hub. It has one key, whether or not it is online. A **device** is the computer that it runs on.
- **Offered directory:** a setting on the node. Its local user lets the Hub place agents in this directory or inside it.
- **Workspace:** the directory where a member works.
- **Remote member:** a session member placed in a workspace on another device. A member is a harness, an optional persona and a location. `@claude-mac` and `@claude-win` are two members with separate context, approvals and conversation history.

## Responsibilities

| Hub | Node |
| --- | --- |
| Chat, mentions, hop limit, consult cycle detection | ACP processes and their lifetime |
| Turn identity, cancellation and approval cards | File and terminal broker, enforcing the node's local limits |
| Whiteboards, memory, quota display | Git status and diffs |
| Which members exist and where they are placed | Which directories exist and the highest permission mode allowed |

The split is at the member runtime, above ACP. The Hub asks for a turn and receives a stream of events. Forwarding raw ACP would leave file and terminal requests to be answered on the wrong computer.

The Hub addresses every member through one small **runner** interface: start a turn, cancel it, receive its events and approval requests, and learn how it ended. A node implements it with the current supervisor and broker. ADR 0006 uses the same interface for agents on the Hub's own computer. Paths, processes and ACP state stay behind the runner. Optional features, such as the model list and Git inspection, are separate calls that a runner may not support.

The Hub must know a member's placement before it prepares a workspace. Today the router resolves, and sometimes creates, a path on the Hub first.

On the node, the MCP bridge talks to a loopback relay owned by the node process. The relay forwards calls over the node connection. The Hub takes the caller's identity from the connection and the lease, never from a value supplied by the agent.

## Connection

The node opens one outbound WebSocket to a dedicated Hub endpoint, so a device behind NAT needs no open port. The Hub must have a valid HTTPS address, which can be public or limited to a private network such as Tailscale. Plain HTTP is accepted only for a native Hub on the same computer.

The proxy that ends TLS is trusted, as it already is for the owner's own session. Its connection to the Hub must stay on the same host or use verified TLS, and nothing else may reach the Hub directly. The [reverse proxy guide](../REMOTE.md#reverse-proxy-on-the-docker-host) covers this setup. A proxy outside the owner's control would need an established end-to-end secure transport, which this design does not include.

The Hub endpoint is separate from the owner API. A node credential cannot call an owner route, and an owner session cannot act as a node. Requests with a browser `Origin` are refused as an extra precaution. Both sides negotiate a protocol version. The Hub supports the current and previous versions and refuses others with an update message. The Hub never sends executables or updates to a node.

### Starting in any order

The node always starts the connection, and the Hub never needs to find a node. After enrollment, the node has the Hub's address, the Hub's public key and its own key on disk. The Hub has the device's public key in its database. Either side can therefore start first or restart alone.

- A node that cannot reach the Hub keeps running and keeps trying. The first retry is immediate. Later ones wait longer, with a random part, up to 30 seconds. It never gives up because of a network failure.
- It tries again at once when the network changes or the computer wakes.
- No turn starts without the Hub. A turn that was already running follows the rules under Losing the connection.
- Only an answer signed with the Hub's stored key counts as a refusal. If that Hub says the device was revoked, the node stops trying and tells its user. If it says that the device is suspended or unknown, or that the versions do not match, the node tries every few minutes, because the owner may restore a backup, approve the device or update the Hub.
- Errors from DNS, TLS or a proxy are network failures. So is a server that cannot prove it holds the Hub's key. The node sends it nothing, warns its user and keeps trying, because the address may be wrong only for a while.
- The node never deletes its own key or settings because of an answer from the network.
- Only enrollment needs the Hub to be running at that moment.

The node process itself must be running. Starting it with the operating system is a later convenience. In a container, the restart policy does this.

## Enrollment and authentication

Enrollment has two steps, like approving a sign-in with an authenticator app.

1. The owner chooses **Add device** and verifies with a passkey. The Hub issues a random invitation that works once and expires after ten minutes.
2. On the device, `meta-harness node join <hub>` prompts for the invitation. The node creates its own key pair and proves that it holds the private key. The invitation is claimed at that moment by that one key.
3. The device displays a six-digit code. The owner types that code into the Hub, next to the device's reported name and system. Typing it confirms that the pending request came from the device in front of them, even if someone else obtained the invitation. The code belongs to that key and request. Approval, cancellation, expiry or three wrong attempts end it.

The code confirms one enrollment. It does not prove what the device is, and it is never used to sign in later. After enrollment, both sides sign on every connection before any command is accepted. Each signature covers both identities, the Hub's address, the signer's role, the protocol version and fresh values from both sides. It is valid once, on that connection.

The node stores the Hub's public key at enrollment, so someone who takes over the Hub's domain name cannot direct its devices. The Hub's key is part of its backups. There is no silent rotation: replacing the key means enrolling the devices again.

A new Hub address is a separate case. The Hub cannot redirect a node. The device's user enters the new address locally, and the node connects only if the Hub there proves that it holds the same key. The device keeps its enrollment.

The private key stays on the device in a file that only the current user can read. The Hub stores the public key. The owner can revoke a node at any time. The Hub refuses it from that moment and tells it to stop before closing the connection. A device that is offline stops when it next reaches the Hub or when its grace period ends, whichever comes first. A second connection with the same key replaces the first and is shown to the owner.

A native Hub has no passkeys, because they need a remote hostname. It can enroll only a node that runs on the same computer as the same user, which is useful for adding directories outside the current project. That node reads its invitation from the Hub's private data directory, which replaces steps 1 to 3. This path depends on the Hub's deployment type. It never relies on a request arriving from a loopback address, because proxied requests do too.

There is no public queue of unapproved devices. Without a valid invitation the endpoint reveals nothing and is rate limited.

## Protecting the Hub

Adding nodes raises the value of the Hub. Someone who controls it can direct agents on every enrolled device. These requirements apply before the first node can be enrolled on a Hub that is reachable from other devices:

- The Hub runs in the container deployment, has at least one passkey, and is in **passkey-only mode**. The setup screen recommends a second passkey.
- In passkey-only mode the pairing token is refused everywhere: as an API credential, for signing in, and as proof of identity. Today it is accepted in all three places, and it always counts as recently verified. Whoever holds it can add a passkey.
- Turning the mode on requires a new passkey assertion or a command on the Hub's host. The owner first reviews the registered passkeys and removes any they do not recognize, because the pairing token could have been used to add one.
- Passkey-only mode accepts sign-in only at the HTTPS origin the owner reviewed when enabling it. Passkeys for other origins remain stored and cannot sign in. Changing the Hub address requires recovery on the host.
- Turning the mode on ends every existing browser session, open socket and unfinished sign-in, because the Hub does not record which of them began with the token. The mode is stored and stays on even after all nodes are revoked. Only a command on the Hub's host can turn it off, and that suspends all nodes.
- Enrolling or restoring a node, adding or removing a passkey, and sending a credential to a node each require a new passkey assertion. The assertion is tied to that action, its target, the login and the Hub's address, and works once.

If every passkey is lost, or the Hub's hostname changes, the owner stops the Hub and runs a recovery command on the Hub's host. The command and the Hub hold the same exclusive lock. The command revokes previous logins, suspends all nodes and prints a link that works once and expires after ten minutes. After the Hub restarts, the link can only register a new passkey at the specified HTTPS origin. It cannot sign the owner in or grant API access. The owner then signs in and restores each node. After a hostname change, each device also needs the new address, as described under Enrollment.

After successful recovery, only the newly registered passkey is active at the recovered address. Keep the old credentials and labels there as inactive records. Leave other addresses unchanged. An expired link or failed registration does not change any passkey.

Disabling passkey-only mode requires a separate explicit command while the Hub is stopped.

Agents on the Hub cannot reach node credentials or the owner controls for nodes. They interact with remote members only through the switch.

## Protecting the device

The node decides for itself what it will run, whatever the Hub approved. A turn request names a workspace in an offered directory, a harness, a model, an effort level, a permission mode and any narrower path limits. It cannot supply a path outside the offered directories, an executable, launch arguments, environment variables or a sign-in profile. Those come from the device's own configuration. The node resolves the real path and applies the strictest combination of its limits and the Hub's, both in its broker and in the harness's own permission settings.

The offered directories and the highest permission mode are set on the device, and the Hub can only choose something stricter. The default ceiling is **Approve for me**. **Full access** must be enabled locally for each offered directory. The node keeps its own log of the turns it accepted, the approvals it received and the commands it brokered.

**These limits are not a sandbox.** A native harness runs as the user who started the node. Commands that it runs can read other files that this user can read, even when only one directory is offered. They can also read the device's private key and change the node's local settings. The key is protected from the network and from other users of the device. The limits restrict what the Hub can request directly. Neither stops a malicious agent that is already running there, or a compromised Hub that tells an agent to run harmful commands within its permissions. A native node does not offer that boundary. A person who needs it should run the node in a container that isolates its agents, as the Hub's container does. A separate account or virtual machine protects the rest of the device, but not the node's own key. The setup screen must say this. The node refuses to run as root or with an elevated Windows token.

Messages from another device are untrusted input to an agent, as they are today between local agents. A remote member can ask another member to act, and the receiving node's limits still apply.

## Lifecycle

| Action | Where | Result |
| --- | --- | --- |
| `node join` / `node leave` | Device | Enroll this device and choose the directories it offers, or remove it |
| `node offer <dir>` / `node withdraw <dir>` | Device | Offer or withdraw a directory later |
| Add or remove a member | Hub | Place an agent in an offered directory or one inside it |
| Revoke a node | Hub | Refuse it at once and stop its turns, as described under Enrollment |

Offering a directory never changes it. Withdrawing it stops its agents and ends access, and never deletes files. Chat history stays on the Hub.

Only one member at a time can run a writable turn in a checkout, or in a directory that contains it or lies inside it. A worktree that Meta-Harness manages is a checkout of its own, even when it is stored inside the project folder, so it can be used at the same time as that folder. This is already so today. Keeping an agent out of other checkouts is a matter of permissions, not of locks: the broker refuses changes to managed worktrees and shared Git data from a member working in the folder around them, including moving or deleting a parent directory. Worker isolation enforces this for every process. A native node cannot, as Protecting the device explains. The node resolves links and aliases first. The lock covers every chat and every node process of the same user on that device. It cannot detect the same files reached from another device, such as a network share, or edits by other programs.

### Leases

Every remote turn runs under a **lease** stored by the Hub. It records the node, member, workspace, turn, request and a generation number. The hop budget belongs to the request, as [ADR 0007](0007-one-agent-answers-each-request.md) describes, and is shared by all its turns, including after a restart. The node saves that it accepted a turn before it starts the harness. If it crashes in between, the turn is reported as interrupted and is not retried.

Both sides save each change to a lease, a Stop, a revocation or an event position before they acknowledge it. A restart on either side therefore continues from what the other was told.

Both sides exchange heartbeats. The node measures the lease from when it sent the last heartbeat that the Hub acknowledged. The Hub measures from when it received that heartbeat and adds a margin. The node's lease therefore ends first. Both clocks include time asleep.

The end of a lease does not prove that the old process has exited. When the lease ends on the Hub, the Hub can close the turn. Only the node can admit the next writer to the directory, after the previous harness and its terminals have exited. Until then it refuses to start an overlapping turn. A heartbeat that arrives after a lease has ended does not renew it. The node needs a new lease with a higher generation number.

### Losing the connection

- A running turn continues for a grace period, ten minutes by default. The device can set a shorter period but not a longer one. When it ends, the node stops the turn even if it needs no input, because Stop cannot reach it. The node keeps the events and files, and the Hub marks the turn interrupted.
- The node numbers its events and saves them before sending. The Hub stores each event together with its position before acknowledging it, so replay neither loses nor repeats one.
- Approvals, questions and switch calls wait for the connection. Consults keep their existing deadline and return an error when it passes. The inactivity timer is paused while the device is offline, and the lease takes its place.
- On reconnection, the Hub first replaces any older connection from the device. It then applies revocations, expired leases and pending Stops. Only then does it accept output, approvals or new work.
- **Stop** during an outage is stored and shown as pending. If Stop, revocation or expiry is recorded before the turn's completion arrives, the turn stays stopped and its late output is added to history only. Otherwise, a turn that finished offline completes normally.
- A Hub restart is treated as a lost connection. Startup recovery leaves turns with a valid lease open and restores them when the device returns. Approvals and consults that were waiting inside the old Hub process are cancelled, and the agent can ask again. Turns on the Hub itself are interrupted, as today. A restart of the node interrupts its turns.
- New messages wait on the Hub. An interrupted turn is never rerun automatically.

### Requests from a turn

Replayed output and live requests are separate. Each switch call and approval carries its own ID and belongs to the turn and lease that made it. The Hub checks both when it applies the change. Today a switch call is matched to whichever turn the caller has active, so a delayed request could be credited to a newer turn.

A repeated ID returns the recorded result. If the result of a change is unknown after a lost connection, the agent is told so and must check before trying again. An approval covers one exact pending operation on one device. The first release offers only **Allow once** and **Deny**. Withdrawing the directory or revoking the node cancels pending approvals and calls.

## Reading another agent's workspace

Agents on one computer can often read each other's files directly. Agents on different devices cannot, and asking in chat costs a turn and returns only a summary. Three read-only tools fill this gap: `workspace_list`, `workspace_read` and `workspace_search`. Each names a member of the same chat. They work the same way for members on one node or on two.

**Inside the member's working directory**, the member's node answers directly. No agent turn, message, hop or approval is needed, and the member can be busy. Results are paged and size-limited, and include the branch, revision and whether there are uncommitted changes, because files can change while the member works. Ignored files, which often hold secrets, are treated as outside the directory. In a folder without Git, hidden files are too. These are defaults that reduce accidents. They do not detect secrets in ordinary files.

**The node that holds the files enforces this**, whatever the Hub asked for:

- It looks up the member's registered checkout itself and does not accept a path for it from the Hub.
- The limits of both members apply. A requester with path limits can use these tools only in a workspace of the same project, where its limits apply to the same relative paths.
- Listing, searching and reading use the same rules, so a search cannot reveal a name or a line that a read would refuse.
- Files are opened relative to the already opened directory, without following links, so a path cannot be swapped between the check and the read.
- Git internals, Meta-Harness's private Git state, the device's keys, node settings and harness profiles are always refused.

The device's user can turn these tools off for an offered directory. Every read appears in the requesting turn's steps and in the log on the device that answered. If the device is offline, the tool returns an error at once. File contents from another agent are untrusted input.

**Outside the working directory**, the other agent must agree, and the existing consult is the way to ask. The requester names the file and the reason. The other agent reads the file itself and answers with what it is willing to share, or refuses. Nobody else can agree in its place. If it needs the owner's approval to read the file, it asks as usual. If it is busy, offline or part of a deadlock, the consult fails with that reason, and the requester can try again later.

There is no separate permission to store, check or revoke. The cost is one turn of the other agent, and large files are awkward to share this way.

## Git

An offered directory belongs to its device. Meta-Harness does not commit, merge, switch branches or promote there. The agent works on the current branch and shares code through ordinary pushes and pull requests with the device's own Git credentials. The Hub shows the branch, revision, uncommitted state and a size-limited diff.

Two members on the same repository are not integrated automatically. Integration across nodes can be added later. Members that share a managed workspace on one node keep the current worktree flow, as ADR 0006 describes.

## Chats, repositories and memory

One project currently determines a chat's owner, its workspace and its memory. These are separated. ADR 0006 defines a project as a codebase without a path. In this section, a repository means that project.

- **Chat ownership.** A chat can have a home project, which keeps the current sidebar, integration worktree and local members. A chat made only of remote members needs none. Deleting a home project still deletes its chats. The confirmation lists the remote members affected. The Hub then refuses new turns, stores a stop request for each remote turn and deletes the chats. The stop requests are kept apart from the chats, so a device that is offline still receives them.
- **Workspace.** Each member's placement decides where its turn runs. The Hub never interprets a node path as its own.
- **Repository.** Memory belongs to the project, independent of any path.

The node reports its Git remote without credentials, and the Hub uses it to suggest a repository. The owner confirms the link. A matching address alone is not proof, because forks and mirrors can look alike. A directory can also have no repository and therefore no memory.

- The repository is fixed when a turn starts. Changing a link affects later turns only.
- A member recalls and records memory only for its own repository, and a finished job is filed under the repository of the turn that did it. The orchestrator follows the same rule. The owner can search all of them.
- Deleting a project deletes its memory, as today. The confirmation lists the workspaces on every device that still use it. Their files are not touched.
- Chat messages and their attachments are visible to every member. The owner sees this before adding a member from another repository.
- A chat that spans repositories uses a whiteboard of its own. Sharing a project's board with it needs a separate confirmation.

## Subscriptions

Each device signs in to its harness separately, using the same provider account if the owner wishes. Copying one login file between devices is not supported, because each copy refreshes its tokens independently and can invalidate the others.

For Claude Code, the owner can choose to send a long-lived token created with `claude setup-token` to selected nodes. The node keeps it in memory and passes it only to the Claude process. It is off by default. Code run by that agent may be able to read the token, and revoking the node does not revoke it at the provider. The interface must say both.

Quota is tracked per harness today, so a limit on one account would pause every device. Remote usage starts out separate for each device, or is shown as unavailable. The Hub combines devices only when the provider confirms that they use the same account. It then uses the newest reading and does not add readings together.

## Considered Options

- **Restrict the Hub and nodes to one private network.** Not required. Network location is not an identity, and a compromised device on the same network could connect. Tailscale remains a useful extra layer.
- **Authenticate each connection with a time-based code (TOTP).** Rejected. An unattended node would have to store the shared secret, which makes it a password that the Hub also holds. A device key gives the Hub nothing worth stealing, and the typed code keeps the human confirmation.
- **Mutual TLS.** Rejected as the main method. The supported deployments end TLS at a proxy, which would need certificate handling for nodes.
- **Hub starts nodes over SSH.** Rejected. It needs an SSH server and reachable address on every device.
- **Forward ACP over the network.** Rejected for the reason given under Responsibilities. The ACP remote transport is still a draft.
- **Connect complete Hubs to each other.** Rejected. Two databases would have to agree on message order, hop limits and consult cycles.
- **One member with several directories.** Rejected. Context, approvals and resumption would need to be tracked per directory, which is what separate members already provide.

## Consequences

- The runner interface and its shared types live in `mh-core`. A new `mh-node` crate holds the wire protocol, the node process and the Hub's side of the connection. `mh-server` accepts and authenticates the connection. `mh-switch` keeps routing and depends only on the interface. The node does not open the Hub database.
- Sessions, members, projects, memory and whiteboards need schema changes. A project requires a unique path on the Hub, a member assumes a local worktree, and memory tools, prompts and curation all read the session's project.
- Startup recovery, Stop and MCP call checks need the lease and turn identity described above. They currently rely on state in memory.
- `AGENTS.md` changes when this ships. The invariants on worktrees, project memory, crate boundaries and the MCP bridge must cover remote members. The native loopback rule stays.
- Linux has no prebuilt native binary today. Nodes need one, and Windows needs a command-line package outside the Store.
- Scripts that call a Hub's API with the pairing token stop working in passkey-only mode. A scoped API credential would be a separate decision.
- A public Hub becomes a more attractive target. The security audit needs a node threat model, and enrollment, replay, revocation and offline fencing need automated tests before release.

## First public release

The [roadmap](../ROADMAP.md) gives the full order of work. The first release for other devices includes enrollment, reconnecting, leases, offline replay, consults, approvals, chats that span repositories and reading another agent's workspace.

Memory is off for remote members. Automatic curation is paused in chats that span repositories, because it files results under the chat's home project. Local members can still recall and record memory there.

On other devices, the first release leaves out Web Shell, file editing, port previews, scheduled jobs, plan runs, side chats and an integrating orchestrator. A device must allow Web Shell locally once it is available. A forked chat keeps its history but not its remote members.
