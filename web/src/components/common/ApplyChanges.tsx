import { ChevronDown, GitMerge, Layers, FileDiff } from "lucide-react";
import { useState } from "react";
import { api } from "../../api/client";
import { notifyInApp } from "../../inAppNotifications";
import { useProjectPush } from "../../projectPush";
import { useAppStore } from "../../store/useAppStore";
import type { PromoteMode, SessionDiffReport } from "../../types/api";
import { Button } from "./Button";
import { contextMenuLocation, useContextMenu } from "./ContextMenu";
import { hasDraft } from "./workspaceChanges";

export function blockedPromotion(report: SessionDiffReport) {
  return report.project_checkout?.blocked_reason ?? (!report.project_checkout?.head_sha
    ? "The project checkout could not be verified. Refresh to check again." : null);
}

export function ApplyChanges({ onApplied, onError }: {
  onApplied?: () => void;
  onError?: (error: string) => void;
}) {
  const session = useAppStore(state => state.activeSession);
  const report = useAppStore(state => state.sessionDiff);
  const ready = useAppStore(state => state.sessionDiffStatus === "ready");
  const dirty = useAppStore(state => !!session && hasDraft(state.workspaceTabs, session.id));
  const [pending, setPending] = useState(false);
  const { openMenu, contextMenu } = useContextMenu("Apply changes");
  if (!session?.project_id || !report || !(report.diff_stat.files_changed || report.ahead_commits)) return null;
  const projectId = session.project_id;
  const head = report.project_checkout?.head_sha;
  const branch = session.base_branch ?? report.base_branch;
  const apply = async (mode: PromoteMode) => {
    const current = useAppStore.getState();
    if (!head || pending || current.activeSession?.id !== session.id || current.sessionDiff !== report ||
        current.sessionDiffStatus !== "ready" || blockedPromotion(report) || hasDraft(current.workspaceTabs, session.id)) {
      notifyInApp("Review the latest changes before applying.", "warning");
      return;
    }
    setPending(true);
    onError?.("");
    try {
      const { result, warning } = await api.promoteSession(session.id, mode, head);
      const pushedCommit = result.new_head_sha;
      const push = pushedCommit ? {
        label: `Push ${result.target_branch}`,
        run: () => void useProjectPush.getState().push(projectId, { expected_branch: result.target_branch, expected_head_sha: pushedCommit }),
      } : undefined;
      notifyInApp(warning ?? result.summary, warning ? "warning" : "success", push);
      if (useAppStore.getState().activeSession?.id === session.id) {
        if (warning) onError?.(warning);
        else onApplied?.();
      }
    } catch (error) {
      const message = error instanceof Error ? error.message : String(error);
      if (onError) onError(message);
      else notifyInApp(message, "error");
    } finally {
      setPending(false);
      if (useAppStore.getState().activeSession?.id === session.id) void current.refreshSessionDiff();
    }
  };
  return <>
    <Button size="sm" variant="secondary" aria-haspopup="menu" aria-expanded={!!contextMenu}
      className="max-w-40" loading={pending} disabled={!ready || !!blockedPromotion(report) || dirty}
      tooltip={dirty ? "Save open drafts before applying" : blockedPromotion(report) ?? `Apply to ${branch}`}
      onClick={event => openMenu(contextMenuLocation(event, event.currentTarget), [
        { label: "Merge", icon: GitMerge, action: () => void apply("merge") },
        { label: "Squash", icon: Layers, action: () => void apply("squash") },
        { label: "Patch · Leave unstaged", icon: FileDiff, action: () => void apply("patch") },
      ])}>
      <GitMerge aria-hidden="true" className="apply-branch-icon hidden size-4 shrink-0 text-ink-muted" />
      <span className="truncate">Apply to {branch}</span><ChevronDown aria-hidden="true" size={13} />
    </Button>
    {contextMenu}
  </>;
}
