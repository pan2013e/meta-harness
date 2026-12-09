import { Badge } from "../common/Badge";
import { Button } from "../common/Button";
import { useEffect, useRef, useState } from "react";
import { ChevronsUpDown, CircleUserRound, LogOut, Settings2 } from "lucide-react";
import { useShallow } from "zustand/react/shallow";
import { api } from "../../api/client";
import { reportInAppError } from "../../inAppNotifications";
import { chatAdapterAvailable, useAppStore } from "../../store/useAppStore";
import { QuotaSnapshotSummary } from "../common/Badges";

export function WorkspaceMenu() {
  const { quotas, probes, adapters, remote, settings, refreshHarnessProbes } = useAppStore(useShallow(s => ({
    quotas: s.quotas, probes: s.probes, adapters: s.adapters, remote: s.remoteAccess, settings: s.setSettingsOpen,
    refreshHarnessProbes: s.refreshHarnessProbes,
  })));
  const [open, setOpen] = useState(false);
  const [busy, setBusy] = useState(false);
  const root = useRef<HTMLDivElement>(null);
  const trigger = useRef<HTMLButtonElement>(null);
  const firstAction = useRef<HTMLButtonElement>(null);
  useEffect(() => {
    if (!open) return;
    if (remote) void refreshHarnessProbes().catch(() => undefined);
    firstAction.current?.focus({ preventScroll: true });
    const outside = (event: PointerEvent) => {
      if (event.target instanceof Node && !root.current?.contains(event.target)) setOpen(false);
    };
    document.addEventListener("pointerdown", outside);
    return () => document.removeEventListener("pointerdown", outside);
  }, [open, remote, refreshHarnessProbes]);
  const rows = Object.values(quotas).filter(q => (!remote && q.source !== "unavailable") ||
    probes.some(p => p.adapter_id === q.adapter_id && chatAdapterAvailable(p, remote)));
  return <div ref={root} className="relative shrink-0 border-t border-line p-2" onKeyDown={e => {
    if (open && e.key === "Escape") {
      e.preventDefault(); e.stopPropagation(); setOpen(false); trigger.current?.focus();
    }
  }} onBlur={e => { if (e.relatedTarget && !e.currentTarget.contains(e.relatedTarget)) setOpen(false); }}>
    {open && <div role="dialog" aria-label="Usage and settings menu" className="workspace-menu absolute inset-x-2 bottom-full z-40 mb-1 flex flex-col overflow-hidden rounded-menu border border-line-strong bg-panel p-1.5 shadow-xl">
      <div className="min-h-0 space-y-3 overflow-auto overscroll-contain border-b border-line px-2.5 py-2.5">
        <h2 className="text-xs font-semibold text-ink-soft">Subscription usage</h2>
        {rows.length ? rows.map(q => <div key={q.adapter_id}>
          <p className="mb-1 flex flex-wrap items-baseline justify-between gap-2 text-sm font-medium">
            {adapters[q.adapter_id]?.display_name ?? probes.find(p => p.adapter_id === q.adapter_id)?.display_name ?? q.adapter_id}
            {q.plan_label && !/\baccount$/i.test(q.plan_label) && <Badge>{q.plan_label}</Badge>}
          </p>
          {q.plan_label && /\baccount$/i.test(q.plan_label) && <p className="mb-1 text-xs text-ink-muted">{q.plan_label}</p>}
          <QuotaSnapshotSummary compact quota={q} />
        </div>) : <p className="text-xs text-ink-muted">No usage reported yet.</p>}
        {rows.length > 0 && <p className="text-xs text-ink-muted">Shows what’s left in each window</p>}
      </div>
      <Button ref={firstAction} variant="ghost" icon={Settings2} className="justify-start"
        onClick={() => { setOpen(false); settings(true); }}>Settings</Button>
      {remote && <div className="border-t border-line pt-1">
        <Button variant="ghost" icon={LogOut} loading={busy} className="w-full justify-start hover:text-neg"
          onClick={() => {
            setBusy(true); void api.logout().then(() => window.location.reload()).catch(e => { reportInAppError(e); setBusy(false); });
          }}>Log out</Button>
      </div>}
    </div>}
    <Button variant="plain" ref={trigger} aria-label="Usage and settings" aria-haspopup="dialog" aria-expanded={open} onClick={() => setOpen(v => !v)}
      className="flex w-full items-center gap-2.5 rounded-md px-2 py-1.5 text-left transition-colors hover:bg-hover aria-expanded:bg-hover">
      <CircleUserRound size={24} className="shrink-0 text-brand-ink" />
      <span className="flex-1 text-sm font-medium">Usage and settings</span>
      <ChevronsUpDown size={14} className="text-ink-muted" />
    </Button>
  </div>;
}
