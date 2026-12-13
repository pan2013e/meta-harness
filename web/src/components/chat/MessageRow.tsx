import { SessionReference } from "../common/SessionReference";
import { IconButton } from "../common/IconButton";
import { LongPressArea } from "../common/LongPressArea";
import { Badge } from "../common/Badge";
import { Button } from "../common/Button";
import { ModelLabel } from "../common/ModelLabel";
import { DownloadLink } from "../common/FileDownload";
import { messageAttachmentUrl } from "../../api/client";
import { useChatStore, useChatStoreApi } from "../../store/chatStore";
import { lazy, memo, Suspense, useEffect, useRef, useState } from "react";
import {
  Activity,
  BookmarkPlus,
  ChevronDown,
  ChevronRight,
  CircleAlert,
  CircleStop,
  Copy, Check, RotateCcw,
  Crown,
  GitCommitHorizontal,
  GitFork,
  LayoutTemplate,
  MoreHorizontal,
  Play,
  Quote,
  Reply,
  Send,
  ShieldAlert,
  Sparkles,
} from "lucide-react";
import { reportInAppError } from "../../inAppNotifications";
import { api, messageImageUrl } from "../../api/client";
import { InlineImage } from "../common/InlineImage";
import { copyPlainText, selectionRangeWithin } from "../../desktop";
import type { ChatMessage, DispatchTaskSpec, PendingPermissionView } from "../../types/api";
import { HarnessAvatar } from "../common/Badges";
import { MarkdownBlock } from "../common/MarkdownBlock";
import { contextMenuLocation, useContextMenu, type MenuLocation } from "../common/ContextMenu";
import { TurnActivityTimeline, WaitingForTurn } from "./TurnActivityTimeline";
import { UserQuestionCard } from "./UserQuestionCard";
import { GitHandoffReport } from "./GitHandoffReport";
import { WorkspaceCheckpointNotice } from "./WorkspaceCheckpointNotice";
import { RecoveredBranchNotice } from "./RecoveredBranchNotice";
import { useAppStore } from "../../store/useAppStore";
import { PostMergeCheckCard } from "./PostMergeCheckCard";
import { AccessScopeBadges } from "../common/AccessScopeFields";
import type { AgentActionProposal } from "./AgentActionCard";
import { isConnectionFailure } from "./connectionNotices";
import { TurnRecoveryCard } from "./TurnRecoveryCard";

const TaskGuidanceDialog = lazy(() => import("./TaskGuidanceDialog").then(module => ({ default: module.TaskGuidanceDialog })));
const AgentActionCard = lazy(() => import("./AgentActionCard").then(module => ({ default: module.AgentActionCard })));

interface Props {
  message: ChatMessage;
  consultReplies: ChatMessage[];
  onQuote?: (sessionId: string, text: string, author: string) => void;
  legacySkills?: string[];
  showTimeline?: boolean;
  quiet?: boolean;
  allowResume?: boolean;
  onViewSourceTurn?: (turnId: string) => void;
  onReply?: (handle: string) => void;
  onForkPoint?: (seq: number) => void;
}

function TurnOutcome({ title, cancelled = false, message, detail, onResume, resuming, restoreBranch, onReview }: {
  title: string; cancelled?: boolean; message?: string; detail?: string; onResume?: () => void; resuming?: boolean;
  restoreBranch?: boolean; onReview?: () => void;
}) {
  const action = onResume && (
    <Button variant="plain" type="button" onClick={onResume} disabled={resuming}
      className="inline-flex shrink-0 items-center gap-1.5 rounded-md border border-line bg-panel px-2 py-1 text-xs font-medium text-ink-soft hover:bg-hover hover:text-ink disabled:opacity-50">
      <Play aria-hidden="true" className="h-3 w-3" />
      {resuming ? "Resuming…" : restoreBranch ? "Restore session branch and resume" : "Resume"}
    </Button>
  );
  if (cancelled) {
    return (
      <div className="flex flex-wrap items-center gap-2">
        <span role="status" className="inline-flex items-center gap-1.5 rounded-md bg-elevated px-2 py-1 text-xs font-medium text-ink-muted">
          <CircleStop aria-hidden="true" className="h-3.5 w-3.5" />
          {title}
        </span>
        {action}
      </div>
    );
  }
  return (
    <div className="turn-outcome rounded-lg border border-neg/25 bg-neg-soft px-3 py-2 text-xs">
      <div className="flex flex-wrap items-start gap-2">
        <CircleAlert aria-hidden="true" className="mt-0.5 h-3.5 w-3.5 shrink-0 text-neg" />
        <div className="min-w-0 flex-1 space-y-1">
          <p className="font-semibold text-neg">{title}</p>
          {message && <p className="select-text text-ink-soft">{message}</p>}
          {detail && <details className="text-ink-muted">
            <summary className="w-fit hover:text-ink">Details</summary>
            <p className="mt-1 select-text whitespace-pre-wrap font-mono [overflow-wrap:anywhere]">{detail}</p>
          </details>}
          {onReview && <Button type="button" size="sm" variant="plain" onClick={onReview}>Review interrupted Git work</Button>}
        </div>
        {action}
      </div>
    </div>
  );
}

