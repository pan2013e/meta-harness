import { DraftWorkspaceMode } from "../common/DraftWorkspaceMode";
import { Button } from "../common/Button";
import { useChatStore, useChatStoreApi } from "../../store/chatStore";
import { useShallow } from "zustand/react/shallow";
import { lazy, Suspense, useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { useVirtualizer } from "@tanstack/react-virtual";
import {
  ChevronDown,
  FolderGit2,
  FolderOpen,
  GitBranch,
  GitFork,
  Layers,
  Loader2,
  MessageSquare,
} from "lucide-react";
import { chatAdapterAvailable, composerDraftKey, useAppStore, type ComposerDraft } from "../../store/useAppStore";
import { reportInAppError } from "../../inAppNotifications";
import type { ChatMessage } from "../../types/api";
import { Composer, type ComposerPreset } from "./Composer";
import { DOCTOR_DISMISSAL_KEY, FirstRunDoctor } from "./FirstRunDoctor";
import { MessageRow, PermissionInlineCard } from "./MessageRow";
import { LiveAgentStrip, activeAgents } from "./LiveAgentStrip";
import { connectionNotices } from "./connectionNotices";
import { useUnreadBoundary } from "./useUnreadBoundary";
import { chatDisplayRows, helperLabel, requestProgress, unreadBoundary } from "./requestProgress";
import { isUnlimitedHops } from "../../hopLimit";

const RequestProgressRow = lazy(() => import("./RequestProgressRow").then(module => ({ default: module.RequestProgressRow })));
const ChatPlanProgress = lazy(() => import("./RequestProgressRow").then(module => ({ default: module.ChatPlanProgress })));
const ChatSearch = lazy(() => import("./ChatSearch").then(({ ChatSearch }) => ({ default: ChatSearch })));
const SessionBaseBanner = lazy(() => import("./SessionBaseBanner").then(({ SessionBaseBanner }) => ({ default: SessionBaseBanner })));

const NO_CONSULT_REPLIES: ChatMessage[] = [];
const PROJECT_PROMPTS = [
  "Inspect this repository and summarize its architecture",
  "Plan a new feature and coordinate implementation",
  "Find edge cases or bugs in recent changes",
  "Add comprehensive tests for the core module",
  "Trace a request from the UI to storage",
  "Explain how to run the project locally",
  "Review recent changes for accessibility issues",
  "Find a small refactor and explain the tradeoffs",
  "Check the setup guide against the actual scripts",
  "Identify slow tests and suggest improvements",
];

const STANDALONE_PROMPTS = [
  "Plan a new project from scratch",
  "Create a starter web app",
  "Prototype a command-line tool",
  "Turn rough notes into a checklist",
  "Compare two approaches to a design problem",
  "Write a script to organize sample files",
  "Build an interactive data visualization",
  "Explain a technical concept with a diagram",
];

function samplePrompts(pool: string[]) {
  const choices = [...pool];
  return Array.from({ length: 4 }, () => choices.splice(Math.floor(Math.random() * choices.length), 1)[0]);
}

function SessionLoadingSkeleton() {
  return (
    <div role="status" className="flex min-h-0 flex-1 flex-col">
      <span className="sr-only">Loading session…</span>
      <div aria-hidden="true" className="mx-auto w-full max-w-[50rem] flex-1 space-y-2 px-4 pt-12 motion-safe:animate-pulse sm:px-6">
        <div className="h-3 w-3/5 rounded-full bg-line" />
        <div className="h-3 w-[48%] rounded-full bg-line" />
      </div>
      <div aria-hidden="true" className="px-4 pb-4 pt-2 sm:px-6">
        <div className="mx-auto max-w-[52rem] rounded-lg border border-line bg-panel p-3">
          <div className="h-12 px-1 pt-1">
            <div className="h-2.5 w-2/5 max-w-44 rounded-full bg-line" />
          </div>
          <div className="flex items-center gap-2 border-t border-line pt-2">
            <div className="h-6 w-24 rounded-md bg-elevated" />
            <div className="h-6 w-16 rounded-md bg-elevated" />
            <div className="ml-auto h-6 w-14 rounded-md bg-brand-soft" />
          </div>
        </div>
      </div>
    </div>
  );
}

function PendingMessage({ message }: { message: NonNullable<ComposerDraft["pending"]> }) {
  return (
    <div className="mx-auto flex w-full max-w-[48rem] shrink-0 flex-col items-start gap-1 px-4 py-2 sm:px-6">
      <div className="max-h-36 w-full overflow-auto rounded-message bg-elevated/75 px-4 py-3 text-sm text-ink">
        {message.content && <p className="whitespace-pre-wrap break-words">{message.content}</p>}
        {message.attachmentCount > 0 && (
          <p className="text-xs text-ink-muted">{message.attachmentCount} {message.attachmentCount === 1 ? "attachment" : "attachments"}</p>
        )}
      </div>
      <p role="status" className="flex items-center gap-1.5 text-xs text-ink-muted">
        <Loader2 aria-hidden="true" className="h-3 w-3 motion-safe:animate-spin" />
        {message.preparing ? "Preparing workspace…" : message.attachmentCount > 0 && message.uploadProgress !== 100 ? "Uploading attachments…" : "Sending…"}
      </p>
      {!message.preparing && message.attachmentCount > 0 && message.uploadProgress !== 100 && (
        <progress className="w-32 accent-brand" aria-label="Attachment upload" max={100} value={message.uploadProgress} />
      )}
    </div>
  );
}

export function ChatPane() {
  const chatStore = useChatStoreApi();
  const {
    projects,
    sessions,
    activeProjectId,
    activeSession,
    sessionLoading,
    workspaceLoadError,
    archiveSession,
    messages,
    hasOlderMessages,
    loadingOlderMessages,
    loadOlderMessages,
    hopPaused,
    pendingPermissions,
    resolvePermission,
    continueHopChain,
    stopAll,
    openProjectWithNativeOrModal,
    selectProject,
    gitInitActiveProject,
    probes,
    remoteAccess,
    memberStatuses,
    requestTurns,
  } = useChatStore(useShallow((state) => ({
    projects: state.projects,
    sessions: state.sessions,
    activeProjectId: state.activeProjectId,
    activeSession: state.activeSession,
    sessionLoading: state.sessionLoading,
    workspaceLoadError: state.workspaceLoadError,
    archiveSession: state.archiveSession,
    messages: state.messages,
    hasOlderMessages: state.hasOlderMessages,
    loadingOlderMessages: state.loadingOlderMessages,
    loadOlderMessages: state.loadOlderMessages,
    hopPaused: state.hopPaused,
    pendingPermissions: state.pendingPermissions,
    resolvePermission: state.resolvePermission,
    continueHopChain: state.continueHopChain,
    stopAll: state.stopAll,
    openProjectWithNativeOrModal: state.openProjectWithNativeOrModal,
    selectProject: state.selectProject,
    gitInitActiveProject: state.gitInitActiveProject,
    probes: state.probes,
    remoteAccess: state.remoteAccess,
    memberStatuses: state.memberStatuses,
    requestTurns: state.requestTurns,
  })));
  const messageJump = useChatStore((state) => state.messageJump);
  const quietChat = useAppStore((state) => state.quietChat);
  const plan = useChatStore((state) => state.activeSession ? state.sketchboardPlanRuns[state.activeSession.id] : undefined);
  const [expandedProgress, setExpandedProgress] = useState<ReadonlySet<string>>(() => new Set());
  const jumpToMessage = useCallback((message: ChatMessage) => {
    chatStore.setState({ messageJump: { sessionId: message.session_id, messageId: message.id, seq: message.seq } });
  }, [chatStore]);
  const pendingReply = messages.find(message => message.metadata.streaming === true);
  const completedThrough = pendingReply ? pendingReply.seq - 1 : messages.at(-1)?.seq ?? 0;
  const attemptedHistory = useRef<{ jump: typeof messageJump; before?: number }>(null);
  const [searchOpen, setSearchOpen] = useState(false);
  const [highlightedMessage, setHighlightedMessage] = useState<string | null>(null);
  const [jumpVisibility, retryMessageJump] = useState(0);

  useEffect(() => {
    if (highlightedMessage === null) return;
    const timeout = window.setTimeout(() => setHighlightedMessage(null), 3_000);
    return () => window.clearTimeout(timeout);
  }, [highlightedMessage]);
  const pending = useChatStore((state) => state.composerDrafts[composerDraftKey(state.activeSession?.id, state.activeProjectId)]?.pending);
  const pendingMessage = pending && !messages.some((message) => message.metadata.client_message_id === pending.id)
    ? pending : null;
  const parentRef = useRef<HTMLDivElement | null>(null);
  const paneRef = useRef<HTMLElement | null>(null);
  const [awayFromTail, setAwayFromTail] = useState(false);
  const [focusedQuestion, setFocusedQuestion] = useState<string | null>(null);
  const [pressedCard, setPressedCard] = useState<string | null>(null);
  useLayoutEffect(() => {
    if (!pressedCard) return;
    // A drag may end outside the card. Leave click and focus handling to the browser.
    const release = () => setPressedCard(null);
    const controller = new AbortController();
    const options = { capture: true, signal: controller.signal };
    window.addEventListener("pointerup", release, options);
    window.addEventListener("pointercancel", release, options);
    window.addEventListener("blur", release, { signal: controller.signal });
    return () => controller.abort();
  }, [pressedCard]);
  const visit = useUnreadBoundary(activeSession?.id, paneRef, completedThrough, !awayFromTail && !sessionLoading && !messageJump);
  const [restoringId, setRestoringId] = useState<string | null>(null);
  const [projPickerOpen, setProjPickerOpen] = useState(false);
  const [draftPreset, setDraftPreset] = useState<ComposerPreset | null>(null);
  const [doctorDismissed, setDoctorDismissed] = useState(() => {
    try { return window.localStorage.getItem(DOCTOR_DISMISSAL_KEY) === "1"; }
    catch { return false; }
  });
  const dismissDoctor = () => {
    try { window.localStorage.setItem(DOCTOR_DISMISSAL_KEY, "1"); }
    catch { /* Keep the dismissal for this tab if persistent storage is unavailable. */ }
    setDoctorDismissed(true);
  };
  const clearDraftPreset = useCallback(() => setDraftPreset(null), []);
  const quoteInComposer = useCallback((sessionId: string, text: string, author: string) => {
    if (chatStore.getState().activeSession?.id === sessionId) {
      setDraftPreset({ sessionId, text, author, kind: "quote" });
    }
  }, [chatStore]);

  const starters = useMemo(() => samplePrompts(activeProjectId ? PROJECT_PROMPTS : STANDALONE_PROMPTS), [activeProjectId, activeSession?.id]);
  const activeProject = projects.find((p) => p.id === activeProjectId) ?? null;
  const readyCount = probes.filter((p) => chatAdapterAvailable(p, remoteAccess)).length;
  const showDoctor = readyCount === 0 || (!doctorDismissed && projects.length === 0 && sessions.length === 0);

  const [linkedPermissionId] = useState(() => new URLSearchParams(window.location.search).get("job_permission"));
  const linkedPermission = pendingPermissions.find(permission => permission.request_id === linkedPermissionId);
  const outages = useMemo(() => connectionNotices(messages), [messages]);
  const { visibleMessages, repliesByParent, legacySkillsByTurn, replyByTurn } = useMemo(() => {
    const replies = new Map<string, ChatMessage[]>();
    const legacySkills = new Map<string, string[]>();
    const pendingIds = new Set(pendingPermissions.map((prompt) => prompt.request_id));
    const repliesWithTurn = new Map<string, { message: ChatMessage }>();
    const visible: ChatMessage[] = [];
    for (const m of messages) {
      if (outages.anchorByMessage.has(m.id)) continue;
      if (m.kind === "permission_card" && (m.metadata.request_id === linkedPermission?.request_id ||
          !pendingIds.has(String(m.metadata.request_id)))) continue;
      if (m.kind === "user_question" && m.metadata.question_state !== "pending") continue;
      // Older sessions stored a chat row for each trajectory page. Steps already show the calls.
      if (m.kind === "activity_pill" && typeof m.metadata.reader === "string" && typeof m.metadata.owner === "string") continue;
      if (m.kind === "activity_pill" && m.metadata.kind === "whiteboard_update") continue;
      if (m.kind === "text" && m.turn_id && m.metadata.via !== "mcp_chat_send_message") {
        if (m.metadata.streaming === true && !m.content.trim()) continue;
        repliesWithTurn.set(m.turn_id, { message: m });
      }
      if (m.kind === "activity_pill" && typeof m.metadata.skill_id === "string") {
        if (m.turn_id) {
          const names = legacySkills.get(m.turn_id) ?? [];
          names.push(typeof m.metadata.skill_name === "string" ? m.metadata.skill_name : m.metadata.skill_id);
          legacySkills.set(m.turn_id, names);
        }
        continue;
      }
      if (m.kind === "consult_thread" && m.parent_msg_id) {
        const list = replies.get(m.parent_msg_id) ?? [];
        list.push(m);
        replies.set(m.parent_msg_id, list);
      } else {
        visible.push(m);
      }
    }
    return { visibleMessages: visible, repliesByParent: replies, legacySkillsByTurn: legacySkills, replyByTurn: repliesWithTurn };
  }, [messages, pendingPermissions, linkedPermission?.request_id, outages]);

  const liveTurns = activeAgents(memberStatuses);
  const bottomTurnIds = new Set(liveTurns.map(({ turnId }) => turnId));

  const progress = useMemo(() => requestProgress(messages, memberStatuses, activeSession?.last_check_status,
    new Set(visibleMessages.map(message => message.id)), requestTurns),
    [messages, memberStatuses, activeSession?.last_check_status, visibleMessages, requestTurns]);
  const planAnchor = plan ? visibleMessages.find(message => message.chain_id === plan.id)?.id : undefined;
  const { rows, anchorByMessage } = useMemo(() => chatDisplayRows(visibleMessages, quietChat,
    message => outages.groups.has(message.id) || message.id === planAnchor
      || (message.kind === "consult_thread" && !repliesByParent.get(message.id)?.length), progress, expandedProgress, requestTurns),
    [visibleMessages, quietChat, progress, outages, planAnchor, repliesByParent, expandedProgress, requestTurns]);

  const boundary = unreadBoundary(rows, visit);
  const heldCard = pressedCard ?? focusedQuestion;
  const anchorIndex = heldCard === null ? -1 : rows.findIndex(row => row.id === heldCard);
  const virtualizer = useVirtualizer({
    count: rows.length,
    getItemKey: (index) => rows[index].id,
    getScrollElement: () => parentRef.current,
    estimateSize: () => 118,
    paddingStart: hasOlderMessages ? 42 : 0,
    overscan: 8,
    anchorTo: anchorIndex < 0 ? "end" : "start",
    followOnAppend: anchorIndex < 0,
    scrollEndThreshold: 80,
  });
  // Keep the active card in place even when an earlier turn grows or folds.
  virtualizer.shouldAdjustScrollPositionOnItemSizeChange = anchorIndex < 0
    ? undefined
    : item => item.index < anchorIndex;
  const transcriptHeight = virtualizer.getTotalSize();
  useLayoutEffect(() => {
    // An append during interaction changes the distance to the tail without a scroll event.
    if (anchorIndex >= 0) setAwayFromTail(!virtualizer.isAtEnd());
  }, [anchorIndex, transcriptHeight, virtualizer]);

  useEffect(() => {
    if (!activeSession || messageJump?.sessionId !== activeSession.id) return;
    const pane = paneRef.current;
    if (pane?.closest("[hidden], [inert]")) {
      const observer = new MutationObserver(() => {
        if (!pane.closest("[hidden], [inert]")) retryMessageJump((value) => value + 1);
      });
      for (let ancestor: HTMLElement | null = pane; ancestor; ancestor = ancestor.parentElement) {
        observer.observe(ancestor, { attributes: true, attributeFilter: ["hidden", "inert"] });
      }
      return () => observer.disconnect();
    }
    const target = messages.find(message => message.id === messageJump.messageId);
    const consultParent = target?.kind === "consult_thread" ? target.parent_msg_id : undefined;
    const messageId = outages.anchorByMessage.get(messageJump.messageId) ?? consultParent ?? messageJump.messageId;
    const anchor = anchorByMessage.get(messageId);
    const match = rows.findIndex(row => row.id === anchor);
    if (match >= 0) {
      const row = rows[match];
      if (row.id !== messageId || !row.message) {
        setExpandedProgress(previous => new Set([...previous, row.id]));
        return;
      }
      if (consultParent) chatStore.getState().setTurnStepsExpanded(`consult:${consultParent}`, true);
      setHighlightedMessage(messageId);
      requestAnimationFrame(() => {
        virtualizer.scrollToIndex(match, { align: "center" });
        requestAnimationFrame(() => paneRef.current?.querySelector(`[data-chat-message="${CSS.escape(messageId)}"]`)
          ?.scrollIntoView({ block: "nearest" }));
      });
      chatStore.setState({ messageJump: null });
      if (useAppStore.getState().messageJump === messageJump) useAppStore.setState({ messageJump: null });
    } else if (hasOlderMessages && !loadingOlderMessages && !sessionLoading &&
        (messages[0]?.seq ?? Infinity) > messageJump.seq) {
      const before = messages[0]?.seq;
      if (attemptedHistory.current?.jump === messageJump && attemptedHistory.current.before === before) {
        chatStore.setState({ messageJump: null });
        if (useAppStore.getState().messageJump === messageJump) useAppStore.setState({ messageJump: null });
        return;
      }
      attemptedHistory.current = { jump: messageJump, before };
      void loadOlderMessages();
    } else if (!loadingOlderMessages && !sessionLoading) {
      chatStore.setState({ messageJump: null });
      if (useAppStore.getState().messageJump === messageJump) useAppStore.setState({ messageJump: null });
    }
  }, [activeSession, chatStore, hasOlderMessages, jumpVisibility, loadOlderMessages, loadingOlderMessages, messageJump,
      messages, outages, sessionLoading, virtualizer, rows, anchorByMessage]);

  const viewSourceTurn = useCallback((turnId: string) => {
    const reply = replyByTurn.get(turnId);
    if (reply) {
      chatStore.getState().setTurnStepsExpanded(turnId, true);
      jumpToMessage(reply.message);
    }
  }, [replyByTurn, chatStore, jumpToMessage]);

  useEffect(() => {
    virtualizer.scrollToEnd();
    setAwayFromTail(false);
  }, [activeSession?.id, virtualizer]);

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.defaultPrevented || paneRef.current?.closest("[hidden], [inert]") || document.querySelector("dialog[open], [aria-modal=true]") ||
          (e.target instanceof Element && e.target.closest(".xterm"))) return;
      if (activeSession && (e.ctrlKey || e.metaKey) && !e.altKey && !e.shiftKey && e.key.toLowerCase() === "f") {
        if (e.target instanceof Node && !paneRef.current?.contains(e.target) &&
            e.target !== document.body) return;
        if (e.target instanceof Element && e.target.closest(".monaco-editor")) return;
        e.preventDefault();
        setSearchOpen(true);
        return;
      }
      if (!activeSession || pendingPermissions.length !== 1) return;
      const top = pendingPermissions[0];
      if (!e.altKey || e.ctrlKey || e.metaKey || e.shiftKey || e.repeat ||
          (e.code !== "KeyA" && e.code !== "KeyR")) return;
      const kind = e.code === "KeyA" ? "allow_once" : "reject_once";
      const option = top.options.find((item) => item.kind === kind);
      if (!option) return;
      e.preventDefault();
      void resolvePermission(activeSession.id, top.request_id, option.option_id)
        .catch((error: unknown) =>
          chatStore
            .getState()
            .setError(error instanceof Error ? error.message : String(error))
        );
    };
    const openSearch = (event: Event) => {
      if (!activeSession || (event as CustomEvent<string>).detail !== activeSession.id) return;
      setSearchOpen(true);
      paneRef.current?.querySelector<HTMLInputElement>('[role="search"] input')?.focus();
    };
    window.addEventListener("mh-search-chat", openSearch);
    window.addEventListener("keydown", onKey);
    return () => {
      window.removeEventListener("mh-search-chat", openSearch);
      window.removeEventListener("keydown", onKey);
    };
  }, [activeSession, chatStore, pendingPermissions, resolvePermission]);

  function holdTranscript() {
    // An earlier resize may have tried to scroll past the old end. An explicit
    // offset supersedes that pending adjustment when a new reply makes room.
    const transcript = parentRef.current;
    if (transcript) virtualizer.scrollToOffset(transcript.scrollTop, { align: "start" });
  }

  function renderMessage(msg: ChatMessage) {
    if (!activeSession) return null;
    const helper = msg.turn_id && msg.kind !== "permission_card" && helperLabel(requestTurns[msg.turn_id]);
    const outage = outages.groups.get(msg.id);
    const showOutcome = !outage || outage.mergePending || (!outage.recovered && !outage.mergeResolved);
    const actionable = msg.kind === "user_question" || msg.kind === "agent_action"
      || msg.kind === "permission_card" || msg.kind === "dispatch_card";
    return <div key={msg.id} data-chat-message={msg.id}
      onPointerDownCapture={actionable ? event => {
        // WebKit doesn't focus a button until our Select opens on click.
        if (!event.isPrimary || event.button !== 0) return;
        holdTranscript();
        setPressedCard(msg.id);
      } : undefined}
      onFocusCapture={msg.kind === "user_question" ? () => {
        holdTranscript();
        setFocusedQuestion(msg.id);
      } : undefined}
      onBlurCapture={msg.kind === "user_question" ? () => setFocusedQuestion(null) : undefined}
      className={highlightedMessage === msg.id ? "relative isolate before:pointer-events-none before:absolute before:inset-y-0 before:inset-x-3 before:-z-10 before:mx-auto before:max-w-[48rem] before:rounded-card before:bg-brand-soft/45 before:ring-1 before:ring-brand/25" : undefined}>
      {showOutcome && helper &&
        <div className="mx-auto max-w-[48rem] px-4 pt-2 text-xs text-ink-muted [overflow-wrap:anywhere] sm:px-6">{helper}</div>}
      {showOutcome && <MessageRow
        message={msg}
        quiet={quietChat}
        showTimeline={!!msg.turn_id && replyByTurn.get(msg.turn_id)?.message.id === msg.id
          && !bottomTurnIds.has(msg.turn_id)}
        onViewSourceTurn={msg.turn_id && msg.metadata.via === "mcp_chat_send_message"
          && replyByTurn.has(msg.turn_id) && !bottomTurnIds.has(msg.turn_id)
          ? viewSourceTurn : undefined}
        onQuote={activeSession.archived_at == null ? quoteInComposer : undefined}
        onReply={activeSession.archived_at == null
          ? (handle) => chatStore.getState().insertComposerText(`@${handle}`, true) : undefined}
        onForkPoint={activeSession.archived_at == null && !activeSession.side_chat_parent_id && activeSession.project_id && activeSession.isolation_mode === "worktree_per_member"
          ? (seq) => void chatStore.getState().forkSession(activeSession.id, seq).catch(reportInAppError)
          : undefined}
        legacySkills={msg.turn_id ? legacySkillsByTurn.get(msg.turn_id) : undefined}
        consultReplies={
          repliesByParent.get(msg.id) ?? NO_CONSULT_REPLIES
        }
      />}
      {outage && <details className="mx-auto my-1 max-w-[48rem] px-4 text-xs text-ink-muted sm:px-6">
        <summary className="cursor-pointer py-2">
          {outage.mergeResolved ? "Merge resolved" : outage.recovered ? `Connection restored for @${msg.sender_id}` : "Connection and recovery details"}
          {outage.attempts.size > 1 ? ` · ${outage.attempts.size} interrupted attempts` : ""}
        </summary>
        {outage.notices.filter(notice => !showOutcome || notice.id !== msg.id).map(notice => (
          <MessageRow key={notice.id} message={notice} quiet={quietChat} consultReplies={NO_CONSULT_REPLIES} allowResume={!outage.mergeResolved} />
        ))}
      </details>}
      {plan && msg.id === planAnchor && <Suspense fallback={null}><ChatPlanProgress plan={plan} replies={replyByTurn} onJump={jumpToMessage} /></Suspense>}
    </div>;
  }

  return (
    <main ref={paneRef} tabIndex={-1} className="flex-1 flex flex-col min-h-0 min-w-0 bg-app h-full">
      {sessionLoading && !activeSession ? <SessionLoadingSkeleton /> : workspaceLoadError && !activeSession ? (
        <div role="alert" className="m-auto space-y-3 px-4 text-center">
          <p className="text-sm text-ink-soft">{workspaceLoadError.message}</p>
          <button type="button" className="settings-button" onClick={() => void workspaceLoadError.retry()}>Retry</button>
        </div>
      ) : !activeSession ? (
        <div className="flex min-h-0 flex-1 flex-col">
          <div className="flex min-h-0 flex-1 flex-col items-center overflow-y-auto px-4 py-8 sm:px-6">
            <div className="my-auto w-full max-w-[44rem] shrink-0 space-y-6 text-center">
              <div className="mx-auto w-11 h-11 rounded-lg bg-brand-soft border border-brand/30 flex items-center justify-center text-brand-ink shadow-sm">
                <Layers className="w-5 h-5" />
              </div>

              <div className="space-y-2">
                <h2 className="text-2xl font-bold tracking-tight text-ink">
                  What would you like to build?
                </h2>
              </div>

              {showDoctor && <FirstRunDoctor probes={probes} remote={remoteAccess}
                onDismiss={readyCount > 0 ? dismissDoctor : undefined} />}

              {/* Interactive Project Pill Switcher */}
              <div className="draft-workspace-controls relative flex flex-wrap items-center justify-center gap-2">
                <div className="relative min-w-0 max-w-full">
                  <button
                    type="button"
                    onClick={() => setProjPickerOpen((v) => !v)}
                    className="draft-project-trigger inline-flex min-h-8 max-w-full items-center gap-2 px-3.5 py-1.5 pointer-coarse:min-h-11 rounded-md bg-panel hover:bg-hover border border-line-strong text-xs text-ink transition-colors"
                  >
                    <FolderGit2 className="w-3.5 h-3.5 text-brand-ink" />
                    <span className="truncate font-medium">
                      {activeProject ? activeProject.name : "Quick Sessions"}
                    </span>
                    {activeProject && (
                      <span
                        className={`text-2xs font-mono px-1.5 py-0.2 rounded-sm ${
                          activeProject.is_git_repo
                            ? "bg-pos-soft text-pos"
                            : "bg-warn-soft text-warn"
                        }`}
                      >
                        {activeProject.is_git_repo ? "git" : "shared"}
                      </span>
                    )}
                    <ChevronDown className="w-3.5 h-3.5 text-ink-muted" />
                  </button>

                  {projPickerOpen && (
                    <>
                      <div
                        className="fixed inset-0 z-20"
                        onClick={() => setProjPickerOpen(false)}
                      />
                      <div className="draft-project-menu absolute left-1/2 -translate-x-1/2 mt-1.5 w-64 rounded-menu border border-line-strong bg-panel shadow-2xl p-1 z-30 text-left space-y-0.5">
                        <button
                          type="button"
                          onClick={() => {
                            setProjPickerOpen(false);
                            void selectProject(null);
                          }}
                          className={`w-full px-2.5 py-1.5 rounded-md text-xs flex items-center justify-between gap-2 ${
                            activeProjectId === null
                              ? "bg-brand-soft text-ink font-medium"
                              : "hover:bg-hover text-ink-soft"
                          }`}
                        >
                          <span className="truncate">Quick Sessions</span>
                          <span className="font-mono text-2xs text-ink-muted">
                            standalone
                          </span>
                        </button>
                        {projects.map((p) => (
                          <button
                            key={p.id}
                            type="button"
                            onClick={() => {
                              setProjPickerOpen(false);
                              void selectProject(p.id);
                            }}
                            className={`w-full px-2.5 py-1.5 rounded-md text-xs flex items-center justify-between gap-2 ${
                              p.id === activeProjectId
                                ? "bg-brand-soft text-ink font-medium"
                                : "hover:bg-hover text-ink-soft"
                            }`}
                          >
                            <span className="truncate">{p.name}</span>
                            <span className="font-mono text-2xs text-ink-muted">
                              {p.is_git_repo ? "git" : "shared"}
                            </span>
                          </button>
                        ))}
                        <button
                          type="button"
                          onClick={() => {
                            setProjPickerOpen(false);
                            void openProjectWithNativeOrModal();
                          }}
                          className="w-full px-2.5 py-1.5 rounded-md text-xs text-brand-ink hover:bg-hover flex items-center gap-2 font-medium border-t border-line mt-1 pt-2"
                        >
                          <FolderOpen className="w-3.5 h-3.5" />
                          <span>Open folder…</span>
                        </button>
                        {window.metaHarnessDesktop?.selectProjectFolder && (
                          <button type="button" onClick={() => {
                            setProjPickerOpen(false);
                            chatStore.getState().setFolderModalOpen(true, "clone");
                          }} className="flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left text-xs font-medium text-brand-ink hover:bg-hover">
                            <GitFork aria-hidden="true" className="h-3.5 w-3.5" /> Clone repository…
                          </button>
                        )}
                      </div>
                    </>
                  )}
                </div>

                <DraftWorkspaceMode compact />
                {activeProject && !activeProject.is_git_repo && (
                  <button
                    type="button"
                    onClick={() => void gitInitActiveProject().catch((error: unknown) => chatStore.getState().setError(String(error)))}
                    className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-md bg-warn-soft hover:bg-warn/20 border border-warn/30 text-xs font-medium text-warn transition-colors"
                  >
                    <GitBranch className="w-3.5 h-3.5" />
                    <span>Initialize Git</span>
                  </button>
                )}
              </div>

              {/* Clickable Starter Prompt Chips */}
              {readyCount > 0 && (
                <div className="grid grid-cols-1 sm:grid-cols-2 gap-2 text-left pt-1">
                  {starters.map((promptText) => (
                    <button
                      key={promptText}
                      type="button"
                      onClick={() =>
                        setDraftPreset({ kind: "starter", text: promptText })
                      }
                      className="rounded-md border border-line bg-panel/70 hover:bg-hover hover:border-line-strong px-3.5 py-2.5 text-xs text-ink-soft hover:text-ink transition-colors"
                    >
                      {promptText}
                    </button>
                  ))}
                </div>
              )}
            </div>
          </div>

          {pendingMessage && <PendingMessage message={pendingMessage} />}
          <Composer
            key="welcome-composer"
            draftPreset={draftPreset?.kind === "starter" ? draftPreset : null}
            onConsumePreset={clearDraftPreset}
          />
        </div>
      ) : (
        <>
          {workspaceLoadError ? (
            <div role="alert" className="flex shrink-0 items-center justify-center gap-3 border-b border-line px-3 py-2 text-xs text-ink-muted">
              {workspaceLoadError.message}
              <button type="button" className="settings-button" onClick={() => void workspaceLoadError.retry()}>Retry</button>
            </div>
          ) : sessionLoading && (
            <p role="status" className="shrink-0 px-4 py-1 text-center text-xs text-ink-muted">Refreshing chat…</p>
          )}
          {searchOpen && <Suspense fallback={null}><ChatSearch key={activeSession.id} sessionId={activeSession.id}
            onClose={() => { setSearchOpen(false); setHighlightedMessage(null); }}
            onSelect={(result) => chatStore.setState({ messageJump: {
              sessionId: result.session_id, messageId: result.message_id, seq: result.seq,
            } })} /></Suspense>}
          {activeSession.project_id && activeSession.base_branch && !activeSession.archived_at &&
            !activeSession.side_chat_parent_id && <Suspense fallback={null}>
              <SessionBaseBanner key={`base:${activeSession.id}`} sessionId={activeSession.id} baseline={activeSession.base_commit_sha}
                busy={Object.values(memberStatuses).some(member => !!member.turnId)} />
            </Suspense>}
          {plan && !planAnchor && (plan.status === "running" || plan.status === "paused") &&
            <Suspense fallback={null}><ChatPlanProgress plan={plan} replies={replyByTurn} onJump={jumpToMessage} /></Suspense>}
          {/* Virtualized Message Stream */}
          <div
            ref={parentRef}
            className="min-h-0 flex-1 overflow-y-auto py-3"
            onScroll={(event) => {
              const { scrollHeight, scrollTop, clientHeight } = event.currentTarget;
              setAwayFromTail(scrollHeight - scrollTop - clientHeight >= 80);
            }}
          >
            {visibleMessages.length === 0 && !hasOlderMessages ? (
              <div className="flex h-full flex-col items-center justify-center gap-2 px-6 text-center">
                <MessageSquare className="mb-1 h-6 w-6 text-brand-ink" />
                  <h2 className="text-base font-semibold">{activeSession.archived_at == null ? "Start a conversation" : "No messages"}</h2>
              </div>
            ) : (
              <div
                style={{
                  height: `${transcriptHeight}px`,
                  width: "100%",
                  position: "relative",
                }}
              >
                {hasOlderMessages && (
                  <div className="absolute inset-x-0 top-0 flex justify-center px-4">
                    <button
                      type="button"
                      disabled={loadingOlderMessages}
                      onClick={() => void loadOlderMessages()}
                      className="rounded-md border border-line px-3 py-1.5 text-xs text-ink-muted hover:bg-hover"
                    >
                      {loadingOlderMessages ? "Loading…" : "Load earlier messages"}
                    </button>
                  </div>
                )}
                {virtualizer.getVirtualItems().map((item) => {
                  const row = rows[item.index];
                  const request = plan && row.progress?.anchor.chain_id === plan.id ? undefined : row.progress;
                  const showFirst = row.message && row.trace[0]?.id !== row.id;
                  const divider = boundary?.id === row.id && <div role="separator" aria-label="New messages"
                    className="mx-auto flex max-w-[48rem] items-center gap-3 px-4 py-2 text-xs text-ink-muted sm:px-6">
                    <span className="h-px flex-1 bg-line-strong" />New<span className="h-px flex-1 bg-line-strong" />
                  </div>;
                  return <div key={row.id} data-index={item.index} ref={virtualizer.measureElement}
                    style={{ position: "absolute", top: 0, left: 0, width: "100%", transform: `translateY(${item.start}px)` }}>
                    {!boundary?.afterPrompt && divider}
                    {showFirst && row.message && renderMessage(row.message)}
                    {boundary?.afterPrompt && divider}
                    {(request || row.trace.length > 0) && <Suspense fallback={null}>
                      <RequestProgressRow progress={request} trace={row.trace} onJump={jumpToMessage}
                        expanded={expandedProgress.has(row.id)} onExpandedChange={expanded => setExpandedProgress(previous => {
                          const next = new Set(previous);
                          if (expanded) next.add(row.id);
                          else next.delete(row.id);
                          return next;
                        })} />
                    </Suspense>}
                    {!showFirst && row.message && renderMessage(row.message)}
                  </div>;
                })}
              </div>
            )}
          </div>

          {awayFromTail && (
            <button type="button" onClick={() => virtualizer.scrollToEnd()}
              className={`mx-auto mb-1 ${anchorIndex < 0 ? "mt-1" : ""} rounded-md border border-line px-3 py-1 text-xs hover:bg-hover`}>
              Jump to bottom
            </button>
          )}

          {hopPaused && (
            <div className="mx-auto mb-2 w-full max-w-[48rem] px-4 sm:px-6">
              <div className="rounded-card border border-warn/35 bg-panel px-3 py-2 flex flex-wrap items-center justify-between gap-2 text-xs text-ink-soft">
                <span className="min-w-48 flex-1">
                  <span className="font-medium text-warn">Paused at hop {hopPaused.hops_used}/{hopPaused.max_hops}</span>
                  {" · "}{hopPaused.pending_targets.map(t => `@${t}`).join(", ")} waiting
                </span>
                <div className="flex flex-wrap items-center gap-1">
                  {hopPaused.handoff && activeSession && (
                    <Button variant="ghost" size="sm" onClick={() => {
                      if (hopPaused.handoff) chatStore.setState({ messageJump: {
                        sessionId: activeSession.id, messageId: hopPaused.handoff[0], seq: hopPaused.handoff[1],
                      } });
                    }}>View posted handoff</Button>
                  )}
                  <Button variant="secondary" size="sm" onClick={() => void continueHopChain(hopPaused.chain_id)}>
                    {isUnlimitedHops(activeSession?.max_hops) ? "Continue without limit" : `Continue (+${activeSession?.max_hops ?? 12} hops)`}
                  </Button>
                  <Button size="sm" variant="ghost" onClick={() => void stopAll()}>Stop</Button>
                </div>
              </div>
            </div>
          )}

          {pendingMessage && <PendingMessage message={pendingMessage} />}
          {linkedPermission && <PermissionInlineCard sessionId={activeSession.id} prompt={linkedPermission} focusOnMount />}
          <LiveAgentStrip agents={liveTurns} sessionId={activeSession.id} orchestrator={activeSession.orchestrator_member}
            legacySkills={legacySkillsByTurn} quiet={quietChat} />
          {activeSession.archived_at == null ? <Composer key={activeSession.id}
            draftPreset={draftPreset?.kind === "quote" && draftPreset.sessionId === activeSession.id ? draftPreset : null}
            onConsumePreset={clearDraftPreset} /> : (
            <div className="flex flex-wrap items-center justify-center gap-3 border-t border-line bg-panel p-3 text-xs">
              <p className="text-ink-muted">This session is archived.</p>
              <button type="button" className="settings-button" disabled={Boolean(sessionLoading || workspaceLoadError || restoringId === activeSession.id)} onClick={() => {
                setRestoringId(activeSession.id);
                void archiveSession(activeSession.id, false).catch(reportInAppError)
                  .finally(() => setRestoringId((id) => id === activeSession.id ? null : id));
              }}>{restoringId === activeSession.id ? "Restoring…" : "Restore session"}</button>
            </div>
          )}

        </>
      )}
    </main>
  );
}
