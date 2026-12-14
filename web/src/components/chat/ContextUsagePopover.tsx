import { HarnessAvatar } from "../common/Badges";
import { formatCompactTokens } from "./contextUsage";

export default function ContextUsagePopover({ rows }: {
  rows: { handle: string; adapterId: string; total: number; limit: number; percent: number; label: string; estimated: boolean }[];
}) {
  return (
    <section aria-label="Context usage"
      className="absolute bottom-full right-0 z-30 mb-2 max-h-[45dvh] w-80 max-w-[calc(100vw-3rem)] space-y-3 overflow-auto overscroll-contain whitespace-normal rounded-menu bg-panel p-3 text-xs shadow-xl ring-1 ring-line-strong">
      <h3 className="font-medium text-ink">Context usage</h3>
      <ul className="space-y-3">
        {rows.map(({ handle, adapterId, total, limit, percent, label, estimated }) => (
          <li key={handle} className="flex items-center gap-2">
            <HarnessAvatar handle={handle} adapterId={adapterId} size="sm" />
            <div className="min-w-0 flex-1 space-y-1.5">
              <div className="flex items-center justify-between gap-2">
                <span className="truncate font-medium">@{handle}</span>
                <span className="shrink-0 text-ink-soft tabular-nums">
                  {label} · {formatCompactTokens(total)} / {formatCompactTokens(limit)}
                </span>
              </div>
              <div className="flex min-h-3 items-center gap-2">
                <div className="h-1.5 flex-1 overflow-hidden rounded-full bg-ink/10">
                  <div className={`h-full rounded-full ${percent > 90 ? "bg-neg" : percent > 70 ? "bg-warn" : "bg-pos/60"}`}
                    style={{ width: `${Math.min(100, Math.max(percent, 0))}%` }} />
                </div>
                {estimated && <span className="text-2xs text-ink-muted">Estimated</span>}
              </div>
            </div>
          </li>
        ))}
      </ul>
    </section>
  );
}
