const reference = /^#sketchboard\/([a-zA-Z0-9_-]+)(?:\/([a-zA-Z0-9_-]+))?$/;

export function sketchboardHref(boardId: string, cardId?: string): string {
  return `#sketchboard/${encodeURIComponent(boardId)}${cardId ? `/${encodeURIComponent(cardId)}` : ""}`;
}

export function parseSketchboardHref(href: string) {
  const match = href.match(reference);
  return match ? { boardId: match[1], focusNodeIds: match[2] ? [match[2]] : [] } : null;
}

export function markdownSketchboardLink(title: string, href: string): string {
  return `[${title.replace(/([\\[\]])/g, "\\$1").replace(/\s+/g, " ")}](${href})`;
}

export function sketchboardTitle(title: string) {
  return title === "Project Whiteboard" || title === "Session Whiteboard"
    ? title.replace("Whiteboard", "Sketchboard") : title;
}
