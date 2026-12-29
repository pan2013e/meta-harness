# Read-only file access for consults and side chats

Implementation notes for [step 1](ROADMAP.md). Real harness and multi-platform verification is pending.

## Why a file operation

Codex can fail to start its own sandbox inside a container. A refusal can let it continue, but it still needs a way to inspect a file. The base container does not enforce network isolation for all descendants. The filesystem and signal rules in `mh-acp/src/signal_scope.rs` set `handled_access_net` to zero. An environment proxy alone does not enforce egress. Keep the native Codex sandbox on every installation and leave `CODEX_ACP_EXTERNAL_SANDBOX` unset.

## Contract

The switch exposes `workspace_read_text` to consults and interactive read-only side chats. Excerpt-only recaps have no file tool. The switch authenticates the bridge, checks the active turn and cancellation epoch, and asks its existing workspace broker to read. The caller supplies a relative file path and optional starting line and line count. The broker derives the checkout from the turn. No caller can choose a session, member, repository, mount, working directory, shell, or environment.

For example, `{"path":"src/lib.rs","line":1,"limit":30}` requests the first 30 lines. Lines are one-based. The default page has 100 lines and the maximum is 200 lines or 32 KiB of text. Follow `next_line` until it is null. The broker rejects files over 8 MiB, binary data and individual lines that exceed the page budget.

1. Accept a nonempty path made of ordinary components. Reject absolute paths, parent components, Windows prefixes and streams, Git metadata and private Meta-Harness state. Constrain reads to the active checkout even when native settings would normally permit a wider project read. Keep skill and attachment access on their existing tools.
2. Reuse the file checks and scoped opens behind ACP `fs/read_text_file`. Require both the effective member scope and the task scope to permit the read. Resolve registered mounts through their workspace. Reject a changed parent, a substituted link, and non-regular files. Fail closed if the checkout is no longer the one owned by this turn. Never fall back to executing a command.
3. Return bounded UTF-8 text with the first line and a continuation position. Apply the byte limit while reading, including a single oversized line. Reject binary data and invalid ranges. A denied response must not disclose host paths or file contents.
4. Fence delivery against Stop and the consult deadline. Record the relative path, range and outcome in Steps. Keep the file body out of diagnostic logs and the group transcript. Let the harness choose what to report to the caller.

## Acceptance checks

- [x] An offline consult and a read-only side chat read a fixture file and answer after a simulated sandbox failure. The mock fails the turn if its command request is granted.
- [ ] Native and registered virtual worktrees return identical pages. Editing a file between requests cannot grant access to another checkout.
- [ ] Deny traversal, substituted links, special files, a stale turn, mismatched membership, private metadata, and files disallowed by either scope, including under full access.
- [ ] Stop during a blocked read signals within 250 ms. A late answer cannot reach the caller. Consult timeouts, cycle detection and hop accounting are unchanged.
- [ ] Verify each real harness on a native host and in a disposable single-container installation. Confirm no outbound network or write permission was added.

File reads will move behind the node contract with the rest of the broker.

## Operator checks

Use a disposable test repository with a short known text file. Do not point the checks at a working deployment. Ask the peer for a specific line through a consult and then ask the same question in a read-only side chat. Confirm the value and file tool in Steps, check that no tracked files changed, and verify a request for a file above the checkout is refused. Keep the adapter sandbox enabled throughout.

- [ ] Codex on a native host
- [ ] Claude Code on a native host
- [ ] Antigravity on a native host
- [ ] Codex in the single container, including the case where the nested sandbox cannot start
- [ ] Claude Code in the single container
- [ ] Antigravity in the single container
