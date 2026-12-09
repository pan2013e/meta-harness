import { api } from "../../api/client";
import { notifyInApp } from "../../inAppNotifications";
import type { SessionBaseStatus } from "../../types/api";
import { confirm } from "../common/confirm";

export async function offerSessionBaseUpdates(updates: SessionBaseStatus[]) {
  const chats = updates.length === 1 ? "one open session" : `${updates.length} open sessions`;
  const approved = await confirm({
    title: `Also update ${chats}?`,
    body: "Update these sessions from their base branches. Git fast-forwards where possible and merges where a session has its own commits.",
    confirmLabel: "Update sessions",
    tone: "default",
  });
  if (!approved) return;
  const results = await Promise.allSettled(updates.map(status => api.updateSessionFromBase(status.session_id, status.base_head_sha)));
  const failed = results.filter(result => result.status === "rejected").length;
  if (failed) notifyInApp(`${failed} session updates need attention. Open the affected chats for details.`, "error");
}
