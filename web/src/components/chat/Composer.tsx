import { InlineImage } from "../common/InlineImage";
import { parseScheduleCommand } from "../../scheduleCommand";
import { useChatStore, useChatStoreApi } from "../../store/chatStore";
import { useShallow } from "zustand/react/shallow";
import { memo, useCallback, useContext, useEffect, useId, useMemo, useRef, useState } from "react";
import {
  Check,
  ChevronDown,
  CircleGauge,
  CornerDownLeft,
  Cpu,
  Gauge,
  Loader2,
  Paperclip,
  Quote,
  Send,
  SlidersHorizontal,
  Square,
  X,
} from "lucide-react";
import { useContextMenu } from "../common/ContextMenu";
import { SideChatAgentContext } from "./sideChatContext";
import { api } from "../../api/client";
import { chatAdapterAvailable, composerDraftKey, EMPTY_COMPOSER_DRAFT, readComposerModelOverrides, useAppStore } from "../../store/useAppStore";
import type {
  ChatImageInput,
  MemberContextBreakdown,
  ModelChoiceDetail,
  ModelSelection,
  PermissionPolicy,
  QuotaSnapshot,
  SessionMember,
} from "../../types/api";
import { HarnessAvatar, QuotaSnapshotSummary } from "../common/Badges";
import { HelpBubble } from "../common/HelpBubble";
import { Tooltip } from "../common/Tooltip";
import { APPROVAL_MODES } from "../common/approvalModes";
import { markdownSketchboardLink } from "../../sketchboardLinks";
import { selectionRangeWithin } from "../../desktop";
import {
  DEFAULT_SLASH_COMMANDS,
  MentionEditor,
  serializeMentionDom,
  type MentionEditorHandle,
  type SlashCommandKind,
} from "./MentionEditor";

const IMAGE_TYPES = ["image/png", "image/jpeg", "image/gif", "image/webp"];
const MAX_IMAGES = 4;
const MAX_IMAGE_BYTES = 5 * 1024 * 1024;

function encodeFile(file: File): Promise<ChatImageInput> {
  return new Promise((resolve, reject) => {
    const reader = new FileReader();
    reader.onerror = () => reject(new Error(`Could not read ${file.name}.`));
    reader.onabort = () => reject(new Error(`Reading ${file.name} was cancelled.`));
    reader.onload = () => {
      const dataUrl = typeof reader.result === "string" ? reader.result : "";
      const data = dataUrl.split(",", 2)[1];
      if (data === undefined) reject(new Error(`Could not read ${file.name}.`));
      else resolve({ mime_type: file.type, data });
    };
    reader.readAsDataURL(file);
  });
}

const SLASH_ITEMS: Array<{
  command: string;
  kind: SlashCommandKind;
  desc: string;
}> = [
  { command: "plan", kind: "workflow", desc: "Plan approach before editing" },
  { command: "schedule", kind: "action", desc: "Create a weekly scheduled job" },
  { command: "review", kind: "workflow", desc: "Review changes & edge cases" },
  { command: "test", kind: "workflow", desc: "Add & run tests" },
  { command: "fix", kind: "workflow", desc: "Fix build or test errors" },
  { command: "compact", kind: "action", desc: "Compact chat history into summary" },
  { command: "diff", kind: "action", desc: "Open cumulative diff viewer" },
  { command: "shell", kind: "action", desc: "Toggle WebShell PTY terminal" },
  { command: "memory", kind: "action", desc: "Open project memory" },
  { command: "sketchboard", kind: "action", desc: "Open the Sketchboard" },
  { command: "btw", kind: "action", desc: "Start a read-only side chat" },
  { command: "side", kind: "action", desc: "Start a read-only side chat" },
  { command: "new", kind: "action", desc: "Start a new session" },
  { command: "archive", kind: "action", desc: "Archive current session" },
];

const EFFORT_LABELS: Record<string, string> = {
  none: "None",
  minimal: "Minimal",
  low: "Low",
  medium: "Medium",
  high: "High",
  xhigh: "Extra High",
  max: "Max",
  ultra: "Ultra",
};

const EFFORT_ORDER = Object.keys(EFFORT_LABELS);
const COMPACT_COMMAND = /^\/compact(?:\s+([\s\S]+))?$/i;

const DEFAULT_MODEL_SETTINGS: ModelSelection = { model: null, effort: null };

function recipientKey(member: SessionMember): string {
  return member.adapter_id + "/" + member.handle;
}

