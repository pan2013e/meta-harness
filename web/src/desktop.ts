import type { OutboundProxyStatus } from "./api/client";

type TextMenuAction = { type: "quote" } | { type: "paste"; text: string } | { type: "paste_image"; data: string } | { type: "paste_error"; message: string } | null;

declare global {
  interface Window {
    metaHarnessDesktop?: {
      installUpdate: (version: string) => Promise<void>;
      textMenu: (kind: "message" | "composer" | "terminal", selection: string, canPaste: boolean) => Promise<TextMenuAction>;
      copyText: (text: string) => Promise<void>;
      windowsTitleBar: boolean;
      windowsStore: boolean;
      setTitleBarColors: (color: string, symbolColor: string) => Promise<void>;
      selectProjectFolder: () => Promise<string | null>;
      notify: (body: string) => Promise<boolean>;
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
  await (window.metaHarnessDesktop?.copyText?.(text) ?? navigator.clipboard.writeText(text));
}
