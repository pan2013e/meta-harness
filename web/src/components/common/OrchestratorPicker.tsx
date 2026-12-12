import { Check, ChevronDown, Crown } from "lucide-react";
import { useState } from "react";
import { api } from "../../api/client";
import { reportInAppError } from "../../inAppNotifications";
import { chatAdapterAvailable, composerDraftKey, useAppStore } from "../../store/useAppStore";
import { Button } from "./Button";
import { useContextMenu } from "./ContextMenu";

export function OrchestratorPicker({ className = "" }: { className?: string }) {
  const session = useAppStore(s => s.activeSession);
  const members = useAppStore(s => s.members);
  const probes = useAppStore(s => s.probes);
  const remote = useAppStore(s => s.remoteAccess);
  const personas = useAppStore(s => s.globalPersonas);
  const key = useAppStore(s => composerDraftKey(undefined, s.activeProjectId));
  const draft = useAppStore(s => s.composerDrafts[key]);
  const [saving, setSaving] = useState(false);
  const menu = useContextMenu("Choose orchestrator");
  const ready = probes.filter(p => chatAdapterAvailable(p, remote)).map(p => p.adapter_id);
  const handles = session ? members.filter(m => ready.includes(m.adapter_id)).map(m => m.handle)
    : [...new Set([...ready, ...personas.filter(p => ready.includes(p.adapter_id)).map(p => p.handle)])];
  if (!handles.length || session?.side_chat_parent_id) return null;
  const current = session ? session.orchestrator_member : draft?.settings?.orchestrator_member ??
    (ready.includes("antigravity") ? "antigravity" : ready[0]);
  async function select(handle: string) {
    const store = useAppStore.getState();
    if (!session) {
      store.updateComposerDraft(key, d => ({ settings: { ...d.settings, orchestrator_member: handle } }));
      return;
    }
    setSaving(true);
    try {
      const result = await api.patchSession(session.id, { orchestrator_member: handle });
      store.handleWsEvent({ type: "session.updated", session: result.session });
    } catch (cause) {
      reportInAppError(cause);
    } finally {
      setSaving(false);
    }
  }
  return <>
    <Button variant="plain" aria-label={current ? "Orchestrator @" + current : "Choose orchestrator"}
      disabled={saving || !!session?.archived_at || (!session && draft?.sending)}
      aria-haspopup="menu" aria-expanded={!!menu.contextMenu}
      className={"items-center gap-1 border border-warn/30 bg-warn-soft px-2 py-1 text-xs text-warn hover:bg-hover " + className}
      onClick={event => {
        const anchor = event.currentTarget;
        const rect = anchor.getBoundingClientRect();
        menu.openMenu({ anchor, x: rect.left, y: rect.bottom + 4 }, handles.map(handle => ({
          label: "@" + handle, icon: handle === current ? Check : Crown, action: () => void select(handle),
        })));
      }}>
      <Crown size={14} />{current ? "@" + current : "Orchestrator"}<ChevronDown size={12} />
    </Button>
    {menu.contextMenu}
  </>;
}
