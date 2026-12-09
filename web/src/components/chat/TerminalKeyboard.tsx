import { Button } from "../common/Button";
import { useState } from "react";
import { ArrowBigUp, Delete } from "lucide-react";
import { interruptKey, terminalKeyLabel, terminalShortcuts, terminalSpecialKeys, type TerminalKey } from "./terminalKeys";

const letterRows = ["qwertyuiop", "asdfghjkl", "zxcvbnm"];
const numberRows = ["1234567890", "-/:;()$&@", ".,?!'\"="];
const symbolRows = ["!@#$%^&*()", "_+{}[]<>|", "~`\\:;=\""];

export function TerminalKeyboard({ os, disabled, sendText, sendKey }: {
  os?: string;
  disabled: boolean;
  sendText: (data: string) => void;
  sendKey: (key: TerminalKey) => void;
}) {
  const [layout, setLayout] = useState<"letters" | "numbers" | "symbols">("letters");
  const [shift, setShift] = useState(false);
  const [control, setControl] = useState(false);
  const [alt, setAlt] = useState(false);
  const rows = layout === "letters" ? letterRows : layout === "numbers" ? numberRows : symbolRows;
  const special = [...terminalSpecialKeys, ...terminalShortcuts(os).slice(1)];

  const clearModifiers = () => { setShift(false); setControl(false); setAlt(false); };

  const type = (value: string) => {
    const character = shift ? value.toUpperCase() : value;
    const code = character.toUpperCase().charCodeAt(0);
    const controlCharacter = character === " " ? "\0" : character === "?" ? "\x7f"
      : code >= 64 && code <= 95 ? String.fromCharCode(code & 31) : character;
    sendText((alt ? "\x1b" : "") + (control ? controlCharacter : character));
    clearModifiers();
  };

  return <section aria-label="In-app terminal keyboard" className="terminal-touch-keyboard shrink-0 border-t border-line bg-panel px-1 py-1.5">
    <div role="group" aria-label="Terminal special keys" className="terminal-special-keys mb-1 flex gap-1 overflow-x-auto pb-0.5">
      <Button variant="plain" type="button" disabled={disabled} className="terminal-key terminal-key-special" aria-pressed={control}
        onClick={() => setControl((value) => !value)}>Ctrl</Button>
      <Button variant="plain" type="button" disabled={disabled} className="terminal-key terminal-key-special" aria-pressed={alt}
        onClick={() => setAlt((value) => !value)}>Alt</Button>
      {[interruptKey, ...special].map((key) => <Button variant="plain" key={key.label} type="button" disabled={disabled}
        className="terminal-key terminal-key-special" aria-label={terminalKeyLabel(key)}
        onClick={() => { sendKey(key); clearModifiers(); }}>{key.label}</Button>)}
    </div>
    <div className="space-y-1">
      {rows.map((row, index) => <div key={row} className={`flex gap-[3px] ${index === 1 && layout === "letters" ? "px-[3%]" : ""}`}>
        {index === 2 && <Button variant="plain" type="button" disabled={disabled} className="terminal-key terminal-key-modifier"
          aria-label={layout === "letters" ? "Shift" : layout === "numbers" ? "More symbols" : "Numbers"}
          aria-pressed={layout === "letters" ? shift : undefined}
          onClick={() => layout === "letters" ? setShift((value) => !value) : setLayout(layout === "numbers" ? "symbols" : "numbers")}>
          {layout === "letters" ? <ArrowBigUp aria-hidden="true" size={17} /> : layout === "numbers" ? "#+=" : "123"}
        </Button>}
        {[...row].map((key) => <Button variant="plain" key={key} type="button" disabled={disabled} className="terminal-key flex-1"
          onClick={() => type(key)}>{shift ? key.toUpperCase() : key}</Button>)}
        {index === 2 && <Button variant="plain" type="button" disabled={disabled} className="terminal-key terminal-key-modifier" aria-label="Backspace"
          onClick={() => { sendText("\x7f"); clearModifiers(); }}><Delete aria-hidden="true" size={15} /></Button>}
      </div>)}
      <div className="flex gap-1">
        <Button variant="plain" type="button" disabled={disabled} className="terminal-key terminal-key-modifier"
          aria-label={layout === "letters" ? "Numbers and symbols" : "Letters"}
          onClick={() => { setLayout(layout === "letters" ? "numbers" : "letters"); setShift(false); }}>
          {layout === "letters" ? "123" : "ABC"}
        </Button>
        <Button variant="plain" type="button" disabled={disabled} className="terminal-key w-10" onClick={() => type("/")}>/</Button>
        <Button variant="plain" type="button" disabled={disabled} className="terminal-key flex-1" onClick={() => type(" ")}>Space</Button>
        <Button variant="plain" type="button" disabled={disabled} className="terminal-key w-10" onClick={() => type("-")}>-</Button>
        <Button variant="plain" type="button" disabled={disabled} className="terminal-key terminal-key-modifier px-2 text-brand-ink"
          onClick={() => { sendText("\r"); clearModifiers(); }}>Enter</Button>
      </div>
    </div>
  </section>;
}
