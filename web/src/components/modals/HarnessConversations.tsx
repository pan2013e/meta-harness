import { Archive, HardDrive, Lock, Trash2, X } from "lucide-react";
import { useEffect, useState } from "react";
import { api } from "../../api/client";
import { useAppStore } from "../../store/useAppStore";
import type { HarnessConversation, HarnessConversationPage } from "../../types/api";
import { Badge } from "../common/Badge";
import { Button } from "../common/Button";
import { confirm } from "../common/confirm";
import { EmptyState } from "../common/EmptyState";
import { Checkbox, Switch } from "../common/FormControls";
import { LoadingRows } from "../common/LoadingRows";
import { IconButton } from "../common/IconButton";
import { Tooltip } from "../common/Tooltip";
import { ModalDialog } from "./ModalDialog";

const categories = {
  active: "In active chats", archived: "In archived chats", orphan: "Orphaned", ephemeral: "One-off", external: "Outside Meta-Harness",
} satisfies Record<HarnessConversation["kind"], string>;

function sizeLabel(bytes: number) {
  const units = ["B", "KB", "MB", "GB"];
  const scale = Math.min(units.length - 1, Math.floor(Math.log(Math.max(1, bytes)) / Math.log(1024)));
  return `${Math.round(bytes / 1024 ** scale * 10) / 10} ${units[scale]}`;
}

