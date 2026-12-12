import { Tooltip } from "../common/Tooltip";
import { useLongPress } from "../common/useLongPress";
import type { SketchboardPlanTask } from "../../types/api";
import { useLayoutEffect, useState, type CSSProperties, type PointerEvent as ReactPointerEvent } from "react";
import {
  Bot,
  Brain,
  Check,
  CheckSquare,
  Code2,
  ExternalLink,
  FileCode2,
  FolderKanban,
  GitBranch,
  Lock,
  MessageSquarePlus,
  MessageSquareQuote,
  Pencil,
  Link2,
  Maximize2,
  Plus,
  StickyNote,
  Trash2,
  Unlock,
  User,
  X,
} from "lucide-react";
import type {
  SessionMember,
  WhiteboardCardStatus,
  WhiteboardChecklistItem,
  WhiteboardMutationOp,
  WhiteboardNode,
  WhiteboardNodeKind,
} from "../../types/api";
import { MarkdownBlock } from "../common/MarkdownBlock";
import { MermaidDiagram } from "./MermaidDiagram";
import { MermaidEditor } from "./MermaidEditor";
import { contextMenuLocation, useContextMenu, type MenuLocation } from "../common/ContextMenu";
import { Button } from "../common/Button";
import { IconButton } from "../common/IconButton";
import { Checkbox, Select } from "../common/FormControls";
import { OVERVIEW_ZOOM } from "./overviewGeometry";

export type PortSide = "top" | "right" | "bottom" | "left";

const KIND_ICONS: Record<WhiteboardNodeKind, typeof StickyNote> = {
  note: StickyNote,
  checklist: CheckSquare,
  code_ref: FileCode2,
  mermaid: GitBranch,
  group: FolderKanban,
};

const STATUS_META: Record<WhiteboardCardStatus, { label: string; badge: string }> = {
  draft: { label: "Draft", badge: "bg-elevated text-ink-muted border-line" },
  agreed: { label: "Agreed", badge: "bg-pos-soft text-pos border-pos/30" },
  blocked: { label: "Blocked", badge: "bg-neg-soft text-neg border-neg/30" },
  done: { label: "Done", badge: "bg-brand-soft text-brand-ink border-brand/30" },
};

const STATUS_ORDER: WhiteboardCardStatus[] = ["draft", "agreed", "blocked", "done"];

const COLOR_STYLES: Record<string, { border: string; headerBg: string; dot: string }> = {
  default: { border: "border-line-strong", headerBg: "bg-elevated/70", dot: "bg-ink-muted" },
  brand: { border: "border-brand/45", headerBg: "bg-brand-soft/65", dot: "bg-brand" },
  pos: { border: "border-pos/45", headerBg: "bg-pos-soft/65", dot: "bg-pos" },
  warn: { border: "border-warn/45", headerBg: "bg-warn-soft/65", dot: "bg-warn" },
  neg: { border: "border-neg/45", headerBg: "bg-neg-soft/65", dot: "bg-neg" },
  skill: { border: "border-skill/45", headerBg: "bg-skill-soft/65", dot: "bg-skill" },
};

const COLOR_KEYS = ["default", "brand", "pos", "warn", "neg", "skill"] as const;

