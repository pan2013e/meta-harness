# Token economics

This guide explains where a Meta-Harness member's input tokens come from and how prompt caching affects their cost. It also shows how to measure both from a harness transcript. A worked example uses a real Claude Code member session. Changes shipped in 2.4.0 are tracked in [issue #74](https://github.com/pan2013e/meta-harness/issues/74).

## What a turn sends

Each member turn is a harness request loop: the harness calls its model once per tool step until the turn ends. Every request re-sends the whole conversation, so most input tokens are repeats that prompt caching can serve cheaply. A Claude Code member's requests are built from these layers, in order:

| Layer | Owner | Size in the example | Changes |
| --- | --- | --- | --- |
| System prompt and built-in tool definitions | Harness | ~11–13k tokens | Rarely; cached across sessions |
| Harness reminders (environment, skill list, agent list, `CLAUDE.md`, connector notices) | Harness | ~26k tokens across the session, including the compaction summary | At session start, after compaction, and when connectors change |
| Meta-Harness tool names in the deferred-tool list | Meta-Harness | ~0.4k tokens | When the tool catalog changes |
| Meta-Harness turn preamble (`<meta_harness_context>`, Sketchboard hint, time zone, question-tool hint, `<available_skills>`, whiteboard summary) | Meta-Harness | ~1.0k tokens per turn | The study included the catalog on every turn. Since 2.4.0, the catalog is sent on first, reset, or changed prompts. |
| `<group_chat_updates>` digest of unseen chat messages | Meta-Harness | 0.6k–5.4k tokens per turn | Up to 6,000 characters of message bodies per batch. Since 2.4.0, resumed prompts omit the recipient’s own text messages. |
| Meta-Harness tool calls and results (Sketchboard, trajectories, chat) | Member's choice | ~115k tokens per session | When the member uses them |
| Task work (shell output, file reads and writes, screenshots, replies) | Member's choice | Most of the context | Every step |

Meta-Harness tool definitions add nothing to the system prompt. Claude Code lists them by name and loads a definition only when the member looks one up. The switch MCP server sends no server instructions.

## Prompt caching in brief

Providers cache a request's prefix and bill a later request that repeats it at a reduced rate. A cache entry expires after a period without use, and each cache hit restarts that period. A request that arrives after expiry processes the whole prefix again and writes it back to the cache. For a long member context, the first request after an idle gap is therefore the most expensive one in the session.

| Harness and provider | Default cache lifetime | Longer option | Price of a write |
| --- | --- | --- | --- |
| Claude Code on a subscription, within plan usage | 1 hour for the main conversation. 5 minutes for subagents, compaction, and titles. | `promptCacheTtl` or `CLAUDE_CODE_PROMPT_CACHE_TTL` | 2× input for 1 hour, 1.25× for 5 minutes |
| Claude Code with an API key, a cloud provider, or subscription usage credits | 5 minutes | `1h` through the same settings, or `ENABLE_PROMPT_CACHING_1H=1` | Same |
| Codex on OpenAI GPT-5.6 and later | 30 minutes, refreshed by each read | `prompt_cache_options.ttl: "12h"` in the Responses API | 1.25× input for 30 minutes, 2.5× for 12 hours |
| Codex on earlier OpenAI models | About 5–10 minutes idle and up to 1 hour in memory. `24h` retention is the default for organizations without Zero Data Retention. | `prompt_cache_retention: "24h"` | No write surcharge |
| Antigravity on Gemini | Implicit caching with no guaranteed lifetime. Vertex AI keeps entries for up to 24 hours but evicts most sooner. | Explicit context caches, 1 hour by default, not on the newest models | Not applicable to implicit caching |

