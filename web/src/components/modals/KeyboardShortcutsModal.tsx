import { IconButton } from "../common/IconButton";
import { Keyboard, X } from "lucide-react";
import { ModalDialog } from "./ModalDialog";

function isApplePlatform(): boolean {
  if (typeof navigator === "undefined") return false;
  const platform = (navigator.platform || navigator.userAgent || "").toLowerCase();
  return platform.includes("mac") || platform.includes("iphone") || platform.includes("ipad");
}

interface ShortcutItem {
  label: string;
  keys: readonly string[];
}

interface ShortcutGroup {
  title: string;
  items: readonly ShortcutItem[];
}

function KeyCombo({ keys }: { keys: readonly string[] }) {
  return (
    <span className="inline-flex shrink-0 items-center gap-1">
      {keys.map((key, index) => (
        <span key={`${key}-${index}`} className="inline-flex items-center gap-1">
          {index > 0 && <span aria-hidden="true" className="text-2xs text-ink-muted">+</span>}
          <kbd className="mh-kbd whitespace-nowrap">{key}</kbd>
        </span>
      ))}
    </span>
  );
}

export function KeyboardShortcutsModal({ onClose }: { onClose: () => void }) {
  const mod = isApplePlatform() ? "⌘" : "Ctrl";
  const desktop = Boolean(window.metaHarnessDesktop);

  const groups: readonly ShortcutGroup[] = [
    {
      title: "Navigation",
      items: [
        { label: "Command palette", keys: [mod, "K"] },
        { label: "Quick open file", keys: [mod, "P"] },
        { label: "Toggle sidebar", keys: [mod, "B"] },
        { label: "Switch tabs", keys: ["Alt", "1–9"] },
        ...(desktop ? [{ label: "Close active tab", keys: [mod, "W"] } as const] : []),
        { label: "Settings", keys: [mod, ","] },
        { label: "Keyboard shortcuts", keys: ["?"] },
      ],
    },
    {
      title: "Chat & composer",
      items: [
        { label: "New chat", keys: desktop ? [mod, "N"] : [mod, "Shift", "N"] },
        { label: "Find in chat", keys: [mod, "F"] },
        { label: "Send message", keys: ["Enter"] },
        { label: "Previous prompt", keys: ["↑ / ↓"] },
        { label: "Approve / deny", keys: ["Alt", "A / R"] },
      ],
    },
    {
      title: "Files & shell",
      items: [
        { label: "Toggle shell", keys: [mod, "`"] },
        { label: "Save edited file", keys: [mod, "S"] },
        { label: "Search terminal", keys: [mod, "Shift", "F"] },
      ],
    },
    {
      title: "Sketchboard",
      items: [
        { label: "Undo", keys: [mod, "Z"] },
        { label: "Redo", keys: [mod, "Shift", "Z"] },
      ],
    },
  ];

  return (
    <ModalDialog
      label="Keyboard shortcuts"
      onClose={onClose}
      className="max-w-2xl overflow-hidden border border-line-strong bg-panel shadow-2xl"
    >
      <header className="flex items-center justify-between gap-3 border-b border-line bg-elevated/40 px-4 py-3">
        <div className="flex items-center gap-2">
          <Keyboard className="h-4 w-4 text-brand-ink" aria-hidden="true" />
          <h2 className="text-sm font-semibold tracking-tight text-ink">Keyboard shortcuts</h2>
        </div>
        <IconButton icon={X} label="Close keyboard shortcuts" onClick={onClose} className="pointer-coarse:min-h-11 pointer-coarse:min-w-11" />
      </header>
      <div role="region" aria-label="Shortcut reference" tabIndex={0}
        className="grid max-h-[70dvh] gap-4 overflow-y-auto p-4 focus-visible:outline-2 focus-visible:-outline-offset-2 focus-visible:outline-brand-ink sm:grid-cols-2">
        {groups.map((group) => (
          <section key={group.title} className="space-y-2">
            <h3 className="text-xs font-semibold text-ink-muted">
              {group.title}
            </h3>
            <dl className="divide-y divide-line overflow-hidden rounded-lg border border-line bg-inset/50">
              {group.items.map((item) => (
                <div key={item.label} className="flex items-center justify-between gap-2 px-3 py-2 text-xs">
                  <dt className="min-w-0 truncate text-ink-soft">{item.label}</dt>
                  <dd><KeyCombo keys={item.keys} /></dd>
                </div>
              ))}
            </dl>
          </section>
        ))}
      </div>
    </ModalDialog>
  );
}
