import { Tooltip } from "./Tooltip";
import { User } from "lucide-react";
import type { MemberStatus, QuotaSnapshot, ThemeId } from "../../types/api";

export const THEMES: Array<{
  id: ThemeId;
  label: string;
  desc: string;
}> = [
  {
    id: "system",
    label: "Follow system",
    desc: "Match your device’s appearance",
  },
  {
    id: "obsidian",
    label: "Obsidian Studio",
    desc: "Deep slate & indigo",
  },
  {
    id: "tokyo-night",
    label: "Tokyo Night",
    desc: "Storm midnight blue",
  },
  {
    id: "catppuccin",
    label: "Catppuccin Mocha",
    desc: "Warm espresso & mauve",
  },
  {
    id: "daylight",
    label: "Paper Daylight",
    desc: "Crisp high-contrast light",
  },
];

export function HarnessAvatar({
  handle,
  accentColor,
  status,
  isUser = false,
  size = "md",
}: {
  handle: string;
  accentColor?: string;
  status?: MemberStatus;
  isUser?: boolean;
  size?: "sm" | "md";
}) {
  const dim = size === "sm" ? "w-6 h-6 text-2xs" : "w-8 h-8 text-xs";
  const ring = accentColor ?? "var(--mh-brand)";
  const mono = isUser
    ? null
    : handle.replace(/^@/, "").slice(0, 2).toUpperCase();


  return (
    <div className="relative shrink-0">
      <div
        className={`${dim} rounded-full flex items-center justify-center font-mono font-bold border text-ink`}
        style={
          isUser
            ? {
                backgroundColor: "var(--mh-brand-soft)",
                borderColor: "var(--mh-brand)",
                color: "var(--mh-brand-ink)",
              }
            : {
                backgroundColor: `color-mix(in srgb, ${ring} 12%, transparent)`,
                borderColor: `color-mix(in srgb, ${ring} 33%, transparent)`,
              }
        }
      >
        {isUser ? <User className="w-4 h-4" /> : mono}
      </div>
      {status && status !== "hibernated" && (
        <span className="absolute -bottom-0.5 -right-0.5 rounded-full bg-panel p-0.5">
          <StatusDot status={status} iconOnly />
        </span>
      )}
    </div>
  );
}

const memberStatus: Record<MemberStatus, { label: string; mark: string }> = {
  hibernated: { label: "Standby", mark: "bg-ink-muted" },
  spawning: { label: "Starting", mark: "bg-skill motion-safe:animate-pulse" },
  idle: { label: "Idle", mark: "bg-pos" },
  thinking: { label: "Thinking", mark: "bg-skill motion-safe:animate-pulse" },
  running_tool: { label: "Running tool", mark: "bg-skill motion-safe:animate-pulse" },
  consulting: { label: "Consulting", mark: "bg-skill motion-safe:animate-pulse" },
  waiting_background: { label: "Waiting for background work", mark: "bg-skill motion-safe:animate-pulse" },
  waiting_permission: { label: "Waiting for you", mark: "border-2 border-warn bg-panel" },
  error: { label: "Error", mark: "bg-neg" },
};

export function StatusDot({ status = "hibernated", iconOnly = false }: {
  status?: MemberStatus;
  iconOnly?: boolean;
}) {
  const { label, mark } = memberStatus[status];
  return (
    <span className="inline-flex items-center gap-2 text-xs text-ink-muted">
      <span aria-hidden="true" className={`size-2 shrink-0 rounded-full ${mark}`} />
      <span className={iconOnly ? "sr-only" : undefined}>{label}</span>
    </span>
  );
}

export function formatResetCountdown(resetsAt?: number | null): string | null {
  if (!resetsAt) return null;
  const diffMs = resetsAt - Date.now();
  if (diffMs <= 0) return "Resets soon";
  const mins = Math.floor(diffMs / 60000);
  if (mins < 60) return `${Math.max(1, mins)}m`;
  const hrs = Math.floor(mins / 60);
  if (hrs < 24) {
    const remM = mins % 60;
    return remM > 0 ? `${hrs}h ${remM}m` : `${hrs}h`;
  }
  const days = Math.floor(hrs / 24);
  const remH = hrs % 24;
  return remH > 0 ? `${days}d ${remH}h` : `${days}d`;
}