function routingMentions(markdown: string, handles: ReadonlySet<string>) {
  // Keep quoted mentions and code out of the inferred recipients.
  let fence: string | undefined;
  const withoutFences = markdown.split("\n").map((line) => {
    if (fence) {
      const closing = line.match(/^[ \t]*(`{3,}|~{3,})\s*$/)?.[1];
      if (closing?.startsWith(fence)) fence = undefined;
      return "";
    }
    if (/^[ \t]*>/.test(line)) return "";
    const opening = line.match(/^[ \t]*(`{3,}|~{3,})(.*)$/);
    if (opening && (opening[1][0] === "~" || !opening[2].includes("`"))) {
      fence = opening[1];
      return "";
    }
    return line;
  }).join("\n");
  const withoutCode = withoutFences.replace(/(?<!`)(`+)(?!`)[\s\S]*?(?<!`)\1(?!`)/g, " ");
  const token = /@([a-z0-9_-]+)(?![a-z0-9_/-]|\.[a-z0-9])(?:\[[^\s\]]+\])?/.source;
  const known = (handle: string) => handles.has(handle) || handle === "all" || handle === "orchestrator";
  let remaining = withoutCode.trimStart();
  const leadingSlash = /^\/[a-z0-9_-]+[,.;:!?]*(?:\s+|$)/i;
  while (leadingSlash.test(remaining)) remaining = remaining.replace(leadingSlash, "");

  const leading = new Set<string>();
  const address = new RegExp("^" + token, "i");
  for (let match = address.exec(remaining); match; match = address.exec(remaining)) {
    const handle = match[1].toLowerCase();
    if (known(handle)) leading.add(handle);
    const tail = remaining.slice(match[0].length);
    remaining = tail.replace(/^[\s,]+/, "");
    if (remaining === tail) break;
    remaining = remaining.replace(/^(?:and|&)(?:\s+|$)/i, "");
  }
  if (leading.size) return { mentions: leading, needsIntent: false };

  const mentions = new Set<string>();
  let previousEnd: number | undefined;
  let separated = false;
  for (const match of withoutCode.matchAll(new RegExp("(?:^|[\\s([{\\\"',:;>*])" + token, "gi"))) {
    const handle = match[1].toLowerCase();
    if (!known(handle) || mentions.has(handle)) continue;
    mentions.add(handle);
    if (handle === "all" || handle === "orchestrator") continue;
    const start = match.index + match[0].indexOf("@");
    if (previousEnd !== undefined) {
      const gap = withoutCode.slice(previousEnd, start).replace(/^[\s,()]+|[\s,()]+$/g, "");
      separated ||= !!gap && !/^(?:and|&)$/i.test(gap);
    }
    previousEnd = match.index + match[0].length;
  }
  return { mentions, needsIntent: separated && !mentions.has("all") && !mentions.has("orchestrator") };
}

function effortRank(value: string): number {
  const index = EFFORT_ORDER.indexOf(value);
  return index < 0 ? EFFORT_ORDER.length : index;
}

function formatCompactTokens(tokens: number): string {
  if (tokens >= 1_000_000) return `${(tokens / 1_000_000).toFixed(1)}M`;
  if (tokens >= 1000) return `${Math.round(tokens / 1000)}k`;
  return `${tokens}`;
}

function modelContextWindow(model: string | null | undefined, fallback: number): number {
  return /^gpt-6(?:[.-]|$)/i.test(model ?? "") ? 1_000_000 : fallback;
}

function formatPercent(pct: number): string {
  return pct > 0 && pct < 1 ? "<1%" : Math.round(pct) + "%";
}

function minRemainingQuotaPct(quota: QuotaSnapshot): number | null {
  const remaining = (quota.windows?.length
    ? quota.windows.map((window) => window.remaining_pct)
    : [quota.window_5h_remaining_pct, quota.weekly_remaining_pct]
  ).filter((value): value is number => value != null && Number.isFinite(value));
  return remaining.length ? Math.min(...remaining) : null;
}

function quotaRemaining(quota?: QuotaSnapshot, now = Date.now()): number | null {
  if (!quota) return null;
  if (quota.source === "cooldown429" || (quota.rate_limited_until ?? 0) > now) return 0;
  const minPct = minRemainingQuotaPct(quota);
  return minPct !== null ? Math.max(0, Math.min(100, minPct)) : null;
}

export type ComposerPreset = { kind: "starter"; text: string } | { kind: "quote"; text: string; author: string; sessionId: string };

export const Composer = memo(function Composer({
  draftPreset,
  onConsumePreset,
}: {
  draftPreset?: ComposerPreset | null;
  onConsumePreset?: () => void;
}) {
  const chatStore = useChatStoreApi();
  const {
    activeSession,
    sessionLoading,
    workspaceLoadError,
    members,
    adapters,
    adapterCatalogs,
    adapterDefaults,
    globalPersonas,
    memberOptions,
    probes,
    remoteAccess,
    refreshHarnessProbes,
    quotas,
    memberStatuses,
    sessionContext,
    memoryJobs,
    memoryFacts,
    skills,
    pendingPermissionPolicy,
    setPendingPermissionPolicy,
    startSessionDraft,
    archiveSession,
    sendMessage,
    stopAll,
    selectSession,
    setDiffModalOpen,
    openShellTab,
    setMemoryModalOpen,
    toggleWhiteboardWorkspace,
    openSideChatTab,
    composerFocusKey,
    setError,
  } = useChatStore(useShallow((state) => ({
    activeSession: state.activeSession,
    sessionLoading: state.sessionLoading,
    workspaceLoadError: state.workspaceLoadError,
    members: state.members,
    adapters: state.adapters,
    adapterCatalogs: state.adapterCatalogs,
    adapterDefaults: state.adapterDefaults,
    globalPersonas: state.globalPersonas,
    memberOptions: state.memberOptions,
    probes: state.probes,
    remoteAccess: state.remoteAccess,
    refreshHarnessProbes: state.refreshHarnessProbes,
    quotas: state.quotas,
    memberStatuses: state.memberStatuses,
    sessionContext: state.sessionContext,
    memoryJobs: state.memoryJobs,
    memoryFacts: state.memoryFacts,
    skills: state.skills,
    pendingPermissionPolicy: state.pendingPermissionPolicy,
    setPendingPermissionPolicy: state.setPendingPermissionPolicy,
    startSessionDraft: state.startSessionDraft,
    archiveSession: state.archiveSession,
    sendMessage: state.sendMessage,
    stopAll: state.stopAll,
    selectSession: state.selectSession,
    setDiffModalOpen: state.setDiffModalOpen,
    openShellTab: state.openShellTab,
    setMemoryModalOpen: state.setMemoryModalOpen,
    toggleWhiteboardWorkspace: state.toggleWhiteboardWorkspace,
    openSideChatTab: state.openSideChatTab,
    composerFocusKey: state.composerFocusKey,
    setError: state.setError,
  })));

  const sideChat = Boolean(activeSession?.side_chat_parent_id);
  const sideChatAgent = useContext(SideChatAgentContext);
  const draftKey = useChatStore((state) => composerDraftKey(state.activeSession?.id, state.activeProjectId));
  const { text, quotes, sending, images, modelOverrides: draftOverrides } = useChatStore(
    (state) => state.composerDrafts[draftKey] ?? EMPTY_COMPOSER_DRAFT,
  );
  const savedOverrides = useMemo(() => readComposerModelOverrides(draftKey), [draftKey]);
  const modelOverrides = draftOverrides === EMPTY_COMPOSER_DRAFT.modelOverrides ? savedOverrides : draftOverrides;
  const updateComposerDraft = useChatStore((state) => state.updateComposerDraft);
  const setText = useCallback((text: string) => updateComposerDraft(draftKey, () => ({ text })), [draftKey, updateComposerDraft]);
  const setSending = (sending: boolean) => updateComposerDraft(draftKey, () => ({ sending }));
  const imageInput = useRef<HTMLInputElement>(null);
  const [mentionQuery, setMentionQuery] = useState<string | null>(null);
  const [fileHints, setFileHints] = useState<string[]>([]);
  const history = useRef<{ draftKey: string; offset: number; original: string } | null>(null);
  const priorPrompts = useChatStore((state) => state.messages);
  const fileMatch = text.match(/(?:^|\s)@file(?:[ \t]+([^\n]*))?$/);
  const fileQuery = fileMatch?.[1] ?? (fileMatch ? "" : null);
  useEffect(() => {
    if (fileQuery === null || !activeSession) { setFileHints([]); return; }
    const controller = new AbortController();
    const timer = window.setTimeout(() => {
      void api.workspaceFileIndex(activeSession.id, fileQuery, controller.signal).then(({ paths }) => {
        if (!controller.signal.aborted) setFileHints(paths.slice(0, 8));
      }).catch(() => { if (!controller.signal.aborted) setFileHints([]); });
    }, 160);
    return () => { window.clearTimeout(timer); controller.abort(); };
  }, [activeSession?.id, fileQuery]);
  const [slashQuery, setSlashQuery] = useState<string | null>(null);
  const [selectedIdx, setSelectedIdx] = useState(0);
  const [menuDismissed, setMenuDismissed] = useState(false);
  const [modelMenu, setModelMenu] = useState<{
    route: string;
    tab: number;
    edits: Record<string, ModelSelection>;
  } | null>(null);
  const [permOpen, setPermOpen] = useState(false);
  const [contextOpen, setContextOpen] = useState(false);
  const [quotaOpen, setQuotaOpen] = useState(false);
  const [draftEstimate, setDraftEstimate] = useState<{ text: string; model: string | null; tokens: number } | null>(null);
  const [contextMemberHandle, setContextMemberHandle] = useState<string | null>(null);
  const editorRef = useRef<MentionEditorHandle | null>(null);
  const modelButtonRef = useRef<HTMLButtonElement | null>(null);
  const modelMenuId = useId();
  const options = useContextMenu("Composer options");

  const addFiles = (files: File[]) => {
    const current = chatStore.getState().composerDrafts[draftKey] ?? EMPTY_COMPOSER_DRAFT;
    if (current.sending || !files.length) return;
    const combined = [...current.images.map(({ file }) => file), ...files];
    const imageFiles = combined.filter((file) => IMAGE_TYPES.includes(file.type));
    const otherFiles = combined.filter((file) => !IMAGE_TYPES.includes(file.type));
    if (imageFiles.length > MAX_IMAGES || otherFiles.length > 4) {
      setError("Attach up to four images and four other files.");
      return;
    }
    if (files.some((file) => file.size > MAX_IMAGE_BYTES || (!file.size && IMAGE_TYPES.includes(file.type)))) {
      setError("Each attachment must be at most 5 MiB.");
      return;
    }
    if (otherFiles.reduce((total, file) => total + file.size, 0) > 15 * 1024 * 1024) {
      setError("File attachments can total up to 15 MiB.");
      return;
    }
    const added = files.map((file) => ({ file, url: URL.createObjectURL(file) }));
    updateComposerDraft(draftKey, (draft) => ({ images: [...draft.images, ...added] }));
  };

  useEffect(() => {
    if (draftPreset?.text) {
      if (draftPreset.kind === "quote") {
        const excerpt = draftPreset.text.trim().replace(/\r\n?/g, "\n");
        if (excerpt) {
          const quote = { id: crypto.randomUUID(), author: draftPreset.author, text: excerpt };
          updateComposerDraft(draftKey, (draft) => ({ quotes: [...draft.quotes, quote] }));
        }
      } else {
        setText(draftPreset.text);
      }
      onConsumePreset?.();
      editorRef.current?.focus();
    }
  }, [draftKey, draftPreset, onConsumePreset, setText, updateComposerDraft]);

  useEffect(() => {
    if (!composerFocusKey || chatStore.getState().composerFocusKey !== composerFocusKey) return;
    chatStore.setState({ composerFocusKey: null });
    if (composerFocusKey === draftKey) editorRef.current?.focus();
  }, [chatStore, composerFocusKey, draftKey]);

  const readyProbes = useMemo(
    () => probes.filter((p) => chatAdapterAvailable(p, remoteAccess)),
    [probes, remoteAccess]
  );

  const availableMembers = useMemo<SessionMember[]>(() => {
    if (activeSession) {
      return members.filter((member) =>
        readyProbes.some((probe) => probe.adapter_id === member.adapter_id)
      );
    }
    const defaults: SessionMember[] = readyProbes.map((p) => ({
      session_id: "pending",
      handle: p.adapter_id,
      adapter_id: p.adapter_id,
      display_name: p.display_name,
      role: "both" as const,
      persona_prompt: "",
      worktree_branch: null,
      worktree_path: null,
      acp_session_id: null,
      active_model: adapterDefaults[p.adapter_id]?.default_model ?? null,
      active_effort: adapterDefaults[p.adapter_id]?.default_effort ?? null,
      last_seen_msg_seq: 0,
    }));
    for (const persona of globalPersonas) {
      if (!readyProbes.some((probe) => probe.adapter_id === persona.adapter_id) ||
          defaults.some((member) => member.handle.toLowerCase() === persona.handle.toLowerCase())) continue;
      defaults.push({
        session_id: "pending",
        role: "executor",
        worktree_branch: null,
        worktree_path: null,
        acp_session_id: null,
        last_seen_msg_seq: 0,
        ...persona,
      });
    }
    return defaults;
  }, [activeSession, members, readyProbes, adapterDefaults, globalPersonas]);

  const orchestrator = useMemo(() => {
    if (activeSession) {
      return (
        availableMembers.find(
          (member) => member.handle === activeSession.orchestrator_member
        ) ?? null
      );
    }
    return (
      availableMembers.find((m) => m.adapter_id === "antigravity") ??
      availableMembers[0] ??
      null
    );
  }, [activeSession, availableMembers]);

  const validHandleSet = useMemo(() => {
    const s = new Set<string>(availableMembers.map((m) => m.handle));
    if (orchestrator) s.add("orchestrator");
    if (availableMembers.length > 0) s.add("all");
    return s;
  }, [availableMembers, orchestrator]);

  const anyActive = Object.values(memberStatuses).some(
    (s) =>
      s.status === "thinking" ||
      s.status === "running_tool" ||
      s.status === "spawning" ||
      s.status === "consulting" ||
      s.status === "waiting_permission"
  );

  useEffect(() => {
    setMenuDismissed(false);
    setSelectedIdx(0);
  }, [mentionQuery, slashQuery]);

  const mentioning = mentionQuery !== null && !menuDismissed;
  useEffect(() => {
    if (remoteAccess && (mentioning || quotaOpen)) void refreshHarnessProbes().catch(() => undefined);
  }, [remoteAccess, mentioning, quotaOpen, refreshHarnessProbes]);

  const [quotaClock, setQuotaClock] = useState(0);
  useEffect(() => {
    if (mentionQuery === null) return;
    const now = Date.now();
    const nextExpiry = Math.min(...Object.values(quotas)
      .map((quota) => quota.rate_limited_until ?? 0)
      .filter((expiry) => expiry > now));
    if (!Number.isFinite(nextExpiry)) return;
    const timer = window.setTimeout(() => setQuotaClock(Date.now()), nextExpiry - now);
    return () => window.clearTimeout(timer);
  }, [mentionQuery, quotas, quotaClock]);

  const memberQuotaLabel = (adapterId: string): string | null => {
    const q = quotas[adapterId];
    if (!q) return null;
    if ((q.rate_limited_until ?? 0) > Math.max(quotaClock, Date.now())) {
      return "429";
    }
    const minPct = minRemainingQuotaPct(q);
    return minPct !== null ? `${Math.round(minPct)}%` : null;
  };

  const candidates = useMemo(() => {
    if (mentionQuery === null || menuDismissed) return [];
    const base = [
      ...availableMembers.map((m) => ({
        handle: m.handle,
        desc: m.display_name,
        accent: adapters[m.adapter_id]?.accent_color ?? "#6366f1",
        pctLabel: memberQuotaLabel(m.adapter_id),
      })),
      ...(orchestrator
        ? [
            {
              handle: "orchestrator",
              desc: "Session Orchestrator",
              accent: "#f59e0b",
              pctLabel: null,
            },
          ]
        : []),
      ...(availableMembers.length > 1
        ? [
            {
              handle: "all",
              desc: "All available executors",
              accent: "#6366f1",
              pctLabel: null,
            },
          ]
        : []),
    ];
    return base.filter((c) => c.handle.toLowerCase().startsWith(mentionQuery));
  }, [mentionQuery, menuDismissed, availableMembers, orchestrator, adapters, quotas, quotaClock]);

  const slashCommandsMap = useMemo(() => {
    const map = new Map<string, SlashCommandKind>(DEFAULT_SLASH_COMMANDS);
    for (const skill of skills) {
      const lower = skill.id.toLowerCase();
      if (skill.enabled && !map.has(lower)) {
        map.set(lower, "skill");
      }
    }
    return map;
  }, [skills]);

  const allSlashItems = useMemo(() => {
    const skillItems = skills
      .filter((s) => s.enabled && !DEFAULT_SLASH_COMMANDS.has(s.id.toLowerCase()))
      .map((s) => ({
        command: s.id,
        kind: "skill" as SlashCommandKind,
        desc: `${s.name} — ${s.description}`,
      }));
    const commands = sideChat ? SLASH_ITEMS.filter((item) => item.kind !== "action") : activeSession ? SLASH_ITEMS : SLASH_ITEMS.filter((item) =>
      item.kind !== "action" || item.command === "memory" || item.command === "new"
    );
    return [...commands, ...skillItems];
  }, [skills, activeSession, sideChat]);

  const slashCandidates = useMemo(() => {
    if (slashQuery === null || menuDismissed) return [];
    const q = slashQuery.toLowerCase();
    const prefix: typeof allSlashItems = [];
    const substring: typeof allSlashItems = [];
    for (const item of allSlashItems) {
      const cmdLower = item.command.toLowerCase();
      if (cmdLower.startsWith(q)) {
        prefix.push(item);
      } else if (
        q.length > 0 &&
        (cmdLower.includes(q) || (item.kind === "skill" && item.desc.toLowerCase().includes(q)))
      ) {
        substring.push(item);
      }
    }
    return [...prefix, ...substring];
  }, [slashQuery, menuDismissed, allSlashItems]);

  const draft = text.trim();
  const quotedText = useMemo(() => quotes.map(({ text, href }) =>
    href ? markdownSketchboardLink(text, href) : text.split("\n").map((line) => line ? `> ${line}` : ">").join("\n")
  ).join("\n\n"), [quotes]);
  const raw = [draft, quotedText].filter(Boolean).join("\n\n");
  const compactMatch = raw.match(COMPACT_COMMAND);
  const lowerRaw = raw.toLowerCase();
  const sideMatch = draft.match(/^\/(?:btw|side)(?:\s+(?:@([\w-]+)(?=\s|$)\s*)?([\s\S]*))?$/i);
  const sessionAction = compactMatch !== null || sideMatch !== null || ["/diff", "/shell", "/archive"].includes(lowerRaw);
  const scheduleAction = /^\/schedule(?:\s|$)/i.test(draft);
  const projectAction = scheduleAction || sideMatch || ["/diff", "/shell", "/archive", "/new", "/memory", "/whiteboard", "/sketchboard"].includes(lowerRaw);
  const canSend = (!sideChat || !projectAction) && Boolean(raw || images.length) && !sending && !sessionLoading && !workspaceLoadError && (sessionAction
    ? activeSession !== null
    : scheduleAction || availableMembers.length > 0 || lowerRaw === "/memory" || lowerRaw === "/whiteboard" || lowerRaw === "/sketchboard" || lowerRaw === "/new");
  const routingText = compactMatch ? compactMatch[1]?.trim() ?? "" : raw;
  const roster = activeSession ? members : availableMembers;
  const routingHandles = useMemo(() => new Set(roster.map((member) => member.handle.toLowerCase())), [roster]);
  const { mentions: explicitMentions, needsIntent } = useMemo(
    () => routingMentions(routingText, routingHandles), [routingText, routingHandles]
  );
  const mentionedMembers = roster.filter((member) =>
    explicitMentions.has(member.handle.toLowerCase())
  );
  const toOrchestrator = explicitMentions.has("orchestrator");
  const automaticRecipient = orchestrator ?? availableMembers[0];
  const recipients = needsIntent ? [] : toOrchestrator
    ? orchestrator ? [orchestrator] : []
    : explicitMentions.has("all")
      ? availableMembers.filter((member) => member.handle !== activeSession?.orchestrator_member || member.role !== "orchestrator")
      : mentionedMembers.length
        ? mentionedMembers
        : automaticRecipient ? [automaticRecipient] : [];
  const route = JSON.stringify(recipients.map(recipientKey));
  const openMenu = modelMenu && (modelMenu.route === route || sideChat) ? modelMenu : null;
  const selectedTab = openMenu?.tab ?? 0;
  const recipient = recipients[selectedTab];
  const targetMember = availableMembers.find((member) => member.handle === recipient?.handle);
  const targetAdapterId = targetMember?.adapter_id;
  const targetCatalog = targetAdapterId ? adapterCatalogs[targetAdapterId] : undefined;
  const targetDefaults = targetAdapterId ? adapterDefaults[targetAdapterId] : undefined;
  const targetKey = targetMember ? recipientKey(targetMember) : undefined;
  const selectedSettings = (targetKey && modelOverrides[targetKey]) || DEFAULT_MODEL_SETTINGS;
  const openModelDraft = targetKey && openMenu ? openMenu.edits[targetKey] ?? selectedSettings : null;

  const liveOptions = targetMember ? memberOptions[targetMember.handle] : undefined;
  const liveEffort = liveOptions?.find(
    (option) =>
      option.category === "thought_level" ||
      option.category === "reasoning_effort" ||
      ["reasoning_effort", "thought_level", "effort"].includes(option.id)
  );
  const discoveredEfforts = liveEffort?.choices;
  const defaultEffortChoices = discoveredEfforts ?? targetCatalog?.efforts ?? [];

  const modelDetailsForTarget = useMemo(() => {
    if (!targetAdapterId) return [];
    const discovered = liveOptions?.find(
      (option) => option.category === "model" || option.id === "model"
    )?.choices ?? [];
    const catalogModels = targetCatalog?.model_details?.length
      ? targetCatalog.model_details
      : (targetCatalog?.models ?? []).map((model) => ({
          ...model,
          default_effort: null,
          supported_efforts: targetCatalog?.efforts ?? [],
        }));
    const merged = new Map<string, Pick<ModelChoiceDetail, "value" | "label" | "default_effort" | "supported_efforts">>(
      catalogModels.map((model) => [model.value, model])
    );
    for (const model of discovered) {
      merged.set(model.value, {
        ...model,
        default_effort: merged.get(model.value)?.default_effort ?? null,
        supported_efforts: merged.get(model.value)?.supported_efforts ?? discoveredEfforts ?? targetCatalog?.efforts ?? [],
      });
    }
    for (const model of [targetMember?.active_model, targetDefaults?.default_model]) {
      if (model && !merged.has(model)) {
        merged.set(model, {
          value: model,
          label: model,
          default_effort: null,
          supported_efforts: discoveredEfforts ?? targetCatalog?.efforts ?? [],
        });
      }
    }
    return [...merged.values()];
  }, [targetAdapterId, targetCatalog, liveOptions, discoveredEfforts, targetMember?.active_model, targetDefaults]);

  const inheritedModel = targetMember?.active_model ??
    targetDefaults?.default_model ?? targetCatalog?.model_details?.find((model) => model.is_default)?.value;
  const selectedModel = selectedSettings.model ?? inheritedModel;
  const modelLabel =
    modelDetailsForTarget.find((model) => model.value === selectedModel)?.label ??
    selectedModel ??
    "Model";
  const effortsForModel = (model: string | null) => {
    const effectiveModel = model ?? inheritedModel;
    return modelDetailsForTarget.find((detail) => detail.value === effectiveModel)?.supported_efforts ??
      defaultEffortChoices;
  };
  const effortChoices = openModelDraft
    ? [...effortsForModel(openModelDraft.model)].sort((left, right) => effortRank(left.value) - effortRank(right.value))
    : [];
  const draftModel = openModelDraft?.model ?? inheritedModel;
  const defaultEffortChoicesInOrder = [
    targetMember?.active_effort,
    targetDefaults?.default_effort,
    modelDetailsForTarget.find((model) => model.value === draftModel)?.default_effort,
    draftModel === inheritedModel ? liveEffort?.current_value : null,
  ];
  const inheritedEffort = defaultEffortChoicesInOrder.find((value) =>
    effortChoices.some((choice) => choice.value === value)
  );
  const effortIndex = effortChoices.findIndex((choice) => choice.value === (openModelDraft?.effort ?? inheritedEffort));
  const currentEffort = effortChoices[effortIndex];
  const effortSliderPosition = openModelDraft?.effort ? effortIndex + 1 : 0;
  const effortsLabel = currentEffort ? EFFORT_LABELS[currentEffort.value] ?? currentEffort.label : null;
  const effortLabel = openModelDraft?.effort && effortsLabel
    ? effortsLabel
    : effortsLabel ? "Default · " + effortsLabel : "Harness default";
  const selectedEffortLabel = selectedSettings.effort
    ? EFFORT_LABELS[selectedSettings.effort] ?? selectedSettings.effort
    : null;

  const closeAllMenus = () => {
    setModelMenu(null);
    setPermOpen(false);
    setContextOpen(false);
    setQuotaOpen(false);
  };

  const editModelSettings = (settings: ModelSelection) => {
    if (targetKey && openMenu) {
      setModelMenu({ ...openMenu, edits: { ...openMenu.edits, [targetKey]: settings } });
    }
  };

  const applyModelSettings = () => {
    if (!openMenu) return;
    updateComposerDraft(draftKey, (draft) => ({ modelOverrides: { ...draft.modelOverrides, ...openMenu.edits } }));
    setModelMenu(null);
    modelButtonRef.current?.focus();
  };
  const isModelMenuOpen = Boolean(openMenu);
  useEffect(() => {
    if (!isModelMenuOpen) return;
    const onKey = (event: KeyboardEvent) => {
      if (event.key === "Escape" && !event.defaultPrevented) {
        event.preventDefault();
        setModelMenu(null);
        modelButtonRef.current?.focus();
      }
    };
    document.addEventListener("keydown", onKey);
    return () => document.removeEventListener("keydown", onKey);
  }, [isModelMenuOpen]);

  const currentPolicy: PermissionPolicy =
    activeSession?.permission_policy ?? pendingPermissionPolicy;
  const approval = APPROVAL_MODES.find((mode) => mode.value === currentPolicy) ?? APPROVAL_MODES[0];

  const contextMembersList: MemberContextBreakdown[] = useMemo(() => {
    if (sessionContext?.members && sessionContext.members.length > 0) {
      return sessionContext.members;
    }
    return availableMembers.map((m) => ({
      handle: m.handle,
      adapter_id: m.adapter_id,
      model: m.active_model ?? adapterDefaults[m.adapter_id]?.default_model ??
        adapterCatalogs[m.adapter_id]?.model_details?.find((model) => model.is_default)?.value ?? null,
      used_tokens: 280 + memoryJobs.length * 45 + memoryFacts.length * 25 + 160,
      context_window: adapterCatalogs[m.adapter_id]?.default_context_window ?? 200_000,
      is_exact: false,
      system_and_persona_tokens: 280,
      memory_and_telemetry_tokens: memoryJobs.length * 45 + memoryFacts.length * 25 + 160,
      chat_history_tokens: 0,
      agent_and_tool_tokens: 0,
    }));
  }, [
    sessionContext,
    availableMembers,
    adapterDefaults,
    adapterCatalogs,
    memoryJobs.length,
    memoryFacts.length,
  ]);

  const activeContextBreakdown = useMemo(() => {
    const preferredHandle =
      contextMemberHandle ??
      targetMember?.handle ??
      orchestrator?.handle ??
      contextMembersList[0]?.handle;
    return (
      contextMembersList.find((m) => m.handle === preferredHandle) ??
      contextMembersList[0] ??
      null
    );
  }, [contextMemberHandle, targetMember, orchestrator, contextMembersList]);

  const contextMember = availableMembers.find((member) => member.handle === activeContextBreakdown?.handle);
  const contextModel = (contextMember && modelOverrides[recipientKey(contextMember)]?.model) ??
    activeContextBreakdown?.model;
  const reportedContext = activeContextBreakdown?.context_window ?? 200_000;
  const sameModel = contextModel === activeContextBreakdown?.model;
  useEffect(() => {
    if (!contextOpen || !raw) return;
    const controller = new AbortController();
    const timeout = window.setTimeout(() => {
      void api.estimateDraftTokens(raw, contextModel, controller.signal).then(({ tokens }) => {
        if (!controller.signal.aborted) setDraftEstimate({ text: raw, model: contextModel, tokens });
      }).catch(() => undefined);
    }, 160);
    return () => { controller.abort(); window.clearTimeout(timeout); };
  }, [contextOpen, raw, contextModel]);
  const draftTokens = draftEstimate?.text === raw && draftEstimate.model === contextModel
    ? draftEstimate.tokens
    : Math.ceil(raw.length / 4);
  const reportedUsage = activeContextBreakdown?.is_exact === true && sameModel;
  const modelFallback = contextMember ? adapterCatalogs[contextMember.adapter_id]?.default_context_window : undefined;
  const contextWindow = Math.max(reportedUsage
    ? reportedContext : modelContextWindow(contextModel, sameModel ? reportedContext : modelFallback ?? 200_000), 1);
  const contextSegments = useMemo(() => activeContextBreakdown ? contextUsageSegments(activeContextBreakdown, draftTokens) : [], [activeContextBreakdown, draftTokens]);
  const estimatedContextTotal = contextSegments.reduce((sum, segment) => sum + segment.tokens, 0);
  const contextTotalWithDraft = reportedUsage ? activeContextBreakdown.used_tokens + draftTokens : estimatedContextTotal;
  const remainingContext = Math.max(0, 100 - (contextTotalWithDraft / contextWindow) * 100);
  const contextLeft = formatPercent(Math.floor(remainingContext));
  const quotaIds = [...new Set(recipients.map((member) => member.adapter_id))];
  const reportedRemaining = quotaIds.map((id) => quotaRemaining(quotas[id])).filter((value): value is number => value !== null);
  const remainingQuota = reportedRemaining.length ? Math.min(...reportedRemaining) : null;

  const handleSend = async () => {
    if (!canSend) return;

    const overrides = Object.fromEntries((needsIntent ? mentionedMembers : recipients).flatMap((member) => {
      const selection = modelOverrides[recipientKey(member)];
      return selection?.model || selection?.effort ? [[member.handle, selection]] : [];
    }));
    const opts = Object.keys(overrides).length ? { recipient_overrides: overrides } : undefined;
    const checkSendTarget = () => {
      const { activeSession, activeProjectId, sessionLoading, workspaceLoadError } = chatStore.getState();
      if (sessionLoading || workspaceLoadError || composerDraftKey(activeSession?.id, activeProjectId) !== draftKey) {
        throw new Error("The session changed before the message could be sent. Your draft is still in the original session.");
      }
    };
    const clearSentQuotes = () => {
      if (quotes.length) updateComposerDraft(draftKey, (draft) => ({ quotes: draft.quotes.filter((quote) => !quotes.includes(quote)) }));
    };
    const restoreDraft = () => {
      if (draft) updateComposerDraft(draftKey, ({ text }) => ({ text: text ? `${draft}\n${text}` : draft }));
    };

    if (scheduleAction) {
      const state = useAppStore.getState();
      if (!state.activeProjectId || images.length || quotes.length) {
        setError("Choose a Git project and enter the schedule and instruction as text.");
        return;
      }
      setSending(true);
      try {
        checkSendTarget();
        const settings = parseScheduleCommand(draft, Intl.DateTimeFormat().resolvedOptions().timeZone,
          new Set(Object.keys(state.adapters)));
        await api.saveScheduledJob(state.activeProjectId, settings);
        updateComposerDraft(draftKey, current => current.text.trim() === draft ? { text: "" } : {});
        state.setSettingsSection("jobs");
        state.setSettingsOpen(true);
      } catch (error) {
        setError(error instanceof Error ? error.message : String(error));
      } finally {
        setSending(false);
      }
      return;
    }

    if (sideMatch && activeSession) {
      if (images.length) {
        setError("Start the side chat with text, then add any supporting details there.");
        return;
      }
      setSending(true);
      try {
        const question = [sideMatch[2]?.trim(), quotedText].filter(Boolean).join("\n\n");
        const { session } = await api.createSideChat(activeSession.id, sideMatch[1], sideMatch[2]?.trim());
        openSideChatTab(activeSession.id, session.id, session.title);
        setText("");
        clearSentQuotes();
        if (question) {
          const sideDraft = composerDraftKey(session.id, null);
          try {
            await api.postMessage(session.id, question, { client_message_id: crypto.randomUUID() });
          } catch (error) {
            updateComposerDraft(sideDraft, () => ({ text: question }));
            throw error;
          }
        }
      } catch (error) {
        setError(error instanceof Error ? error.message : String(error));
      } finally {
        setSending(false);
      }
      return;
    }

    if (lowerRaw === "/diff") {
      if (activeSession) {
        setText("");
        setDiffModalOpen(true);
      }
      return;
    }
    if (lowerRaw === "/shell") {
      if (activeSession) {
        setText("");
        openShellTab();
      }
      return;
    }
    if (lowerRaw === "/memory") {
      setText("");
      setMemoryModalOpen(true);
      return;
    }
    if (lowerRaw === "/whiteboard" || lowerRaw === "/sketchboard") {
      setText("");
      void toggleWhiteboardWorkspace();
      return;
    }
    if (lowerRaw === "/new") {
      setText("");
      startSessionDraft();
      return;
    }
    if (lowerRaw === "/archive") {
      if (activeSession) {
        setText("");
        setSending(true);
        try {
          await archiveSession(activeSession.id, true);
        } catch (error) {
          restoreDraft();
          setError(error instanceof Error ? error.message : String(error));
        } finally {
          setSending(false);
        }
      }
      return;
    }

    const retry = chatStore.getState().composerDrafts[draftKey]?.retry;
    const overridesKey = JSON.stringify(overrides);
    const imageUrls = images.map(({ url }) => url);
    const id = retry?.content === raw && retry.overrides === overridesKey &&
      retry.imageUrls.length === imageUrls.length &&
      retry.imageUrls.every((url, index) => url === imageUrls[index])
      ? retry.id : crypto.randomUUID();
    updateComposerDraft(draftKey, () => ({
      text: "", sending: true,
      pending: { id, content: raw, imageCount: images.length, preparing: !activeSession },
      retry: { id, content: raw, overrides: overridesKey, imageUrls },
    }));
    try {
      const files = images.length ? await Promise.all(images.map(async ({ file }) => ({
        ...await encodeFile(file), filename: file.name,
      }))) : [];
      const imageAttachments = files.filter(({ mime_type }) => IMAGE_TYPES.includes(mime_type));
      const otherAttachments = files.filter(({ mime_type }) => !IMAGE_TYPES.includes(mime_type));
      checkSendTarget();
      await sendMessage(raw, files.length ? {
        ...opts,
        ...(imageAttachments.length ? { images: imageAttachments.map(({ mime_type, data }) => ({ mime_type, data })) } : {}),
        ...(otherAttachments.length ? { attachments: otherAttachments } : {}),
      } : opts);
      clearSentQuotes();
      for (const { url } of images) URL.revokeObjectURL(url);
      updateComposerDraft(draftKey, (draft) => ({ retry: undefined, images: draft.images.filter((image) => !images.includes(image)) }));
    } catch (error) {
      restoreDraft();
      setError(error instanceof Error ? error.message : String(error));
    } finally {
      updateComposerDraft(draftKey, () => ({ sending: false, pending: undefined }));
    }
  };

  const handlePolicyChange = async (policy: PermissionPolicy) => {
    setPermOpen(false);
    if (sessionLoading || workspaceLoadError) return;
    if (!activeSession) {
      setPendingPermissionPolicy(policy);
      return;
    }
    try {
      await api.patchSession(activeSession.id, { permission_policy: policy });
      if (chatStore.getState().activeSession?.id === activeSession.id) {
        await selectSession(activeSession.id);
      }
    } catch (error) {
      setError(error instanceof Error ? error.message : String(error));
    }
  };

  const autocompleteList = useRef<HTMLDivElement>(null);
  useEffect(() => {
    autocompleteList.current?.querySelector("[data-active=true]")?.scrollIntoView?.({ block: "nearest" });
  }, [selectedIdx, slashCandidates.length, candidates.length]);

  const activeAutocompleteCount =
    slashCandidates.length > 0 ? slashCandidates.length : candidates.length;

  return (
    <div className="chat-composer relative shrink-0 px-3 pb-3 pt-2 sm:px-6 sm:pb-4">
      {options.contextMenu}
      <div className="relative mx-auto max-w-[52rem] @container">
        {/* Autocomplete Dropdown (@mentions or /slash commands) */}
        {candidates.length > 0 && (
          <div ref={autocompleteList} className="absolute bottom-full left-0 z-30 mb-2 max-h-64 w-80 max-w-full overflow-y-auto rounded-menu border border-line-strong bg-panel p-1 shadow-xl">
            <div className="px-2.5 py-1 text-2xs uppercase tracking-wider font-semibold text-ink-muted">
              Route target<span className="max-sm:hidden"> (Tab / Enter)</span>
            </div>
            {candidates.map((c, idx) => (
              <button
                key={c.handle}
                type="button"
                data-active={idx === selectedIdx}
                onMouseDown={(event) => event.preventDefault()}
                onClick={() => editorRef.current?.insertMention(c.handle)}
                className={`w-full px-2.5 py-1.5 rounded-md text-left text-xs flex items-center justify-between gap-2 transition-colors ${
                  idx === selectedIdx
                    ? "bg-brand-soft text-ink"
                    : "hover:bg-hover text-ink-soft"
                }`}
              >
                <span className="flex items-center gap-2 min-w-0">
                  <HarnessAvatar handle={c.handle} accentColor={c.accent} size="sm" />
                  <span className="font-mono font-semibold text-brand-ink">
                    @{c.handle}
                  </span>
                </span>
                <span className="flex items-center gap-1.5 text-xs text-ink-muted shrink-0">
                  <span className="truncate max-w-[100px]">{c.desc}</span>
                  {c.pctLabel && (
                    <span className="px-1.5 py-0.2 rounded bg-inset border border-line font-mono text-2xs">
                      {c.pctLabel}
                    </span>
                  )}
                </span>
              </button>
            ))}
          </div>
        )}

        {slashCandidates.length > 0 && (
          <div ref={autocompleteList} className="absolute bottom-full left-0 z-30 mb-2 max-h-64 w-96 max-w-full overflow-y-auto rounded-menu border border-line-strong bg-panel p-1 shadow-xl">
            <div className="px-2.5 py-1 text-2xs uppercase tracking-wider font-semibold text-ink-muted">
              Commands &amp; Skills<span className="max-sm:hidden"> (Tab / Enter)</span>
            </div>
            {slashCandidates.map((item, idx) => (
              <button
                key={item.command}
                type="button"
                data-active={idx === selectedIdx}
                onMouseDown={(event) => event.preventDefault()}
                onClick={() => editorRef.current?.insertSlash(item.command)}
                className={`w-full px-2.5 py-1.5 rounded-md text-left text-xs flex items-center justify-between gap-2 transition-colors ${
                  idx === selectedIdx
                    ? "bg-brand-soft text-ink"
                    : "hover:bg-hover text-ink-soft"
                }`}
              >
                <span
                  className={`font-mono font-semibold px-1.5 py-0.2 rounded shrink-0 ${
                    item.kind === "workflow"
                      ? "bg-pos-soft text-pos"
                      : item.kind === "skill"
                        ? "bg-skill-soft text-skill"
                        : "bg-warn-soft text-warn"
                  }`}
                >
                  /{item.command}
                </span>
                <span className="text-xs text-ink-muted truncate">{item.desc}</span>
              </button>
            ))}
          </div>
        )}

        <div className="composer-field space-y-2 border border-line-strong bg-panel p-3 shadow-sm transition-colors focus-within:border-brand/60">
          {quotes.length > 0 && (
            <section aria-label="Quoted excerpts" className="max-h-40 space-y-1.5 overflow-y-auto">
              {quotes.map((quote, index) => quote.href ? (
                <span key={quote.id} className="mr-1 inline-flex max-w-full items-center gap-1 rounded-full bg-brand-soft px-2 py-1 text-xs text-brand-ink">
                  <Quote aria-hidden="true" className="h-3 w-3 shrink-0" /><span className="truncate">{quote.text}</span>
                  <button type="button" aria-label={`Remove Sketchboard quote ${quote.text}`} disabled={sending}
                    onClick={() => updateComposerDraft(draftKey, (draft) => ({ quotes: draft.quotes.filter((item) => item.id !== quote.id) }))}>
                    <X className="h-3 w-3" />
                  </button>
                </span>
              ) : (
                <figure key={quote.id} className="min-w-0 rounded-md border border-l-2 border-line border-l-brand/65 bg-elevated/60 px-3 py-2">
                  <figcaption className="flex items-center gap-1.5 text-xs font-semibold text-ink-soft">
                    <Quote aria-hidden="true" className="h-3.5 w-3.5 shrink-0 text-brand-ink" />
                    <span className="min-w-0 flex-1 truncate">Quoted from {quote.author === "You" ? "you" : quote.author}</span>
                    <button type="button" aria-label={`Remove quote ${index + 1} from ${quote.author}`} title="Remove quote"
                      disabled={sending}
                      className="shrink-0 rounded-md p-1 text-ink-muted hover:bg-hover hover:text-ink disabled:opacity-50"
                      onClick={() => {
                        updateComposerDraft(draftKey, (draft) => ({ quotes: draft.quotes.filter((item) => item.id !== quote.id) }));
                        editorRef.current?.focus();
                      }}>
                      <X aria-hidden="true" className="h-3.5 w-3.5" />
                    </button>
                  </figcaption>
                  <blockquote className="whitespace-pre-wrap text-xs leading-relaxed text-ink [overflow-wrap:anywhere]">{quote.text}</blockquote>
                </figure>
              ))}
            </section>
          )}
          {fileQuery !== null && fileHints.length > 0 && <div className="max-h-36 overflow-y-auto rounded-menu border border-line bg-elevated p-1" aria-label="Workspace file suggestions">
            {fileHints.map((path) => <button key={path} type="button" className="block w-full truncate rounded px-2 py-1 text-left font-mono text-xs hover:bg-hover"
              onClick={() => {
                if (!fileMatch) return;
                const label = path.replace(/[\[\]]/g, "");
                const href = path.split("/").map((part) => encodeURIComponent(part)
                  .replace(/\(/g, "%28").replace(/\)/g, "%29")).join("/");
                const prefix = text.slice(0, (fileMatch.index ?? 0) + (fileMatch[0].startsWith("@") ? 0 : 1));
                setText(`${prefix}[${label}](${href}) `);
                setFileHints([]);
              }}>{path}</button>)}
          </div>}
          <MentionEditor
            ref={editorRef}
            value={text}
            validHandles={validHandleSet}
            slashCommands={slashCommandsMap}
            placeholder={
              availableMembers.length
                ? "Message the group…"
                : "No agent harnesses available. Type / for local commands."
            }
            onChange={(value) => { history.current = null; setText(value); }}
            onMentionQuery={setMentionQuery}
            onSlashQuery={setSlashQuery}
            onPasteImages={addFiles}
            onDropFiles={addFiles}
            onPasteError={setError}
            onKeyDown={(e) => {
              if ((e.key === "ArrowUp" || e.key === "ArrowDown") && !e.shiftKey && !e.ctrlKey && !e.metaKey && !e.altKey &&
                  mentionQuery === null && slashQuery === null && fileQuery === null) {
                const recalled = history.current?.draftKey === draftKey ? history.current : null;
                const caret = selectionRangeWithin(e.currentTarget)?.cloneRange();
                const collapsed = caret?.collapsed;
                if (caret && collapsed) caret.setStart(e.currentTarget, 0);
                const firstLine = !text || (caret && collapsed && !serializeMentionDom(caret.cloneContents()).includes("\n"));
                if (firstLine && (e.key === "ArrowUp" || recalled)) {
                  const prompts = priorPrompts.filter((message) => message.sender_kind === "user" && message.content.trim()).slice().reverse();
                  if (prompts.length) {
                    e.preventDefault();
                    const offset = (recalled?.offset ?? -1) + (e.key === "ArrowUp" ? 1 : -1);
                    if (offset < 0) { setText(recalled?.original ?? ""); history.current = null; }
                    else {
                      const next = Math.min(offset, prompts.length - 1);
                      history.current = { draftKey, offset: next, original: recalled?.original ?? text };
                      setText(prompts[next].content);
                    }
                    return;
                  }
                }
              }
              if (e.key === "Enter" && !e.ctrlKey && !e.metaKey &&
                  window.matchMedia?.("(pointer: coarse)").matches) return;
              if (e.key === "Enter" && !e.shiftKey &&
                  slashCommandsMap.get(raw.toLowerCase().slice(1)) === "action" && raw.startsWith("/")) {
                e.preventDefault();
                void handleSend();
                return;
              }
              if (activeAutocompleteCount > 0) {
                if (e.key === "ArrowDown") {
                  e.preventDefault();
                  setSelectedIdx((i) => (i + 1) % activeAutocompleteCount);
                  return;
                }
                if (e.key === "ArrowUp") {
                  e.preventDefault();
                  setSelectedIdx(
                    (i) => (i - 1 + activeAutocompleteCount) % activeAutocompleteCount
                  );
                  return;
                }
                if (!e.shiftKey && (e.key === "Tab" || e.key === "Enter")) {
                  e.preventDefault();
                  if (slashCandidates.length > 0) {
                    const chosen = slashCandidates[selectedIdx] ?? slashCandidates[0];
                    if (chosen) editorRef.current?.insertSlash(chosen.command);
                  } else {
                    const chosen = candidates[selectedIdx] ?? candidates[0];
                    if (chosen) editorRef.current?.insertMention(chosen.handle);
                  }
                  return;
                }
                if (e.key === "Escape") {
                  e.preventDefault();
                  setMenuDismissed(true);
                  return;
                }
              }

              if ((e.metaKey || e.ctrlKey) && e.key === "Enter") {
                e.preventDefault();
                void handleSend();
                return;
              }
              if (e.key === "Enter" && !e.shiftKey) {
                e.preventDefault();
                void handleSend();
              }
            }}
          />

          {images.length > 0 && (
            <div className="flex flex-wrap gap-2" aria-label="Attachments">
              {images.map(({ file, url }, index) => (
                <div key={url} className="relative rounded-md border border-line bg-inset">
                  {IMAGE_TYPES.includes(file.type) ? <InlineImage index={images.slice(0, index).filter(item => IMAGE_TYPES.includes(item.file.type)).length}
                    images={images.filter(item => IMAGE_TYPES.includes(item.file.type)).map((item, position) => ({
                      src: item.url, name: item.file.name || `Image ${position + 1}`, bytes: item.file.size,
                    }))} className="h-16 w-20 rounded-md object-contain" />
                    : <span className="block max-w-52 truncate px-2 py-2 pr-7 text-xs" title={file.name}>{file.name}</span>}
                  <button type="button" aria-label={IMAGE_TYPES.includes(file.type) ? `Remove image ${index + 1}` : `Remove ${file.name}`} disabled={sending}
                    className="absolute right-0.5 top-0.5 rounded bg-app/90 p-1 text-ink hover:bg-hover"
                    onClick={() => {
                      URL.revokeObjectURL(url);
                      updateComposerDraft(draftKey, (draft) => ({ images: draft.images.filter((image) => image.url !== url) }));
                    }}>
                    <X className="h-3 w-3" />
                  </button>
                </div>
              ))}
            </div>
          )}

          <div className="composer-toolbar relative flex flex-wrap items-center gap-x-2 gap-y-1.5 border-t border-line pt-2">
            <div className="composer-routing flex min-w-0 max-w-full flex-wrap items-center gap-1.5 whitespace-nowrap text-xs">
              {(availableMembers.length > 0 || (sideChat && sideChatAgent && sideChatAgent.choices.length > 0)) && (
                <div className="@min-[48rem]:relative">
                  <button
                    ref={modelButtonRef}
                    type="button"
                    aria-label="Model and reasoning effort"
                    aria-expanded={Boolean(openMenu)}
                    data-agent={sideChat ? sideChatAgent?.currentHandle : undefined}
                    title={
                      needsIntent
                        ? "The orchestrator will resolve the recipients on send"
                        : recipients.length > 1
                        ? "Choose a model and effort for each recipient"
                        : targetMember
                        ? [modelLabel, selectedEffortLabel, "@" + targetMember.handle].filter(Boolean).join(" · ")
                        : "The recipient's harness is unavailable"
                    }
                    disabled={recipients.length < 2 && !targetMember && !(sideChat && sideChatAgent && sideChatAgent.choices.length > 0)}
                    onClick={() => {
                      closeAllMenus();
                      if (!openMenu) {
                        setModelMenu({ route, tab: 0, edits: {} });
                      }
                    }}
                    className="inline-flex h-7 max-w-full items-center gap-1.5 rounded-md border border-line bg-elevated px-2 text-ink-soft transition-colors hover:border-line-strong hover:bg-hover hover:text-ink disabled:opacity-65"
                  >
                    <Cpu className="h-3.5 w-3.5 shrink-0 text-brand-ink" />
                    <span className="max-w-44 truncate font-medium">
                      {needsIntent
                        ? "Auto route"
                        : recipients.length > 1
                        ? `${recipients.length} recipients`
                        : sideChat && sideChatAgent?.currentHandle
                        ? `@${sideChatAgent.currentHandle} · ${modelLabel}`
                        : modelLabel}
                    </span>
                    {recipients.length === 1 && selectedEffortLabel && (
                      <span className="hidden shrink-0 text-ink-muted @[30rem]:inline">
                        · {selectedEffortLabel}
                      </span>
                    )}
                    <ChevronDown className="h-3 w-3 shrink-0 text-ink-muted" />
                  </button>

                  {openMenu && (recipient || (sideChat && sideChatAgent && sideChatAgent.choices.length > 0)) && (
                    <>
                      <div className="fixed inset-0 z-20" onClick={closeAllMenus} />
                      <div
                        role="group"
                        id={modelMenuId}
                        aria-label={recipient ? "Model and effort for @" + recipient.handle : "Agent and model"}
                        onKeyDown={(event) => {
                          if (event.key === "Escape") {
                            event.preventDefault();
                            closeAllMenus();
                            modelButtonRef.current?.focus();
                          }
                        }}
                        className="absolute bottom-full left-0 z-30 mb-2 w-72 max-w-full rounded-menu border border-line-strong bg-panel text-xs whitespace-normal shadow-xl @min-[48rem]:max-w-none"
                      >
                        {sideChat && sideChatAgent && sideChatAgent.choices.length > 0 && (
                          <div className="border-b border-line px-3 pt-3 pb-2.5">
                            <div className="mb-1.5 flex items-center justify-between gap-2">
                              <span className="font-semibold text-ink">Agent</span>
                              {sideChatAgent.switching && (
                                <Loader2 aria-hidden="true" className="h-3 w-3 animate-spin text-brand-ink" />
                              )}
                            </div>
                            <div role="group" aria-label="Side chat agent" className="flex flex-wrap gap-1.5">
                              {sideChatAgent.choices.map((member) => {
                                const active = member.handle === sideChatAgent.currentHandle;
                                return (
                                  <button
                                    key={member.handle}
                                    type="button"
                                    aria-pressed={active}
                                    disabled={sideChatAgent.disabled}
                                    onClick={() => { if (!active) void sideChatAgent.onSwitch(member.handle); }}
                                    className={`inline-flex items-center gap-1 rounded-md border px-2 py-1 font-mono text-xs transition-colors disabled:opacity-50 ${
                                      active
                                        ? "border-brand/50 bg-brand-soft font-medium text-brand-ink"
                                        : "border-line bg-inset text-ink-soft hover:bg-hover hover:text-ink"
                                    }`}
                                  >
                                    <span>@{member.handle}</span>
                                    {active && <Check className="h-3 w-3 shrink-0" />}
                                  </button>
                                );
                              })}
                            </div>
                          </div>
                        )}
                        {recipient && (
                          <>
                            <div className="flex items-center justify-between gap-3 px-3 pt-3 pb-2">
                              <span className="font-semibold text-ink">Model</span>
                              {recipients.length === 1 && !(sideChat && sideChatAgent && sideChatAgent.choices.length > 0) && (
                                <span className="truncate font-mono text-xs text-ink-muted">
                                  @{recipient.handle}
                                </span>
                              )}
                            </div>
                        {recipients.length > 1 && (
                          <div
                            role="tablist"
                            aria-label="Message recipients"
                            className="flex gap-1 overflow-x-auto border-b border-line px-2 pb-2"
                            onKeyDown={(event) => {
                              const last = recipients.length - 1;
                              const next = {
                                ArrowLeft: selectedTab === 0 ? last : selectedTab - 1,
                                ArrowRight: selectedTab === last ? 0 : selectedTab + 1,
                                Home: 0,
                                End: last,
                              }[event.key];
                              if (typeof next !== "number") return;
                              event.preventDefault();
                              setModelMenu({ ...openMenu, tab: next });
                              event.currentTarget.querySelectorAll("button")[next]?.focus();
                            }}
                          >
                            {recipients.map((member, index) => (
                              <button
                                key={member.handle}
                                type="button"
                                role="tab"
                                tabIndex={index === selectedTab ? 0 : -1}
                                aria-selected={index === selectedTab}
                                aria-controls={modelMenuId + "-panel"}
                                id={modelMenuId + "-tab-" + index}
                                onClick={() => setModelMenu({ ...openMenu, tab: index })}
                                className={`max-w-40 shrink-0 truncate rounded-md px-2 py-1.5 font-mono ${index === selectedTab
                                  ? "bg-brand-soft text-brand-ink"
                                  : "text-ink-soft hover:bg-hover"}`}
                              >
                                @{member.handle}
                              </button>
                            ))}
                          </div>
                        )}
                        {recipient && <div
                          role={recipients.length > 1 ? "tabpanel" : undefined}
                          id={modelMenuId + "-panel"}
                          aria-labelledby={recipients.length > 1 ? modelMenuId + "-tab-" + selectedTab : undefined}
                        >
                          {!openModelDraft ? (
                            <p className="px-3 py-4 text-ink-muted">This recipient’s harness is unavailable.</p>
                          ) : (
                            <>
                              <div className="max-h-[min(12rem,28vh)] space-y-0.5 overflow-y-auto px-1.5 pb-1.5">
                                {[{ value: null, label: "Default" }, ...modelDetailsForTarget].map((option) => {
                                  const active = openModelDraft.model === option.value;
                                  return (
                                    <button
                                      key={option.value ?? ""}
                                      type="button"
                                      aria-pressed={active}
                                      onClick={() => {
                                        const effort = effortsForModel(option.value).some(
                                          (choice) => choice.value === openModelDraft.effort
                                        ) ? openModelDraft.effort : null;
                                        editModelSettings({ model: option.value, effort });
                                      }}
                                      className={"flex w-full items-center justify-between gap-2 rounded-md px-2 py-1.5 text-left transition-colors " +
                                        (active ? "bg-brand-soft font-medium text-ink" : "text-ink-soft hover:bg-hover")}
                                    >
                                      <span className="truncate" title={option.label}>{option.label}</span>
                                      {active && <Check className="h-3.5 w-3.5 shrink-0 text-brand-ink" />}
                                    </button>
                                  );
                                })}
                              </div>
                              {effortChoices.length > 0 && (
                                <div className="border-t border-line px-3 pt-3 pb-1.5">
                                  <span className="flex items-center justify-between gap-2">
                                    <span className="font-medium text-ink-soft">Reasoning effort</span>
                                    <span className="text-brand-ink">{effortLabel}</span>
                                  </span>
                                  <input
                                    type="range"
                                    aria-label="Reasoning effort"
                                    aria-valuetext={effortLabel}
                                    min={0}
                                    max={effortChoices.length}
                                    step={1}
                                    value={effortSliderPosition}
                                    onChange={(event) => editModelSettings({
                                      ...openModelDraft,
                                      effort: effortChoices[event.currentTarget.valueAsNumber - 1]?.value ?? null,
                                    })}
                                    className="mt-1.5 block h-5 w-full cursor-pointer rounded accent-brand focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-brand-ink"
                                  />
                                  {openModelDraft.effort && (
                                    <button type="button" className="text-2xs text-ink-muted hover:text-brand-ink"
                                      onClick={() => editModelSettings({ ...openModelDraft, effort: null })}>
                                      Reset to default
                                    </button>
                                  )}
                                </div>
                              )}
                            </>
                          )}
                        </div>}
                          </>
                        )}
                        <div className="flex justify-end border-t border-line px-3 py-2">
                          <button
                            type="button"
                            onClick={applyModelSettings}
                            className="rounded-md bg-brand-soft px-3 py-1.5 font-medium text-brand-ink hover:bg-hover"
                          >
                            Done
                          </button>
                        </div>
                      </div>
                    </>
                  )}
                </div>
              )}

              <button type="button" className="composer-options hidden" aria-label="Composer options" aria-haspopup="menu"
                onClick={event => {
                  closeAllMenus();
                  const anchor = event.currentTarget;
                  const rect = anchor.getBoundingClientRect();
                  options.openMenu({ anchor, x: rect.left, y: rect.top }, [
                    ...(sideChat ? [] : [{ label: "Approval · " + approval.label, icon: approval.Icon, action: () => setPermOpen(true) }]),
                    ...(quotaIds.length ? [{ label: remainingQuota === null ? "Plan usage unavailable" : `Plan ${formatPercent(remainingQuota)} left`, icon: CircleGauge, action: () => setQuotaOpen(true) }] : []),
                    ...(activeContextBreakdown ? [{ label: `Context ${contextLeft} left · ${formatCompactTokens(contextTotalWithDraft)} used`, icon: Gauge, action: () => setContextOpen(true) }] : []),
                  ]);
                }}><SlidersHorizontal size={17} /></button>

              {/* Permissions Selector Pill */}
              {sideChat && (
                <span
                  title="Read-only workspace"
                  className="inline-flex h-7 shrink-0 items-center rounded-md border border-line bg-inset px-2 text-xs font-medium text-ink-muted"
                >
                  Read-only
                </span>
              )}
              <div className="composer-secondary @min-[48rem]:relative">
                <button
                  type="button"
                  hidden={sideChat}
                  aria-label="Permission policy"
                  aria-expanded={permOpen}
                  title={approval.label + " approval"}
                  onClick={() => {
                    const next = !permOpen;
                    closeAllMenus();
                    setPermOpen(next);
                  }}
                  className={sideChat ? "hidden" : "inline-flex h-7 items-center gap-1 rounded-md border border-line bg-elevated px-2 text-ink-soft transition-colors hover:border-line-strong hover:bg-hover hover:text-ink"}
                >
                  <approval.Icon aria-hidden="true" className={`w-3 h-3 shrink-0 ${approval.color}`} />
                  <span className="hidden sm:inline">{approval.label}</span>
                  <ChevronDown className="w-3 h-3 text-ink-muted shrink-0" />
                </button>

                {permOpen && (
                  <>
                    <div
                      className="fixed inset-0 z-20"
                      onClick={() => setPermOpen(false)}
                    />
                    <div className="absolute bottom-full left-0 mb-1.5 w-60 max-w-full rounded-menu border border-line-strong bg-panel shadow-xl p-1 z-30 space-y-0.5 text-xs whitespace-normal @min-[48rem]:max-w-none">
                      <div className="px-2.5 py-1 text-2xs uppercase tracking-wider font-semibold text-ink-muted">
                        Approval Mode
                      </div>
                      {APPROVAL_MODES.map(({ value, label, description, Icon, color }) => (
                        <button
                          key={value}
                          type="button"
                          disabled={Boolean(sessionLoading || workspaceLoadError)}
                          onClick={() => void handlePolicyChange(value)}
                          className={`w-full px-2.5 py-1.5 rounded-md text-left transition-colors ${
                            currentPolicy === value
                              ? "bg-brand-soft text-ink"
                              : "hover:bg-hover text-ink-soft"
                          }`}
                        >
                          <div className="flex items-center justify-between font-medium">
                            <span className="flex items-center gap-1.5">
                              <Icon aria-hidden="true" className={`h-3.5 w-3.5 ${color}`} />
                              {label}
                            </span>
                            {currentPolicy === value && (
                              <Check className="w-3 h-3 text-brand-ink" />
                            )}
                          </div>
                          <div className="text-xs text-ink-muted">{description}</div>
                        </button>
                      ))}
                    </div>
                  </>
                )}
              </div>

            </div>

            <div className="composer-actions ml-auto flex max-w-full flex-wrap items-center justify-end gap-2 whitespace-nowrap">
              {quotaIds.length > 0 && (
                <div className="composer-secondary @min-[48rem]:relative">
                  <Tooltip className="composer-meter" text="Subscription plan remaining for the active harnesses">
                  <button
                    type="button"
                    aria-label={remainingQuota === null ? "Subscription usage" : `Subscription usage: ${formatPercent(remainingQuota)} remaining`}
                    aria-expanded={quotaOpen}
                    onClick={() => {
                      const next = !quotaOpen;
                      closeAllMenus();
                      setQuotaOpen(next);
                    }}
                    className="inline-flex h-7 items-center gap-1.5 rounded-md border border-line bg-elevated px-2 font-mono text-xs text-ink-muted transition-colors hover:border-line-strong hover:bg-hover hover:text-ink"
                  >
                    {remainingQuota === null
                      ? <CircleGauge className="h-[15px] w-[15px]" />
                      : <ContextRing pct={remainingQuota} />}
                    <span>{remainingQuota === null ? "Plan —" : `Plan ${formatPercent(remainingQuota)} left`}</span>
                  </button>
                  </Tooltip>
                  {quotaOpen && (
                    <>
                      <div className="fixed inset-0 z-20" onClick={closeAllMenus} />
                      <div className="absolute bottom-full right-0 z-30 mb-2 w-64 max-w-full max-h-64 space-y-3 overflow-y-auto rounded-menu border border-line-strong bg-panel p-3 text-xs whitespace-normal shadow-xl @min-[48rem]:max-w-none">
                        <h3 className="font-semibold text-ink">Subscription usage</h3>
                        {quotaIds.map((id) => (
                          <div key={id} className="space-y-1.5">
                            <p className="font-medium text-ink-soft">{adapters[id]?.display_name ?? id}</p>
                            {quotas[id] ? <QuotaSnapshotSummary quota={quotas[id]} compact /> : (
                              <p className="text-2xs text-ink-muted">Usage unavailable</p>
                            )}
                          </div>
                        ))}
                      </div>
                    </>
                  )}
                </div>
              )}
              {/* Context Usage Ring & Composition Popover (anchored inward right-0) */}
              {activeContextBreakdown && (
                <div className="composer-secondary @min-[48rem]:relative">
                  <Tooltip className="composer-meter" text="Space left in the model’s context window">
                  <button
                    type="button"
                    aria-label="Context usage"
                    aria-expanded={contextOpen}
                    onClick={() => {
                      const next = !contextOpen;
                      closeAllMenus();
                      setContextOpen(next);
                    }}
                    className="inline-flex h-7 items-center gap-1.5 rounded-md border border-line bg-elevated px-2 font-mono text-xs text-ink-muted transition-colors hover:border-line-strong hover:bg-hover hover:text-ink"
                  >
                    <ContextRing pct={remainingContext} />
                    <span>Context {contextLeft} left · {formatCompactTokens(contextTotalWithDraft)} used</span>
                  </button>
                  </Tooltip>

                  {contextOpen && (
                    <>
                      <div
                        className="fixed inset-0 z-20"
                        onClick={() => setContextOpen(false)}
                      />
                      <div className="absolute bottom-full right-0 mb-2 w-80 max-w-full rounded-menu border border-line-strong bg-panel shadow-xl p-3.5 z-30 space-y-3 text-xs whitespace-normal @min-[48rem]:max-w-none">
                        <div className="flex items-center justify-between gap-2">
                          <div className="flex items-center gap-1.5 font-semibold text-ink">
                            <Gauge className="w-3.5 h-3.5 text-brand-ink" />
                            <span>Context usage</span>
                            <HelpBubble topic="Context usage">
                              <p>{reportedUsage ? "Category estimates use visible context. The harness reports the total and window." : "The context usage and model window are estimates."}</p>
                              {reportedUsage && contextTotalWithDraft < estimatedContextTotal && (
                                <p>The estimates exceed the reported usage. The bar is scaled to the reported total.</p>
                              )}
                            </HelpBubble>
                          </div>
                          <span className="font-mono text-xs text-ink-muted">
                            {formatCompactTokens(reportedUsage ? activeContextBreakdown.used_tokens : contextTotalWithDraft)} /{" "}
                            {formatCompactTokens(contextWindow)}
                          </span>
                        </div>

                        {contextMembersList.length > 1 && (
                          <div className="flex flex-wrap gap-1">
                            {contextMembersList.map((m) => (
                              <button
                                key={m.handle}
                                type="button"
                                onClick={() => setContextMemberHandle(m.handle)}
                                className={`px-2 py-0.5 rounded-md font-mono text-xs border ${
                                  activeContextBreakdown.handle === m.handle
                                    ? "bg-brand-soft border-brand/40 text-brand-ink"
                                    : "bg-inset border-line text-ink-muted hover:text-ink"
                                }`}
                              >
                                @{m.handle}
                              </button>
                            ))}
                          </div>
                        )}

                        <ContextBreakdownBar
                          segments={contextSegments}
                          contextWindow={contextWindow}
                          reportedTotal={reportedUsage ? contextTotalWithDraft : undefined}
                        />
                      </div>
                    </>
                  )}
                </div>
              )}

              {anyActive && (
                <button
                  type="button"
                  onClick={() => void stopAll()}
                  className="inline-flex h-7 items-center gap-1.5 rounded-md bg-neg-soft px-2.5 text-xs font-medium text-neg transition-colors hover:bg-neg/20"
                >
                  <Square className="w-3 h-3 fill-current" />
                  <span className="max-sm:sr-only">Stop</span>
                </button>
              )}
              <button
                type="button"
                title="Attach images or files"
                aria-label="Attach images or files"
                disabled={sending || images.length >= 8}
                onClick={() => imageInput.current?.click()}
                className="inline-flex h-7 w-7 items-center justify-center rounded-md text-ink-muted transition-colors hover:bg-hover hover:text-ink disabled:opacity-40"
              >
                <Paperclip className="h-4 w-4" />
              </button>
              <input type="file" hidden multiple ref={imageInput}
                onChange={(event) => {
                  addFiles(Array.from(event.currentTarget.files ?? []));
                  event.currentTarget.value = "";
                }} />
              <button
                type="button"
                aria-label="Send"
                aria-busy={sending || undefined}
                title="Send message"
                disabled={!canSend}
                onClick={() => void handleSend()}
                className="composer-send-btn inline-flex h-7 items-center gap-1.5 rounded-md bg-brand px-3 text-xs font-medium text-white transition-colors hover:bg-brand-hover disabled:opacity-40 max-sm:gap-0 max-sm:px-0"
              >
                {sending ? <Loader2 aria-hidden="true" className="h-3.5 w-3.5 motion-safe:animate-spin" /> : <Send aria-hidden="true" className="h-3.5 w-3.5" />}
                <span className="max-sm:hidden">{sending ? "Sending…" : "Send"}</span>
                <kbd className="hidden sm:pointer-fine:inline-flex items-center gap-0.5 text-2xs opacity-80 font-mono">
                  <CornerDownLeft className="w-2.5 h-2.5" />
                </kbd>
              </button>
            </div>
          </div>
        </div>
      </div>
    </div>
  );
});

function ContextRing({ pct }: { pct: number }) {
  const clamped = Math.max(0, Math.min(100, pct));
  const r = 5.5;
  const circ = 2 * Math.PI * r;
  const offset = circ - (clamped / 100) * circ;
  const stroke = clamped > 50 ? "var(--mh-pos)" : clamped >= 20 ? "var(--mh-warn)" : "var(--mh-neg)";
  return (
    <svg width="15" height="15" viewBox="0 0 16 16" aria-hidden="true">
      <circle
        cx="8"
        cy="8"
        r={r}
        fill="none"
        stroke="currentColor"
        strokeOpacity="0.22"
        strokeWidth="2"
      />
      <circle
        cx="8"
        cy="8"
        r={r}
        fill="none"
        stroke={stroke}
        strokeWidth="2"
        strokeDasharray={circ}
        strokeDashoffset={offset}
        strokeLinecap="round"
        transform="rotate(-90 8 8)"
      />
    </svg>
  );
}

function contextUsageSegments(breakdown: MemberContextBreakdown, draftTokens: number) {
  const segments = [
    {
      label: "System & Persona",
      tokens: breakdown.system_and_persona_tokens,
      color: "bg-brand",
    },
    {
      label: "Memory & Telemetry",
      tokens: breakdown.memory_and_telemetry_tokens,
      color: "bg-warn",
    },
    {
      label: "Chat History",
      tokens: breakdown.chat_history_tokens,
      color: "bg-pos",
    },
    {
      label: "Tool & Turn Output",
      tokens: breakdown.agent_and_tool_tokens,
      color: "bg-skill",
    },
  ];
  if (breakdown.meta_harness_tokens) {
    segments.splice(1, 0, { label: "Meta-Harness", tokens: breakdown.meta_harness_tokens, color: "bg-ink-muted" });
  }
  if (breakdown.is_exact) {
    const remaining = breakdown.used_tokens - segments.reduce((sum, segment) => sum + segment.tokens, 0);
    if (remaining > 0) segments.push({ label: "Unattributed harness context", tokens: remaining, color: "bg-ink-muted" });
  }
  if (draftTokens > 0) {
    segments.push({ label: "Draft (estimated)", tokens: draftTokens, color: "bg-fuchsia-500" });
  }
  return segments;
}

function ContextBreakdownBar({
  segments,
  contextWindow,
  reportedTotal,
}: {
  segments: ReturnType<typeof contextUsageSegments>;
  contextWindow: number;
  reportedTotal?: number;
}) {
  const estimatedTotal = segments.reduce((sum, segment) => sum + segment.tokens, 0);
  const chartTotal = Math.min(estimatedTotal, reportedTotal ?? estimatedTotal);
  const denom = Math.max(contextWindow, chartTotal, 1);
  const scale = estimatedTotal ? chartTotal / estimatedTotal : 0;

  return (
    <div className="space-y-2.5">
      <div className="h-2 w-full rounded-full bg-inset overflow-hidden border border-line flex">
        {segments.map((s) => {
          const widthPct = (s.tokens * scale / denom) * 100;
          if (widthPct <= 0) return null;
          return (
            <div
              key={s.label}
              className={`h-full ${s.color}`}
              style={{ width: `${widthPct}%` }}
              title={`${s.label}: ${s.tokens} tokens`}
            />
          );
        })}
      </div>

      <div className="space-y-1 text-xs">
        {segments.map((s) => (
          <div key={s.label} className="flex items-center justify-between gap-2">
            <span className="flex items-center gap-2 text-ink-soft">
              <span className={`w-2 h-2 rounded-xs ${s.color}`} />
              <span>{s.label}</span>
            </span>
            <span className="font-mono text-ink-muted">
              {formatCompactTokens(s.tokens)}
            </span>
          </div>
        ))}
      </div>
    </div>
  );
}
