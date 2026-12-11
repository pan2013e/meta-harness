import type { OutboundProxyStatus } from "./api/client";

type ClipboardData = { type: "paste"; text: string } | { type: "paste_image"; data: string } | { type: "paste_error"; message: string };

declare global {
  interface Window {
    metaHarnessDesktop?: {
      reconnect: () => Promise<void>;
      installUpdate: (version: string) => Promise<void>;
      readClipboard: (withImages: boolean) => Promise<ClipboardData>;
      setSpellCheck?: (enabled: boolean) => Promise<void>;
      copyText: (text: string) => Promise<void>;
      windowsTitleBar: boolean;
      windowsStore: boolean;
      setTitleBarColors: (color: string, symbolColor: string) => Promise<void>;
      selectProjectFolder: () => Promise<string | null>;
      selectSkillsFolder: () => Promise<string | null>;
      notify: (body: string, sessionId?: string) => Promise<boolean>;
      onWorkspaceAction?: (listener: (action: { type: "navigate"; sessionId: string } | { type: "quick" | "stop" }) => void) => () => void;
      setActivity?: (activeTurns: number, waiting: number) => Promise<void>;
      checkProxy: () => Promise<OutboundProxyStatus>;
      saveProxy: (value: string | null, allowUnreachable?: boolean) => Promise<{ saved: boolean; status: OutboundProxyStatus }>;
    };
  }
}

export function selectionRangeWithin(root: HTMLElement): Range | null {
  const selection = root.ownerDocument.getSelection();
  if (!selection?.rangeCount) return null;
  const range = selection.getRangeAt(0);
  return root.contains(range.startContainer) && root.contains(range.endContainer) ? range : null;
}

export async function copyPlainText(text: string): Promise<void> {
  const desktop = window.metaHarnessDesktop;
  if (desktop?.copyText) return desktop.copyText(text);
  if (navigator.clipboard?.writeText) return navigator.clipboard.writeText(text);
  throw new Error("Could not copy to the clipboard.");
}

export async function readClipboard(withImages: true): Promise<string | File>;
export async function readClipboard(withImages?: false): Promise<string>;
export async function readClipboard(withImages = false): Promise<string | File> {
  const desktop = window.metaHarnessDesktop;
  if (desktop?.readClipboard) {
    const data = await desktop.readClipboard(withImages);
    if (data.type === "paste_error") throw new Error(data.message);
    if (data.type === "paste") return data.text;
    if (!withImages) return "";
    const bytes = Uint8Array.from(atob(data.data), (character) => character.charCodeAt(0));
    return new File([bytes], "Clipboard image.png", { type: "image/png" });
  }

  const clipboard = navigator.clipboard;
  if (withImages && clipboard?.read) {
    const items = await clipboard.read();
    for (const item of items) {
      const type = item.types.find((format) => ["image/png", "image/jpeg", "image/gif", "image/webp"].includes(format));
      if (type) return new File([await item.getType(type)], `Clipboard image.${type.slice(6)}`, { type });
    }
    for (const item of items) {
      if (item.types.includes("text/plain")) return (await item.getType("text/plain")).text();
    }
    return "";
  }
  if (clipboard?.readText) return clipboard.readText();
  throw new Error("Could not read the clipboard.");
}
