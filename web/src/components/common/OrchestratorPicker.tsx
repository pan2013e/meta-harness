import { Check, ChevronDown, Crown } from "lucide-react";
import { useState } from "react";
import { api } from "../../api/client";
import { reportInAppError } from "../../inAppNotifications";
import { selectOrchestrator } from "../../store/orchestratorSelection";
import { composerDraftKey, useAppStore } from "../../store/useAppStore";
import { Button } from "./Button";
import { useContextMenu } from "./ContextMenu";

export function OrchestratorPicker({ className = "", showLabel = false }: { className?: string; showLabel?: boolean }) {
  const session = useAppStore(s => s.activeSession);
  const members = useAppStore(s => s.members);
  const probes = useAppStore(s => s.probes);
  const remote = useAppStore(s => s.remoteAccess);
  const globalPersonas = useAppStore(s => s.globalPersonas);
  const adapterDefaults = useAppStore(s => s.adapterDefaults);
  const pending = useAppStore(s => s.pendingDraftSessions.get(s.activeProjectId));
  const key = useAppStore(s => composerDraftKey(undefined, s.activeProjectId));
  const draft = useAppStore(s => s.composerDrafts[key]);
  const [saving, setSaving] = useState(false);
  const menu = useContextMenu("Choose orchestrator");
  const { availableMembers, currentHandle: current } = selectOrchestrator({
    session, members, probes, remote, adapterDefaults, globalPersonas,
    preferredHandle: draft?.settings?.orchestrator_member, pending,
  });
  if (!availableMembers.length || session?.side_chat_parent_id) return null;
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
      className={showLabel ? "workspace-action" : "items-center gap-1 px-2 py-1 text-xs text-ink-soft hover:bg-hover hover:text-ink " + className}
      onClick={event => {
        const anchor = event.currentTarget;
        const rect = anchor.getBoundingClientRect();
        menu.openMenu({ anchor, toggleOnAnchor: true, keyboard: event.detail === 0, x: rect.left, y: rect.bottom + 4 }, availableMembers.map(({ handle }) => ({
          label: "@" + handle, icon: handle === current ? Check : Crown, action: () => void select(handle),
        })));
      }}>
      {showLabel && <span className="workspace-action-label"><Crown />Orchestrator</span>}
      <span className="inline-flex min-w-0 items-center gap-1 text-ink-soft">
        <span className="truncate">{current ? "@" + current : showLabel ? "Choose" : "Orchestrator"}</span>
        <ChevronDown size={12} className="shrink-0" />
      </span>
    </Button>
    {menu.contextMenu}
  </>;
}