export function HarnessConversations({ adapter, name, openInitially = false, showName = false, onCloseManager }: {
  adapter: string; name: string; openInitially?: boolean; showName?: boolean; onCloseManager?: () => void;
}) {
  const [open, setOpen] = useState(openInitially);
  const [showExternal, setShowExternal] = useState(false);
  const [page, setPage] = useState<HarnessConversationPage>();
  const [filter, setFilter] = useState<HarnessConversation["kind"]>();
  const [selection, setSelection] = useState<string[]>([]);
  const [error, setError] = useState("");
  const [feedback, setFeedback] = useState("");
  const [busy, setBusy] = useState(false);
  const [revision, setRevision] = useState(0);

  useEffect(() => {
    if (!open) return;
    const ctrl = new AbortController();
    void api.harnessConversations(adapter, showExternal, undefined, ctrl.signal).then(value => {
      if (!ctrl.signal.aborted) setPage(value);
    }).catch(error => { if (!ctrl.signal.aborted) setError(String(error)); });
    return () => ctrl.abort();
  }, [adapter, open, revision, showExternal]);

  useEffect(() => {
    if (!showName) return;
    const controller = new AbortController();
    void api.harnessConversations(adapter, false, undefined, controller.signal).then(value => {
      if (!controller.signal.aborted) setPage(value);
    }).catch(error => { if (!controller.signal.aborted) setError(String(error)); });
    return () => controller.abort();
  }, [adapter, showName]);

  const cleanable = page?.conversations.filter(row => row.kind === "orphan" || row.kind === "ephemeral") ?? [];
  const count = page ? Object.values(page.counts).reduce((total, count) => total + count, 0) : 0;
  const openManager = () => { setError(""); setOpen(true); };
  const loadMore = async () => {
    if (!page?.next_cursor) return;
    setBusy(true);
    try {
      const next = await api.harnessConversations(adapter, showExternal, page.next_cursor);
      const rows = [...new Map([...page.conversations, ...next.conversations].map(row => [row.id, row])).values()];
      const counts: HarnessConversationPage["counts"] = {};
      for (const row of rows) counts[row.kind] = (counts[row.kind] ?? 0) + 1;
      setPage({ ...next, conversations: rows, counts, total_size: rows.reduce((total, row) => total + (row.size ?? 0), 0) });
    } catch (error) { setError(String(error)); }
    finally { setBusy(false); }
  };
  const manage = async (action: "archive" | "delete", rows: HarnessConversation[]) => {
    if (!rows.length || busy) return;
    if (action === "delete") {
      const bytes = rows.reduce((total, row) => total + (row.size ?? 0), 0);
      const approved = await confirm({ title: `Delete ${rows.length} ${rows.length === 1 ? "conversation" : "conversations"}?`,
        body: bytes ? `This frees approximately ${sizeLabel(bytes)}. Deletion is permanent.` : "This permanently removes the selected harness conversation history.",
        details: [...new Set(rows.flatMap(row => row.chat_title ? [row.chat_title] : []))], tone: "danger", confirmLabel: "Delete conversations" });
      if (!approved) return;
    }
    setBusy(true);
    setError("");
    try {
      const results = [];
      for (let index = 0; index < rows.length; index += 100) {
        const batch = await api.manageHarnessConversations(adapter, action, rows.slice(index, index + 100).map(row => row.id));
        results.push(...batch.results);
      }
      const done = results.filter(result => result.status === "done").length;
      const queued = results.filter(result => result.status === "queued").length;
      setFeedback(`${done} ${action === "delete" ? "deleted" : "archived"} · ${queued} queued for retry · ${results.length - done - queued} skipped`);
      setSelection([]);
      setRevision(value => value + 1);
    } catch (error) { setError(String(error)); }
    finally { setBusy(false); }
  };

  const rows = (page?.conversations ?? []).filter(row => !filter || row.kind === filter);
  const selected = (page?.conversations ?? []).filter(row => selection.includes(row.id));
  const setRetention = async (change: Partial<HarnessConversationPage["retention"]>) => {
    if (!page) return;
    try {
      const retention = await api.saveHarnessConversationRetention(adapter, { ...page.retention, ...change });
      setPage(current => current && ({ ...current, retention }));
    } catch (error) { setError(String(error)); }
  };
  return <>
    <div className="flex min-w-0 flex-wrap items-center justify-between gap-2 text-sm">
      <span>{showName ? name : "Conversations"} {page && `· ${count} · ${page.total_size ? sizeLabel(page.total_size) : "—"} · ${cleanable.length} can be cleaned up`}</span>
      <Button size="sm" icon={HardDrive} aria-label={`Manage ${name} conversations`} onClick={openManager}>Manage</Button>
    </div>
    {open && <ModalDialog label={`${name} conversations and storage`} onClose={() => { setOpen(false); onCloseManager?.(); }}
      presentation="mobile-sheet" className="flex max-w-3xl flex-col overflow-hidden rounded-xl border border-line-strong bg-panel shadow-xl max-sm:h-[90dvh]">
      <header className="flex items-center justify-between gap-2 border-b border-line p-4">
        <h2 className="text-lg font-semibold">{name} conversations</h2>
        <div className="dialog-actions"><IconButton icon={X} label="Close" onClick={() => { setOpen(false); onCloseManager?.(); }} /></div>
      </header>
      <div className="min-h-0 flex-1 space-y-4 overflow-auto p-4">
        {page && <div className="flex items-start justify-between gap-2 text-sm">
          <div><p>Automatically clean up one-off conversations</p>
            <p className="text-xs text-ink-muted">Retry any one-off conversations still present after one day.</p></div>
          <Switch ariaLabel="Automatically clean up one-off conversations" checked={page.retention.one_off}
            onChange={value => void setRetention({ one_off: value })} />
        </div>}
        {page && <div className="flex items-start justify-between gap-2 text-sm">
          <div><p>Automatically clean up orphaned conversations</p>
            <p className="text-xs text-ink-muted">Delete recorded orphaned conversations after 30 days.</p></div>
          <Switch ariaLabel="Automatically clean up orphaned conversations" checked={page.retention.orphaned ?? false}
            onChange={value => void setRetention({ orphaned: value })} />
        </div>}
        {page?.default_profile && <div className="flex items-center justify-between gap-2 text-sm">
          Show conversations from outside Meta-Harness
          <Switch ariaLabel="Show conversations from outside Meta-Harness" checked={showExternal} onChange={setShowExternal} />
        </div>}
        {page && <div className="flex flex-wrap gap-2" role="group" aria-label="Filter conversations">
          <Button size="sm" aria-pressed={!filter} onClick={() => setFilter(undefined)}>All ({count})</Button>
          {Object.entries(categories).filter(([kind]) => kind !== "external" || showExternal).map(([kind, label]) => {
            const category = kind as HarnessConversation["kind"];
            return <Button size="sm" key={kind} aria-pressed={filter === kind} onClick={() => setFilter(category)}>{label} ({page.counts[category] ?? 0})</Button>;
          })}
        </div>}
        {error && <p role="alert" className="text-sm text-neg">{error}</p>}
        {feedback && <p role="status" className="text-sm text-ink-soft">{feedback}</p>}
        {!page ? <LoadingRows label="Loading conversations" /> : rows.length === 0 ?
          <EmptyState icon={HardDrive} title="No conversations yet" hint="Conversations in this category appear here." /> :
          <ul className="divide-y divide-line rounded-lg border border-line">
            {rows.map(row => <li key={row.id} className="grid grid-cols-[auto_minmax(0,1fr)_auto] items-center gap-2 p-3 text-sm">
              {row.kind === "external" ? <Lock size={16} aria-label="Protected conversation" /> :
                <Checkbox ariaLabel={`Select ${row.title}`} checked={selection.includes(row.id)}
                  onChange={checked => setSelection(ids => checked ? [...ids, row.id] : ids.filter(id => id !== row.id))} />}
              <div className="min-w-0">
                <Tooltip text={row.title}><span className="truncate">{row.title}</span></Tooltip>
                {row.session_id && <Button variant="ghost" size="sm" onClick={() => {
                  void useAppStore.getState().selectSession(row.session_id!);
                  useAppStore.getState().setSettingsOpen(false);
                }}>{row.chat_title ?? "Open chat"}</Button>}
                {row.error && <p className="text-xs text-neg">{row.error}</p>}
              </div>
              <div className="grid justify-items-end gap-1 text-xs text-ink-muted">
                <Badge>{categories[row.kind]}</Badge>
                <span className="whitespace-nowrap tabular-nums">{row.updated_at ? new Date(row.updated_at).toLocaleDateString() : "—"} · {row.size == null ? "—" : sizeLabel(row.size)}</span>
              </div>
            </li>)}
          </ul>}
        {page?.next_cursor && <Button disabled={busy} onClick={() => void loadMore()}>Load more</Button>}
      </div>
      <footer className="dialog-actions flex shrink-0 flex-wrap items-center gap-2 border-t border-line bg-panel p-3">
        {selected.length ? <>
          <span className="text-sm">{selected.length} selected</span>
          {page?.can_archive && <Button icon={Archive} disabled={busy} onClick={() => void manage("archive", selected)}>Archive</Button>}
          <Button icon={Trash2} variant="danger" disabled={busy} onClick={() => void manage("delete", selected)}>Delete</Button>
          <Button variant="ghost" onClick={() => setSelection([])}>Clear</Button>
        </> : <Button variant="primary" className="ms-auto h-auto min-h-10 max-w-full whitespace-normal text-left" disabled={busy || !cleanable.length} onClick={() => void manage("delete", cleanable)}>
          Clean up orphaned and one-off ({cleanable.length})
        </Button>}
      </footer>
    </ModalDialog>}
  </>;
}