function readTurnOutcome(message: ChatMessage) {
  if (message.sender_kind === "user") return null;
  const { metadata, content } = message;
  if (metadata.cancelled === true) return { title: "Turn cancelled", cancelled: true };
  if (metadata.error !== true && isConnectionFailure(message)) {
    return { title: "Connection interrupted", message: "The harness lost its connection.", detail: content.trim() };
  }

  // Profile data created before ACP model diagnostics were classified as failures.
  const legacyModelError = metadata.turn_complete === true && message.turn_id &&
    /^(?:⚠\uFE0F?\s*)?failed to construct executor: unknown model key [a-z0-9_.-]+: model not found$/i.test(content.trim());
  if (legacyModelError) {
    return { title: "Model unavailable", message: "Antigravity could not load the selected model.", detail: content.trim() };
  }
  if (metadata.error !== true) return null;
  const titles: Record<string, string> = {
    merge_unresolved: "Merge conflict unresolved",
    worker_branch: "Checkout branch changed",
    model_unavailable: "Model unavailable",
    model_catalog_unavailable: "Antigravity model list unavailable",
    network: "Connection interrupted",
    authentication_required: "Sign-in required",
    rate_limited: "Rate limit reached",
    timeout: "Harness timed out",
  };
  const reason = String(metadata.error_reason ?? (metadata.authentication_required === true ? "authentication_required" : ""));
  const fallbackTitle = metadata.error_stage === "startup" ? "Could not start harness"
    : metadata.error_stage === "configuration" ? "Could not configure harness" : "Turn failed";
  const detail = typeof metadata.error_detail === "string" ? metadata.error_detail : null;
  return { title: titles[reason] ?? fallbackTitle, message: detail ? content : undefined, detail: detail ?? content };
}

const messageActionClass = "inline-flex size-7 items-center justify-center hover:bg-hover hover:text-ink pointer-coarse:min-h-11 pointer-coarse:min-w-11";

