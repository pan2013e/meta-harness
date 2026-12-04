# Meta-Harness workspaces

Meta-Harness coordinates several coding agents in one project. Each session has its own conversation and, when Git isolation is available, its own checkouts.

## Participants

**Harness adapter** identifies a CLI integration, its sign-in profile, and its shared quota. Several session members can use the same adapter.

**Session member** is a named participant with a role and access restrictions. A persona supplies defaults when the member joins.

## Git work

**Integration checkout** holds the session's combined changes. The owner reviews them here before promotion to the primary checkout.

**Executor checkout** holds one member's edits before integration. A temporary read-only review uses the integration checkout and leaves the executor assignment unchanged.

**Private Git view** gives a container worker its own pending Git history and staging area in a local linked checkout. The checkout files stay live. The session branch advances only after the broker verifies and accepts the worker's snapshot.

**Recovered work** is work preserved separately when a checkout no longer points to its expected branch. The owner decides whether to incorporate it.

**Promotion** applies reviewed session changes to the primary checkout. A successful executor turn can integrate work within a session without promoting it.
