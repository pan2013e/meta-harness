import { useEffect, useRef, useState, type ReactNode } from "react";
import { MoreHorizontal, Pencil, Pin, Trash2 } from "lucide-react";
import { api } from "../../api/client";
import { reportInAppError } from "../../inAppNotifications";
import type { EpisodicJob } from "../../types/api";
import { Button } from "../common/Button";
import { IconButton } from "../common/IconButton";
import { Tooltip } from "../common/Tooltip";
import { confirm } from "../common/confirm";
import { contextMenuLocation, useContextMenu } from "../common/ContextMenu";

function displayModule(path: string) {
  const segments = path.replaceAll("\\", "/").split("/");
  const leaf = segments.at(-1) ?? "";
  if (segments.length > 1 && /[.][a-z0-9]+$/i.test(leaf)) segments.pop();
  return segments.join("/");
}

export function MemoryJobCard({ job, sessionLink, onChanged }: {
  job: EpisodicJob;
  sessionLink?: ReactNode;
  onChanged: () => void;
}) {
  const [summaryOpen, setSummaryOpen] = useState(false);
  const [pathsOpen, setPathsOpen] = useState(false);
  const [clipped, setClipped] = useState(false);
  const [draft, setDraft] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);
  const summary = useRef<HTMLParagraphElement>(null);
  const { openMenu, contextMenu } = useContextMenu("Memory entry actions");
  const paths = Array.from(new Set(job.touched_modules));
  const modules = Array.from(new Set(paths.map(displayModule)));
  const summaryText = job.curated_summary || job.task_brief;
  const outcome = job.outcome ? job.outcome.charAt(0).toUpperCase() + job.outcome.slice(1).replaceAll("_", " ") : "";

  useEffect(() => {
    const node = summary.current;
    if (!node || summaryOpen) return;
    const check = () => setClipped(node.scrollHeight > node.clientHeight + 1);
    check();
    if (typeof ResizeObserver === "undefined") return;
    const observer = new ResizeObserver(check);
    observer.observe(node);
    return () => observer.disconnect();
  }, [summaryOpen, summaryText]);

  const remove = async () => {
    if (!await confirm({ title: "Delete this memory entry?",
      body: "This entry will be removed from project memory.", confirmLabel: "Delete entry", tone: "danger" })) return;
    await api.deleteJob(job.id);
    onChanged();
  };
  const save = async () => {
    if (!draft?.trim() || saving) return;
    setSaving(true);
    try {
      await api.editMemorySummary(job, draft);
      setDraft(null);
      onChanged();
    } catch (error) {
      reportInAppError(error);
    } finally {
      setSaving(false);
    }
  };

  return (
    <article className="space-y-2 rounded-lg border border-line bg-panel p-3 sm:p-4">
      <div className="flex items-start gap-2">
        <div className="min-w-0 flex-1">
          <p ref={summary} className={`${summaryOpen ? "" : "line-clamp-2 "}select-text text-sm text-ink`}>
            {summaryText}
          </p>
          {(clipped || summaryOpen) && <Button variant="ghost" size="sm" onClick={() => setSummaryOpen(!summaryOpen)}>
            {summaryOpen ? "Show less" : "Show more"}
          </Button>}
        </div>
        <IconButton size="sm" icon={MoreHorizontal} label="Memory entry options" aria-haspopup="menu"
          onClick={(event) => openMenu(contextMenuLocation(event, event.currentTarget), [
            { label: job.pinned ? "Unpin" : "Pin", icon: Pin,
              action: () => void api.pinJob(job.id, !job.pinned).then(onChanged).catch(reportInAppError) },
            { label: "Edit summary", icon: Pencil, action: () => setDraft(summaryText) },
            { label: "Delete", icon: Trash2, tone: "danger", action: () => void remove().catch(reportInAppError) },
          ])}
        />
      </div>
      {draft !== null && <form className="space-y-2" onSubmit={(event) => { event.preventDefault(); void save(); }}>
        <textarea aria-label="Memory summary" className="mh-input w-full" rows={3} maxLength={2_000}
          value={draft} onChange={event => setDraft(event.currentTarget.value)} />
        <div className="flex justify-end gap-2">
          <Button size="sm" disabled={saving} onClick={() => setDraft(null)}>Cancel</Button>
          <Button size="sm" variant="primary" type="submit" loading={saving} disabled={!draft.trim()}>Save summary</Button>
        </div>
      </form>}
      <div className="flex flex-wrap items-center gap-2 text-xs text-ink-muted">
        <span>@{job.member_handle} · {new Date(job.created_at).toLocaleDateString([], { month: "short", day: "numeric" })}
          {outcome && ` · ${outcome}`}
        </span>
        {sessionLink}
      </div>
      {modules.length > 0 && <div className="flex flex-wrap items-center gap-1">
        {modules.slice(0, 6).map((module) => (
          <Tooltip key={module} text={module} className="min-w-0">
            <span className="max-w-full truncate rounded-md bg-inset px-1.5 font-mono text-2xs text-ink-soft">{module}</span>
          </Tooltip>
        ))}
        {(modules.length > 6 || paths.length !== modules.length) && (
          <Button size="sm" variant="ghost" aria-expanded={pathsOpen} onClick={() => setPathsOpen(!pathsOpen)}>
            {pathsOpen ? "Hide files" : `+${Math.max(1, paths.length - Math.min(modules.length, 6))} files`}
          </Button>
        )}
      </div>}
      {pathsOpen && <ul className="max-h-40 overflow-auto rounded-md bg-inset p-2 text-xs font-mono text-ink-soft">
        {paths.map((path) => <li key={path} className="select-text break-all">{path}</li>)}
      </ul>}
      {contextMenu}
    </article>
  );
}