export const MessageRow = memo(function MessageRow({ message, consultReplies, onQuote, legacySkills, showTimeline = true, quiet = false, allowResume = true, onViewSourceTurn, onReply, onForkPoint }: Props) {
  const chatStore = useChatStoreApi();
  const members = useChatStore((state) => state.members);
  const catalogs = useChatStore((state) => state.adapterCatalogs);
  const modelCatalog = (handle: string) => {
    const name = handle.replace(/^@+/, "");
    return catalogs[members.find((member) => member.handle === name)?.adapter_id ?? name];
  };
  const orchestrator = useChatStore(state => state.activeSession?.orchestrator_member);
  const replyHandle = message.sender_kind === "orchestrator" && message.sender_id === orchestrator
    ? "orchestrator" : message.sender_id;
  const dispatched = message.metadata.dispatched === true;
  const failedCheckCommit = useChatStore((state) => state.activeSession?.last_check_status?.status === "failed"
    ? state.activeSession.last_check_status.commit_sha : undefined);
  const accent = useChatStore((state) => {
    const member = state.members.find((m) => m.handle === message.sender_id);
    return (member && state.adapters[member.adapter_id]?.accent_color);
  });
  const [remember, setRemember] = useState<string | undefined>();
  const guidanceSession = useChatStore(state => state.activeSession?.id === message.session_id ? state.activeSession : null);
  function rememberText(text: string) {
    setRemember(text.split(/\r?\n/).filter(line => !line.trimStart().startsWith(">")).join("\n").trim());
  }
  const guidanceDialog = guidanceSession && remember !== undefined && <Suspense fallback={null}><TaskGuidanceDialog sessionId={guidanceSession.id}
    project={!!guidanceSession.project_id} seed={remember} recipients={[]} onClose={() => setRemember(undefined)} /></Suspense>;
  const [resuming, setResuming] = useState(false);
  const consultKey = `consult:${message.id}`;
  const [copied, setCopied] = useState(false);
  const copyMessage = () => void copyPlainText(message.content).then(() => {
    setCopied(true);
    window.setTimeout(() => setCopied(false), 1500);
  }).catch(reportInAppError);
  const consultExpanded = useChatStore((state) => state.expandedTurnSteps[consultKey] === true);
  const setExpanded = useChatStore((state) => state.setTurnStepsExpanded);
  const { openMenu, contextMenu } = useContextMenu("Message actions");
  const openContentMenu = (location: MenuLocation, source = message, text = source.content) => {
    if (!text.trim()) return;
    const author = source.sender_kind === "user" ? "You" : `@${source.sender_id}`;
    openMenu(location, [
      { label: "Copy", icon: Copy, action: () => void copyPlainText(text).catch(reportInAppError) },
      ...(guidanceSession ? [{ label: "Remember this", icon: BookmarkPlus, action: () => rememberText(text) }] : []),
      ...(onQuote ? [{ label: "Quote in composer", icon: Quote, action: () => onQuote(source.session_id, text, author) }] : []),
    ]);
  };
  const handleTextMenu = (event: React.MouseEvent<HTMLDivElement>, source: ChatMessage = message) => {
    // Keep native selection and its editing controls on touch screens.
    if (("pointerType" in event.nativeEvent && event.nativeEvent.pointerType === "touch")
      || window.matchMedia?.("(pointer: coarse)").matches) return;
    const selection = selectionRangeWithin(event.currentTarget);
    if (!selection || selection.collapsed) return;
    const text = event.currentTarget.ownerDocument.getSelection()?.toString() ?? "";
    if (!text.trim()) return;
    event.preventDefault();
    openContentMenu(contextMenuLocation(event, event.currentTarget), source, text);
  };
  const messageMenuButton = message.content.trim() && (
    <span>
      <IconButton size="sm" icon={MoreHorizontal} label="Message options" aria-haspopup="menu" className="pointer-coarse:min-h-11 pointer-coarse:min-w-11"
        onClick={(event) => openContentMenu({ ...contextMenuLocation(event, event.currentTarget), followAnchor: true })} />
    </span>
  );
  const streaming = message.metadata.streaming === true;
  const sourceTurnId = message.metadata.via === "mcp_chat_send_message" ? message.turn_id : null;
  const outcome = readTurnOutcome(message);
  const resumeSeq = typeof message.metadata.resume_anchor_seq === "number" ? message.metadata.resume_anchor_seq : message.seq;
  const oldBranchFailure = typeof message.metadata.error_detail === "string" &&
    message.metadata.error_detail.includes("The private worker checkout is detached or on a different branch.");
  const branchError = oldBranchFailure || message.metadata.error_reason === "worker_branch";
  const restoreBranch = oldBranchFailure || message.metadata.restore_managed_branch === true;
  const canResume = useChatStore((state) => !!outcome && !!message.turn_id && message.kind !== "merge_notice" &&
    message.metadata.forked_history !== true && message.metadata.workflow_step !== true && (!branchError || restoreBranch) &&
    state.activeSession?.id === message.session_id && state.activeSession.archived_at == null &&
    !state.messages.some((item) => item.session_id === message.session_id && (
      (item.sender_kind === "user" && item.seq > resumeSeq) || item.metadata.resumed_turn_id === message.turn_id ||
      (item.sender_id === "git-broker" && item.metadata.resolved_recovery_turn === message.turn_id)
    )));
  const resume = async () => {
    setResuming(true);
    try {
      const accepted = await api.resumeTurn(message.session_id, message.id);
      chatStore.getState().handleWsEvent({ type: "chat.message_created", message: accepted.message });
    } catch (error) {
      reportInAppError(error);
    } finally {
      setResuming(false);
    }
  };
  const reviewGit = () => {
    const app = useAppStore.getState();
    app.setSettingsSection("storage");
    app.setSettingsOpen(true);
  };
  const outcomeCard = message.metadata.turn_recovery && !message.metadata.forked_history
    ? <TurnRecoveryCard message={message} actionsEnabled={allowResume} />
    : outcome && (
    <TurnOutcome {...outcome} onResume={allowResume && canResume ? () => void resume() : undefined}
      resuming={resuming} restoreBranch={restoreBranch} onReview={branchError ? reviewGit : undefined} />
  );
  const turnRunning = !outcome && streaming;
  const finalResponse = message.kind === "text" && message.metadata.turn_complete === true
    && (message.sender_kind === "member" || message.sender_kind === "orchestrator")
    && !outcome && Boolean(message.content.trim());
  const waitingForApproval = useChatStore((state) =>
    turnRunning && state.pendingPermissions.some((prompt) =>
      prompt.session_id === message.session_id &&
      prompt.member_handle === message.sender_id &&
      (prompt.turn_id === null || prompt.turn_id === message.turn_id)
    )
  );

  if (message.kind === "activity_pill") {
    if (typeof message.metadata.skill_id === "string") return null;
    const isWhiteboard = message.metadata.kind === "whiteboard_update" && typeof message.metadata.board_id === "string";
    if (isWhiteboard) {
      const boardId = String(message.metadata.board_id);
      const changedNodeIds = Array.isArray(message.metadata.changed_node_ids)
        ? message.metadata.changed_node_ids.filter((id): id is string => typeof id === "string")
        : [];
      return (
        <div className="px-6 py-1 flex items-center justify-center">
          <Button variant="plain"
            type="button"
            onClick={() => void chatStore.getState().openWhiteboard({ boardId, focusNodeIds: changedNodeIds })}
            className="inline-flex items-center gap-1.5 px-3 py-1 rounded-md bg-elevated border border-line text-xs text-ink-soft hover:border-brand/50 hover:bg-hover hover:text-ink transition-colors"
          >
            <LayoutTemplate className="w-3 h-3 text-brand-ink shrink-0" />
            <span>{message.content.replace(/\bupdated whiteboard\b/i, "updated Sketchboard")}</span>
          </Button>
        </div>
      );
    }
    return (
      <div className="px-6 py-1 flex items-center justify-center">
        <div className="inline-flex items-center gap-1.5 px-3 py-1 rounded-sm bg-elevated border border-line text-xs text-ink-muted">
          <Activity className="w-3 h-3 text-brand-ink shrink-0" />
          <span>{message.content}</span>
        </div>
      </div>
    );
  }

  if (message.kind === "merge_notice" || message.kind === "system_notice") {
    const publication = message.metadata.git_published_pr as { url?: string } | undefined;
    if (publication?.url && /^https:\/\/github\.com\/[\w.-]+\/[\w.-]+\/pull\/\d+$/.test(publication.url)) {
      return (
        <div className="px-4 py-2 sm:px-6">
          <section aria-label="Published pull request" className="mx-auto max-w-[48rem] space-y-1 rounded-lg border border-line bg-elevated px-3 py-2 text-xs text-ink">
            <p>{message.content}</p>
            <a href={publication.url} target="_blank" rel="noopener noreferrer" className="text-brand-ink underline">View pull request</a>
          </section>
        </div>
      );
    }
    if (typeof message.metadata.historical_source_session === "string") {
      return <aside className="mx-auto my-2 max-w-[48rem] space-y-1 rounded-lg border border-line bg-elevated px-3 py-2 text-xs">
        <p>{message.content}</p>
        <SessionReference id={message.metadata.historical_source_session} />
        {typeof message.metadata.historical_task === "string" && <p className="text-ink-muted">{message.metadata.historical_task}</p>}
      </aside>;
    }
    if (message.metadata.git_handoff_report) {
      return <GitHandoffReport message={message} />;
    }
    if (message.metadata.checkpoint_fingerprint && message.metadata.existing_workspace_changes === true) {
      return <WorkspaceCheckpointNotice message={message} />;
    }
    if (typeof message.metadata.recovery_turn_id === "string" && message.metadata.off_branch_recovery) {
      return <RecoveredBranchNotice message={message} turn={message.metadata.recovery_turn_id} />;
    }
    if (message.metadata.kind === "post_merge_check_failed") {
      return <div className="px-4 sm:px-6"><PostMergeCheckCard message={message} currentCommit={failedCheckCommit} /></div>;
    }
    if (outcome) {
      return <div onContextMenu={handleTextMenu} className="mx-auto max-w-[50rem] px-4 py-2 sm:px-6">{outcomeCard}{contextMenu}</div>;
    }
    return (
      <div className="px-6 py-1 flex items-center justify-center">
        <div
          className={`inline-flex items-center gap-1.5 rounded-lg border px-3 py-1 text-xs ${
            message.metadata.error
              ? "border-neg/25 bg-neg-soft text-neg"
              : "border-line bg-elevated text-ink-soft"
          }`}
        >
          {message.metadata.resumed_turn_id
            ? <Play aria-hidden="true" className="h-3.5 w-3.5 text-brand-ink" />
            : <GitCommitHorizontal aria-hidden="true" className="h-3.5 w-3.5" />}
          <span className="select-text">{message.content}</span>
        </div>
      </div>
    );
  }

  if (message.kind === "agent_action") {
    const proposal = message.metadata.proposal as AgentActionProposal | undefined;
    if (!proposal) return null;
    const inherited = message.metadata.forked_history === true && proposal.decision === "pending";
    return <div className="mx-auto max-w-[50rem] px-4 py-2 sm:px-6">
      {inherited ? <p className="text-xs text-ink-muted">{message.content} · Open the original chat to decide</p> : (
        <Suspense fallback={null}>
          <AgentActionCard proposal={proposal} onDecide={async (decision) => {
            const updated = await api.decideJobAction(message.session_id, message.id, decision === "approve");
            chatStore.getState().handleWsEvent({ type: "chat.message_completed", message: updated });
          }} />
        </Suspense>
      )}
    </div>;
  }

  if (message.kind === "dispatch_card") {
    const meta = message.metadata;
    const status = String(meta.status ?? "dispatched");
    const dispatchId = String(meta.dispatch_id ?? "");
    const dispatches = Array.isArray(meta.dispatches)
      ? (meta.dispatches as DispatchTaskSpec[])
      : [];

    return (
      <div className="px-5 py-1.5">
        <div className="mx-auto max-w-[50rem] space-y-2 rounded-lg border border-line bg-elevated/60 p-3.5 text-xs">
          <div className="flex items-center justify-between gap-2">
            <div className="flex items-center gap-2 font-semibold text-warn">
              <Crown className="w-3.5 h-3.5" />
              <span>Orchestrator dispatch · @{message.sender_id}</span>
            </div>
            <Badge tone={status === "awaiting_confirmation" ? "warn" : "neutral"}>
              {status === "awaiting_confirmation" ? "Waiting for confirmation"
                : status.charAt(0).toUpperCase() + status.slice(1).replaceAll("_", " ")}
            </Badge>
          </div>
          <MarkdownBlock content={message.content} sessionId={message.session_id} />
          <div className="flex flex-wrap gap-1.5">
            {dispatches.map((d, idx) => (
              <div key={idx} className="flex flex-wrap items-center gap-1.5">
                <span className="px-2 py-0.5 rounded-md bg-panel border border-line font-mono text-xs text-brand-ink">
                  @{d.target.replace(/^@+/, "")} · {d.model ? <ModelLabel catalog={modelCatalog(d.target)} model={d.model} /> : "Automatic"} / {d.effort ?? "automatic"}
                </span>
                <AccessScopeBadges value={d} />
              </div>
            ))}
          </div>
          {status === "awaiting_confirmation" && dispatchId && meta.forked_history !== true && (
            <div className="flex gap-2 pt-1">
              <Button variant="primary" size="sm"
                onClick={() => void api.confirmDispatch(message.session_id, dispatchId).catch(reportInAppError)}>
                Confirm and run
              </Button>
              <Button variant="plain"
                type="button"
                onClick={() => void api.cancelDispatch(message.session_id, dispatchId).catch(reportInAppError)}
                className="settings-button h-7"
              >
                Cancel
              </Button>
            </div>
          )}
        </div>
      </div>
    );
  }

  if (message.kind === "permission_card") {
    return isPendingPermissionView(message.metadata)
      ? <PermissionInlineCard sessionId={message.session_id} prompt={message.metadata} />
      : null;
  }

  if (message.kind === "user_question") {
    return message.metadata.question_state === "pending" ? <UserQuestionCard message={message} /> : null;
  }

  if (message.kind === "consult_thread") {
    if (message.parent_msg_id) {
      return null;
    }
    const target = String(message.metadata.target ?? "peer");
    return (
      <div className="px-5 py-1.5">
        <div className="mx-auto max-w-[50rem] rounded-lg border border-line-strong bg-elevated/70 p-3 text-xs space-y-2">
          <Button variant="plain"
            type="button"
            onClick={() => setExpanded(consultKey, !consultExpanded)}
            className="w-full flex items-center justify-between text-left text-brand-ink font-medium"
          >
            <span className="flex items-center gap-1.5">
              {consultExpanded ? (
                <ChevronDown className="w-3.5 h-3.5" />
              ) : (
                <ChevronRight className="w-3.5 h-3.5" />
              )}
              <span>
                Sync Consult: @{message.sender_id} → @{target}
              </span>
            </span>
            <span className="text-2xs px-2 py-0.5 rounded-sm bg-panel border border-line text-ink-muted">
              {consultReplies.length > 0 ? "Answered" : typeof message.metadata.consult_status === "string" ? message.metadata.consult_status : "Waiting…"}
            </span>
          </Button>
          <div className="pl-5" onContextMenu={handleTextMenu}><MarkdownBlock content={message.content} sessionId={message.session_id} /></div>
          {consultExpanded &&
            consultReplies.map((r) => (
              <div
                key={r.id}
                className="mt-2 ml-5 pl-3 border-l-2 border-brand/50 space-y-1"
              >
                <div className="text-xs font-semibold text-brand-ink">
                  @{r.sender_id} replied:
                </div>
                <div onContextMenu={(event) => handleTextMenu(event, r)}>
                  <MarkdownBlock content={r.content} sessionId={message.session_id} />
                </div>
              </div>
            ))}
        </div>
        {contextMenu}
      </div>
    );
  }

  const isUser = message.sender_kind === "user";
  const model = typeof message.metadata.model === "string" ? message.metadata.model : null;
  const effort = typeof message.metadata.effort === "string" ? message.metadata.effort : null;
  const intermediateNotes = Array.isArray(message.metadata.intermediate_notes)
    ? message.metadata.intermediate_notes.filter((x): x is string => typeof x === "string")
    : [];
  const time = new Date(message.created_at).toLocaleTimeString([], {
    hour: "2-digit",
    minute: "2-digit",
  });

  const mode = message.metadata.task_mode;
  if (isUser) {
    const attachments = (Array.isArray(message.metadata.attachments) ? message.metadata.attachments : []).flatMap((item: unknown) => {
      if (!item || typeof item !== "object" || !("id" in item) || !("filename" in item) ||
          typeof item.id !== "string" || typeof item.filename !== "string") return [];
      return [{ id: item.id, filename: item.filename }];
    });
    const images = Array.isArray(message.metadata.images) ? message.metadata.images : [];
    return (
      <article
        aria-label="Your message"
        className="group mx-auto flex max-w-[50rem] justify-end px-4 py-2.5 sm:px-6"
      >
        <div className="min-w-0 max-w-[88%] sm:max-w-[78%]">
          <div onContextMenu={handleTextMenu}
            className="rounded-message border border-brand/25 bg-brand-soft/85 px-3 py-2">
            {message.content.trim() && <MarkdownBlock content={message.content} sessionId={message.session_id} />}
            {attachments.length > 0 && <div className="flex flex-wrap gap-1 py-1">
              {attachments.map(({ id, filename }) => <DownloadLink key={id} download={filename}
                href={messageAttachmentUrl(message.session_id, message.id, id)}
                className="max-w-full truncate rounded-md border border-brand/25 bg-panel px-2 py-1 text-xs text-brand-ink hover:underline">{filename}</DownloadLink>)}
            </div>}
            {images.length > 0 && (
              <div className="flex flex-wrap gap-2 py-1">
                {images.map((_, index) => (
                  <InlineImage key={index} loading="lazy" index={index} images={images.map((_, position) => ({
                    src: messageImageUrl(message.session_id, message.id, position), name: `Attached image ${position + 1}`,
                  }))} className="max-h-72 max-w-full rounded-md border border-brand/20 object-contain" />
                ))}
              </div>
            )}
          </div>
          <div className="mt-1 flex items-center justify-end gap-1 px-0.5 text-xs text-ink-muted">
            {message.content.trim() && <div className="flex items-center gap-1 transition-opacity md:pointer-fine:opacity-0 md:group-hover:opacity-100 md:group-focus-within:opacity-100">
              <Button variant="plain" type="button" className={messageActionClass} onClick={copyMessage}
                aria-label={copied ? "Message copied" : "Copy your message"}>
                {copied ? <Check size={16} className="text-pos" /> : <Copy size={16} />}
              </Button>
              {onReply && <Button variant="plain" type="button" className={messageActionClass} aria-label="Edit in composer"
                tooltip="Prefill composer with this message" onClick={() => chatStore.getState().insertComposerText(message.content, false, message.session_id)}>
                <RotateCcw size={16} />
              </Button>}
            </div>}
            {messageMenuButton}
            {(mode === "ask" || mode === "review" || mode === "plan") && <span className="capitalize">{mode} · read only</span>}
            <span>{time}</span>
          </div>
        </div>
        {contextMenu}
        {guidanceDialog}
      </article>
    );
  }

  return (
    <article aria-label={`Message from @${message.sender_id}`} className="mx-auto max-w-[50rem] px-4 py-3.5 sm:px-6">
      <div className="flex items-start gap-3">
        <LongPressArea className="shrink-0" onHold={openContentMenu}>
          <HarnessAvatar handle={message.sender_id} accentColor={accent} size="sm" />
        </LongPressArea>

        <div className="flex-1 min-w-0 space-y-2">
          <div className="flex items-center gap-2">
            <div className="flex items-center gap-2 flex-wrap">
              <span className="text-sm sm:text-sm font-semibold text-ink">
                @{message.sender_id}
              </span>
              {message.sender_kind === "orchestrator" && (
                <span className="inline-flex items-center gap-1 text-xs sm:text-2xs px-1.5 py-0.5 rounded-md bg-elevated text-ink-soft font-medium">
                  <Sparkles className="w-2.5 h-2.5" />
                  <span>Orchestrator</span>
                </span>
              )}
              {message.sender_kind === "member" && (dispatched || message.sender_id === orchestrator) &&
                <span className="text-xs text-ink-muted">{dispatched ? "Dispatched executor" : "Executor"}</span>}
              {model && (
                <span className="text-xs text-ink-muted">
                  <ModelLabel catalog={modelCatalog(message.sender_id)} model={model} />
                  {effort ? ` · ${effort}` : ""}
                </span>
              )}
              {message.recipients.length > 0 && message.metadata.via === "mcp_chat_send_message" && (
                <span className="inline-flex items-center gap-1.5 text-xs text-brand-ink">
                  <Send aria-hidden="true" className="h-3 w-3" />
                  To {message.recipients.map((handle) => `@${handle}`).join(", ")}
                </span>
              )}
              {onViewSourceTurn && sourceTurnId && (
                <Button variant="plain" type="button" className="text-xs text-brand-ink hover:underline"
                  onClick={() => onViewSourceTurn(sourceTurnId)}>
                  View source turn
                </Button>
              )}
            </div>
            <span className="shrink-0 text-xs sm:text-xs text-ink-muted ml-auto">{time}</span>
          </div>

          {outcomeCard && <div onContextMenu={handleTextMenu}>{outcomeCard}</div>}

          {showTimeline && message.turn_id && !sourceTurnId && (
            <TurnActivityTimeline
              turnId={message.turn_id}
              sessionId={message.session_id}
              streaming={turnRunning}
              waitingForApproval={waitingForApproval}
              intermediateNotes={intermediateNotes}
              legacySkills={legacySkills}
              compact={!!outcome}
              quiet={quiet}
              actor={message.sender_kind === "orchestrator" ? "Orchestrator" : `@${message.sender_id}`}
            />
          )}

          {!message.turn_id && streaming && !message.content.trim() && (
            <WaitingForTurn waitingForApproval={waitingForApproval} />
          )}

          {!outcome && message.content.trim() && (
            <div onContextMenu={handleTextMenu}>
              <MarkdownBlock content={message.content} sessionId={message.session_id} />
            </div>
          )}
          {finalResponse && (
            <div role="group" aria-label="Response actions" className="flex items-center gap-1 text-ink-muted">
              <Button variant="plain" type="button" aria-label="Copy message as Markdown" tooltip="Copy Markdown"
                className={messageActionClass}
                onClick={copyMessage}>
                {copied ? <Check className="h-4 w-4 text-pos" /> : <Copy className="h-4 w-4" />}
              </Button>
              {onForkPoint && <Button variant="plain" type="button" aria-label="Fork chat from this message" tooltip="Fork from here (uses current files)"
                className={messageActionClass} onClick={() => onForkPoint(message.seq)}>
                <GitFork className="h-4 w-4" />
              </Button>}
              {onReply && <Button variant="plain" type="button" aria-label={`Reply to @${replyHandle}`}
                className={messageActionClass} onClick={() => {
                  onReply(replyHandle);
                  if (dispatched || (message.sender_kind === "orchestrator" && replyHandle !== "orchestrator")) {
                    const source = `@${message.sender_id} · #${message.seq}`;
                    const excerpt = message.content.length > 600 ? message.content.slice(0, 600) + "…" : message.content;
                    onQuote?.(message.session_id, `${source}\n${excerpt}`, source);
                  }
                }}>
                <Reply className="h-4 w-4" />
              </Button>}
              {messageMenuButton}
            </div>
          )}
        </div>
      </div>
      {contextMenu}
      {guidanceDialog}
    </article>
  );
});

