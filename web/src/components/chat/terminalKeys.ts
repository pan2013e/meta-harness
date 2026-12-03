export interface TerminalKey {
  label: string;
  action: string;
  data: string;
  applicationData?: string;
}

export const interruptKey: TerminalKey = { label: "Ctrl+C", action: "Interrupt", data: "\x03" };

const common = [
  interruptKey,
  { label: "Ctrl+R", action: "Search history", data: "\x12" },
  { label: "Ctrl+L", action: "Clear screen", data: "\x0c" },
];

export function terminalShortcuts(os?: string): TerminalKey[] {
  if (os === "windows") return [...common,
    { label: "Ctrl+←", action: "Previous word", data: "\x1b[1;5D" },
    { label: "Ctrl+→", action: "Next word", data: "\x1b[1;5C" },
    { label: "Shift+Tab", action: "Previous completion", data: "\x1b[Z" },
    { label: "Ctrl+Z", action: "Undo in PowerShell", data: "\x1a" },
  ];
  if (os === "linux" || os === "macos") return [...common,
    { label: "Ctrl+A", action: "Start of line", data: "\x01" },
    { label: "Ctrl+E", action: "End of line", data: "\x05" },
    { label: os === "macos" ? "Option+←" : "Alt+B", action: "Previous word", data: "\x1bb" },
    { label: os === "macos" ? "Option+→" : "Alt+F", action: "Next word", data: "\x1bf" },
    { label: "Ctrl+D", action: "Send end of input", data: "\x04" },
    { label: "Ctrl+Z", action: "Suspend foreground process", data: "\x1a" },
  ];
  return common;
}

export const terminalSpecialKeys: TerminalKey[] = [
  { label: "Esc", action: "Escape", data: "\x1b" },
  { label: "Tab", action: "Tab", data: "\t" },
  { label: "←", action: "Left arrow", data: "\x1b[D", applicationData: "\x1bOD" },
  { label: "↑", action: "Up arrow", data: "\x1b[A", applicationData: "\x1bOA" },
  { label: "↓", action: "Down arrow", data: "\x1b[B", applicationData: "\x1bOB" },
  { label: "→", action: "Right arrow", data: "\x1b[C", applicationData: "\x1bOC" },
  { label: "Home", action: "Home", data: "\x1b[H", applicationData: "\x1bOH" },
  { label: "End", action: "End", data: "\x1b[F", applicationData: "\x1bOF" },
  { label: "Del", action: "Delete", data: "\x1b[3~" },
];

export function terminalKeyLabel(key: TerminalKey) {
  return key.label === key.action ? key.label : `${key.label} · ${key.action}`;
}
