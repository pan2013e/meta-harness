# One agent answers each request

Status: accepted on 2026-12-28, not yet implemented. It does not depend on nodes and comes before them in the [roadmap](../ROADMAP.md).

A user calls one agent, which hands parts of the work to others. Today each of them writes a summary for the user, and the chat fills with replies that nobody asked for. The database has no direct record of which turn started which. The link exists in memory and in flags on chat messages, and the interface guesses from those flags what to fold.

**The agent that the user calls answers for the request.** Agents that it brings in answer to it, not to the user.

## Who is responsible

The role belongs to a turn, never to a member. Every turn belongs to exactly one request and has exactly one role. The same agent can be responsible in one request and a helper in the next.

| Who started the turn | Role |
| --- | --- |
| The user, by calling the agent | Responsible |
| The orchestrator, passing a message that called nobody to **one** agent | Responsible, as if the user had called it |
| The orchestrator, splitting such a message between **several** agents | Helper. The orchestrator is responsible. |
| A scheduled job | Responsible |
| Another agent, by dispatch, handoff or consult | Helper |

If the user calls several agents in one message, each is responsible for its own part. If the user calls the orchestrator by name, it is responsible like any other agent. It is also responsible when it answers a message itself, as it can today. Confirming a dispatch before it starts works as before. Plan runs keep the summary described in [ADR 0003](0003-sketchboard-plan-execution.md), and their tasks are helper turns.

## Helper turns

- The brief names the agent that asked. It requests a short result for that agent: what was done, what changed and what is still open. It does not ask for a summary for the user.
- The result goes to the agent that asked. Other members do not receive it in their chat updates, but can still look up the turn.
- The turn is folded under the responsible agent's turn, for example "2 helpers working". The owner can open it at any time and see every step.
- Approvals, questions, failures and conflicts that need the user are never folded. They show both agents, for example "@codex, working for @claude".

## Reporting back

An agent can finish its own turn while its helpers are still working. When all of them have ended, including those that failed or were stopped, the agent gets **one** more turn with all the results and reports to the user. If it already received every result during its own turn, there is no extra turn.

- A helper with helpers of its own reports only after they have ended. Results move up one level at a time.
- The extra turn uses one hop, so a hop limit also ends a chain of agents that keep waking each other. If the owner chose **Unlimited hops**, only Stop ends such a chain, as today.
- If the user stopped the request, nobody is woken. If the hop budget is used up, or the agent is offline or out of quota, the results are unfolded in the chat instead. A result is never lost silently.
- A new message from the user starts a new request. It does not cancel the report from an earlier one.

## What is stored

- A **request** has an ID, a hop budget and a stop state. It replaces the message chain that is kept in memory today. Stop on a request covers every turn in it.
- A **handoff** records the turn that asked, the turn that does the work, whether the first one waits (a consult) or not, and the result. Queued handoffs to one agent can be combined into one turn only if they belong to the same request and have the same access limits. Each still gets its own result. The records therefore form a graph and not a strict tree.

The end of the last helper and the queued report are saved in one transaction, at most once for each responsible turn. A restart or two helpers ending together therefore cannot lose or repeat the report.

The interface, the hop budget, Stop and reporting all read these two records. Two things stay separate. Deadlock checks use the consults that are waiting at that moment, because two requests can wait on each other. Permissions come from the turn's own access limits and never from its place in the graph.

## Considered Options

- **A fixed lead agent for each chat.** Rejected. The user can call a different agent in every message.
- **Keep the responsible agent running until its helpers finish.** Rejected. It would occupy the agent and its checkout while it does nothing. An agent that needs an answer at once can use a consult.
- **Wake the agent after each helper.** Rejected. It costs a turn each time and gives the user partial reports. Failures are already visible.
- **Never wake it, and show the helpers' results.** Rejected as the normal case, because nobody would put the results together. It remains the fallback.

## Consequences

- Reporting back can cost one extra turn for each request that delegates work.
- `requestProgress.ts` in the web app folds rows by checking about 25 message fields. The stored records replace those checks.
- The existing "Finished replies" alert is sent after the report, not after each helper.
- Chats from before the upgrade keep their current display.
