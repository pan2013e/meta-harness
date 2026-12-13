import { InboxMenuItem } from "../common/InboxMenuItem";
import { Badge } from "../common/Badge";
import { Button } from "../common/Button";
import { useEffect, useRef, useState } from "react";
import { ChevronsUpDown, CircleUserRound, LogOut, Settings2 } from "lucide-react";
import { useShallow } from "zustand/react/shallow";
import { api } from "../../api/client";
import { reportInAppError } from "../../inAppNotifications";
import { chatAdapterAvailable, useAppStore } from "../../store/useAppStore";
import { QuotaSnapshotSummary } from "../common/Badges";

export function WorkspaceMenu({ onNavigate }: { onNavigate?: () => void }) {
  const waiting = useAppStore(state => state.inboxWaiting);
  const { quotas, probes, adapters, remote, settings, refreshHarnessProbes } = useAppStore(useShallow(s => ({
    quotas: s.quotas, probes: s.probes, adapters: s.adapters, remote: s.remoteAccess, settings: s.setSettingsOpen,
    refreshHarnessProbes: s.refreshHarnessProbes,
  })));
  const [open, setOpen] = useState(false);
  const [busy, setBusy] = useState(false);
  const root = useRef<HTMLDivElement>(null);
  const trigger = useRef<HTMLButtonElement>(null);
  const keyboardOpening = useRef(false);
  const firstAction = useRef<HTMLButtonElement>(null);
  useEffect(() => {
    if (!open) return;
    if (remote) void refreshHarnessProbes().catch(() => undefined);
    if (keyboardOpening.current) firstAction.current?.focus({ preventScroll: true });
    const outside = (event: PointerEvent) => {
      if (event.target instanceof Node && !root.current?.contains(event.target)) setOpen(false);
    };
    const onEscape = (event: KeyboardEvent) => {
      if (event.key !== "Escape" || event.defaultPrevented) return;
      if (event.target instanceof Element && event.target.closest("dialog[open]")) return;
      event.preventDefault();
      event.stopPropagation();
      setOpen(false);
      trigger.current?.focus();
    };
    document.addEventListener("pointerdown", outside);
    document.addEventListener("keydown", onEscape);
    return () => {
      document.removeEventListener("pointerdown", outside);
      document.removeEventListener("keydown", onEscape);
    };
  }, [open, remote, refreshHarnessProbes]);
  const rows = Object.values(quotas).filter(q => (!remote && q.source !== "unavailable") ||
    probes.some(p => p.adapter_id === q.adapter_id && chatAdapterAvailable(p, remote)));
  return <div ref={root} className="relative shrink-0 border-t border-line p-2"
    onBlur={e => { if (e.relatedTarget && !e.currentTarget.contains(e.relatedTarget)) setOpen(false); }}>
    {open && <div role="dialog" aria-label="Usage and settings menu" className="workspace-menu absolute bottom-full left-2 w-[calc(100%-1rem)] min-w-72 z-40 mb-1 flex flex-col overflow-hidden rounded-menu border border-line-strong bg-panel shadow-xl">
      <div tabIndex={0} aria-label="Subscription usage" className="min-h-0 space-y-4 overflow-y-auto overscroll-contain p-3 pb-4 focus-visible:outline-2 focus-visible:-outline-offset-2 focus-visible:outline-brand-ink">
        <h2 className="text-xs font-semibold text-ink-soft">Subscription usage</h2>
        {rows.length ? rows.map(q => <div key={q.adapter_id}>
          <p className="mb-1 flex flex-wrap items-baseline justify-between gap-2 text-sm font-semibold">
            {adapters[q.adapter_id]?.display_name ?? probes.find(p => p.adapter_id === q.adapter_id)?.display_name ?? q.adapter_id}
            {q.plan_label && !/\baccount$/i.test(q.plan_label) && <Badge>{q.plan_label}</Badge>}
          </p>
          <QuotaSnapshotSummary compact quota={q} />
        </div>) : <p className="text-xs text-ink-muted">No usage reported yet.</p>}
      </div>
      <footer className="grid shrink-0 gap-1 border-t border-line p-1.5">
        <Button ref={firstAction} variant="ghost" icon={Settings2} className="justify-start"
          onClick={() => { setOpen(false); settings(true); }}>Settings</Button>
        <InboxMenuItem onOpen={() => { setOpen(false); onNavigate?.(); }} />
        {remote && <Button variant="ghost" icon={LogOut} loading={busy} className="w-full justify-start hover:text-neg"
            onClick={() => {
              setBusy(true); void api.logout().then(() => window.location.reload()).catch(e => { reportInAppError(e); setBusy(false); });
            }}>Log out</Button>}
      </footer>
    </div>}
    <Button variant="plain" ref={trigger} aria-label="Usage and settings" aria-description={waiting ? `${waiting} waiting in Inbox` : undefined} aria-haspopup="dialog" aria-expanded={open} onClick={(event) => { keyboardOpening.current = event.detail === 0; setOpen(v => !v); }}
      className="flex w-full items-center gap-2.5 rounded-md px-2 py-1.5 text-left transition-colors hover:bg-hover aria-expanded:bg-hover">
      <CircleUserRound size={24} className="shrink-0 text-brand-ink" />
      <span className="flex-1 text-sm font-medium">Usage and settings</span>
      {waiting > 0 && <span aria-hidden="true" className="size-1.5 shrink-0 rounded-full bg-brand" />}
      <ChevronsUpDown size={14} className="text-ink-muted" />
    </Button>
  </div>;
}
