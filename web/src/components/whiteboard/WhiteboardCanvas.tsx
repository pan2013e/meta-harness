import type { SketchboardPlanTask } from "../../types/api";
import { Button } from "../common/Button";
import {
  useCallback,
  useEffect,
  useId,
  useMemo,
  useRef,
  useState,
  type PointerEvent as ReactPointerEvent,
} from "react";
import {
  ArrowLeftRight,
  ArrowRight,
  FileCode2,
  FolderKanban,
  GitBranch,
  Maximize2,
  Minus,
  Plus,
  StickyNote,
  CheckSquare,
  Pencil,
  Trash2,
} from "lucide-react";
import type {
  SessionMember,
  WhiteboardDetail,
  WhiteboardEdge,
  WhiteboardEdgeDirection,
  WhiteboardMutationOp,
  WhiteboardNode,
  WhiteboardNodeKind,
} from "../../types/api";
import { WhiteboardCard, type PortSide } from "./WhiteboardCard";
import { sketchboardTitle } from "../../sketchboardLinks";
import { contextMenuLocation, useContextMenu } from "../common/ContextMenu";
import { EDGE_LABEL_ZOOM, OVERVIEW_ZOOM, overviewCardHeight } from "./overviewGeometry";

const GRID = 16;
const snap = (v: number) => Math.round(v / GRID) * GRID;
const clamp = (v: number, min: number, max: number) => Math.min(max, Math.max(min, v));

type Point = { x: number; y: number };

function touchSpan([first, second]: Point[]) {
  return {
    x: (first.x + second.x) / 2,
    y: (first.y + second.y) / 2,
    distance: Math.max(1, Math.hypot(first.x - second.x, first.y - second.y)),
  };
}

interface DragState {
  pointerId: number;
  mode: "pan" | "node" | "resize" | "connect";
  startClientX: number;
  startClientY: number;
  startPanX: number;
  startPanY: number;
  nodeId?: string;
  origNodes?: Map<string, { x: number; y: number; w: number; h: number }>;
  fromSide?: PortSide;
  cursorWorldX?: number;
  cursorWorldY?: number;
}

function portPoint(node: WhiteboardNode, side: PortSide): { x: number; y: number; nx: number; ny: number } {
  switch (side) {
    case "top":
      return { x: node.x + node.w / 2, y: node.y, nx: 0, ny: -1 };
    case "right":
      return { x: node.x + node.w, y: node.y + node.h / 2, nx: 1, ny: 0 };
    case "bottom":
      return { x: node.x + node.w / 2, y: node.y + node.h, nx: 0, ny: 1 };
    case "left":
      return { x: node.x, y: node.y + node.h / 2, nx: -1, ny: 0 };
  }
}

function bestEdgeGeometry(from: WhiteboardNode, to: WhiteboardNode) {
  const fromCx = from.x + from.w / 2;
  const fromCy = from.y + from.h / 2;
  const toCx = to.x + to.w / 2;
  const toCy = to.y + to.h / 2;
  const dx = toCx - fromCx;
  const dy = toCy - fromCy;

  let startSide: PortSide;
  let endSide: PortSide;
  if (Math.abs(dx) >= Math.abs(dy)) {
    startSide = dx >= 0 ? "right" : "left";
    endSide = dx >= 0 ? "left" : "right";
  } else {
    startSide = dy >= 0 ? "bottom" : "top";
    endSide = dy >= 0 ? "top" : "bottom";
  }

  const p1 = portPoint(from, startSide);
  const p2 = portPoint(to, endSide);
  const dist = Math.hypot(p2.x - p1.x, p2.y - p1.y);
  const offset = clamp(dist * 0.42, 42, 150);
  const cx1 = p1.x + p1.nx * offset;
  const cy1 = p1.y + p1.ny * offset;
  const cx2 = p2.x + p2.nx * offset;
  const cy2 = p2.y + p2.ny * offset;

  const mx = 0.125 * p1.x + 0.375 * cx1 + 0.375 * cx2 + 0.125 * p2.x;
  const my = 0.125 * p1.y + 0.375 * cy1 + 0.375 * cy2 + 0.125 * p2.y;

  return {
    path: `M ${p1.x} ${p1.y} C ${cx1} ${cy1}, ${cx2} ${cy2}, ${p2.x} ${p2.y}`,
    midX: mx,
    midY: my,
  };
}

