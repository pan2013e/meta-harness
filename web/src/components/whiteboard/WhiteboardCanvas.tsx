import {
  useCallback,
  useEffect,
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

const GRID = 16;
const snap = (v: number) => Math.round(v / GRID) * GRID;
const clamp = (v: number, min: number, max: number) => Math.min(max, Math.max(min, v));

interface DragState {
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
  sessionId,
  canPromoteToFact,
  members,
  searchQuery,
  highlightedNodeIds,
  focusRequest,
  onMutate,
  onUndo,
  onRedo,
  onOpenFile,
  onDiscussInChat,
  onPromoteToFact,
}: {
  board: WhiteboardDetail;
  sessionId: string | null;
  canPromoteToFact: boolean;
  members: SessionMember[];
  searchQuery: string;
  highlightedNodeIds: string[];
  focusRequest: { boardId: string; nodeIds: string[]; seq: number } | null;
  onMutate: (ops: WhiteboardMutationOp[]) => Promise<void>;
  onUndo: () => void;
  onRedo: () => void;
  onOpenFile: (path: string) => void;
  onDiscussInChat: (node: WhiteboardNode) => void;
  onPromoteToFact: (node: WhiteboardNode) => void;
}) {
  const viewportRef = useRef<HTMLDivElement | null>(null);
  const [pan, setPan] = useState({ x: 32, y: 32 });
  const [zoom, setZoom] = useState(1);
  const [selectedNodeId, setSelectedNodeId] = useState<string | null>(null);
  const [selectedEdgeId, setSelectedEdgeId] = useState<string | null>(null);
  const [editingEdge, setEditingEdge] = useState<{ id: string; label: string; direction: WhiteboardEdgeDirection } | null>(null);
  const [spacePressed, setSpacePressed] = useState(false);

  // Optimistic geometry preview during drag/resize so we never hit the server at 60Hz.
  const [previewNodes, setPreviewNodes] = useState<Record<string, { x: number; y: number; w: number; h: number }>>({});
  const dragRef = useRef<DragState | null>(null);
  const fittedBoardRef = useRef<string | null>(null);
  const handledFocusSeq = useRef<number>(0);

  const nodes = useMemo(() => {
    return board.document.nodes.map((node) => {
      const patch = previewNodes[node.id];
      return patch ? { ...node, ...patch } : node;
    });
  }, [board.document.nodes, previewNodes]);

  const nodeMap = useMemo(() => new Map(nodes.map((n) => [n.id, n])), [nodes]);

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
    if (!rect || targetNodes.length === 0) {
      setPan({ x: 32, y: 32 });
      setZoom(1);
      return;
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
      0.35,
      1.2
    );
    const cx = (minX + maxX) / 2;
    const cy = (minY + maxY) / 2;
    setZoom(nextZoom);
    setPan({
      x: rect.width / 2 - cx * nextZoom,
      y: rect.height / 2 - cy * nextZoom,
    });
  }, []);

  // Auto-fit when opening a board with existing nodes
  useEffect(() => {
    if (fittedBoardRef.current === board.id) return;
    fittedBoardRef.current = board.id;
    setSelectedNodeId(null);
    setSelectedEdgeId(null);
    setEditingEdge(null);
    if (board.document.nodes.length > 0) {
      fitNodes(board.document.nodes);
    } else {
      setPan({ x: 32, y: 32 });
      setZoom(1);
    }
  }, [board.id, board.document.nodes, fitNodes]);

  // Pan & focus requested nodes when clicking chat activity pills
  useEffect(() => {
    if (!focusRequest || focusRequest.boardId !== board.id || focusRequest.seq === handledFocusSeq.current) return;
    handledFocusSeq.current = focusRequest.seq;
    const targets = board.document.nodes.filter((n) => focusRequest.nodeIds.includes(n.id));
    if (targets.length > 0) {
      fitNodes(targets);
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
      const factor = event.deltaY < 0 ? 1.09 : 0.917;
      setZoom((prevZoom) => {
        const nextZoom = clamp(prevZoom * factor, 0.25, 2.0);
        setPan((prevPan) => {
          const wx = (cursorX - prevPan.x) / prevZoom;
          const wy = (cursorY - prevPan.y) / prevZoom;
          return {
            x: cursorX - wx * nextZoom,
            y: cursorY - wy * nextZoom,
          };
        });
        return nextZoom;
      });
    };
    el.addEventListener("wheel", onWheel, { passive: false });
    return () => el.removeEventListener("wheel", onWheel);
  }, []);

  // Keyboard shortcuts
  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.target instanceof HTMLInputElement || event.target instanceof HTMLTextAreaElement ||
          event.target instanceof HTMLSelectElement || (event.target instanceof HTMLElement && event.target.isContentEditable)) {
        return;
      }
      if (event.code === "Space") {
        setSpacePressed(true);
      }
      if ((event.ctrlKey || event.metaKey) && event.key.toLowerCase() === "z") {
        if (viewportRef.current && viewportRef.current.closest("[hidden]")) return;
        event.preventDefault();
        if (event.shiftKey) onRedo();
        else onUndo();
      } else if ((event.ctrlKey || event.metaKey) && event.key.toLowerCase() === "y") {
        if (viewportRef.current && viewportRef.current.closest("[hidden]")) return;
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
    window.addEventListener("keydown", onKeyDown);
    window.addEventListener("keyup", onKeyUp);
    return () => {
      window.removeEventListener("keydown", onKeyDown);
      window.removeEventListener("keyup", onKeyUp);
    };
  }, [onMutate, onRedo, onUndo, selectedEdgeId, selectedNodeId]);

  const handleViewportPointerDown = (event: ReactPointerEvent<HTMLDivElement>) => {
    if (event.button === 1 || spacePressed || event.target === viewportRef.current || (event.target as Element)?.hasAttribute("data-wb-world")) {
      event.preventDefault();
      setSelectedNodeId(null);
      setSelectedEdgeId(null);
      setEditingEdge(null);
      dragRef.current = {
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
    if (event.button !== 0) return;
    if (spacePressed) {
      dragRef.current = {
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
    if (event.button !== 0) return;
    event.preventDefault();
    const origNodes = new Map([[node.id, { x: node.x, y: node.y, w: node.w, h: node.h }]]);
    dragRef.current = {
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
    event.preventDefault();
    const pt = portPoint(node, side);
    dragRef.current = {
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

  const handleViewportPointerMove = (event: ReactPointerEvent<HTMLDivElement>) => {
    const drag = dragRef.current;
    if (!drag) return;
    const dxScreen = event.clientX - drag.startClientX;
    const dyScreen = event.clientY - drag.startClientY;

    if (drag.mode === "pan") {
      setPan({ x: drag.startPanX + dxScreen, y: drag.startPanY + dyScreen });
      return;
    }

    const dxWorld = dxScreen / zoom;
    const dyWorld = dyScreen / zoom;

    if (drag.mode === "node" && drag.origNodes) {
      const next: Record<string, { x: number; y: number; w: number; h: number }> = {};
      for (const [id, orig] of drag.origNodes.entries()) {
        next[id] = { x: snap(orig.x + dxWorld), y: snap(orig.y + dyWorld), w: orig.w, h: orig.h };
      }
      setPreviewNodes(next);
      return;
    }

    if (drag.mode === "resize" && drag.nodeId && drag.origNodes) {
      const orig = drag.origNodes.get(drag.nodeId);
      if (!orig) return;
      setPreviewNodes({
        [drag.nodeId]: {
          x: orig.x,
          y: orig.y,
          w: clamp(snap(orig.w + dxWorld), 192, 1600),
          h: clamp(snap(orig.h + dyWorld), 112, 1600),
        },
      });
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
    if (!drag) return;
    dragRef.current = null;
    if (event.currentTarget.hasPointerCapture(event.pointerId)) {
      event.currentTarget.releasePointerCapture(event.pointerId);
    }

    if (drag.mode === "node" && drag.nodeId && drag.origNodes) {
      const ops: WhiteboardMutationOp[] = [];
      const primaryNode = board.document.nodes.find((n) => n.id === drag.nodeId);
      const primaryPreview = previewNodes[drag.nodeId];
      if (primaryNode && primaryPreview) {
        const moved = Math.abs(primaryPreview.x - primaryNode.x) > 1 || Math.abs(primaryPreview.y - primaryNode.y) > 1;
        if (moved) {
          for (const [id, box] of drag.origNodes.entries()) {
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
      setPreviewNodes({});
      if (ops.length > 0) void onMutate(ops);
      return;
    }

    if (drag.mode === "resize" && drag.nodeId) {
      const box = previewNodes[drag.nodeId];
      const base = board.document.nodes.find((n) => n.id === drag.nodeId);
      setPreviewNodes({});
      if (box && base && (Math.abs(box.w - base.w) > 1 || Math.abs(box.h - base.h) > 1)) {
        void onMutate([{ op: "update_node", id: drag.nodeId, w: box.w, h: box.h }]);
      }
      return;
    }

    if (drag.mode === "connect" && drag.nodeId) {
      const pt = clientToWorld(event.clientX, event.clientY);
      const target = [...nodes]
        .reverse()
        .find((n) => n.id !== drag.nodeId && pt.x >= n.x && pt.x <= n.x + n.w && pt.y >= n.y && pt.y <= n.y + n.h);
      setPreviewNodes({});
      if (target) {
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
  const connectFromNode = connectDrag?.nodeId ? nodeMap.get(connectDrag.nodeId) : undefined;
  const connectStartPt = connectFromNode && connectDrag?.fromSide ? portPoint(connectFromNode, connectDrag.fromSide) : undefined;

  const edgesWithGeom = useMemo(() => {
    return board.document.edges
      .map((edge) => {
        const from = nodeMap.get(edge.from_node_id);
        const to = nodeMap.get(edge.to_node_id);
        if (!from || !to) return null;
        return { edge, ...bestEdgeGeometry(from, to) };
      })
      .filter((item): item is { edge: WhiteboardEdge; path: string; midX: number; midY: number } => item !== null);
  }, [board.document.edges, nodeMap]);

  return (
    <div
      ref={viewportRef}
      role="region"
      aria-label={`${board.title} canvas`}
      onPointerDown={handleViewportPointerDown}
      onPointerMove={handleViewportPointerMove}
      onPointerUp={finishDrag}
      onPointerCancel={finishDrag}
      onDoubleClick={handleCanvasDoubleClick}
      style={{
        backgroundImage: "radial-gradient(circle, var(--mh-line-strong) 1px, transparent 1px)",
        backgroundSize: `${24 * zoom}px ${24 * zoom}px`,
        backgroundPosition: `${pan.x}px ${pan.y}px`,
      }}
      className={`relative min-h-0 flex-1 overflow-hidden bg-inset select-none ${
        spacePressed ? "cursor-grab" : "cursor-default"
      }`}
    >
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
            <marker id="wb-arrow-end" viewBox="0 0 10 10" refX="8.5" refY="5" markerWidth="6.5" markerHeight="6.5" orient="auto-start-reverse">
              <path d="M 0 1.5 L 9 5 L 0 8.5 z" fill="currentColor" />
            </marker>
          </defs>
          {edgesWithGeom.map(({ edge, path }) => {
            const isSelected = selectedEdgeId === edge.id;
            return (
              <g key={edge.id} className={isSelected ? "text-brand-ink" : "text-ink-muted"}>
                <path
                  d={path}
                  fill="none"
                  stroke="currentColor"
                  strokeWidth={isSelected ? 2.6 : 1.9}
                  markerEnd={edge.direction !== "undirected" ? "url(#wb-arrow-end)" : undefined}
                  markerStart={edge.direction === "bidirectional" ? "url(#wb-arrow-end)" : undefined}
                />
                <path
                  d={path}
                  fill="none"
                  stroke="transparent"
                  strokeWidth={14}
                  className="pointer-events-auto cursor-pointer"
                  onPointerDown={(e) => e.stopPropagation()}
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
          if (!edge.label && !isSelected && !isEditing) return null;
          return (
            <div
              key={`lbl_${edge.id}`}
              onPointerDown={(e) => e.stopPropagation()}
              style={{ left: midX, top: midY }}
              className="absolute z-25 -translate-x-1/2 -translate-y-1/2"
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
                    className="w-28 rounded border border-line bg-inset px-1.5 py-0.5 text-[11px] text-ink focus:outline-none focus:ring-1 focus:ring-brand"
                  />
                  <button
                    type="button"
                    title="Cycle arrow direction"
                    onClick={() => {
                      const order: WhiteboardEdgeDirection[] = ["directed", "bidirectional", "undirected"];
                      const next = order[(order.indexOf(editingEdge.direction) + 1) % order.length];
                      setEditingEdge({ ...editingEdge, direction: next });
                      void onMutate([{ op: "update_edge", id: edge.id, direction: next }]);
                    }}
                    className="rounded border border-line p-1 text-ink-soft hover:bg-hover"
                  >
                    {editingEdge.direction === "bidirectional" ? (
                      <ArrowLeftRight className="h-3 w-3" />
                    ) : editingEdge.direction === "directed" ? (
                      <ArrowRight className="h-3 w-3" />
                    ) : (
                      <Minus className="h-3 w-3" />
                    )}
                  </button>
                  <button
                    type="button"
                    title="Delete connection"
                    onClick={() => {
                      setEditingEdge(null);
                      setSelectedEdgeId(null);
                      void onMutate([{ op: "delete_edge", id: edge.id }]);
                    }}
                    className="rounded p-1 text-ink-muted hover:bg-neg-soft hover:text-neg"
                  >
                    <Trash2 className="h-3 w-3" />
                  </button>
                </div>
              ) : (
                <button
                  type="button"
                  onClick={(e) => {
                    e.stopPropagation();
                    setSelectedEdgeId(edge.id);
                    setEditingEdge({ id: edge.id, label: edge.label, direction: edge.direction });
                  }}
                  className={`rounded-full border px-2 py-0.5 text-[10px] font-medium shadow-sm ${
                    isSelected
                      ? "border-brand bg-brand-soft text-brand-ink"
                      : "border-line bg-panel text-ink-soft hover:border-line-strong"
                  }`}
                >
                  {edge.label || "Edit arrow"}
                </button>
              )}
            </div>
          );
        })}

        {/* Cards & Groups */}
        {orderedNodes.map((node) => (
          <WhiteboardCard
            key={node.id}
            node={node}
            selected={selectedNodeId === node.id}
            highlighted={highlightedNodeIds.includes(node.id)}
            dimmed={cleanSearch.length > 0 && !matchesSearch(node)}
            zoom={zoom}
            sessionId={sessionId}
            canPromoteToFact={canPromoteToFact}
            members={members}
            groupChildrenCount={groupChildCounts.get(node.id) ?? 0}
            onSelect={() => {
              setSelectedEdgeId(null);
              setEditingEdge(null);
              setSelectedNodeId(node.id);
            }}
            onStartDrag={(e) => handleStartNodeDrag(node, e)}
            onStartResize={(e) => handleStartResize(node, e)}
            onStartConnect={(side, e) => handleStartConnect(node, side, e)}
            onEndConnect={() => undefined}
            connectingActive={connectDrag !== null}
            onMutate={onMutate}
            onOpenFile={onOpenFile}
            onDiscussInChat={onDiscussInChat}
            onPromoteToFact={onPromoteToFact}
          />
        ))}
      </div>

      {/* Empty Canvas Welcome */}
      {nodes.length === 0 && (
        <div className="pointer-events-none absolute inset-0 flex items-center justify-center p-6">
          <div className="pointer-events-auto max-w-md rounded-2xl border border-line bg-panel/95 p-5 text-center shadow-lg backdrop-blur">
            <h3 className="text-sm font-semibold text-ink">{board.title}</h3>
            <p className="mt-1 text-xs text-ink-muted">
              Sketch architecture, task checklists, code links, and Mermaid diagrams together with your AI harnesses.
            </p>
            <div className="mt-4 flex flex-wrap items-center justify-center gap-2">
              <button
                type="button"
                onClick={() => addQuickCard("note")}
                className="inline-flex items-center gap-1.5 rounded-lg border border-line bg-elevated px-3 py-1.5 text-xs font-medium text-ink hover:bg-hover"
              >
                <StickyNote className="h-3.5 w-3.5 text-brand-ink" /> Add Note
              </button>
              <button
                type="button"
                onClick={() => addQuickCard("checklist")}
                className="inline-flex items-center gap-1.5 rounded-lg border border-line bg-elevated px-3 py-1.5 text-xs font-medium text-ink hover:bg-hover"
              >
                <CheckSquare className="h-3.5 w-3.5 text-pos" /> Add Checklist
              </button>
              <button
                type="button"
                onClick={() => addQuickCard("mermaid")}
                className="inline-flex items-center gap-1.5 rounded-lg border border-line bg-elevated px-3 py-1.5 text-xs font-medium text-ink hover:bg-hover"
              >
                <GitBranch className="h-3.5 w-3.5 text-skill" /> Add Diagram
              </button>
            </div>
            <p className="mt-3 text-[11px] text-ink-muted">
              Tip: Double-click anywhere to drop a card · Drag card ports to draw arrows
            </p>
          </div>
        </div>
      )}

      {/* Floating Bottom Creation & Zoom Dock */}
      <div
        onPointerDown={(e) => e.stopPropagation()}
        className="absolute bottom-3 left-1/2 z-30 flex -translate-x-1/2 items-center gap-1 rounded-full border border-line bg-panel/95 px-2.5 py-1.5 shadow-xl backdrop-blur"
      >
        <button
          type="button"
          title="Add Markdown Note"
          onClick={() => addQuickCard("note")}
          className="inline-flex items-center gap-1 rounded-full px-2.5 py-1 text-xs text-ink-soft hover:bg-hover hover:text-ink"
        >
          <StickyNote className="h-3.5 w-3.5 text-brand-ink" />
          <span className="hidden sm:inline">Note</span>
        </button>
        <button
          type="button"
          title="Add Checklist"
          onClick={() => addQuickCard("checklist")}
          className="inline-flex items-center gap-1 rounded-full px-2.5 py-1 text-xs text-ink-soft hover:bg-hover hover:text-ink"
        >
          <CheckSquare className="h-3.5 w-3.5 text-pos" />
          <span className="hidden sm:inline">Checklist</span>
        </button>
        <button
          type="button"
          title="Add Code Reference"
          onClick={() => addQuickCard("code_ref")}
          className="inline-flex items-center gap-1 rounded-full px-2.5 py-1 text-xs text-ink-soft hover:bg-hover hover:text-ink"
        >
          <FileCode2 className="h-3.5 w-3.5 text-warn" />
          <span className="hidden sm:inline">Code Ref</span>
        </button>
        <button
          type="button"
          title="Add Mermaid Diagram"
          onClick={() => addQuickCard("mermaid")}
          className="inline-flex items-center gap-1 rounded-full px-2.5 py-1 text-xs text-ink-soft hover:bg-hover hover:text-ink"
        >
          <GitBranch className="h-3.5 w-3.5 text-skill" />
          <span className="hidden sm:inline">Mermaid</span>
        </button>
        <button
          type="button"
          title="Add Group Frame"
          onClick={() => addQuickCard("group")}
          className="inline-flex items-center gap-1 rounded-full px-2.5 py-1 text-xs text-ink-soft hover:bg-hover hover:text-ink"
        >
          <FolderKanban className="h-3.5 w-3.5 text-ink-muted" />
          <span className="hidden sm:inline">Group</span>
        </button>

        <span className="mx-1 h-4 w-px bg-line" aria-hidden="true" />

        <button
          type="button"
          aria-label="Zoom out"
          title="Zoom out"
          onClick={() => setZoom((z) => clamp(z * 0.85, 0.25, 2.0))}
          className="rounded-full p-1 text-ink-muted hover:bg-hover hover:text-ink"
        >
          <Minus className="h-3.5 w-3.5" />
        </button>
        <button
          type="button"
          title="Reset zoom to 100%"
          onClick={() => setZoom(1)}
          className="min-w-10 rounded-full px-1.5 py-0.5 text-center font-mono text-[11px] text-ink-soft hover:bg-hover"
        >
          {Math.round(zoom * 100)}%
        </button>
        <button
          type="button"
          aria-label="Zoom in"
          title="Zoom in"
          onClick={() => setZoom((z) => clamp(z * 1.15, 0.25, 2.0))}
          className="rounded-full p-1 text-ink-muted hover:bg-hover hover:text-ink"
        >
          <Plus className="h-3.5 w-3.5" />
        </button>
        <button
          type="button"
          aria-label="Fit board"
          title="Fit all cards"
          onClick={() => fitNodes(nodes)}
          className="rounded-full p-1 text-ink-muted hover:bg-hover hover:text-ink"
        >
          <Maximize2 className="h-3.5 w-3.5" />
        </button>
      </div>
    </div>
  );
}
