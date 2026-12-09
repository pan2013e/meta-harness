import { User } from "lucide-react";
import type { MemberStatus, QuotaSnapshot, ThemeId } from "../../types/api";

export const THEMES: Array<{
  id: ThemeId;
  label: string;
  desc: string;
  swatch: [string, string, string];
}> = [
  {
    id: "system",
    label: "Follow System",
    desc: "Match your device’s appearance",
    swatch: ["#090b10", "#ffffff", "#6366f1"],
  },
  {
    id: "obsidian",
    label: "Obsidian Studio",
    desc: "Deep slate & indigo",
    swatch: ["#090b10", "#151b26", "#6366f1"],
  },
  {
    id: "tokyo-night",
    label: "Tokyo Night",
    desc: "Storm midnight blue",
    swatch: ["#161722", "#222639", "#7aa2f7"],
  },
  {
    id: "catppuccin",
    label: "Catppuccin Mocha",
    desc: "Warm espresso & mauve",
    swatch: ["#181825", "#28283c", "#cba6f7"],
  },
  {
    id: "daylight",
    label: "Paper Daylight",
    desc: "Crisp high-contrast light",
    swatch: ["#f4f6f9", "#ffffff", "#4f46e5"],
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
  const ring = accentColor ?? "#6366f1";
  const mono = isUser
    ? null
    : handle.replace(/^@/, "").slice(0, 2).toUpperCase();


  return (
    <div className="relative shrink-0">
      <div
        className={`${dim} rounded-lg flex items-center justify-center font-mono font-bold border`}
        style={
          isUser
            ? {
                backgroundColor: "var(--mh-brand-soft)",
                borderColor: "var(--mh-brand)",
                color: "var(--mh-brand-ink)",
              }
            : {
                backgroundColor: `${ring}1e`,
                borderColor: `${ring}55`,
                color: ring,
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
  const barColor = rateLimited
    ? "bg-neg"
    : val > 50
      ? "bg-pos"
      : val > 15
        ? "bg-warn"
        : "bg-neg";

  const countdown = formatResetCountdown(resetsAt);

  return (
    <div className="space-y-1">
      <div className="flex items-center justify-between text-2xs">
        <span className="text-ink-soft font-medium">{label}</span>
        <div className="flex items-center gap-1.5">
          {countdown && pct !== null && (
            <span className="text-ink-muted font-mono">
              ↻ {countdown}
            </span>
          )}
          <span
            className={
              rateLimited || (pct !== null && val <= 0.5)
                ? "text-neg font-semibold font-mono"
                : unavailable
                  ? "text-ink-muted font-mono"
                  : "text-ink font-mono font-medium"
            }
          >
            {rateLimited
              ? "429 COOLDOWN"
              : unavailable
                ? "n/a"
                : `${Math.round(val)}%`}
          </span>
        </div>
      </div>
      <div className="h-1.5 w-full rounded-full bg-inset overflow-hidden border border-line/60">
        {!unavailable && (
          <div
            className={`h-full rounded-full transition-all duration-300 ${barColor}`}
            style={{ width: `${val}%` }}
          />
        )}
      </div>
    </div>
  );
}

export function QuotaSnapshotSummary({
  quota,
  compact = false,
}: {
  quota: QuotaSnapshot;
  compact?: boolean;
}) {
  const windows =
    quota.windows && quota.windows.length > 0
      ? quota.windows
      : [
          ...(quota.window_5h_remaining_pct !== null
            ? [
                {
                  id: "5h",
                  label: "5h",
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

  const isCooldown = quota.rate_limited_until !== null || quota.source === "cooldown429";

  return (
    <div className="space-y-1.5">
      {isCooldown && windows.length === 0 && (
        <QuotaMeter label="Limit" pct={0} rateLimited resetsAt={quota.rate_limited_until} />
      )}

      {windows.map((w) => (
        <QuotaMeter
          key={w.id}
          label={compact && w.label === "Weekly" ? "7d" : w.label}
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
          <span className={compact ? "truncate" : "break-words"} title={quota.status_note ?? undefined}>
            {quota.status_note ?? "Quota unavailable"}
          </span>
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
