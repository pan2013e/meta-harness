# Roadmap: Hub and nodes

This is the plan for moving Meta-Harness from one backend that does everything to a Hub with agents on nodes. The decisions and their reasons are in [ADR 0004](adr/0004-desktop-as-hub-client.md), [ADR 0005](adr/0005-distributed-agent-nodes.md), [ADR 0006](adr/0006-every-agent-runs-on-a-node.md) and [ADR 0007](adr/0007-one-agent-answers-each-request.md). This page covers the order of work and when each step is finished.

**Status:** design accepted on 2026-12-28. Step 0 is in progress. The plan is based on v3.0.0.

## Rules for every step

1. **Current setups keep working.** The desktop app, native CLI and single container pass their existing tests in every release. An upgrade needs no new setup unless the release notes say so.
2. **One path.** Code is written for the Hub and node design. When a feature moves, its old path is deleted in the same change. There is no legacy switch.
3. **Small releases.** Work merges to `main` one feature at a time. There is no long-lived rewrite branch.
4. **Behavior first.** Before a feature moves, tests record what it does today. A move does not also change behavior.
5. **Data is recoverable.** Each database change is backed up first and tested with a copy of an older database. An upgrade never deletes worktrees, branches or unsynced work.
6. **Simpler afterwards.** A step that moves code also removes what it replaces. The [rules in ADR 0006](adr/0006-every-agent-runs-on-a-node.md#rules-that-keep-the-code-simple) apply to all new code.

## Order

| Stage | Step | Result | Needs |
| --- | --- | --- | --- |
| **Now** | 0. Faster, steadier browser tests | A failed check means a real problem | None |
| | 1. Fix consults | Agents can ask each other again | None |
| | 2. One agent answers each request | Less noise in chat, and one report | None |
| **Prepare** | 3. Hub sign-in | A Hub can be locked to passkeys | None |
| | 4. Desktop client | The desktop app can open a remote Hub | None |
| | 5. Remove SSH workspaces | One less file and Git path to move | None |
| | 6. One state machine for turns | Restart and Stop follow one set of rules | 2 |
| | 7. Projects without paths | Projects, workspaces and chats are stored separately | 5 |
| **Nodes** | 8. Local turns through the contract | Every local agent runs on the built-in node | 6, 7 |
| | 9. First remote node (internal) | One agent works on another device | 3, 8 |
| | 10. Everything else through the contract | The Hub no longer touches files or processes | 8 |
| | 11. Remote nodes, first release | Devices work together in one chat | 9, and sign-in, models and usage from 10 |
| **Extend** | 12. Separate containers | The Hub and agents run in different containers | 10, 11 |
| | 13. Memory and diffs for remote agents | Each repository keeps its own memory | 11 |

Steps 0 to 5 do not depend on each other. Step 0 comes first because every later step waits for these tests before it can merge. Step 9 comes early on purpose. It tests the contract over a real network before the remaining features are moved to it.

## Steps

### 0. Faster, steadier browser tests

The last 60 CI runs up to 2026-12-28 show two problems:

- **Unreliable:** the browser tests failed in 22 jobs, more than any other check. In 7 of them, the same commit passed on the same system in another run. The other 15 may be real bugs or more unreliable tests. The failures are spread over many test files and all three systems.
- **Slow:** the browser tests take about 6 minutes per system. They start only after all Rust checks in the same job, so one failed browser test means running the whole job again. The median successful job takes 13 minutes on Ubuntu, 16 on macOS and 18 on Windows.

The [browser baseline](BROWSER-BASELINE.md) records the CI samples and a reproducible failure in `parallel-work.spec.ts`. Following a peer reply moved the question between pointer press and release. Chat now holds the question in place during interaction.

- [x] Record a baseline: time for each part, the slowest tests, and how often each test fails when the same commit runs many times
- [ ] Find the cause of each unreliable test, and fix the app when the app is at fault
- [x] Run the browser tests in their own CI jobs, so they start early and can be run again alone
- [x] Reuse browser downloads and the built test server where that saves time, and divide the tests by measured duration
- [x] Report a test that passes only on a second try as unreliable, not as passed

Tests are not skipped, weakened or given longer timeouts to make them pass. Every browser and system covered today stays covered.

**Finished when** the full browser suite passes 10 times in a row on each system without a second try, and the median time of the slowest CI job is 12 minutes or less. If the baseline shows that 12 minutes is not realistic, propose a new target with the measurements.

### 1. Fix consults

Two consults to Codex on 2026-12-28 ended after 12 to 17 seconds with only "operation cancelled". Every command in both turns failed at once. What the code and a test in the container show:

- A consult is read-only, so Codex is switched to its own read-only sandbox. That sandbox needs `bwrap`, which the container does not allow to start.
- Codex then asks to run the command without its sandbox. Meta-Harness refuses most such requests with an error. The Codex adapter treats an error as "cancel" and ends the whole turn.

The exact request that ended each turn was not recorded, so the first task is a test that reproduces it.

- [x] Offline tests that tell apart a sandbox that cannot start, a refused request, a Stop and a timeout
- [x] A refusal lets the turn continue when the harness offers that choice. Otherwise the refusal stands and is reported.
- [ ] Where worker isolation already enforces read-only access, use the adapter's mode for a sandbox provided by the host. First confirm that files, network and processes are limited for every child process.
- [x] The agent that asked is told the actual reason

The base container does not enforce network isolation for all descendants. Keep the Codex sandbox enabled. Consults and interactive side chats can use a [read-only file operation](READ-ONLY-FILES.md) without a shell. The real harness checks remain open.

**Finished when** a consult to each harness can read files and answer in the single container and on native installs, and the same tests pass for read-only side chats.

### 2. One agent answers each request

- [x] Stored requests and handoffs, as [ADR 0007](adr/0007-one-agent-answers-each-request.md) describes
- [x] A brief for helper turns that asks for a result, not a summary for the user
- [x] One report after all helpers have ended
- [ ] Helper turns folded, with approvals, questions, failures and conflicts always visible
- [ ] On a phone, one status line for all working agents instead of a label for each

**Finished when** tests cover several called agents, nested helpers, one agent working for two requests, a message that the orchestrator answers, passes on or splits, a failed helper, two helpers ending together, Stop, a used-up hop budget, an unavailable agent and a server restart. In each case the user gets exactly one report or sees the results directly.

### 3. Hub sign-in

- [ ] Passkey-only mode, turned on after the owner reviews the registered passkeys
- [ ] The pairing token is refused for the API, for sign-in and as proof of identity in this mode
- [ ] Sensitive actions need a passkey check tied to that action
- [ ] Recovery command on the Hub's host

**Finished when** tests show that the pairing token and sessions created before the switch cannot reach any owner route, and an owner who lost every passkey can recover.

### 4. Desktop client

- [ ] Hub list and connection screen, with the local Hub as the default
- [ ] Separate, smaller desktop bridge and storage for each remote Hub
- [ ] Interface checks use Hub capabilities instead of the presence of the desktop app
- [ ] Passkey sign-in tested in packaged macOS and Windows builds

**Finished when** the packaged app works with a local and a remote Hub, and tests show that a remote Hub cannot call local-only functions.

### 5. Remove SSH workspaces

- [ ] Remove the SSH workspace code, settings, Compose option, tests and documentation. Git remotes over SSH stay.
- [ ] Keep old SSH chats readable, without new turns
- [ ] A breaking-change entry in the changelog that names the last version with SSH workspaces

**Finished when:**

- An older database with SSH projects upgrades without losing chats, and no local or remote files are deleted.
- Fetching from and pushing to Git remotes over SSH still pass their tests.
- Copy-on-write seeding and local virtual worktrees still pass their tests.

### 6. One state machine for turns

- [ ] The allowed changes as a pure function in `mh-core`, with a table of tests
- [ ] Turn state, waiting Stops and publishing results in the database
- [ ] Move one kind of turn first and check its recovery, then the others
- [ ] Remove the turn fields from `SessionRuntime`, and divide `router.rs` by responsibility

**Finished when** every turn uses the state machine, a restart at any point gives the state that the table predicts, and Stop still reaches agents within 250 ms.

### 7. Projects without paths

- [ ] Test databases and folders for every kind of chat in ADR 0006, including one with a Git operation half finished
- [ ] Separate projects, workspaces and chat modes in the database and API
- [ ] Upgrade existing data according to the table in ADR 0006
- [ ] New chat flow, with **Open folder** still one step on one computer

**Finished when** every test database upgrades with the same IDs, chats, memory, settings, access limits, worktrees and turn order, and Quick Sessions and shared-folder chats behave as before.

### 8. Local turns through the contract

- [ ] Contract and a fake node for tests
- [ ] The whole turn as one change: preparing and locking the checkout, running, approvals, Stop, consults, saving, merging, checks, conflicts and recovery
- [ ] A lock for each checkout, then direct workspaces beside a managed one in the same chat
- [ ] Grouped event writes and a live channel for each chat

The change merges only when tests written before the move give the same results after it. They cover nested consults, a Stop before permission to publish, a publish that fails after permission, a publish that succeeds but whose answer is lost, a crash after a change but before its result is saved, conflicts passed to the orchestrator, recovery after a crash and an interrupted pull request push.

**Finished when:**

- Two local agents can work in different repositories in one chat.
- With ten fake nodes and twenty busy agents in one chat, Stop and approvals still arrive on time while one browser is slow and another reconnects.
- Startup time, memory use and Stop latency stay within limits recorded before the step begins.

### 9. First remote node (internal)

- [ ] The contract tests from step 8 pass over the network connection as well as in memory
- [ ] Enrollment, device keys, revocation and protocol versions
- [ ] Reconnecting in any start order
- [ ] One agent in a direct workspace: chat, approvals, Stop and withdrawing the directory
- [ ] Losing the connection stops the turn for now

**Finished when:**

- An agent on macOS, Windows and Linux can each complete a turn for a Hub on another computer.
- Tests cover the node starting first, the Hub starting first, two connections from one node, different versions, a server with the wrong key, and proxy errors. None of these is mistaken for a revocation.

### 10. Everything else through the contract

Each group is a separate change with its own before-and-after tests:

- [ ] Harness sign-in, models, usage, skills and updates
- [ ] Other Git actions: promotion, diffs, archiving and cleanup
- [ ] Files, previews, Web Shell and port previews
- [ ] Scheduled jobs, plan runs, storage cleanup and GitHub access

**Finished when** Hub libraries no longer depend on `mh-acp` or `mh-vfs`, directly or through another crate, and the build fails if that returns. In v3.0.0 there are 288 lines in 50 files to move.

### 11. Remote nodes, first release

- [ ] Leases, offline work for up to 10 minutes, replay and Hub restart, as inputs to the state machine from step 6
- [ ] Messages, consults and approvals across devices
- [ ] Read-only access to another agent's workspace
- [ ] Node packages for Linux, macOS and Windows
- [ ] Node threat model in the security audit

**Finished when** automated tests cut the connection, lose an acknowledgment and restart each side at every stage of a turn, and these rules always hold:

- Each event saved by the node appears in the chat once.
- A turn is never started twice, and a delayed request never changes anything for a newer turn.
- A Stop or revocation recorded before a turn's completion wins.
- An offline turn ends on time, including after the computer sleeps, and a late heartbeat does not revive it.
- A node crash leaves the turn interrupted, not rerun.

For reading another agent's workspace, tests cover hidden names in lists and searches, a path swapped for a link, path limits on either agent and a member moved to another directory.

### 12. Separate containers

- [ ] Hub deployment type that does not depend on a workspace folder
- [ ] Hub-only and node images, with a Compose file for both
- [ ] Managed workspaces, Web Shell and previews over the network
- [ ] Guide for moving from one container to two with a normal backup

**Finished when:**

- Both container setups pass the same tests.
- Passkey enrollment and recovery work on a Hub with no project files mounted.
- An agent in the node container cannot reach the Hub's database or keys, including the old copy from before the move, and a preview stream cannot reach another port or workspace.
- Following the guide on a copy of an older installation gives a working Hub and node.

### 13. Memory and diffs for remote agents

- [ ] Memory follows the project of the turn that created it
- [ ] Turn automatic curation back on in chats that span repositories
- [ ] Git status and diffs for direct workspaces

## Later, if there is a need

These are not planned steps. Each needs a reason from real use first.

- Starting a node with the operating system, or from the desktop app
- Guided harness sign-in from the Hub, and optional Claude tokens
- Usage combined for devices on the same account
- Automatic merging between nodes on the same repository

## Still to check

| Question | Needed before |
| --- | --- |
| Do passkeys work in packaged Electron builds on macOS and Windows? | Finishing step 4 |
| Can Antigravity stay signed in on several devices with one account? | Step 11 |

## Keeping this page current

Tick an item when it is merged, and update the status line when a step ships. Record a changed decision in its ADR first, then change the plan here.
