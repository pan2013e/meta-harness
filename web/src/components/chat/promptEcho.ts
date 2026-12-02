import type { Terminal } from "@xterm/xterm";

// The PTY receives every keystroke immediately. The overlay contains only the printable
// suffix awaiting echo and never writes into xterm's authoritative scrollback.
export class PromptEcho {
  private ready = false;
  private pending = "";
  private acknowledged = 0;
  private generation = 0;
  private timer?: number;
  private overlay: HTMLSpanElement;

  constructor(private term: Terminal, private screen: HTMLElement) {
    this.overlay = document.createElement("span");
    this.overlay.className = "terminal-prediction";
    this.overlay.setAttribute("aria-hidden", "true");
    this.overlay.hidden = true;
    screen.append(this.overlay);
  }

  prompt() { this.reset(); this.ready = true; }

  input(data: string) {
    if (!this.ready) return;
    const b = this.term.buffer.active;
    if (b.type !== "normal" || b.baseY !== b.viewportY) {
      this.reset();
      return;
    }
    if (!/^[ -~]$/.test(data) || b.cursorX + this.pending.length + 1 >= this.term.cols) {
      // Keep already displayed characters until the echo arrives, including after Enter.
      this.ready = false;
      return;
    }
    this.pending += data;
    window.clearTimeout(this.timer);
    this.timer = window.setTimeout(() => this.reset(), 3000);
    this.paint();
  }

  receive(data: string) {
    // Bash may turn on bracketed paste immediately after painting the prompt.
    if (data === "\x1b[?2004h") return;
    if (!data || !this.pending || !this.pending.slice(this.acknowledged).startsWith(data)) {
      this.reset();
      return;
    }
    this.acknowledged += data.length;
    const generation = this.generation;
    return () => {
      if (generation !== this.generation) return;
      this.pending = this.pending.slice(data.length);
      this.acknowledged -= data.length;
      if (!this.pending) window.clearTimeout(this.timer);
      this.paint();
    };
  }

  private paint() {
    const { cursorX, cursorY } = this.term.buffer.active;
    this.overlay.hidden = !this.pending;
    if (!this.pending) { this.overlay.textContent = ""; return; }
    const w = this.screen.clientWidth / this.term.cols, h = this.screen.clientHeight / this.term.rows;
    this.overlay.style.left = cursorX * w + "px";
    this.overlay.style.top = cursorY * h + "px";
    this.overlay.style.height = this.overlay.style.lineHeight = h + "px";
    this.overlay.style.backgroundColor = this.term.options.theme?.background ?? "";
    this.overlay.style.color = this.term.options.theme?.foreground ?? "";
    this.overlay.style.fontFamily = this.term.options.fontFamily ?? "monospace";
    this.overlay.style.fontSize = this.term.options.fontSize + "px";
    this.overlay.textContent = this.pending;
  }

  reset() {
    this.generation++; this.ready = false; this.pending = ""; this.acknowledged = 0;
    this.overlay.hidden = true; this.overlay.textContent = "";
    window.clearTimeout(this.timer);
  }

  dispose() { this.reset(); this.overlay.remove(); }
}
