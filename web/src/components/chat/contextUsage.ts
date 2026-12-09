import type { MemberContextBreakdown } from "../../types/api";

export function formatCompactTokens(tokens: number): string {
  if (tokens >= 1_000_000) return `${(tokens / 1_000_000).toFixed(1)}M`;
  if (tokens >= 1000) return `${Math.round(tokens / 1000)}k`;
  return `${tokens}`;
}

export function contextUsageSegments(breakdown: MemberContextBreakdown, draftTokens: number) {
  const segments = [
    {
      label: "System & Persona",
      tokens: breakdown.system_and_persona_tokens,
      color: "bg-brand",
    },
    {
      label: "Memory & Telemetry",
      tokens: breakdown.memory_and_telemetry_tokens,
      color: "bg-warn",
    },
    {
      label: "Chat History",
      tokens: breakdown.chat_history_tokens,
      color: "bg-pos",
    },
    {
      label: "Tool & Turn Output",
      tokens: breakdown.agent_and_tool_tokens,
      color: "bg-skill",
    },
  ];
  if (breakdown.meta_harness_tokens) {
    segments.splice(1, 0, { label: "Meta-Harness", tokens: breakdown.meta_harness_tokens, color: "bg-ink-muted" });
  }
  if (breakdown.is_exact) {
    const remaining = breakdown.used_tokens - segments.reduce((sum, segment) => sum + segment.tokens, 0);
    if (remaining > 0) segments.push({ label: "Unattributed harness context", tokens: remaining, color: "bg-ink-muted" });
  }
  if (draftTokens > 0) {
    segments.push({ label: "Draft (estimated)", tokens: draftTokens, color: "bg-fuchsia-500" });
  }
  return segments;
}