export function WhiteboardCanvas({
  board,
  planTasks,
  previewCardIds = [],
  onSelectCard,
  onPlanTaskAction,
  sessionId,
  canPromoteToFact,
  members,
  searchQuery,
  highlightedNodeIds,
  focusRequest,
  fitRequest,
  onMutate,
  onUndo,
  onRedo,
  onOpenFile,
  onDiscussInChat,
  onPromoteToFact,
  onCopyCardLink,
}: {
  board: WhiteboardDetail;
  planTasks?: SketchboardPlanTask[];
  previewCardIds?: string[];
  onSelectCard?: (id: string | null) => void;
  onPlanTaskAction?: (action: "retry" | "skip", card: string, assignee?: string) => void;
  sessionId: string | null;
  canPromoteToFact: boolean;
  members: SessionMember[];
  searchQuery: string;
  highlightedNodeIds: string[];
  focusRequest: { boardId: string; nodeIds: string[]; seq: number } | null;
  fitRequest: number;
  onMutate: (ops: WhiteboardMutationOp[]) => Promise<boolean>;
  onUndo: () => void;
  onRedo: () => void;
  onOpenFile: (path: string, startLine?: number, endLine?: number) => void;
  onDiscussInChat: (node: WhiteboardNode) => void;
  onPromoteToFact: (node: WhiteboardNode) => void;
  onCopyCardLink: (node: WhiteboardNode) => void;
}) {
  const viewportRef = useRef<HTMLDivElement | null>(null);
  const arrowMarker = useId();
  const [{ pan, zoom }, setCamera] = useState({ pan: { x: 32, y: 32 }, zoom: 1 });
  const setPan = useCallback((value: { x: number; y: number }) => setCamera((camera) => ({ ...camera, pan: value })), []);
  const [selectedNodeId, setSelectedNodeId] = useState<string | null>(null);
  const seenNodes = useRef<{ board: string; ids: Set<string> }>({ board: board.id, ids: new Set(board.document.nodes.map(node => node.id)) });
  const [newAgentCards, setNewAgentCards] = useState<string[]>([]);
  useEffect(() => {
    const previous = seenNodes.current;
    seenNodes.current = { board: board.id, ids: new Set(board.document.nodes.map(node => node.id)) };
    if (previous.board !== board.id) { setNewAgentCards([]); return; }
    const added = board.document.nodes.filter(node => node.author_kind === "agent" && !previous.ids.has(node.id)).map(node => node.id);
    if (added.length) setNewAgentCards(added);
  }, [board.id, board.document.nodes]);
  const [selectedEdgeId, setSelectedEdgeId] = useState<string | null>(null);
  const [editingEdge, setEditingEdge] = useState<{ id: string; label: string; direction: WhiteboardEdgeDirection } | null>(null);
  const [spacePressed, setSpacePressed] = useState(false);

  // Optimistic geometry preview during drag/resize so we never hit the server at 60Hz.
  const [previewNodes, setPreviewNodes] = useState<Record<string, { x: number; y: number; w: number; h: number }>>({});
  const dragRef = useRef<DragState | null>(null);
  const savingGeometry = useRef(false);
  const touchPoints = useRef(new Map<number, Point>());
  const pinch = useRef<(ReturnType<typeof touchSpan> & { zoom: number; anchor: Point }) | null>(null);
  const longPress = useRef<{ timer: number; point: Point } | null>(null);
  const clearLongPress = useCallback(() => {
    if (longPress.current) window.clearTimeout(longPress.current.timer);
    longPress.current = null;
  }, []);
  useEffect(() => clearLongPress, [clearLongPress]);

  const saveGeometry = async (ops: WhiteboardMutationOp[], geometry: typeof previewNodes) => {
    savingGeometry.current = true;
    setPreviewNodes(geometry);
    try {
      await onMutate(ops);
    } finally {
      savingGeometry.current = false;
      setPreviewNodes({});
    }
  };
  const fittedBoardRef = useRef<string | null>(null);
  const handledFocusSeq = useRef<number>(0);
  const handledFit = useRef(fitRequest);
  const { openMenu: openCanvasMenu, contextMenu } = useContextMenu("Sketchboard actions");
  const zoomAround = useCallback((x: number, y: number, next: (zoom: number) => number) => {
    setCamera((camera) => {
      const zoom = clamp(next(camera.zoom), 0.25, 2);
      const ratio = zoom / camera.zoom;
      return { zoom, pan: { x: x - (x - camera.pan.x) * ratio, y: y - (y - camera.pan.y) * ratio } };
    });
  }, []);
  const zoomAroundCenter = (next: (zoom: number) => number) => {
    const rect = viewportRef.current?.getBoundingClientRect();
    if (rect) zoomAround(rect.width / 2, rect.height / 2, next);
  };

  const nodes = useMemo(() => {
    return board.document.nodes.map((node) => {
      const patch = previewNodes[node.id];
      return patch ? { ...node, ...patch } : node;
    });
  }, [board.document.nodes, previewNodes]);

  const [heightOverrides, setHeightOverrides] = useState<Record<string, number>>({});
  const onRenderedHeight = useCallback((nodeId: string, height: number | null) => {
    setHeightOverrides((current) => {
      if (current[nodeId] === (height ?? undefined)) return current;
      if (height !== null) return { ...current, [nodeId]: height };
      const next = { ...current };
      delete next[nodeId];
      return next;
    });
  }, []);
  const renderedNodes = useMemo(() => new Map(nodes.map((node) => {
    const height = heightOverrides[node.id];
    return [node.id, height === undefined ? node : { ...node, h: height }];
  })), [nodes, heightOverrides]);

  const groupChildCounts = useMemo(() => {
    const counts = new Map<string, number>();
    for (const n of nodes) {
      if (n.kind !== "group" && n.group_id) {
        counts.set(n.group_id, (counts.get(n.group_id) ?? 0) + 1);
      }
    }
    return counts;
  }, [nodes]);

  const orderedNodes = useMemo(() => {
    const groups = nodes.filter((n) => n.kind === "group");
    const cards = nodes.filter((n) => n.kind !== "group");
    return [...groups, ...cards];
  }, [nodes]);

  const cleanSearch = searchQuery.trim().toLowerCase();
  const matchesSearch = useCallback(
    (node: WhiteboardNode) => {
      if (!cleanSearch) return true;
      if (node.title.toLowerCase().includes(cleanSearch)) return true;
      if (node.body.toLowerCase().includes(cleanSearch)) return true;
      if (node.author_id.toLowerCase().includes(cleanSearch)) return true;
      if (node.code_ref?.path.toLowerCase().includes(cleanSearch)) return true;
      if (node.checklist?.some((i) => i.text.toLowerCase().includes(cleanSearch))) return true;
      if (node.annotations?.some((a) => a.text.toLowerCase().includes(cleanSearch))) return true;
      return false;
    },
    [cleanSearch]
  );

  const clientToWorld = useCallback(
    (clientX: number, clientY: number) => {
      const rect = viewportRef.current?.getBoundingClientRect();
      if (!rect) return { x: 0, y: 0 };
      return {
        x: (clientX - rect.left - pan.x) / zoom,
        y: (clientY - rect.top - pan.y) / zoom,
      };
    },
    [pan.x, pan.y, zoom]
  );

  const fitNodes = useCallback((targetNodes: WhiteboardNode[]) => {
    const rect = viewportRef.current?.getBoundingClientRect();
    if (!rect || rect.width <= 0 || rect.height <= 0) return false;
    if (targetNodes.length === 0) {
      setCamera({ pan: { x: 32, y: 32 }, zoom: 1 });
      return true;
    }
    let minX = Infinity;
    let minY = Infinity;
    let maxX = -Infinity;
    let maxY = -Infinity;
    for (const n of targetNodes) {
      minX = Math.min(minX, n.x);
      minY = Math.min(minY, n.y);
      maxX = Math.max(maxX, n.x + n.w);
      maxY = Math.max(maxY, n.y + n.h);
    }
    const contentW = Math.max(200, maxX - minX);
    const contentH = Math.max(140, maxY - minY);
    const pad = 48;
    const nextZoom = clamp(
      Math.min((rect.width - pad * 2) / contentW, (rect.height - pad * 2) / contentH, 1.05),
      0.25,
      1.2
    );
    const cx = (minX + maxX) / 2;
    // At overview zoom, use the same collapsed geometry as the cards and edge anchors.
    const visibleBottom = nextZoom < OVERVIEW_ZOOM
      ? Math.max(...targetNodes.map(node => node.y + overviewCardHeight(node, nextZoom)))
      : maxY;
    const cy = (minY + visibleBottom) / 2;
    setCamera({
      zoom: nextZoom,
      pan: { x: rect.width / 2 - cx * nextZoom, y: rect.height / 2 - cy * nextZoom },
    });
    return true;
  }, []);

  // Auto-fit when opening a board with existing nodes
  useEffect(() => {
    if (fittedBoardRef.current === board.id || !board.document.nodes.length) return;
    const element = viewportRef.current;
    const initialFit = () => {
      if (fittedBoardRef.current === board.id || !fitNodes(board.document.nodes)) return;
      fittedBoardRef.current = board.id;
      setSelectedNodeId(null);
      setSelectedEdgeId(null);
      setEditingEdge(null);
    };
    initialFit();
    if (!element || fittedBoardRef.current === board.id || typeof ResizeObserver === "undefined") return;
    const observer = new ResizeObserver(initialFit);
    observer.observe(element);
    return () => observer.disconnect();
  }, [board.id, board.document.nodes, fitNodes]);

  useEffect(() => {
    if (fitRequest === handledFit.current) return;
    handledFit.current = fitRequest;
    fitNodes(board.document.nodes);
  }, [board.document.nodes, fitNodes, fitRequest]);

  // Pan & focus requested nodes when clicking chat activity pills
  useEffect(() => {
    if (!focusRequest || focusRequest.boardId !== board.id || focusRequest.seq === handledFocusSeq.current) return;
    const targets = board.document.nodes.filter((n) => focusRequest.nodeIds.includes(n.id));
    if (targets.length > 0 && fitNodes(targets)) {
      handledFocusSeq.current = focusRequest.seq;
      setSelectedNodeId(targets[0].id);
    }
  }, [focusRequest, board.id, board.document.nodes, fitNodes]);

  // Cursor-centered wheel zoom
  useEffect(() => {
    const el = viewportRef.current;
    if (!el) return;
    const onWheel = (event: WheelEvent) => {
      const target = event.target as HTMLElement | null;
      const scrollable = target?.closest("[data-wb-scrollable='true']") as HTMLElement | null;
      if (scrollable && !event.ctrlKey && !event.metaKey && scrollable.scrollHeight > scrollable.clientHeight + 2) {
        return;
      }
      event.preventDefault();
      const rect = el.getBoundingClientRect();
      const cursorX = event.clientX - rect.left;
      const cursorY = event.clientY - rect.top;
      const pixels = event.deltaY * (event.deltaMode === 1 ? 16 : event.deltaMode === 2 ? rect.height : 1);
      const factor = Math.exp(-clamp(pixels, -120, 120) * 0.001);
      zoomAround(cursorX, cursorY, (value) => value * factor);
    };
    el.addEventListener("wheel", onWheel, { passive: false });
    return () => el.removeEventListener("wheel", onWheel);
  }, [zoomAround]);

  // Keyboard shortcuts
  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      const viewport = viewportRef.current;
      if (event.defaultPrevented || !viewport || viewport.closest("[hidden]") ||
          !viewport.contains(document.activeElement) ||
          document.querySelector('dialog[open], [role="dialog"][aria-modal="true"]') ||
          (event.target instanceof Element && event.target.closest(".xterm, .monaco-editor"))) return;
      if (event.target instanceof HTMLInputElement || event.target instanceof HTMLTextAreaElement ||
          event.target instanceof HTMLSelectElement || (event.target instanceof HTMLElement && event.target.isContentEditable)) {
        return;
      }
      if (event.code === "Space") {
        setSpacePressed(true);
      }
      if ((event.ctrlKey || event.metaKey) && event.key.toLowerCase() === "z") {
        event.preventDefault();
        if (event.shiftKey) onRedo();
        else onUndo();
      } else if ((event.ctrlKey || event.metaKey) && event.key.toLowerCase() === "y") {
        event.preventDefault();
        onRedo();
      } else if (event.key === "Escape") {
        setSelectedNodeId(null);
        setSelectedEdgeId(null);
        setEditingEdge(null);
      } else if ((event.key === "Delete" || event.key === "Backspace") && !document.querySelector("dialog[open]")) {
        if (selectedEdgeId) {
          event.preventDefault();
          const edgeId = selectedEdgeId;
          setSelectedEdgeId(null);
          setEditingEdge(null);
          void onMutate([{ op: "delete_edge", id: edgeId }]);
        } else if (selectedNodeId) {
          event.preventDefault();
          const nodeId = selectedNodeId;
          setSelectedNodeId(null);
          void onMutate([{ op: "delete_node", id: nodeId }]);
        }
      }
    };
    const onKeyUp = (event: KeyboardEvent) => {
      if (event.code === "Space") setSpacePressed(false);
    };
    const resetSpace = () => setSpacePressed(false);
    window.addEventListener("keydown", onKeyDown);
    window.addEventListener("keyup", onKeyUp);
    window.addEventListener("blur", resetSpace);
    return () => {
      window.removeEventListener("keydown", onKeyDown);
      window.removeEventListener("keyup", onKeyUp);
      window.removeEventListener("blur", resetSpace);
    };
  }, [onMutate, onRedo, onUndo, selectedEdgeId, selectedNodeId]);

  const trackTouchStart = (event: ReactPointerEvent<HTMLDivElement>) => {
    if (event.pointerType !== "touch" || !(event.target instanceof Element) ||
        event.target.closest("button, input, textarea, select, a, [contenteditable], [data-wb-controls]")) return;
    const point = { x: event.clientX, y: event.clientY };
    const touches = touchPoints.current;
    touches.set(event.pointerId, point);
    clearLongPress();
    if (touches.size === 1) {
      const target = event.target;
      const viewport = event.currentTarget;
      const pointerId = event.pointerId;
      longPress.current = {
        point,
        timer: window.setTimeout(() => {
          longPress.current = null;
          dragRef.current = null;
          setPreviewNodes((current) => savingGeometry.current ? current : {});
          viewport.setPointerCapture(pointerId);
          target.dispatchEvent(new MouseEvent("contextmenu", {
            bubbles: true, cancelable: true, clientX: point.x, clientY: point.y,
          }));
        }, 500),
      };
    } else if (touches.size === 2) {
      const span = touchSpan([...touches.values()]);
      pinch.current = { ...span, zoom, anchor: clientToWorld(span.x, span.y) };
      dragRef.current = null;
      setPreviewNodes((current) => savingGeometry.current ? current : {});
      for (const id of touches.keys()) event.currentTarget.setPointerCapture(id);
    }
  };

  const trackTouchMove = (event: ReactPointerEvent<HTMLDivElement>) => {
    const touches = touchPoints.current;
    if (!touches.has(event.pointerId)) return;
    const point = { x: event.clientX, y: event.clientY };
    touches.set(event.pointerId, point);
    const press = longPress.current;
    if (press && Math.hypot(point.x - press.point.x, point.y - press.point.y) > 8) clearLongPress();
    const gesture = pinch.current;
    if (!gesture || touches.size !== 2) return;
    const span = touchSpan([...touches.values()]);
    const rect = event.currentTarget.getBoundingClientRect();
    const nextZoom = clamp(gesture.zoom * span.distance / gesture.distance, 0.25, 2);
    setCamera({
      zoom: nextZoom,
      pan: { x: span.x - rect.left - gesture.anchor.x * nextZoom, y: span.y - rect.top - gesture.anchor.y * nextZoom },
    });
  };

  const trackTouchEnd = (event: ReactPointerEvent<HTMLDivElement>) => {
    if (!touchPoints.current.delete(event.pointerId)) return;
    clearLongPress();
    if (touchPoints.current.size < 2) pinch.current = null;
  };

  const handleViewportPointerDown = (event: ReactPointerEvent<HTMLDivElement>) => {
    if (event.button > 1 || dragRef.current || touchPoints.current.size > 1) return;
    if (event.button === 1 || spacePressed || event.target === viewportRef.current || (event.target as Element)?.hasAttribute("data-wb-world")) {
      event.preventDefault();
      viewportRef.current?.focus({ preventScroll: true });
      setSelectedNodeId(null);
      setSelectedEdgeId(null);
      setEditingEdge(null);
      dragRef.current = {
        pointerId: event.pointerId,
        mode: "pan",
        startClientX: event.clientX,
        startClientY: event.clientY,
        startPanX: pan.x,
        startPanY: pan.y,
      };
      event.currentTarget.setPointerCapture(event.pointerId);
    }
  };

  const handleStartNodeDrag = (node: WhiteboardNode, event: ReactPointerEvent<HTMLElement>) => {
    if (event.button !== 0 || dragRef.current || savingGeometry.current || touchPoints.current.size > 1) return;
    if (spacePressed) {
      dragRef.current = {
        pointerId: event.pointerId,
        mode: "pan",
        startClientX: event.clientX,
        startClientY: event.clientY,
        startPanX: pan.x,
        startPanY: pan.y,
      };
      viewportRef.current?.setPointerCapture(event.pointerId);
      return;
    }
    event.preventDefault();
    const origNodes = new Map<string, { x: number; y: number; w: number; h: number }>();
    origNodes.set(node.id, { x: node.x, y: node.y, w: node.w, h: node.h });
    if (node.kind === "group") {
      for (const child of board.document.nodes) {
        if (child.kind !== "group" && child.group_id === node.id) {
          origNodes.set(child.id, { x: child.x, y: child.y, w: child.w, h: child.h });
        }
      }
    }
    dragRef.current = {
      pointerId: event.pointerId,
      mode: "node",
      startClientX: event.clientX,
      startClientY: event.clientY,
      startPanX: pan.x,
      startPanY: pan.y,
      nodeId: node.id,
      origNodes,
    };
    viewportRef.current?.setPointerCapture(event.pointerId);
  };

  const handleStartResize = (node: WhiteboardNode, event: ReactPointerEvent<HTMLElement>) => {
    if (event.button !== 0 || dragRef.current || savingGeometry.current || touchPoints.current.size > 1) return;
    event.preventDefault();
    const origNodes = new Map([[node.id, { x: node.x, y: node.y, w: node.w, h: node.h }]]);
    dragRef.current = {
      pointerId: event.pointerId,
      mode: "resize",
      startClientX: event.clientX,
      startClientY: event.clientY,
      startPanX: pan.x,
      startPanY: pan.y,
      nodeId: node.id,
      origNodes,
    };
    viewportRef.current?.setPointerCapture(event.pointerId);
  };

  const handleStartConnect = (node: WhiteboardNode, side: PortSide, event: ReactPointerEvent<HTMLButtonElement>) => {
    if (event.button !== 0 || dragRef.current || touchPoints.current.size > 1) return;
    event.preventDefault();
    clearLongPress();
    setSelectedNodeId(node.id);
    const pt = portPoint(renderedNodes.get(node.id) ?? node, side);
    dragRef.current = {
      pointerId: event.pointerId,
      mode: "connect",
      startClientX: event.clientX,
      startClientY: event.clientY,
      startPanX: pan.x,
      startPanY: pan.y,
      nodeId: node.id,
      fromSide: side,
      cursorWorldX: pt.x,
      cursorWorldY: pt.y,
    };
    viewportRef.current?.setPointerCapture(event.pointerId);
  };

  const dragGeometry = (drag: DragState, x: number, y: number): typeof previewNodes => {
    const dx = (x - drag.startClientX) / zoom;
    const dy = (y - drag.startClientY) / zoom;
    return Object.fromEntries([...(drag.origNodes ?? [])].map(([id, box]) => [id, drag.mode === "resize"
      ? { ...box, w: clamp(snap(box.w + dx), 192, 1600), h: clamp(snap(box.h + dy), 112, 1600) }
      : { ...box, x: snap(box.x + dx), y: snap(box.y + dy) }]));
  };

  const handleViewportPointerMove = (event: ReactPointerEvent<HTMLDivElement>) => {
    const drag = dragRef.current;
    if (!drag || drag.pointerId !== event.pointerId) return;
    const dxScreen = event.clientX - drag.startClientX;
    const dyScreen = event.clientY - drag.startClientY;

    if (drag.mode === "pan") {
      setPan({ x: drag.startPanX + dxScreen, y: drag.startPanY + dyScreen });
      return;
    }

    if (drag.mode === "node" || drag.mode === "resize") {
      setPreviewNodes(dragGeometry(drag, event.clientX, event.clientY));
      return;
    }

    if (drag.mode === "connect") {
      const pt = clientToWorld(event.clientX, event.clientY);
      drag.cursorWorldX = pt.x;
      drag.cursorWorldY = pt.y;
      setPreviewNodes((prev) => ({ ...prev }));
    }
  };

  const finishDrag = (event: ReactPointerEvent<HTMLDivElement>) => {
    const drag = dragRef.current;
    if (!drag || drag.pointerId !== event.pointerId) return;
    dragRef.current = null;
    if (event.currentTarget.hasPointerCapture(event.pointerId)) {
      event.currentTarget.releasePointerCapture(event.pointerId);
    }

    if (event.type !== "pointerup") {
      setPreviewNodes((current) => savingGeometry.current ? current : {});
      return;
    }
    const moved = Math.hypot(event.clientX - drag.startClientX, event.clientY - drag.startClientY) > 3;
    const geometry = moved ? dragGeometry(drag, event.clientX, event.clientY) : {};
    if (drag.mode === "node" && drag.nodeId) {
      const ops: WhiteboardMutationOp[] = [];
      const primaryNode = board.document.nodes.find((n) => n.id === drag.nodeId);
      const primaryPreview = geometry[drag.nodeId];
      if (primaryNode && primaryPreview) {
        const moved = Math.abs(primaryPreview.x - primaryNode.x) > 1 || Math.abs(primaryPreview.y - primaryNode.y) > 1;
        if (moved) {
          for (const [id, box] of Object.entries(geometry)) {
            const base = board.document.nodes.find((n) => n.id === id);
            if (!base) continue;
            let groupPatch: string | null | undefined;
            if (id === drag.nodeId && base.kind !== "group") {
              const cx = box.x + box.w / 2;
              const cy = box.y + box.h / 2;
              const containing = board.document.nodes.find(
                (g) => g.kind === "group" && cx >= g.x && cx <= g.x + g.w && cy >= g.y && cy <= g.y + g.h
              );
              const nextGroup = containing?.id ?? null;
              if ((base.group_id ?? null) !== nextGroup) {
                groupPatch = nextGroup;
              }
            }
            ops.push({
              op: "update_node",
              id,
              x: box.x,
              y: box.y,
              ...(groupPatch !== undefined ? { group_id: groupPatch } : {}),
            });
          }
        }
      }
      if (ops.length > 0) void saveGeometry(ops, geometry);
      else setPreviewNodes({});
      return;
    }

    if (drag.mode === "resize" && drag.nodeId) {
      const box = geometry[drag.nodeId];
      const base = board.document.nodes.find((n) => n.id === drag.nodeId);
      if (box && base && (Math.abs(box.w - base.w) > 1 || Math.abs(box.h - base.h) > 1)) {
        void saveGeometry([{ op: "update_node", id: drag.nodeId, w: box.w, h: box.h }], geometry);
      } else setPreviewNodes({});
      return;
    }

    if (drag.mode === "connect" && drag.nodeId) {
      const pt = clientToWorld(event.clientX, event.clientY);
      const hitId = document.elementFromPoint?.(event.clientX, event.clientY)
        ?.closest("[data-wb-node-id]")?.getAttribute("data-wb-node-id");
      // The port straddles the card edge and can sit outside its world geometry.
      const margin = 12 / zoom;
      const target = hitId && hitId !== drag.nodeId ? renderedNodes.get(hitId) : [...orderedNodes]
        .reverse()
        .map((node) => renderedNodes.get(node.id) ?? node)
        .find((n) => n.id !== drag.nodeId && pt.x >= n.x - margin && pt.x <= n.x + n.w + margin &&
          pt.y >= n.y - margin && pt.y <= n.y + n.h + margin);
      setPreviewNodes((current) => ({ ...current }));
      if (moved && target) {
        void onMutate([{
          op: "add_edge",
          from_node_id: drag.nodeId,
          to_node_id: target.id,
          direction: "directed",
        }]);
      }
    }
  };

  const addQuickCard = (kind: WhiteboardNodeKind, atWorld?: { x: number; y: number }) => {
    const rect = viewportRef.current?.getBoundingClientRect();
    const center = atWorld ?? (rect
      ? { x: (rect.width / 2 - pan.x) / zoom - 140, y: (rect.height / 2 - pan.y) / zoom - 90 }
      : { x: 80, y: 80 });
    const defaults: Record<WhiteboardNodeKind, { title: string; body?: string; checklist?: Array<{ text: string; done: boolean }> }> = {
      note: { title: "New Note", body: "" },
      checklist: { title: "Task Checklist", checklist: [{ text: "First step", done: false }] },
      code_ref: { title: "Code Reference", body: "" },
      mermaid: { title: "Architecture Diagram", body: "flowchart LR\n  User --> App\n  App --> Store" },
      group: { title: "New Group" },
    };
    const spec = defaults[kind];
    void onMutate([{
      op: "add_node",
      kind,
      title: spec.title,
      ...(spec.body !== undefined ? { body: spec.body } : {}),
      ...(spec.checklist ? { checklist: spec.checklist } : {}),
      x: snap(center.x),
      y: snap(center.y),
      locked: true,
    }]);
  };

  const handleCanvasDoubleClick = (event: React.MouseEvent<HTMLDivElement>) => {
    if (event.target !== viewportRef.current && !(event.target as Element)?.hasAttribute("data-wb-world")) return;
    const pt = clientToWorld(event.clientX, event.clientY);
    addQuickCard("note", { x: pt.x - 140, y: pt.y - 80 });
  };

  const connectDrag = dragRef.current?.mode === "connect" ? dragRef.current : null;
  const connectFromNode = connectDrag?.nodeId ? renderedNodes.get(connectDrag.nodeId) : undefined;
  const connectStartPt = connectFromNode && connectDrag?.fromSide ? portPoint(connectFromNode, connectDrag.fromSide) : undefined;

  const edgesWithGeom = useMemo(() => {
    return board.document.edges
      .map((edge) => {
        const from = renderedNodes.get(edge.from_node_id);
        const to = renderedNodes.get(edge.to_node_id);
        if (!from || !to) return null;
        return { edge, ...bestEdgeGeometry(from, to) };
      })
      .filter((item): item is { edge: WhiteboardEdge; path: string; midX: number; midY: number } => item !== null);
  }, [board.document.edges, renderedNodes]);
  const [hoveredEdgeId, setHoveredEdgeId] = useState<string | null>(null);

  return (
    <div
      ref={viewportRef}
      data-wb-viewport
      role="region"
      aria-label={`${sketchboardTitle(board.title)} canvas`}
      tabIndex={0}
      onContextMenu={(event) => {
        const target = event.target instanceof Element ? event.target : null;
        if (target?.closest("input, textarea, [contenteditable]")) return;
        const edgeId = target?.closest("[data-wb-edge-id]")?.getAttribute("data-wb-edge-id");
        const edge = edgeId && board.document.edges.find((item) => item.id === edgeId);
        event.preventDefault();
        const location = contextMenuLocation(event, event.currentTarget);
        if (edge) {
          setSelectedEdgeId(edge.id);
          openCanvasMenu(location, [
            { label: "Edit connection", icon: Pencil, action: () => setEditingEdge({ id: edge.id, label: edge.label, direction: edge.direction }) },
            { label: "Remove connection", icon: Trash2, tone: "danger", action: () => void onMutate([{ op: "delete_edge", id: edge.id }]) },
          ]);
          return;
        }
        const point = event.clientX || event.clientY ? clientToWorld(location.x, location.y) : undefined;
        openCanvasMenu(location, [
          { label: "Add note", icon: StickyNote, action: () => addQuickCard("note", point) },
          { label: "Add checklist", icon: CheckSquare, action: () => addQuickCard("checklist", point) },
          { label: "Add code reference", icon: FileCode2, action: () => addQuickCard("code_ref", point) },
          { label: "Add diagram", icon: GitBranch, action: () => addQuickCard("mermaid", point) },
          { label: "Add group", icon: FolderKanban, action: () => addQuickCard("group", point) },
          { label: "Fit all cards", icon: Maximize2, action: () => fitNodes(nodes) },
        ]);
      }}
      onPointerDownCapture={trackTouchStart}
      onPointerMoveCapture={trackTouchMove}
      onPointerUpCapture={trackTouchEnd}
      onPointerCancelCapture={trackTouchEnd}
      onPointerDown={handleViewportPointerDown}
      onPointerMove={handleViewportPointerMove}
      onPointerUp={finishDrag}
      onPointerCancel={finishDrag}
      onLostPointerCapture={(event) => {
        if (event.target !== event.currentTarget) return;
        trackTouchEnd(event);
        finishDrag(event);
      }}
      onDoubleClick={handleCanvasDoubleClick}
      style={{
        backgroundImage: "radial-gradient(circle, var(--mh-line-strong) 1px, transparent 1px)",
        backgroundSize: `${24 * zoom}px ${24 * zoom}px`,
        backgroundPosition: `${pan.x}px ${pan.y}px`,
      }}
      className={`relative min-h-0 flex-1 touch-none overflow-hidden bg-inset select-none ${
        spacePressed ? "cursor-grab" : "cursor-default"
      }`}
    >
      {nodes.length > 0 && <h2 className="sr-only">{sketchboardTitle(board.title)}</h2>}
      {/* World transform layer */}
      <div
        data-wb-world="true"
        style={{
          transform: `translate3d(${pan.x}px, ${pan.y}px, 0) scale(${zoom})`,
          transformOrigin: "0 0",
        }}
        className="absolute left-0 top-0 h-0 w-0"
      >
        {/* SVG Edges Layer */}
        <svg className="pointer-events-none absolute left-0 top-0 overflow-visible" width={1} height={1}>
          <defs>
            <marker id={arrowMarker} viewBox="0 0 10 10" refX="8.5" refY="5" markerWidth="6.5" markerHeight="6.5" orient="auto-start-reverse">
              <path d="M 0 1.5 L 9 5 L 0 8.5 z" fill="currentColor" />
            </marker>
          </defs>
          {edgesWithGeom.map(({ edge, path }) => {
            const isSelected = selectedEdgeId === edge.id;
            return (
              <g key={edge.id} data-wb-edge-id={edge.id}
                onPointerEnter={(event) => { if (event.pointerType !== "touch") setHoveredEdgeId(edge.id); }}
                onPointerLeave={() => setHoveredEdgeId(null)}
                className={isSelected || (previewCardIds.includes(edge.from_node_id) && previewCardIds.includes(edge.to_node_id)) ? "text-brand-ink" : "text-ink-muted"}>
                <path
                  d={path}
                  fill="none"
                  stroke="currentColor"
                  strokeWidth={isSelected ? 2.6 : 1.9}
                  markerEnd={edge.direction !== "undirected" ? `url(#${arrowMarker})` : undefined}
                  markerStart={edge.direction === "bidirectional" ? `url(#${arrowMarker})` : undefined}
                />
                <path
                  d={path}
                  fill="none"
                  stroke="transparent"
                  strokeWidth={14}
                  className="pointer-events-auto cursor-pointer"
                  onPointerDown={(e) => {
                    e.stopPropagation();
                    viewportRef.current?.focus({ preventScroll: true });
                  }}
                  onClick={(e) => {
                    e.stopPropagation();
                    setSelectedNodeId(null);
                    setSelectedEdgeId(edge.id);
                    setEditingEdge({ id: edge.id, label: edge.label, direction: edge.direction });
                  }}
                />
              </g>
            );
          })}
          {connectStartPt && connectDrag?.cursorWorldX !== undefined && connectDrag?.cursorWorldY !== undefined && (
            <path
              d={`M ${connectStartPt.x} ${connectStartPt.y} L ${connectDrag.cursorWorldX} ${connectDrag.cursorWorldY}`}
              fill="none"
              stroke="var(--mh-brand)"
              strokeWidth={2}
              strokeDasharray="6 4"
            />
          )}
        </svg>

        {/* Edge midpoint labels & inline editor */}
        {edgesWithGeom.map(({ edge, midX, midY }) => {
          const isEditing = editingEdge?.id === edge.id;
          const isSelected = selectedEdgeId === edge.id;
          const labelOnDemand = zoom < EDGE_LABEL_ZOOM && !isSelected && hoveredEdgeId !== edge.id;
          if (!edge.label && !isSelected && !isEditing) return null;
          return (
            <div
              key={`lbl_${edge.id}`}
              data-wb-edge-id={edge.id}
              onPointerDown={(e) => e.stopPropagation()}
              style={{ left: midX, top: midY, scale: 1 / Math.min(1, zoom) }}
              className="absolute z-25 w-max max-w-64 -translate-x-1/2 -translate-y-1/2"
            >
              {isEditing ? (
                <div className="flex items-center gap-1 rounded-lg border border-line-strong bg-panel p-1 shadow-lg">
                  <input
                    type="text"
                    placeholder="Label…"
                    value={editingEdge.label}
                    onChange={(e) => setEditingEdge({ ...editingEdge, label: e.target.value })}
                    onKeyDown={(e) => {
                      if (e.key === "Enter") {
                        e.preventDefault();
                        void onMutate([{ op: "update_edge", id: edge.id, label: editingEdge.label, direction: editingEdge.direction }]);
                        setEditingEdge(null);
                      }
                      if (e.key === "Escape") setEditingEdge(null);
                    }}
                    className="w-28 rounded-md border border-line bg-inset px-1.5 py-0.5 text-xs text-ink focus:outline-none focus:ring-1 focus:ring-brand"
                  />
                  <Button variant="plain"
                    type="button"
                    tooltip="Cycle arrow direction" aria-label="Cycle arrow direction"
                    onClick={() => {
                      const order: WhiteboardEdgeDirection[] = ["directed", "bidirectional", "undirected"];
                      const next = order[(order.indexOf(editingEdge.direction) + 1) % order.length];
                      setEditingEdge({ ...editingEdge, direction: next });
                      void onMutate([{ op: "update_edge", id: edge.id, direction: next }]);
                    }}
                    className="rounded-md border border-line p-1 text-ink-soft hover:bg-hover"
                  >
                    {editingEdge.direction === "bidirectional" ? (
                      <ArrowLeftRight className="h-3 w-3" />
                    ) : editingEdge.direction === "directed" ? (
                      <ArrowRight className="h-3 w-3" />
                    ) : (
                      <Minus className="h-3 w-3" />
                    )}
                  </Button>
                  <Button variant="plain"
                    type="button"
                    tooltip="Delete connection" aria-label="Delete connection"
                    onClick={() => {
                      setEditingEdge(null);
                      setSelectedEdgeId(null);
                      void onMutate([{ op: "delete_edge", id: edge.id }]);
                    }}
                    className="rounded-md p-1 text-ink-muted hover:bg-neg-soft hover:text-neg"
                  >
                    <Trash2 className="h-3 w-3" />
                  </Button>
                </div>
              ) : (
                <Button variant="plain"
                  type="button"
                  onClick={(e) => {
                    e.stopPropagation();
                    setSelectedEdgeId(edge.id);
                    setEditingEdge({ id: edge.id, label: edge.label, direction: edge.direction });
                  }}
                  className={`border px-2 py-0.5 text-xs font-medium shadow-sm ${labelOnDemand ? "pointer-events-none opacity-0 focus:pointer-events-auto focus:opacity-100" : ""} ${
                    isSelected
                      ? "border-brand bg-brand-soft text-brand-ink"
                      : "border-line bg-panel text-ink-soft hover:border-line-strong"
                  }`}
                >
                  <span className="line-clamp-2 wrap-anywhere">{edge.label || "Edit arrow"}</span>
                </Button>
              )}
            </div>
          );
        })}

        {/* Cards & Groups */}
        {orderedNodes.map((node) => (
          <WhiteboardCard
            planTask={planTasks?.find(task => task.card_id === node.id)}
            recentlyAdded={newAgentCards.includes(node.id)}
            onPlanTaskAction={onPlanTaskAction}
            planOrder={previewCardIds.indexOf(node.id) + 1 || undefined}
            key={node.id}
            node={node}
            selected={selectedNodeId === node.id}
            highlighted={highlightedNodeIds.includes(node.id)}
            dimmed={(cleanSearch.length > 0 && !matchesSearch(node)) || (previewCardIds.length > 0 && !previewCardIds.includes(node.id))}
            zoom={zoom}
            sessionId={sessionId}
            canPromoteToFact={canPromoteToFact}
            members={members}
            groupChildrenCount={groupChildCounts.get(node.id) ?? 0}
            onSelect={() => {
              setSelectedEdgeId(null);
              setEditingEdge(null);
              setSelectedNodeId(node.id);
              onSelectCard?.(node.id);
            }}
            onStartDrag={(e) => handleStartNodeDrag(node, e)}
            onStartResize={(e) => handleStartResize(node, e)}
            onStartConnect={(side, e) => handleStartConnect(node, side, e)}
            onRenderedHeight={onRenderedHeight}
            connectingActive={connectDrag !== null}
            onMutate={onMutate}
            onOpenFile={onOpenFile}
            onDiscussInChat={onDiscussInChat}
            onPromoteToFact={onPromoteToFact}
            onCopyLink={() => onCopyCardLink(node)}
            onFit={() => fitNodes([node])}
          />
        ))}
      </div>

      {newAgentCards.length > 0 && <Button size="sm" className="absolute bottom-3 right-3 z-30"
        onClick={() => { fitNodes(nodes.filter(node => newAgentCards.includes(node.id))); setNewAgentCards([]); }}>
        Jump to new cards
      </Button>}

      {/* Empty Canvas Welcome */}
      {nodes.length === 0 && (
        <div className="pointer-events-none absolute inset-0 flex items-center justify-center p-6">
          <div className="pointer-events-auto max-w-md rounded-lg border border-line bg-panel/95 p-5 text-center shadow-lg backdrop-blur">
            <h2 className="text-sm font-semibold text-ink">{sketchboardTitle(board.title)}</h2>
            <p className="mt-1 text-xs text-ink-muted">
              Sketch architecture, task checklists, code links, and Mermaid diagrams together with your AI harnesses.
            </p>
            <div className="mt-4 flex flex-wrap items-center justify-center gap-2">
              <Button variant="plain"
                type="button"
                onClick={() => addQuickCard("note")}
                className="inline-flex items-center gap-1.5 rounded-md border border-line bg-elevated px-3 py-1.5 text-xs font-medium text-ink hover:bg-hover"
              >
                <StickyNote className="h-3.5 w-3.5 text-brand-ink" /> Add Note
              </Button>
              <Button variant="plain"
                type="button"
                onClick={() => addQuickCard("checklist")}
                className="inline-flex items-center gap-1.5 rounded-md border border-line bg-elevated px-3 py-1.5 text-xs font-medium text-ink hover:bg-hover"
              >
                <CheckSquare className="h-3.5 w-3.5 text-pos" /> Add checklist
              </Button>
              <Button variant="plain"
                type="button"
                onClick={() => addQuickCard("mermaid")}
                className="inline-flex items-center gap-1.5 rounded-md border border-line bg-elevated px-3 py-1.5 text-xs font-medium text-ink hover:bg-hover"
              >
                <GitBranch className="h-3.5 w-3.5 text-skill" /> Add Diagram
              </Button>
            </div>
            <p className="mt-3 text-xs text-ink-muted">
              Tip: Double-click anywhere to drop a card · Drag card ports to draw arrows
            </p>
          </div>
        </div>
      )}

      {/* Floating Bottom Creation & Zoom Dock */}
      <div
        data-wb-controls
        onPointerDown={(e) => e.stopPropagation()}
        className="sketchboard-dock absolute bottom-3 left-1/2 z-30 flex max-w-[calc(100%-1rem)] -translate-x-1/2 items-center gap-0.5 overflow-x-auto whitespace-nowrap rounded-lg border border-line bg-panel/95 px-1.5 py-1.5 shadow-xl backdrop-blur sm:gap-1"
      >
        <Button variant="plain"
          type="button"
          tooltip="Add Markdown note" aria-label="Add Markdown note"
          onClick={() => addQuickCard("note")}
          className="inline-flex items-center gap-1 rounded-md px-2.5 py-1 text-xs text-ink-soft hover:bg-hover hover:text-ink"
        >
          <StickyNote className="h-3.5 w-3.5 text-brand-ink" />
          <span className="sketchboard-label">Note</span>
        </Button>
        <Button variant="plain"
          type="button"
          tooltip="Add checklist" aria-label="Add checklist"
          onClick={() => addQuickCard("checklist")}
          className="inline-flex items-center gap-1 rounded-md px-2.5 py-1 text-xs text-ink-soft hover:bg-hover hover:text-ink"
        >
          <CheckSquare className="h-3.5 w-3.5 text-pos" />
          <span className="sketchboard-label">Checklist</span>
        </Button>
        <Button variant="plain"
          type="button"
          tooltip="Add code reference" aria-label="Add code reference"
          onClick={() => addQuickCard("code_ref")}
          className="inline-flex items-center gap-1 rounded-md px-2.5 py-1 text-xs text-ink-soft hover:bg-hover hover:text-ink"
        >
          <FileCode2 className="h-3.5 w-3.5 text-warn" />
          <span className="sketchboard-label">Code reference</span>
        </Button>
        <Button variant="plain"
          type="button"
          tooltip="Add Mermaid diagram" aria-label="Add Mermaid diagram"
          onClick={() => addQuickCard("mermaid")}
          className="inline-flex items-center gap-1 rounded-md px-2.5 py-1 text-xs text-ink-soft hover:bg-hover hover:text-ink"
        >
          <GitBranch className="h-3.5 w-3.5 text-skill" />
          <span className="sketchboard-label">Diagram</span>
        </Button>
        <Button variant="plain"
          type="button"
          tooltip="Add group frame" aria-label="Add group frame"
          onClick={() => addQuickCard("group")}
          className="inline-flex items-center gap-1 rounded-md px-2.5 py-1 text-xs text-ink-soft hover:bg-hover hover:text-ink"
        >
          <FolderKanban className="h-3.5 w-3.5 text-ink-muted" />
          <span className="sketchboard-label">Group</span>
        </Button>

        <span className="mx-1 h-4 w-px bg-line" aria-hidden="true" />

        <Button variant="plain"
          type="button"
          aria-label="Zoom out"
          tooltip="Zoom out"
          onClick={() => zoomAroundCenter((z) => z / 1.15)}
          className="grid size-6 shrink-0 place-items-center text-ink-muted hover:bg-hover hover:text-ink"
        >
          <Minus className="h-3.5 w-3.5" />
        </Button>
        <Button variant="plain"
          type="button"
          tooltip="Reset zoom to 100%" aria-label={`${Math.round(zoom * 100)}%, reset zoom to 100%`}
          onClick={() => zoomAroundCenter(() => 1)}
          className="h-6 min-w-10 rounded-md px-1.5 text-center font-mono text-xs text-ink-soft hover:bg-hover"
        >
          {Math.round(zoom * 100)}%
        </Button>
        <Button variant="plain"
          type="button"
          aria-label="Zoom in"
          tooltip="Zoom in"
          onClick={() => zoomAroundCenter((z) => z * 1.15)}
          className="grid size-6 shrink-0 place-items-center text-ink-muted hover:bg-hover hover:text-ink"
        >
          <Plus className="h-3.5 w-3.5" />
        </Button>
        <Button variant="plain"
          type="button"
          aria-label="Fit board"
          tooltip="Fit all cards"
          onClick={() => fitNodes(nodes)}
          className="grid size-6 shrink-0 place-items-center text-ink-muted hover:bg-hover hover:text-ink"
        >
          <Maximize2 className="h-3.5 w-3.5" />
        </Button>
      </div>
      {contextMenu}
    </div>
  );
}
