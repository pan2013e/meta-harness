import type { WhiteboardNode } from "../../types/api";

export const OVERVIEW_ZOOM = 0.7;
export const EDGE_LABEL_ZOOM = 0.6;

export function overviewCardHeight(node: WhiteboardNode, zoom: number) {
  return node.kind === "group" ? node.h : Math.min(node.h, Math.max(92, 30 / zoom));
}
