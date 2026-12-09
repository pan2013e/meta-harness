import { Tooltip } from "../common/Tooltip";
import { Gauge } from "lucide-react";
import type { MemberContextBreakdown } from "../../types/api";
import { HelpBubble } from "../common/HelpBubble";
import { formatCompactTokens, type contextUsageSegments } from "./contextUsage";

type ContextSegment = ReturnType<typeof contextUsageSegments>[number];

export default function ContextUsagePopover({
  activeContextBreakdown,
  contextMembersList,
  setContextMemberHandle,
  contextWindow,
  contextTotalWithDraft,
  estimatedContextTotal,
  reportedUsage,
  contextSegments,
}: {
  activeContextBreakdown: MemberContextBreakdown;
  contextMembersList: MemberContextBreakdown[];
  setContextMemberHandle: (handle: string) => void;
  contextWindow: number;
  contextTotalWithDraft: number;
  estimatedContextTotal: number;
  reportedUsage: boolean;
  contextSegments: ContextSegment[];
}) {
  return (
    <div className="absolute bottom-full right-0 mb-2 w-80 max-w-full rounded-menu border border-line-strong bg-panel shadow-xl p-3.5 z-30 space-y-3 text-xs whitespace-normal @min-[48rem]:max-w-none">
      <div className="flex items-center justify-between gap-2">
        <div className="flex items-center gap-1.5 font-semibold text-ink">
          <Gauge className="w-3.5 h-3.5 text-brand-ink" />
          <span>Context usage</span>
          <HelpBubble topic="Context usage">
            <p>{reportedUsage ? "Category estimates use visible context. The harness reports the total and window." : "The context usage and model window are estimates."}</p>
            {reportedUsage && contextTotalWithDraft < estimatedContextTotal && (
              <p>The estimates exceed the reported usage. The bar is scaled to the reported total.</p>
            )}
          </HelpBubble>
        </div>
        <span className="font-mono text-xs text-ink-muted">
          {formatCompactTokens(reportedUsage ? activeContextBreakdown.used_tokens : contextTotalWithDraft)} /{" "}
          {formatCompactTokens(contextWindow)}
        </span>
      </div>

      {contextMembersList.length > 1 && (
        <div className="flex flex-wrap gap-1">
          {contextMembersList.map((m) => (
            <button
              key={m.handle}
              type="button"
              onClick={() => setContextMemberHandle(m.handle)}
              className={`px-2 py-0.5 rounded-md font-mono text-xs border ${
                activeContextBreakdown.handle === m.handle
                  ? "bg-brand-soft border-brand/40 text-brand-ink"
                  : "bg-inset border-line text-ink-muted hover:text-ink"
              }`}
            >
              @{m.handle}
            </button>
          ))}
        </div>
      )}

      <ContextBreakdownBar
        segments={contextSegments}
        contextWindow={contextWindow}
        reportedTotal={reportedUsage ? contextTotalWithDraft : undefined}
      />
    </div>
  );
}

function ContextBreakdownBar({
  segments,
  contextWindow,
  reportedTotal,
}: {
  segments: ContextSegment[];
  contextWindow: number;
  reportedTotal?: number;
}) {
  const estimatedTotal = segments.reduce((sum, segment) => sum + segment.tokens, 0);
  const chartTotal = Math.min(estimatedTotal, reportedTotal ?? estimatedTotal);
  const denom = Math.max(contextWindow, chartTotal, 1);
  const scale = estimatedTotal ? chartTotal / estimatedTotal : 0;

  return (
    <div className="space-y-2.5">
      <div className="h-2 w-full rounded-full bg-inset overflow-hidden border border-line flex">
        {segments.map((s) => {
          const widthPct = (s.tokens * scale / denom) * 100;
          if (widthPct <= 0) return null;
          return (
            <Tooltip asChild text={`${s.label}: ${s.tokens} tokens`} key={s.label}><div

              className={`h-full ${s.color}`}
              style={{ width: `${widthPct}%` }}

            /></Tooltip>
          );
        })}
      </div>

      <div className="space-y-1 text-xs">
        {segments.map((s) => (
          <div key={s.label} className="flex items-center justify-between gap-2">
            <span className="flex items-center gap-2 text-ink-soft">
              <span className={`w-2 h-2 rounded-sm ${s.color}`} />
              <span>{s.label}</span>
            </span>
            <span className="font-mono text-ink-muted">
              {formatCompactTokens(s.tokens)}
            </span>
          </div>
        ))}
      </div>
    </div>
  );
}