export function WhiteboardCard({
  node,
  planTask,
  recentlyAdded = false,
  planOrder,
  onPlanTaskAction,
  selected,
  highlighted,
  dimmed,
  zoom,
  sessionId,
  canPromoteToFact,
  members,
  groupChildrenCount = 0,
  onSelect,
  onStartDrag,
  onStartResize,
  onStartConnect,
  onRenderedHeight,
  connectingActive,
  onMutate,
  onOpenFile,
  onDiscussInChat,
  onPromoteToFact,
  onCopyLink,
  onFit,
}: {
  node: WhiteboardNode;
  planTask?: SketchboardPlanTask;
  recentlyAdded?: boolean;
  planOrder?: number;
  onPlanTaskAction?: (action: "retry" | "skip", card: string, assignee?: string) => void;
  selected: boolean;
  highlighted: boolean;
  dimmed: boolean;
  zoom: number;
  sessionId: string | null;
  canPromoteToFact: boolean;
  members: SessionMember[];
  groupChildrenCount?: number;
  onSelect: () => void;
  onStartDrag: (event: ReactPointerEvent<HTMLElement>) => void;
  onStartResize: (event: ReactPointerEvent<HTMLElement>) => void;
  onStartConnect: (side: PortSide, event: ReactPointerEvent<HTMLButtonElement>) => void;
  onRenderedHeight: (nodeId: string, height: number | null) => void;
  connectingActive: boolean;
  onMutate: (ops: WhiteboardMutationOp[]) => Promise<boolean>;
  onOpenFile: (path: string, startLine?: number, endLine?: number) => void;
  onDiscussInChat: (node: WhiteboardNode) => void;
  onPromoteToFact: (node: WhiteboardNode) => void;
  onCopyLink: () => void;
  onFit: () => void;
}) {
  const [editing, setEditing] = useState(false);
  const [expanded, setExpanded] = useState(false);
  const [mermaidMode, setMermaidMode] = useState<"preview" | "source">("preview");
  const [draftTitle, setDraftTitle] = useState(node.title);
  const [draftBody, setDraftBody] = useState(node.body);
  const [draftPath, setDraftPath] = useState(node.code_ref?.path ?? "");
  const [draftStartLine, setDraftStartLine] = useState(node.code_ref?.start_line ? String(node.code_ref.start_line) : "");
  const [draftEndLine, setDraftEndLine] = useState(node.code_ref?.end_line ? String(node.code_ref.end_line) : "");
  const [draftSymbol, setDraftSymbol] = useState(node.code_ref?.symbol ?? "");

  const [newTaskText, setNewTaskText] = useState("");
  const [newTaskAssignee, setNewTaskAssignee] = useState("");
  const [annotationsOpen, setAnnotationsOpen] = useState(false);
  const [newAnnotation, setNewAnnotation] = useState("");
  const [colorMenuOpen, setColorMenuOpen] = useState(false);
  const { openMenu, contextMenu } = useContextMenu("Card actions");

  const Icon = KIND_ICONS[node.kind];
  const colorMeta = COLOR_STYLES[node.color ?? "default"] ?? COLOR_STYLES.default;
  const isGroup = node.kind === "group";
  const checklist = node.checklist ?? [];
  const annotations = node.annotations ?? [];
  const doneCount = checklist.filter((i) => i.done).length;

  const beginEdit = () => {
    setDraftTitle(node.title);
    setDraftBody(node.body);
    setDraftPath(node.code_ref?.path ?? "");
    setDraftStartLine(node.code_ref?.start_line ? String(node.code_ref.start_line) : "");
    setDraftEndLine(node.code_ref?.end_line ? String(node.code_ref.end_line) : "");
    setDraftSymbol(node.code_ref?.symbol ?? "");
    setEditing(true);
  };

  const commitEdit = async () => {
    const startNum = draftStartLine.trim() ? Number.parseInt(draftStartLine, 10) : undefined;
    const endNum = draftEndLine.trim() ? Number.parseInt(draftEndLine, 10) : undefined;
    const codeRefPatch =
      node.kind === "code_ref" && draftPath.trim()
        ? {
            path: draftPath.trim(),
            ...(Number.isFinite(startNum) ? { start_line: startNum } : {}),
            ...(Number.isFinite(endNum) ? { end_line: endNum } : {}),
            ...(draftSymbol.trim() ? { symbol: draftSymbol.trim() } : {}),
          }
        : undefined;
    const saved = await onMutate([
      {
        op: "update_node",
        id: node.id,
        title: draftTitle.trim() || node.title,
        body: draftBody,
        ...(codeRefPatch !== undefined ? { code_ref: codeRefPatch } : {}),
      },
    ]);
    if (saved) setEditing(false);
  };

  const cycleStatus = () => {
    const currentIdx = node.status ? STATUS_ORDER.indexOf(node.status) : -1;
    const next = STATUS_ORDER[(currentIdx + 1) % STATUS_ORDER.length];
    void onMutate([{ op: "update_node", id: node.id, status: next }]);
  };

  const toggleChecklistItem = (itemId: string) => {
    const next = checklist.map((item): WhiteboardChecklistItem =>
      item.id === itemId ? { ...item, done: !item.done } : item
    );
    void onMutate([{ op: "update_node", id: node.id, checklist: next }]);
  };

  const removeChecklistItem = (itemId: string) => {
    const next = checklist.filter((item) => item.id !== itemId);
    void onMutate([{ op: "update_node", id: node.id, checklist: next }]);
  };

  const addChecklistItem = () => {
    const text = newTaskText.trim();
    if (!text) return;
    const next = [
      ...checklist,
      {
        text,
        done: false,
        ...(newTaskAssignee ? { assignee: newTaskAssignee } : {}),
      },
    ];
    setNewTaskText("");
    void onMutate([{ op: "update_node", id: node.id, checklist: next }]);
  };

  const submitAnnotation = () => {
    const text = newAnnotation.trim();
    if (!text) return;
    setNewAnnotation("");
    setAnnotationsOpen(true);
    void onMutate([{ op: "add_annotation", node_id: node.id, text }]);
  };

  const portButtons: Array<{ side: PortSide; posClass: string; label: string }> = [
    { side: "top", posClass: "top-0 left-1/2 -translate-x-1/2 -translate-y-1/2", label: "Connect from top" },
    { side: "right", posClass: "right-0 top-1/2 translate-x-1/2 -translate-y-1/2", label: "Connect from right" },
    { side: "bottom", posClass: "bottom-0 left-1/2 -translate-x-1/2 translate-y-1/2", label: "Connect from bottom" },
    { side: "left", posClass: "left-0 top-1/2 -translate-x-1/2 -translate-y-1/2", label: "Connect from left" },
  ];

  const effectiveZoom = Math.max(0.25, zoom);
  const actionSize = Math.ceil(24 / Math.min(1, effectiveZoom));
  const overview = zoom < OVERVIEW_ZOOM && !editing && !isGroup;
  const height = !overview && expanded ? Math.max(800, node.h) : node.h;
  const heightOverride = height === node.h ? null : height;
  const statusLabel = planTask
    ? (planTask.status === "pending" ? "Queued" : planTask.status.replace(/^./, first => first.toUpperCase()))
    : node.status ? STATUS_META[node.status].label : null;
  useLayoutEffect(() => {
    onRenderedHeight(node.id, heightOverride);
  }, [heightOverride, node.id, onRenderedHeight]);
  useLayoutEffect(() => () => onRenderedHeight(node.id, null), [node.id, onRenderedHeight]);

  const openCardMenu = (location: MenuLocation) => {
        onSelect();
        openMenu(location, [
          { label: node.kind === "mermaid" ? "Edit diagram" : "Edit card", icon: Pencil, action: beginEdit },
          { label: "Focus card", icon: Maximize2, action: onFit },
          ...(!isGroup ? [{ label: node.status ? "Cycle status" : "Set status", icon: Check, action: cycleStatus }] : []),
          { label: "Fit to content", icon: Maximize2, disabled: isGroup, action: () => void onMutate([{ op: "fit_node", id: node.id }]) },
          ...(planTask && onPlanTaskAction && (planTask.status === "blocked" || planTask.status === "failed" || planTask.status === "interrupted") ? [
            { label: "Retry plan task", icon: Pencil, action: () => onPlanTaskAction("retry", node.id) },
            { label: "Skip plan task", icon: Pencil, action: () => onPlanTaskAction("skip", node.id) },
            ...members.filter(member => !member.read_only && member.handle !== planTask.assignee).map(member => ({
              label: `Reassign to @${member.handle}`, icon: Pencil,
              action: () => onPlanTaskAction("retry", node.id, member.handle),
            })),
          ] : []),
          { label: "Copy card link", icon: Link2, action: onCopyLink },
          { label: "Quote card in chat", icon: MessageSquareQuote, disabled: !sessionId, action: () => onDiscussInChat(node) },
          { label: node.locked ? "Unlock card" : "Lock card", icon: node.locked ? Unlock : Lock,
            action: () => void onMutate([{ op: "update_node", id: node.id, locked: !node.locked }]) },
          { label: "Remove card", icon: Trash2, tone: "danger", action: () => void onMutate([{ op: "delete_node", id: node.id }]) },
        ]);
  };
  const hold = useLongPress(openCardMenu);

  return (
    <article
      data-wb-node-id={node.id}
      data-wb-overview={overview || undefined}
      tabIndex={0}
      onPointerDownCapture={(event) => { if (!connectingActive && !editing) hold.onPointerDown(event); }}
      onPointerMoveCapture={hold.onPointerMove}
      onPointerUpCapture={hold.onPointerUp}
      onPointerCancelCapture={hold.onPointerCancel}
      onClickCapture={hold.onClickCapture}
      onContextMenu={(event) => {
        if (event.target instanceof Element && event.target.closest("input, textarea, [contenteditable]")) return;
        event.preventDefault();
        event.stopPropagation();
        openCardMenu(contextMenuLocation(event, event.currentTarget));
      }}
      onPointerDown={(e) => {
        if (connectingActive) return;
        e.stopPropagation();
        onSelect();
      }}
      style={{
        left: node.x,
        top: node.y,
        width: node.w,
        height,
        zIndex: isGroup ? (selected ? 2 : 1) : selected ? 20 : 10,
        "--card-action-size": `${actionSize}px`,
        "--overview-text-scale": 1 / effectiveZoom,
        "--card-touch-size": `${Math.ceil(44 / Math.min(1, effectiveZoom))}px`,
      } as CSSProperties}
      className={`touch-context-row group/card absolute flex flex-col rounded-lg border transition-[box-shadow,opacity] ${recentlyAdded ? "motion-safe:animate-[mh-appear_160ms_ease-out]" : ""} ${colorMeta.border} ${
        isGroup ? "bg-panel/45 backdrop-blur-[1px]" : "bg-panel shadow-md"
      } ${selected ? "ring-2 ring-brand/70 shadow-lg" : ""} ${
        highlighted ? "ring-2 ring-brand shadow-[0_0_24px_rgba(99,102,241,0.35)] motion-safe:animate-pulse" : ""
      } ${dimmed ? "opacity-40" : "opacity-100"}`}
    >
      {/* Connector ports */}
      {!overview && portButtons.map((port) => (
        <Button variant="plain"
          key={port.side}
          type="button"
          aria-label={port.label}
          tooltip="Drag to connect"
          onPointerDown={(e) => {
            e.stopPropagation();
            onStartConnect(port.side, e);
          }}
          className={`sketchboard-port absolute z-30 grid place-items-center rounded-md transition-opacity group-hover/card:opacity-100 focus-visible:opacity-100 ${selected || connectingActive ? "opacity-100" : "pointer-fine:opacity-0"} ${port.posClass}`}
          style={{ width: Math.max(18, 24 / effectiveZoom), height: Math.max(18, 24 / effectiveZoom) }}
        >
          <span className="pointer-events-none rounded-full border-2 border-panel bg-brand"
            style={{ width: 11 / effectiveZoom, height: 11 / effectiveZoom }} />
        </Button>
      ))}

      {/* Card Header (Drag handle) */}
      <header
        onPointerDown={(e) => {
          if (editing || (e.target instanceof Element && e.target.closest("button, input, select"))) return;
          onStartDrag(e);
        }}
        onDoubleClick={(e) => {
          e.stopPropagation();
          beginEdit();
        }}
        className={`flex shrink-0 cursor-grab items-center gap-1.5 rounded-t-lg border-b border-line px-2.5 py-1.5 active:cursor-grabbing ${colorMeta.headerBg}`}
      >
        {planOrder ? <span aria-label={`Plan step ${planOrder}`} className="grid size-5 shrink-0 place-items-center rounded-full bg-brand text-2xs text-on-brand">{planOrder}</span>
          : <Icon className="h-3.5 w-3.5 shrink-0 text-ink-soft" />}
        {editing && node.kind !== "mermaid" ? (
          <input
            type="text"
            aria-label="Card title"
            value={draftTitle}
            onChange={(e) => setDraftTitle(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === "Enter" && !e.shiftKey) { e.preventDefault(); void commitEdit(); }
              if (e.key === "Escape") { e.preventDefault(); setEditing(false); }
            }}
            className="min-w-0 flex-1 rounded-md border border-line-strong bg-panel px-1.5 py-0.5 text-xs font-semibold text-ink focus:outline-none focus:ring-1 focus:ring-brand"
          />
        ) : (
          <Tooltip asChild text={node.title}><h3 className={`min-w-0 flex-1 break-words font-semibold text-ink ${overview
            ? "line-clamp-1 text-[calc(var(--text-2xs)*var(--overview-text-scale))] leading-[calc(var(--text-sm)*var(--overview-text-scale))]"
            : "line-clamp-2 text-sm"}`}>
            {node.title}
          </h3></Tooltip>
        )}

        {isGroup && groupChildrenCount > 0 && (
          <span className="rounded-sm bg-panel/80 px-1.5 py-0.5 font-mono text-2xs text-ink-muted">
            {groupChildrenCount}
          </span>
        )}

        {!isGroup && !overview && statusLabel && (
          <Button variant="plain"
            type="button"
            onClick={cycleStatus}
            tooltip="Cycle status" aria-label={`${statusLabel} · Cycle status`}
            className={`shrink-0 rounded-md border px-1.5 py-0.5 text-2xs font-medium ${
              node.status ? STATUS_META[node.status].badge : "text-ink-muted pointer-fine:opacity-0 group-hover/card:opacity-100 focus-visible:opacity-100 pointer-coarse:opacity-100"
            }`}
          >
            <span className="inline-flex items-center gap-1">
              {planTask?.status === "running" && <span aria-hidden="true" className="size-3 rounded-full border border-skill border-t-transparent motion-safe:animate-spin" />}
              {statusLabel}
            </span>
          </Button>
        )}

        <Tooltip asChild text={node.author_kind === "agent" ? `Created by @${node.author_id}` : `Created by ${node.author_id}`}><span

          className={overview ? "hidden" : "hidden items-center gap-0.5 rounded-sm bg-panel/70 px-1 py-0.5 text-2xs text-ink-muted sm:inline-flex"}
        >
          {node.author_kind === "agent" ? <Bot className="h-2.5 w-2.5 text-brand-ink" /> : <User className="h-2.5 w-2.5" />}
          <span className="sr-only">Created by {node.author_kind === "agent" ? "@" : ""}{node.author_id}</span>
        </span></Tooltip>

        {/* Hover actions */}
        <div className={overview ? "hidden" : `absolute bottom-full right-0 z-30 flex -translate-y-[calc(var(--card-action-size)/2+2px)] items-center gap-0.5 rounded-lg border border-line bg-panel p-0.5 shadow-md transition-opacity
          before:absolute before:right-0 before:top-full before:h-[calc(var(--card-action-size)/2+2px)] before:w-4 before:content-['']
          [&_button]:grid [&_button]:min-h-[var(--card-action-size)] [&_button]:min-w-[var(--card-action-size)] [&_button]:place-items-center ${selected || editing
          ? "" : "pointer-events-none opacity-0 group-focus-within/card:pointer-events-auto group-focus-within/card:opacity-100 group-hover/card:pointer-events-auto group-hover/card:opacity-100"}`}>
          {node.kind === "mermaid" && !editing && (
            <Button variant="plain"
              type="button"
              tooltip={mermaidMode === "preview" ? "Edit Mermaid source" : "Show diagram preview"} aria-label={mermaidMode === "preview" ? "Edit Mermaid source" : "Show diagram preview"}
              onClick={() => setMermaidMode((m) => (m === "preview" ? "source" : "preview"))}
              className="rounded-md p-1 text-ink-muted hover:bg-hover hover:text-ink"
            >
              <Code2 className="h-3 w-3" />
            </Button>
          )}
          <Button variant="plain"
            type="button"
            tooltip={colorMenuOpen ? "Close color picker" : "Card color"} aria-label={colorMenuOpen ? "Close color picker" : "Card color"}
            onClick={() => setColorMenuOpen((open) => !open)}
            className="rounded-md p-1 hover:bg-hover"
          >
            <span className={`block h-2.5 w-2.5 rounded-full ${colorMeta.dot}`} />
          </Button>
          {colorMenuOpen && (
            <div className="absolute bottom-full right-0 z-30 flex items-center gap-1 rounded-menu border border-line bg-panel p-1.5 shadow-lg">
              {COLOR_KEYS.map((key) => (
                <Button variant="plain"
                  key={key}
                  type="button"
                  aria-label={`Color ${key}`}
                  onClick={() => {
                    setColorMenuOpen(false);
                    void onMutate([{ op: "update_node", id: node.id, color: key === "default" ? null : key }]);
                  }}
                  className={`h-4 w-4 rounded-md border border-line ${COLOR_STYLES[key].dot} hover:scale-110`}
                />
              ))}
            </div>
          )}
          <Button variant="plain"
            type="button"
            tooltip={node.locked ? "Protected from agent edits (click to unlock)" : "Agents can edit (click to lock)"} aria-label={node.locked ? "Protected from agent edits (click to unlock)" : "Agents can edit (click to lock)"}
            onClick={() => void onMutate([{ op: "update_node", id: node.id, locked: !node.locked }])}
            className={`rounded-md p-1 hover:bg-hover ${node.locked ? "text-warn" : "text-ink-muted"}`}
          >
            {node.locked ? <Lock className="h-3 w-3" /> : <Unlock className="h-3 w-3" />}
          </Button>
          {!editing && (
            <Button variant="plain"
              type="button"
              tooltip="Edit card" aria-label="Edit card"
              onClick={beginEdit}
              className="rounded-md p-1 text-ink-muted hover:bg-hover hover:text-ink"
            >
              <Pencil className="h-3 w-3" />
            </Button>
          )}
          <Button variant="plain"
            type="button"
              tooltip="Quote card in chat" aria-label="Quote card in chat"
            onClick={() => onDiscussInChat(node)}
            className="rounded-md p-1 text-ink-muted hover:bg-hover hover:text-brand-ink"
          >
            <MessageSquareQuote className="h-3 w-3" />
          </Button>
          {canPromoteToFact && !isGroup && (
            <Button variant="plain"
              type="button"
              tooltip="Promote to Project memory fact" aria-label="Promote to Project memory fact"
              onClick={() => onPromoteToFact(node)}
              className="rounded-md p-1 text-ink-muted hover:bg-hover hover:text-pos"
            >
              <Brain className="h-3 w-3" />
            </Button>
          )}
          <Button variant="plain"
            type="button"
            aria-label={`Delete ${node.title}`}
            tooltip="Delete card"
            onClick={() => void onMutate([{ op: "delete_node", id: node.id }])}
            className="rounded-md p-1 text-ink-muted hover:bg-neg-soft hover:text-neg"
          >
            <Trash2 className="h-3 w-3" />
          </Button>
        </div>
      </header>

      {/* Card Body */}
      <div
        data-wb-scrollable="true"
        className={`min-h-0 flex-1 px-3 text-xs ${overview ? "flex flex-col gap-2 overflow-hidden py-3" : "overflow-y-auto py-2"} ${isGroup ? "pointer-events-none" : ""}`}
      >
        {overview ? (
          <>
            {(statusLabel || checklist.length > 0) && (
              <div className="flex items-center gap-2">
                {statusLabel && (
                  <span className={`shrink-0 rounded-control border px-1.5 py-0.5 text-[calc(var(--text-2xs)*var(--overview-text-scale))] font-medium leading-none ${node.status ? STATUS_META[node.status].badge : "border-line text-ink-soft"}`}>
                    {statusLabel}
                  </span>
                )}
                {checklist.length > 0 && (
                  <progress className="h-2 min-w-0 flex-1 accent-brand" aria-label="Checklist progress" max={checklist.length} value={doneCount} />
                )}
              </div>
            )}
            <div aria-hidden="true" className="flex min-h-10 flex-1 flex-col justify-evenly gap-2">
              <div className="h-2 w-4/5 rounded-full bg-line" />
              <div className="h-2 w-3/5 rounded-full bg-line" />
              <div className="h-2 w-2/3 rounded-full bg-line" />
            </div>
          </>
        ) : editing && node.kind !== "mermaid" ? (
          <div className="flex h-full flex-col gap-2">
            {node.kind === "code_ref" && (
              <div className="grid grid-cols-12 gap-1.5">
                <input
                  type="text"
                  placeholder="path/to/file.rs"
                  value={draftPath}
                  onChange={(e) => setDraftPath(e.target.value)}
                  className="col-span-6 rounded-md border border-line bg-inset px-2 py-1 font-mono text-xs text-ink"
                />
                <input
                  type="text"
                  placeholder="Start"
                  value={draftStartLine}
                  onChange={(e) => setDraftStartLine(e.target.value)}
                  className="col-span-2 rounded-md border border-line bg-inset px-1.5 py-1 font-mono text-xs text-ink"
                />
                <input
                  type="text"
                  placeholder="End"
                  value={draftEndLine}
                  onChange={(e) => setDraftEndLine(e.target.value)}
                  className="col-span-2 rounded-md border border-line bg-inset px-1.5 py-1 font-mono text-xs text-ink"
                />
                <input
                  type="text"
                  placeholder="Symbol"
                  value={draftSymbol}
                  onChange={(e) => setDraftSymbol(e.target.value)}
                  className="col-span-2 rounded-md border border-line bg-inset px-1.5 py-1 font-mono text-xs text-ink"
                />
              </div>
            )}
            <textarea
              aria-label="Card content"
              value={draftBody}
              onChange={(e) => setDraftBody(e.target.value)}
              onKeyDown={(e) => {
                if ((e.ctrlKey || e.metaKey) && e.key === "Enter") { e.preventDefault(); void commitEdit(); }
                if (e.key === "Escape") { e.preventDefault(); setEditing(false); }
              }}
              placeholder="Write notes in Markdown…"
              className="min-h-16 flex-1 resize-none rounded-md border border-line bg-inset p-2 text-xs text-ink focus:outline-none focus:ring-1 focus:ring-brand"
            />
            <div className="flex items-center justify-end gap-1.5">
              <Button variant="plain"
                type="button"
                onClick={() => setEditing(false)}
                className="inline-flex items-center gap-1 rounded-md border border-line px-2 py-1 text-xs text-ink-muted hover:bg-hover"
              >
                <X className="h-3 w-3" /> Cancel
              </Button>
              <Button variant="plain"
                type="button"
                onClick={() => void commitEdit()}
                className="inline-flex items-center gap-1 rounded-md bg-brand px-2.5 py-1 text-xs font-medium text-on-brand hover:bg-brand-hover"
              >
                <Check className="h-3 w-3" /> Save
              </Button>
            </div>
          </div>
        ) : node.kind === "group" ? (
          node.body ? <p className="text-xs text-ink-muted">{node.body}</p> : null
        ) : node.kind === "mermaid" ? (
          mermaidMode === "source" ? (
            <div className="flex h-full flex-col gap-1.5">
              <pre className="flex-1 overflow-auto rounded-lg bg-inset p-2 font-mono text-xs text-ink-soft">{node.body}</pre>
              <Button variant="plain"
                type="button"
                onClick={beginEdit}
                className="self-end rounded-md border border-line px-2 py-0.5 text-xs text-ink-soft hover:bg-hover"
              >
                Edit diagram
              </Button>
            </div>
          ) : (
            <MermaidDiagram code={node.body} onOpenSource={beginEdit} className="min-h-[120px]" />
          )
        ) : node.kind === "code_ref" ? (
          <div className="space-y-2">
            {node.code_ref ? (
              <div className="flex flex-wrap items-center gap-1.5">
                <Button variant="plain"
                  type="button"
                  disabled={!sessionId}
                  onClick={() => onOpenFile(node.code_ref!.path, node.code_ref!.start_line ?? undefined, node.code_ref!.end_line ?? undefined)}
                  tooltip={sessionId ? `Open ${node.code_ref.path}` : "Open a session to preview workspace files"} aria-label={sessionId ? `Open ${node.code_ref.path}` : "Open a session to preview workspace files"}
                  className="inline-flex max-w-full items-center gap-1 rounded-md border border-brand/30 bg-brand-soft px-2 py-1 font-mono text-xs text-brand-ink hover:brightness-110 disabled:opacity-60"
                >
                  <FileCode2 className="h-3 w-3 shrink-0" />
                  <span className="truncate">
                    {node.code_ref.path}
                    {node.code_ref.start_line ? `:${node.code_ref.start_line}${node.code_ref.end_line && node.code_ref.end_line > node.code_ref.start_line ? `-${node.code_ref.end_line}` : ""}` : ""}
                  </span>
                  {sessionId && <ExternalLink className="h-2.5 w-2.5 shrink-0" />}
                </Button>
                {node.code_ref.symbol && (
                  <span className="rounded-sm bg-elevated px-1.5 py-0.5 font-mono text-2xs text-ink-soft">
                    {node.code_ref.symbol}
                  </span>
                )}
              </div>
            ) : (
              <Button variant="plain" type="button" onClick={beginEdit} className="text-xs text-brand-ink hover:underline">
                + Attach workspace file path
              </Button>
            )}
            {node.body && <MarkdownBlock content={node.body} sessionId={sessionId} />}
          </div>
        ) : node.kind === "checklist" ? (
          <div className="space-y-2">
            {node.body.trim() && (
              <div onDoubleClick={(event) => { event.stopPropagation(); beginEdit(); }} className="[overflow-wrap:anywhere]">
                <MarkdownBlock content={node.body} sessionId={sessionId} />
              </div>
            )}
            {checklist.length > 0 && (
              <div className="flex items-center gap-2">
                <div className="h-1.5 flex-1 overflow-hidden rounded-full bg-inset">
                  <div
                    className="h-full rounded-full bg-pos transition-all"
                    style={{ width: `${Math.round((doneCount / checklist.length) * 100)}%` }}
                  />
                </div>
                <span className="font-mono text-2xs text-ink-muted">{doneCount}/{checklist.length}</span>
              </div>
            )}
            <ul className="space-y-1">
              {checklist.map((item) => (
                <li key={item.id} className="group/item flex items-start gap-1.5 rounded-sm px-1 py-0.5 hover:bg-hover/40">
                  <Checkbox
                    checked={item.done}
                    ariaLabel={`Toggle ${item.text}`}
                    onChange={() => toggleChecklistItem(item.id)}
                    className="mt-0.5"
                  />
                  <span className={`min-w-0 flex-1 break-words text-xs ${item.done ? "text-ink-muted line-through" : "text-ink"}`}>
                    {item.text}
                  </span>
                  {item.assignee && (
                    <span className="shrink-0 rounded-sm bg-brand-soft px-1 py-0.5 text-2xs text-brand-ink">
                      @{item.assignee}
                    </span>
                  )}
                  <Button variant="plain"
                    type="button"
                    aria-label={`Remove ${item.text}`}
                    onClick={() => removeChecklistItem(item.id)}
                    className="grid size-6 shrink-0 place-items-center text-ink-muted pointer-fine:opacity-0 group-hover/item:opacity-100 focus:opacity-100 focus-visible:opacity-100 hover:text-neg"
                    style={{ width: actionSize, height: actionSize }}
                  >
                    <X className="h-2.5 w-2.5" />
                  </Button>
                </li>
              ))}
            </ul>
            <form
              onSubmit={(e) => {
                e.preventDefault();
                addChecklistItem();
              }}
              className="flex items-center gap-1 pt-1"
            >
              <input
                type="text"
                placeholder="Add task…"
                value={newTaskText}
                onChange={(e) => setNewTaskText(e.target.value)}
                className="min-w-0 flex-1 rounded-md border border-line bg-inset px-2 py-1 text-xs text-ink placeholder:text-ink-muted focus:outline-none focus:ring-1 focus:ring-brand"
              />
              {members.length > 0 && (
                <div className="w-24 shrink-0">
                  <Select
                    size="sm"
                    ariaLabel="Task assignee"
                    value={newTaskAssignee}
                    options={[
                      { value: "", label: "@" },
                      ...members.map((m) => ({ value: m.handle, label: `@${m.handle}` })),
                    ]}
                    onChange={setNewTaskAssignee}
                  />
                </div>
              )}
              <IconButton variant="secondary" icon={Plus} size="sm"
                type="submit"
                label="Add checklist item"
                className="min-h-(--card-action-size) min-w-(--card-action-size) pointer-coarse:min-h-(--card-touch-size)! pointer-coarse:min-w-(--card-touch-size)!"
              />
            </form>
          </div>
        ) : (
          <div onDoubleClick={(e) => { e.stopPropagation(); beginEdit(); }} className="min-h-[40px]">
            {node.body.trim() ? (
              <MarkdownBlock content={node.body} sessionId={sessionId} />
            ) : (
              <Button variant="plain"
                type="button"
                onClick={beginEdit}
                className="text-left text-xs italic text-ink-muted hover:text-ink-soft"
              >
                Double-click to write notes…
              </Button>
            )}
          </div>
        )}
      </div>
      {!overview && !editing && node.h >= 640 && !node.size_locked && (
        <div className="shrink-0 bg-linear-to-t from-panel to-panel/60 px-2 pb-1 text-right">
          <Button size="sm" variant="ghost" aria-expanded={expanded} onClick={() => setExpanded(value => !value)}>{expanded ? "Collapse" : "Expand"}</Button>
        </div>
      )}

      {/* Annotations Footer */}
      {!isGroup && !overview && (
        <footer className="shrink-0 border-t border-line/70 px-2.5 py-1 text-xs">
          <div className="flex items-center justify-between gap-2">
            <Button variant="plain"
              type="button"
              onClick={() => setAnnotationsOpen((o) => !o)}
              className="inline-flex min-h-(--card-action-size) items-center gap-1 px-2 text-2xs font-medium text-ink-muted hover:bg-hover hover:text-ink pointer-coarse:min-h-(--card-touch-size) pointer-coarse:min-w-(--card-touch-size)"
            >
              <MessageSquarePlus className="h-3 w-3" />
              {annotations.length > 0 ? `${annotations.length} note${annotations.length === 1 ? "" : "s"}` : "Add note"}
            </Button>
          </div>
          {annotationsOpen && (
            <div className="mt-1.5 max-h-32 space-y-1 overflow-auto" data-wb-scrollable="true">
              {annotations.map((ann) => (
                <div key={ann.id} className="rounded-md bg-inset/80 px-2 py-1 text-xs text-ink-soft">
                  <span className={`mr-1 font-medium ${ann.author_kind === "agent" ? "text-brand-ink" : "text-ink"}`}>
                    {ann.author_kind === "agent" ? `@${ann.author_id}` : ann.author_id}:
                  </span>
                  <span>{ann.text}</span>
                </div>
              ))}
              <form
                onSubmit={(e) => {
                  e.preventDefault();
                  submitAnnotation();
                }}
                className="flex items-center gap-1"
              >
                <input
                  type="text"
                  placeholder="Add quick annotation…"
                  value={newAnnotation}
                  onChange={(e) => setNewAnnotation(e.target.value)}
                  className="min-w-0 flex-1 rounded-md border border-line bg-inset px-1.5 py-0.5 text-xs text-ink placeholder:text-ink-muted focus:outline-none focus:ring-1 focus:ring-brand"
                />
                <Button variant="plain"
                  type="submit"
                  className="rounded-md bg-elevated px-1.5 py-0.5 text-2xs text-ink-soft hover:bg-hover hover:text-ink"
                >
                  Post
                </Button>
              </form>
            </div>
          )}
        </footer>
      )}

      {/* Resize Handle */}
      {!overview && <Tooltip asChild text="Drag to resize"><div
        data-wb-resize-handle=""
        role="presentation"

        onPointerDown={(e) => {
          e.stopPropagation();
          onStartResize(e);
        }}
        style={{ transform: `scale(${Math.min(1.4, 1 / effectiveZoom)})`, transformOrigin: "bottom right" }}
        className="absolute bottom-0.5 right-0.5 h-3.5 w-3.5 cursor-nwse-resize pointer-fine:opacity-0 transition-opacity group-hover/card:opacity-80"
      >
        <svg viewBox="0 0 12 12" className="h-full w-full text-ink-muted">
          <path d="M10 2L2 10M10 6L6 10" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" />
        </svg>
      </div></Tooltip>}
      {editing && node.kind === "mermaid" && (
        <MermaidEditor title={draftTitle} source={draftBody} onTitle={setDraftTitle} onSource={setDraftBody}
          onSave={commitEdit} onClose={() => setEditing(false)} />
      )}
      {contextMenu}
    </article>
  );
}