Cache reads cost a fraction of input. On Claude Opus 5.5 that is 0.05×. On most OpenAI models from GPT-5.6 onward it is 0.1×, and 0.05× on the GPT-6.x Sol, Terra, and Astra models. These values were checked on 2026-12-10 against the [Claude Code prompt caching guide](https://code.claude.com/docs/en/prompt-caching), the [OpenAI prompt caching guide](https://developers.openai.com/api/docs/guides/prompt-caching), the [Gemini context caching guide](https://ai.google.dev/gemini-api/docs/caching), and the [Vertex AI context cache overview](https://docs.cloud.google.com/vertex-ai/generative-ai/docs/context-cache/context-cache-overview). Providers change these values, so check the current pages before relying on them. The cache lifetime Codex CLI requests is not documented.

Other events also invalidate a Claude Code cache:

- switching models
- turning fast mode on or off
- connecting or removing MCP servers
- upgrading Claude Code
- running compaction

Meta-Harness's per-turn text is appended at the end of the conversation, so it does not invalidate the cached prefix.

## Measure a Claude Code member

Meta-Harness records only the context-window fill that a harness reports through ACP `usage_update`. Cache statistics come from the harness's own transcript. Claude Code writes one JSONL file per conversation under its profile's `projects/<working-directory-slug>/` folder. With a separate Meta-Harness profile, that folder is `profiles/claude/projects/` in the Meta-Harness data directory. The slug of an executor worktree ends in `-<session-id>--exec-<handle>`.

Each `assistant` record carries the API `usage` object. A response that has several content blocks is written as several records, so count each `message.id` once:

```python
import json, sys, collections

seen, total = set(), collections.Counter()
for line in open(sys.argv[1]):
    record = json.loads(line)
    message = record.get("message") or {}
    if record.get("type") != "assistant" or message.get("model") == "<synthetic>":
        continue
    if message["id"] in seen:
        continue
    seen.add(message["id"])
    usage = message["usage"]
    writes = usage.get("cache_creation", {})
    total["uncached"] += usage["input_tokens"]
    total["write_5m"] += writes.get("ephemeral_5m_input_tokens", 0)
    total["write_1h"] += writes.get("ephemeral_1h_input_tokens", 0)
    total["read"] += usage["cache_read_input_tokens"]
    total["output"] += usage["output_tokens"]

input_tokens = total["uncached"] + total["write_5m"] + total["write_1h"] + total["read"]
print(dict(total), f"requests={len(seen)}", f"cache hit={total['read'] / input_tokens:.1%}")
```

Run it with `python3 -I` because the transcript is untrusted data. To find cold starts, list requests in time order and flag those where `cache_read_input_tokens` falls sharply while `cache_creation_input_tokens` approaches the full context size. Transcripts also record compaction as a `system` record with the `compact_boundary` subtype.

To attribute tokens to layers, measure each layer's characters in the transcript and convert them with a ratio calibrated on the same session. For each consecutive pair of requests, subtract the earlier request's `output_tokens` from the growth in total input. Compare the remainder with the characters added between the two requests. The example below measured about 2.4 characters per token for prompts, chat digests, and tool output. Multiply a layer's tokens by the number of later requests that re-read it to get its cost while it stays in the context.

The transcripts of other harnesses and profiles may sit outside an executor's sandbox. Codex and Antigravity record usage in their own formats.

## Example: a Claude Code audit session

A Claude Code member on Claude Opus 5.5 audited the app across 7 turns. Two turn prompts were delivered together, so the turns made 185 model requests in 6 groups. Claude Code compacted the context once. The member ran on a subscription, so every write used the 1-hour lifetime. Dollar amounts use Opus 5.5 API list prices: $4 per million input tokens, $8 for 1-hour cache writes, $0.20 for cache reads, and $20 for output. They show relative weight rather than the subscription's actual charge.

### Caching

| Measure | Tokens | Cost |
| --- | --- | --- |
| Cache reads | 31.35M (96.9% of input) | $6.27 |
| Cache writes, 1-hour lifetime | 0.99M (3.1%) | $7.90 |
| Uncached input | 380 | ~$0 |
| Output | 121k | $2.42 |
| Total | 32.3M input | ≈ $16.6, compared with ≈ $132 without caching |

| Turn | Idle gap before it | First request: read / written | Turn cost |
| --- | --- | --- | --- |
| 1 | None | 12.9k / 10.9k | $5.25 |
| 2 | 185 minutes | 10.9k / 223.9k | $3.36 |
| 3 and 4, delivered together | 8 minutes | 263.4k / 5.3k | $1.57 |
| 5 | 5 minutes | 298.3k / 4.1k | $1.59 |
| 6 | 95 minutes | 10.9k / 332.6k | $4.40 |
| 7, after compaction | 9 minutes | 103.9k / 3.2k | $0.41 |

Within a turn, each request wrote only the 0.5–3k tokens added since the previous request. Turns 2 and 6 started after their idle gaps had outlasted the 1-hour lifetime. Only the system prompt shared across sessions was still cached, and those two requests rewrote 556k tokens for $4.45, or 27% of the session. In turn 6, Claude Code compacted the context from 369k to 13k tokens 2 minutes after it had paid to rewrite all of it.

### Attribution

| Source | Unique tokens | Cost while in context | Share |
| --- | --- | --- | --- |
| Meta-Harness turn preambles | ~7.2k | $0.18 | 1.1% |
| `<group_chat_updates>` digests | ~10.1k | $0.15 | 0.9% |
| Meta-Harness tool names and lookups | ~0.8k | $0.04 | 0.2% |
| **Text Meta-Harness adds** | **~18k** | **≈ $0.37** | **≈ 2%** |
| Meta-Harness tool calls and results | ~115k | $1.98 | 12% |
| Claude Code reminders and the compaction summary | ~26k | $1.03 | 6% |
| Task work: shell output, file writes, screenshots, replies | ~197k plus 14 images | $7.65 | 46% |

The remaining cost is the cached system prompt, output, and retained reasoning. These estimates have an error of a few percent because the conversion from characters to tokens is approximate. The cache and cost totals come directly from the API usage records.

The most expensive Meta-Harness tool results were `whiteboard_read` ($0.72), `trajectory_read` ($0.57), and `whiteboard_mutate` inputs ($0.44). These are part of the member's work rather than a fixed charge.

### Findings

- Caching worked: under 0.01% of input was processed uncached, and the session cost about 87% less than without caching.
- Idle gaps were the largest avoidable cost. Compacting before resuming a large expired context would have saved roughly $1–1.5 for each cold start in this session, at the cost of verbatim context. The composer offers this choice when the last reported context is large and the estimated cache lifetime has elapsed. See [Context and compaction](USAGE.md).
- The text Meta-Harness adds costs about 2% of the session. 49% of digest text repeated the member's own earlier messages, and `<available_skills>` accounts for three-quarters of the fixed preamble. These values describe the study session before both repeats were removed.
- Connector notices are also repeated. Claude Code announced and withdrew a claude.ai connector's instructions 10 times over the 7 turns, which added 13k characters of reminders.
