import { useEffect, useState } from "react";
import { ModalDialog } from "../modals/ModalDialog";
import { MermaidDiagram } from "./MermaidDiagram";

const directions = { LR: "Left to right", TB: "Top to bottom", RL: "Right to left", BT: "Bottom to top" };
const flowchart = /^(\s*(?:flowchart|graph)\s+)(LR|TB|TD|RL|BT)\b/m;

export function MermaidEditor({ title, source, onTitle, onSource, onSave, onClose }: {
  title: string;
  source: string;
  onTitle: (title: string) => void;
  onSource: (source: string) => void;
  onSave: () => Promise<void>;
  onClose: () => void;
}) {
  const [preview, setPreview] = useState(source);
  const [label, setLabel] = useState("");
  const [from, setFrom] = useState("");
  const [to, setTo] = useState("");
  const [saving, setSaving] = useState(false);
  const direction = source.match(flowchart)?.[2];
  const ids = direction ? [...new Set(
    source.split("\n").filter((line) => !/^\s*(?:%%|flowchart\b|graph\b|classDef\b|style\b)/.test(line))
      .flatMap((line) => [
        ...Array.from(line.matchAll(/\b([a-z][\w-]*)\s*(?=\[|\(|\{|-->)/gi), (match) => match[1]),
        ...Array.from(line.matchAll(/-->\s*(?:\|[^|]*\|\s*)?([a-z][\w-]*)/gi), (match) => match[1]),
      ]),
  )] : [];

  useEffect(() => {
    const timer = window.setTimeout(() => setPreview(source), 180);
    return () => window.clearTimeout(timer);
  }, [source]);

  const append = (line: string) => onSource(`${source.trimEnd()}\n  ${line}`);
  const add = () => {
    const name = label.trim();
    if (!name) return;
    const prefix = `step_${name.toLowerCase().replace(/[^a-z0-9]+/g, "_").slice(0, 40) || "node"}`;
    let id = prefix;
    for (let suffix = 2; ids.includes(id); suffix++) id = `${prefix}_${suffix}`;
    append(`${id}["${name.replace(/["\r\n]/g, " ")}"]`);
    setLabel("");
  };
  const save = async () => {
    setSaving(true);
    try { await onSave(); } finally { setSaving(false); }
  };
  const field = "rounded-md border border-line bg-inset px-2 py-1.5 text-sm";
  return (
    <ModalDialog label="Edit Mermaid diagram" onClose={onClose}
      className="max-h-[88dvh] max-w-4xl overflow-y-auto rounded-2xl border border-line bg-panel shadow-2xl">
      <div className="grid gap-4 p-4">
        <h2 className="font-semibold">Edit diagram</h2>
        <label className="grid gap-1 text-xs">Diagram title
          <input className={field} value={title} onChange={(event) => onTitle(event.target.value)} />
        </label>
        {direction && (
          <div className="flex flex-wrap items-end gap-2 rounded-xl border border-line p-2">
            <label className="grid gap-1 text-xs">Direction
              <select className={field} value={direction === "TD" ? "TB" : direction}
                onChange={(event) => onSource(source.replace(flowchart, (_, prefix: string) => prefix + event.target.value))}>
                {Object.entries(directions).map(([code, text]) => <option key={code} value={code}>{text}</option>)}
              </select>
            </label>
            <label className="grid gap-1 text-xs">New node label
              <input className={field} value={label} onChange={(event) => setLabel(event.target.value)}
                onKeyDown={(event) => { if (event.key === "Enter") add(); }} />
            </label>
            <button type="button" className="settings-button" disabled={!label.trim()} onClick={add}>Add node</button>
            <label className="grid gap-1 text-xs">From
              <select className={field} value={from} onChange={(event) => setFrom(event.target.value)}>
                <option value="">Choose node</option>
                {ids.map((id) => <option key={id}>{id}</option>)}
              </select>
            </label>
            <label className="grid gap-1 text-xs">To
              <select className={field} value={to} onChange={(event) => setTo(event.target.value)}>
                <option value="">Choose node</option>
                {ids.map((id) => <option key={id}>{id}</option>)}
              </select>
            </label>
            <button type="button" className="settings-button" disabled={!ids.includes(from) || !ids.includes(to)}
              onClick={() => append(`${from} --> ${to}`)}>Connect</button>
          </div>
        )}
        <div className="grid min-h-52 gap-3 md:grid-cols-2">
          <label className="flex min-w-0 flex-col gap-1 text-xs">Mermaid source
            <textarea value={source} onChange={(event) => onSource(event.target.value)}
              className="min-h-40 flex-1 resize-y rounded-lg border border-line bg-inset p-2 font-mono text-xs" />
          </label>
          <div className="min-w-0 space-y-1 text-xs">Preview
            <MermaidDiagram code={preview} className="min-h-40" />
          </div>
        </div>
        <div className="flex justify-end gap-2">
          <button type="button" className="settings-button" onClick={onClose}>Cancel</button>
          <button type="button" className="rounded-md bg-brand px-3 py-1.5 text-sm text-white"
            disabled={saving} onClick={() => void save()}>Save diagram</button>
        </div>
      </div>
    </ModalDialog>
  );
}