export function QuotaMeter({
  label,
  pct,
  rateLimited,
  resetsAt,
}: {
  label: string;
  pct: number | null;
  rateLimited?: boolean;
  resetsAt?: number | null;
}) {
  const unavailable = !rateLimited && pct === null;
  const val = rateLimited ? 0 : unavailable ? 0 : Math.max(0, Math.min(100, pct ?? 0));
  const barColor = val > 50 ? "bg-pos" : val >= 20 ? "bg-warn" : "bg-neg";
  const countdown = formatResetCountdown(resetsAt);

  return (
    <div className="space-y-1">
      <div className="grid grid-cols-[minmax(0,1fr)_auto] items-baseline gap-x-3 text-xs">
        <span className="line-clamp-2 break-words text-ink-soft">{label}</span>
        <span className="whitespace-nowrap text-right font-medium tabular-nums text-ink">
          {unavailable ? "—" : `${Math.round(val)}% left`}
        </span>
        {countdown && !unavailable && <p className="col-span-2 text-xs text-ink-muted">
          {countdown === "Resets soon" ? countdown : `Resets in ${countdown}`}
        </p>}
      </div>
      <div className="h-1 w-full overflow-hidden rounded-full bg-inset">
        {!unavailable && <div className={`h-full rounded-full motion-safe:transition-[width] motion-safe:duration-150 ${barColor}`}
          style={{ width: `${val}%` }} />}
      </div>
    </div>
  );
}

export const quotaWindowName = (label: string) => label.replace(/^7(?:d|-day)\b/i, "Weekly");

export function quotaWindows(quota: QuotaSnapshot) {
  return quota.windows && quota.windows.length > 0
      ? quota.windows
      : [
          ...(quota.window_5h_remaining_pct !== null
            ? [
                {
                  id: "5h",
                  label: "5-hour",
                  remaining_pct: quota.window_5h_remaining_pct,
                  resets_at: quota.window_5h_resets_at,
                  window_mins: 300,
                },
              ]
            : []),
          ...(quota.weekly_remaining_pct !== null
            ? [
                {
                  id: "7d",
                  label: "Weekly",
                  remaining_pct: quota.weekly_remaining_pct,
                  resets_at: quota.weekly_resets_at,
                  window_mins: 10080,
                },
              ]
            : []),
        ];
}

export function QuotaSnapshotSummary({
  quota,
  compact = false,
}: {
  quota: QuotaSnapshot;
  compact?: boolean;
}) {
  const windows = quotaWindows(quota);

  const isCooldown = quota.rate_limited_until !== null || quota.source === "cooldown429";

  return (
    <div className="space-y-1.5">
      {isCooldown && windows.length === 0 && (
        <QuotaMeter label="Paused" pct={0} rateLimited resetsAt={quota.rate_limited_until} />
      )}

      {windows.map((w) => (
        <QuotaMeter
          key={w.id}
          label={quotaWindowName(w.label)}
          pct={w.remaining_pct}
          rateLimited={isCooldown}
          resetsAt={w.resets_at}
        />
      ))}

      {quota.shared_profile_usage && (
        <p className="text-2xs leading-snug text-ink-muted">
          Shared CLI usage may differ from this private profile.
        </p>
      )}

      {windows.length === 0 && !isCooldown && (
        <div className="text-2xs text-ink-muted flex items-center justify-between gap-2 py-0.5">
          <Tooltip asChild text={quota.status_note ?? undefined}><span className={compact ? "truncate" : "break-words"} >
            {quota.status_note ?? "Quota unavailable"}
          </span></Tooltip>
        </div>
      )}

      {!compact && (quota.status_note || quota.credits_label) && windows.length > 0 && (
        <div className="flex items-center justify-between gap-2 text-2xs text-ink-muted pt-0.5">
          {quota.status_note && <span className="min-w-0 break-words">{quota.status_note}</span>}
          {quota.credits_label && (
            <span className="font-mono text-ink-soft shrink-0">
              {formatCreditsDisplay(quota.credits_label)}
            </span>
          )}
        </div>
      )}
    </div>
  );
}

export function formatCreditsDisplay(raw: string): string {
  return raw.replace(/Credits:\s*(-?\d+(?:\.\d+)?)/i, (_, num) => {
    const parsed = Number(num);
    return Number.isFinite(parsed) ? `Credits: ${Math.round(parsed)}` : `Credits: ${num}`;
  });
}
