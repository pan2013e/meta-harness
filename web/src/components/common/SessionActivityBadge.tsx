import { Tooltip } from "./Tooltip";
import { Loader2 } from "lucide-react";
import { useAppStore } from "../../store/useAppStore";

export function SessionActivityBadge({ sessionId }: { sessionId: string }) {
  const activity = useAppStore((state) => state.sessionActivity[sessionId]);
  const seen = useAppStore((state) => state.seenMessageSeq[sessionId]);
  if (!activity) return null;
  if (activity.pending_permission_count || activity.pending_question_count || activity.hop_paused) {
    return <Tooltip asChild text="Waiting for you"><span className="h-2 w-2 shrink-0 rounded-full bg-warn" role="img" aria-label="Waiting for you" /></Tooltip>;
  }
  if (activity.active_turn_count) {
    return <Loader2 size={13} className="shrink-0 animate-spin text-brand-ink motion-reduce:animate-none" role="img" aria-label="Working" />;
  }
  if (seen !== undefined && activity.latest_msg_seq > seen) {
    return <Tooltip asChild text="Unread messages"><span className="h-1.5 w-1.5 shrink-0 rounded-full bg-brand" role="img" aria-label="Unread messages" /></Tooltip>;
  }
  return null;
}
