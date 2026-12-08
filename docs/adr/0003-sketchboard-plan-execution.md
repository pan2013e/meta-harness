# Run Sketchboard cards as a dependency graph of dispatches

Sketchboard cards already describe the work, but carrying them out takes a separate chat message for each task. A plan run treats each note or checklist card as a task and each arrow as a "runs after" dependency. Group cards act as phases. A plan starts only from an explicit **Run plan**, after a preview and a single confirmation. Each task becomes an ordinary dispatch in its own worktree. A finished task merges into the integration branch before the tasks that depend on it start, so later work builds on earlier results while the existing merge, conflict, approval and promotion paths stay in charge. The board shows progress live, but it is never the source of truth for Git state, and nothing is promoted automatically.

## Considered Options

- **Mermaid flowcharts or checklist items as tasks.** Rejected. Parsing flowchart text into tasks is brittle, and a flat checklist can't express parallel work. Mermaid stays a picture, and a card's checklist items are sub-steps of that card's task.
- **Starting a card automatically when its status becomes `agreed`.** Rejected. Accidental or agent-made status edits would spend quota and start dispatches. An explicit run with a preview makes cost, order and hop budget visible before anything starts.
- **Using the normal per-message hop limit.** Rejected. The default of six hops would stall any plan bigger than a few tasks. Each plan run gets its own budget (number of tasks plus a margin), which the owner approves in the preview.
- **Each task working from the session base independently, or continuing in the upstream task's worktree.** Rejected. Independent bases push every conflict to the end. Sharing a worktree breaks the one-member-per-worktree isolation. Merging through the integration branch reuses the broker's verified path.
- **Stopping the whole plan on the first failure, or re-planning automatically.** Rejected. Only the downstream cards are blocked. Independent branches continue, and the owner decides whether to retry, reassign, skip or stop.
- **Automatic promotion when every check passes.** Rejected. Promotion stays a human decision in Review & Promote.

## Consequences

- Cards gain `running` and `failed` statuses and an optional assignee. While a plan runs, running and finished cards are locked except for cancel and retry.
- Plan runs are stored in SQLite. After a restart they pause, and resuming needs an explicit confirmation, as recovered dispatches already do.
- There is one running plan per session. Stop All cancels it.
