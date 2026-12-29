---
name: meta-harness-docs
version: 3.0.10
title: Meta-Harness Docs
description: Coordinate with agents inside Meta-Harness, use the workspace and collaboration tools, or find repository guidance when developing Meta-Harness itself.
---

# Meta-Harness Docs

Meta-Harness runs Codex, Claude Code, and Antigravity in shared chats. A Git session combines work in an integration checkout. Write in your assigned workspace, respect its access scope, and leave promotion to the project checkout to the workspace owner.

## During a turn

- Check the available MCP tools for your current role. Use `chat_list_peers` to find handles and availability, `chat_send_message` for an asynchronous handoff, and `peer_consult` for a blocking question to an idle peer in an isolated session. Use `user_ask_question` when the decision belongs to the user; for multiple-choice questions, always include an optional custom text alternative (`allow_other: true`, enabled by default) so the user can enter their own answer. Mentions in a final reply are display-only. Antigravity exposes switch tools through `call_mcp_tool` with `ServerName: meta-harness-switch`. Recheck the wrapper after a previous tool error.
- Keep managed executor checkouts on their current branch. See [Publish a PR branch](references/usage-and-workflows.md#publish-a-pr-branch-from-a-managed-checkout) for push instructions.
- Use `chat_read_messages` or `trajectory_read` when you need detail from a clipped handoff. Follow any exact sequence or turn pointer provided in the chat update.
- Keep replies grounded in the assigned workspace. Use workspace-relative file links. For a running demo in the Docker container, choose an allowed loopback port from `MH_PORT_PREVIEW_PORTS` and share the localhost URL.

## Read the relevant reference

Use `skill_read` with `skill: "meta-harness-docs"` and the reference path, or read the file from the installed bundle.

- [Working inside Meta-Harness](references/usage-and-workflows.md) covers tool selection, handoffs, read-only side chats, and previews.
- [Architecture and module map](references/architecture-and-crates.md) points contributors to the owning crates and frontend modules.
- [Protocol invariants](references/protocols-and-invariants.md) describes ACP, routing, workspace access, and process lifetime.
- [Development and testing](references/dev-testing-and-release.md) covers isolated local instances, offline fixtures, and verification.

When modifying the Meta-Harness repository, read its `AGENTS.md` first. Use `docs/DEVELOPMENT.md` for setup and `docs/SPECIFICATION.md` for implementation contracts. For user-facing steps and labels, use the current checkout's `docs/USAGE.md` or the guide for the user's installed release.
