import { technicalInput } from "../common/textInput";
import { useEffect, useId, useMemo, useState } from "react";
import { Select } from "../common/FormControls";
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
  const dirId = useId();
  const fromId = useId();
  const toId = useId();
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

  const directionOptions = useMemo(
    () => Object.entries(directions).map(([code, text]) => ({ value: code, label: text })),
    [],
  );
  const nodeOptions = useMemo(
    () => [{ value: "", label: "Choose node" }, ...ids.map((id) => ({ value: id, label: id }))],
    [ids],
  );

  return (
    <ModalDialog
      label="Edit Mermaid diagram"
      onClose={onClose}
      className="max-h-[88dvh] max-w-4xl overflow-y-auto border border-line-strong bg-panel shadow-2xl"
    >
      <div className="grid gap-4 p-4">
        <h2 className="text-sm font-semibold tracking-tight text-ink">Edit diagram</h2>
        <label className="grid gap-1 text-xs font-medium text-ink-soft">
          <span>Diagram title</span>
          <input className="mh-input" value={title} onChange={(event) => onTitle(event.target.value)} />
        </label>
        {direction && (
          <div className="flex flex-wrap items-end gap-2 rounded-lg border border-line bg-elevated/40 p-2.5">
            <div className="grid min-w-36 gap-1 text-xs">
              <label htmlFor={dirId} className="text-xs font-medium text-ink-soft">Direction</label>
              <Select
                id={dirId}
                size="sm"
                value={direction === "TD" ? "TB" : direction}
                options={directionOptions}
                onChange={(next) => onSource(source.replace(flowchart, (_, prefix: string) => prefix + next))}
              />
            </div>
            <label className="grid gap-1 text-xs">
              <span className="text-xs font-medium text-ink-soft">New node label</span>
              <input
                className="mh-input h-7 text-xs"
                value={label}
                onChange={(event) => setLabel(event.target.value)}
                onKeyDown={(event) => { if (event.key === "Enter") add(); }}
              />
            </label>
            <button type="button" className="settings-button h-7" disabled={!label.trim()} onClick={add}>Add node</button>
            <div className="grid min-w-32 gap-1 text-xs">
              <label htmlFor={fromId} className="text-xs font-medium text-ink-soft">From</label>
              <Select id={fromId} size="sm" value={from} options={nodeOptions} onChange={setFrom} />
            </div>
            <div className="grid min-w-32 gap-1 text-xs">
              <label htmlFor={toId} className="text-xs font-medium text-ink-soft">To</label>
              <Select id={toId} size="sm" value={to} options={nodeOptions} onChange={setTo} />
            </div>
            <button
              type="button"
              className="settings-button h-7"
              disabled={!ids.includes(from) || !ids.includes(to)}
              onClick={() => append(`${from} --> ${to}`)}
            >
              Connect
            </button>
          </div>
        )}
        <div className="grid min-h-52 gap-3 md:grid-cols-2">
          <label className="flex min-w-0 flex-col gap-1 text-xs">
            <span className="text-xs font-medium text-ink-soft">Mermaid source</span>
            <textarea {...technicalInput}
              value={source}
              onChange={(event) => onSource(event.target.value)}
              className="mh-textarea min-h-40 flex-1 resize-y p-2 font-mono text-xs"
            />
          </label>
          <div className="min-w-0 space-y-1 text-xs">
            <span className="block text-xs font-medium text-ink-soft">Preview</span>
            <MermaidDiagram code={preview} className="min-h-40" />
          </div>
        </div>
        <div className="dialog-actions flex justify-end gap-2">
          <button type="button" className="settings-button" onClick={onClose}>Cancel</button>
          <button type="button" className="mh-btn-primary" disabled={saving} onClick={() => void save()}>Save diagram</button>
        </div>
      </div>
    </ModalDialog>
  );
}
