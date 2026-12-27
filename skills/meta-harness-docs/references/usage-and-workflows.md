# Work inside Meta-Harness

Read this reference when a turn needs another agent, more session context, or a preview the user can open. The [user guide](https://github.com/pan2013e/meta-harness/blob/main/docs/USAGE.md) covers interface steps. For an older installation, use the guide at its release tag.

## Identify your workspace

- Use the turn context to locate your assigned checkout. In a Git-backed session, executor changes integrate into the session branch when the turn and configured checks permit it. The owner promotes the result through **Review & Promote**. If the turn reports a skipped checkpoint or failed check, report the affected file or commit and leave the work available for review.
- A shared-folder session runs turns serially in the same directory. SSH workspaces expose mounted files locally while brokered workspace commands and Git run on the SSH host. A read-only side chat can inspect the parent integration checkout and transcript. It has its own conversation and a read-only tool catalog.
- Observe the current turn's effective access scope. Persona and task write allowlists intersect. Protected paths take precedence. If the task needs a path outside your scope, ask the user or orchestrator to assign it to a suitable member.

## MCP Collaboration Tools

- A leading `@handle` addresses that member. A leading list such as `@codex @claude` addresses both. An unaddressed prompt goes to the available orchestrator by default. Body mentions remain part of the prompt when a leading recipient is present. An inline override uses `@handle[model:effort]` with values available to that member.
- Use `chat_list_peers` to find session handles and availability. Use `chat_send_message` with `content` and an optional `to` list to post an update or queue a handoff. Give the recipient a concrete task, relevant paths, and the result you need. Reply to an expected handoff or review with `chat_send_message`. Mentions in final replies are displayed as text. Antigravity may expose switch tools through `call_mcp_tool` with `ServerName: meta-harness-switch` and `ToolName: chat_send_message`. Attempt delivery and report a tool error if it fails. Agent-triggered routes spend the current chain's hop budget.
- Use `peer_consult` with `target`, `question`, and optional `context_turn_id` for a blocking question to an idle peer in an isolated session. The reply appears under **Sync Consult**. If the peer is busy, the workspace is shared, or a dependency cycle blocks the call, use an asynchronous handoff.
- If you have the orchestrator catalog, use `models_list_catalog` and `quota_get_status` to select a member. `orchestrator_dispatch` accepts a rationale and tasks with `target` and `task_brief`, plus optional model, effort, execution mode, and workspace access. A session with dispatch confirmation enabled waits for the user's decision.
- Ask a user-owned question with ACP elicitation or `user_ask_question`. For multiple-choice questions, always keep an optional custom free-text alternative available so the user can type their own answer when none of the choices fit (`user_ask_question` enables `allow_other: true` by default whenever `options` is provided; ACP elicitation forms can declare `"x-allow-custom": true` or a `{ "type": "string" }` branch in `anyOf`/`oneOf`). Wait for the answer and handle decline or cancellation. The result appears under **Question for you** in the turn's steps.

## Retrieve session and project context

- If a handoff was clipped, use the exact pagination pointer provided with it. `chat_read_messages` reads the current chat and `session_read` reads a different transcript when the user shares its session ID in this chat. `trajectory_list` identifies current-session turns. `trajectory_read` accepts `turn_id`, optional `detail` (`summary`, `tool_calls`, `diffs`, or `full`), and an optional zero-based `page`.
- Use `attachment_read` when chat context provides an attachment ID and you need the attached file. Use `skill_list` and `skill_read` to load relevant enabled skill files without pulling in unrelated references.
- In project sessions, use `memory_recall` to find current facts and relevant jobs. Use `memory_record_fact` for a durable fact. To revise an agent-authored fact in place, use its `fact_id` and `expected_updated_at` from recall. The configured curator may skip low-value exchanges. Completed file work can produce a deterministic job record.
- Sketchboard tools use the `whiteboard_*` names. Read the current revision before calling `whiteboard_mutate` with `expected_revision`. Preserve human-locked cards. The tool can apply card and connection changes together and links those updates from the turn. `whiteboard_create_board` is available to orchestrator turns. Quick Sessions can have Sketchboards.

## Share a result

- Link files with workspace-relative Markdown paths. HTML can open in a sandboxed tab. The user can also find a file in the sidebar's **Files** tab or with **Quick Open** (`Ctrl+P` or `Cmd+P`). With no active chat, a local project's files are browsable read-only.
- For a native deployment on the same machine as the user, share the ordinary loopback URL. In remote Docker, read `MH_PORT_PREVIEW_PORTS` for permitted loopback ports and ranges. Start the server on an unused allowed port and share its ordinary localhost URL. Meta-Harness opens the authenticated preview on the workspace hostname. An empty allowlist means remote port previews are disabled.
- In a remote preview, serve relative assets and make routing work under a URL prefix. Redirect a detached service's stdin from `/dev/null` and stdout and stderr to a log outside the served directory. Verify the local HTTP response before sharing the link. Keep track of the process so you can stop it from a later turn in the same member scope.
- To point the user to evidence, mention the chat turn, its expandable activity row, the **Review & Promote** tab, or a specific file. For a repository change, report checks and their outcomes together with the worktree result.


## Publish a PR branch from a managed checkout

Keep the executor checkout on its managed branch. Push an existing commit to a remote branch with `git push origin <commit>:refs/heads/<name>` and use that branch to open the PR. The broker can still checkpoint subsequent work on the managed branch.

To publish only selected paths, use a temporary index and leave the ordinary index in place. In a POSIX shell:

```sh
index_dir=$(mktemp -d)
(
  export GIT_INDEX_FILE="$index_dir/index"
  git read-tree HEAD &&
  git add -- docs/guide.md &&
  tree=$(git write-tree) &&
  commit=$(git commit-tree "$tree" -p HEAD -m "docs: update the guide") &&
  git push origin "$commit:refs/heads/docs/update-guide"
)
result=$?
rm -f -- "$index_dir/index"
rmdir -- "$index_dir"
exit "$result"
```

Run the example as a script or adapt it to your shell. Use the existing GitHub access controls and confirm the target branch if the user has not specified it.
