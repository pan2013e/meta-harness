import { useEffect, useState } from "react";
import { api } from "../../api/client";
import { notifyInApp, reportInAppError } from "../../inAppNotifications";
import { useAppStore } from "../../store/useAppStore";
import type { JobPushEvent, JobPushNotice, PushNoticeTarget } from "../../types/api";
import { Button } from "../common/Button";
import { ModalDialog } from "./ModalDialog";

const jobKinds = new Set<string>(["needs_approval", "needs_review", "failed", "skipped"]);
const queryKeys = ["chat_alert", "job_alert", "job_id", "job_project", "job_session", "job_permission"];

function readNotice(): { id: string } | { job: JobPushNotice } | null {
  const query = new URLSearchParams(window.location.search);
  const id = query.get("chat_alert");
  if (id && /^[a-f0-9]{32}$/.test(id)) return { id };
  const kind = query.get("job_alert");
  const job_id = query.get("job_id");
  const project_id = query.get("job_project");
  if (!kind || !jobKinds.has(kind) || !job_id || !project_id) return null;
  return { job: { kind: kind as JobPushEvent, job_id, project_id,
    session_id: query.get("job_session"), permission_request_id: query.get("job_permission") } };
}

export function PushNoticeDialog() {
  const [notice, setNotice] = useState(readNotice);
  const [target, setTarget] = useState<PushNoticeTarget | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");

  useEffect(() => {
    if (!notice) return;
    const controller = new AbortController();
    void ("id" in notice ? api.openChatPush(notice.id, controller.signal) : api.openJobPush(notice.job, controller.signal))
      .then(value => { if (!controller.signal.aborted) setTarget(value); })
      .catch(cause => { if (!controller.signal.aborted) setError(cause instanceof Error ? cause.message : "This alert is unavailable."); });
    return () => controller.abort();
  }, [notice]);

  if (!notice) return null;

  const close = () => {
    const url = new URL(window.location.href);
    for (const key of queryKeys) url.searchParams.delete(key);
    window.history.replaceState(window.history.state, "", url);
    setNotice(null);
  };

  const act = async (action: "open" | "snooze") => {
    if (busy || !target) return;
    setBusy(true);
    setError("");
    try {
      if (action === "snooze") {
        if ("id" in notice) await api.snoozeChatPush(notice.id);
        else await api.snoozeJobPush(notice.job);
        notifyInApp("Alert snoozed for one hour.", "success");
        close();
        return;
      }
      const current = await ("id" in notice ? api.openChatPush(notice.id) : api.openJobPush(notice.job));
      const app = useAppStore.getState();
      if (current.session_id) {
        const id = current.session_id;
        const parent = current.parent_id ?? id;
        const reviewed = current.request_id
          ? await api.markInbox(id, current.request_id, { kind: "read" })
          : null;
        await app.openReferencedChat(current.project_id, parent,
          current.parent_id ? { id, title: current.title ?? "Side chat" } : undefined,
          current.message ? { sessionId: id, messageId: current.message.id, seq: current.message.seq } : undefined);
        const active = useAppStore.getState();
        if (active.activeSession?.id !== parent || active.workspaceLoadError) throw new Error("Could not open the chat for this alert.");
        if (reviewed?.hop) useAppStore.setState({ hopPaused: reviewed.hop });
        if (current.diff) active.setDiffModalOpen(true);
      } else {
        await app.selectProject(current.project_id);
        app.setSettingsSection("jobs");
        app.setSettingsOpen(true);
      }
      close();
    } catch (cause) {
      reportInAppError(cause);
      setError(cause instanceof Error ? cause.message : "Could not complete this action.");
    } finally { setBusy(false); }
  };

  const title = target && ({
    blocker: "Chat needs attention", failed: "Work failed", ready: "Changes ready for review",
    reply: "Chat reply finished", skipped: "Scheduled job skipped",
    needs_review: "Scheduled job ready for review", needs_approval: "Scheduled job needs approval",
  }[target.kind]);
  return <ModalDialog label="Mobile alert" onClose={close} presentation="ios-sheet"
    className="max-w-sm border border-line bg-panel p-4">
    <div className="space-y-3">
      <h2 className="text-base font-semibold">{title || "Mobile alert"}</h2>
      {target?.title && <p className="text-sm text-ink-soft">{target.title}</p>}
      {!target && !error && <p role="status" className="text-sm text-ink-muted">Checking the alert…</p>}
      {error && <p role="alert" className="text-sm text-neg">{error}</p>}
      <div className="flex flex-wrap justify-end gap-2">
        <Button variant="ghost" disabled={busy} onClick={close}>Dismiss</Button>
        {target && <>
          {target.snoozable !== false && <Button disabled={busy} onClick={() => void act("snooze")}>Snooze 1h</Button>}
          <Button variant="primary" disabled={busy} onClick={() => void act("open")}>Open</Button>
        </>}
      </div>
    </div>
  </ModalDialog>;
}
