import { IconButton } from "../common/IconButton";
import { X } from "lucide-react";
import { useState } from "react";
import { Badge } from "../common/Badge";
import { HarnessAvatar } from "../common/Badges";
import { Button } from "../common/Button";
import { reportInAppError } from "../../inAppNotifications";

export interface AgentActionProposal {
  id: string;
  actor: string;
  action: string;
  summary: { label: string; value: string }[];
  approve_label: string;
  decision: "pending" | "waiting" | "applying" | "approved" | "discarded" | "failed";
  work?: { kind: string };
  decision_label?: string | null;
  decided_at?: number | null;
}

export function AgentActionCard({ proposal, adapterId, onDecide }: {
  adapterId?: string;
  proposal: AgentActionProposal;
  onDecide: (decision: "approve" | "discard") => Promise<void>;
}) {
  const [submitting, setSubmitting] = useState<"approve" | "discard" | null>(null);
  const heading = `@${proposal.actor} wants to ${proposal.action}`;
  const decide = async (decision: "approve" | "discard") => {
    if (submitting) return;
    setSubmitting(decision);
    try {
      await onDecide(decision);
    } catch (error) {
      reportInAppError(error);
    } finally {
      setSubmitting(null);
    }
  };

  const [dismissed, setDismissed] = useState<string>();
  if (proposal.decision === "waiting") {
    return <div className="flex flex-wrap items-center justify-between gap-2 rounded-card border border-line bg-panel px-3 py-2">
      <p role="status" className="text-sm text-ink">{proposal.decision_label}</p>
      <Button variant="ghost" size="sm" className="pointer-coarse:min-h-11"
        loading={submitting === "discard"} onClick={() => void decide("discard")}>Cancel</Button>
    </div>;
  }
  if (proposal.decision !== "pending") {
    if (dismissed === proposal.id && proposal.decision !== "applying") return null;
    return (
      <div role="status" aria-live="polite" className="rounded-lg border border-line bg-panel px-3 py-2 text-xs text-ink-muted">
        {proposal.decision !== "applying" && <IconButton icon={X} className="float-right" label="Dismiss decision result" onClick={() => setDismissed(proposal.id)} />}
        {proposal.decision_label ?? (proposal.decision === "applying" ? "Applying your decision…" : proposal.decision === "approved" ? "Approved by you" :
          proposal.decision === "discarded" ? "Discarded by you" : "Could not apply the request")}
        {proposal.decided_at && ` · ${new Date(proposal.decided_at).toLocaleTimeString([], { timeStyle: "short" })}`}
      </div>
    );
  }

  return (
    <article className="space-y-3 rounded-lg border border-warn/30 bg-panel p-3 sm:p-4" aria-label={heading}>
      <header className="flex flex-wrap items-center gap-2">
        <HarnessAvatar handle={proposal.actor} adapterId={adapterId} size="sm" />
        <h2 className="min-w-0 flex-1 text-sm font-medium">{heading}</h2>
        <Badge tone="warn">Needs your OK</Badge>
      </header>
      {proposal.decision_label && <p className="text-xs text-ink-muted">{proposal.decision_label}</p>}
      <dl className="grid grid-cols-[minmax(5rem,8rem)_minmax(0,1fr)] gap-2 text-sm">
        {proposal.summary.map(({ label, value }) => (
          <div className="contents" key={label}>
            <dt className="font-medium text-ink-soft">{label}</dt>
            <dd className="whitespace-pre-wrap break-words">{value}</dd>
          </div>
        ))}
      </dl>
      <div className="flex flex-wrap justify-end gap-2" aria-live="polite">
        <Button variant="ghost" className="pointer-coarse:min-h-11" loading={submitting === "discard"} disabled={!!submitting}
          onClick={() => void decide("discard")}>Discard</Button>
        <Button variant="primary" className="pointer-coarse:min-h-11" loading={submitting === "approve"} disabled={!!submitting}
          onClick={() => void decide("approve")}>{proposal.approve_label}</Button>
      </div>
    </article>
  );
}