function isPendingPermissionView(value: unknown): value is PendingPermissionView {
  if (!value || typeof value !== "object") return false;
  const candidate = value as Record<string, unknown>;
  return (
    typeof candidate.request_id === "string" &&
    candidate.request_id.length > 0 &&
    typeof candidate.member_handle === "string" &&
    Array.isArray(candidate.options)
  );
}

export function PermissionInlineCard({
  sessionId,
  prompt,
  focusOnMount = false,
}: {
  sessionId: string;
  prompt: PendingPermissionView;
  focusOnMount?: boolean;
}) {
  const isPending = useChatStore((state) =>
    state.pendingPermissions.some((p) => p.request_id === prompt.request_id)
  );
  const setError = useChatStore((state) => state.setError);
  const resolvePermission = useChatStore((state) => state.resolvePermission);
  const [resolving, setResolving] = useState(false);
  const options = Array.isArray(prompt?.options) ? prompt.options : [];
  const allow = options.find((option) => option.kind === "allow_once");
  const deny = options.find((option) => option.kind === "reject_once");
  const patternOption = options.find((option) => option.kind === "allow_always");
  const resolve = (optionId: string, pattern?: string) => {
    setResolving(true);
    void resolvePermission(sessionId, prompt.request_id, optionId, pattern)
      .catch((error: unknown) => {
        setResolving(false);
        setError(error instanceof Error ? error.message : String(error));
      });
  };

  const card = useRef<HTMLDivElement>(null);
  useEffect(() => {
    if (!focusOnMount || !isPending || !card.current) return;
    card.current.focus({ preventScroll: true });
    const url = new URL(window.location.href);
    url.searchParams.delete("job_permission");
    window.history.replaceState({}, "", url);
  }, [focusOnMount, isPending]);

  if (!prompt?.request_id || !isPending) return null;

  return (
    <div ref={card} tabIndex={-1} className="px-5 py-1.5">
      <div className="mx-auto max-w-[50rem] rounded-lg border border-neg/40 bg-neg-soft p-3.5 space-y-2 text-xs">
        <div className="flex items-center justify-between">
          <div className="flex items-center gap-2 font-semibold text-neg">
            <ShieldAlert className="w-4 h-4" />
            <span>Permission required · @{prompt.member_handle}</span>
          </div>
          <span className="text-2xs px-2 py-0.5 rounded-detail bg-panel border border-line text-ink-muted">
            {prompt.tool_kind}
          </span>
        </div>
        <div className="text-ink font-medium">{prompt.title}</div>
        {prompt.detail && (
          <pre className="p-2.5 rounded-code bg-inset border border-line font-mono text-xs text-ink-soft overflow-x-auto max-h-28">
            {prompt.detail}
          </pre>
        )}
          <fieldset disabled={resolving} className="flex flex-wrap gap-2 pt-1">
            {allow && (
              <Button variant="primary" onClick={() => resolve(allow.option_id)}>
                Allow once (Alt+A)
              </Button>
            )}
            {patternOption && prompt.suggested_pattern && (
              <Button variant="plain"
                type="button"
                onClick={() =>
                  resolve(patternOption.option_id, prompt.suggested_pattern ?? undefined)
                }
                className="settings-button"
              >
                Allow &ldquo;{prompt.suggested_pattern}&rdquo; for session
              </Button>
            )}
            {deny && (
              <Button variant="plain"
                type="button"
                onClick={() => resolve(deny.option_id)}
                className="settings-button"
              >
                Deny (Alt+R)
              </Button>
            )}
          </fieldset>
      </div>
    </div>
  );
}
