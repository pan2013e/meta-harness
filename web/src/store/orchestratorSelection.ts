import type { AdapterModelPref, AdapterProbeStatus, GlobalPersona, Session, SessionMember } from "../types/api";
import type { PendingDraftSession } from "./draftSlice";

export function chatAdapterAvailable(probe: AdapterProbeStatus, remote: boolean): boolean {
  return probe.installed && (!remote || probe.auth_detected);
}

function draftMembers(
  readyProbes: AdapterProbeStatus[],
  adapterDefaults: Record<string, AdapterModelPref>,
  globalPersonas: GlobalPersona[],
): SessionMember[] {
  const defaults: SessionMember[] = readyProbes.map((p) => ({
    session_id: "pending",
    handle: p.adapter_id,
    adapter_id: p.adapter_id,
    display_name: p.display_name,
    role: "both" as const,
    persona_prompt: "",
    worktree_branch: null,
    worktree_path: null,
    acp_session_id: null,
    active_model: adapterDefaults[p.adapter_id]?.default_model ?? null,
    active_effort: adapterDefaults[p.adapter_id]?.default_effort ?? null,
    last_seen_msg_seq: 0,
  }));
  for (const persona of globalPersonas) {
    if (!readyProbes.some((probe) => probe.adapter_id === persona.adapter_id) ||
        defaults.some((member) => member.handle.toLowerCase() === persona.handle.toLowerCase())) continue;
    defaults.push({
      session_id: "pending",
      role: "executor",
      worktree_branch: null,
      worktree_path: null,
      acp_session_id: null,
      last_seen_msg_seq: 0,
      ...persona,
    });
  }
  return defaults;
}

export function selectOrchestrator({
  session, members, probes, remote, adapterDefaults, globalPersonas, preferredHandle, pending,
}: {
  session?: Session | null;
  members?: SessionMember[];
  probes: AdapterProbeStatus[];
  remote: boolean;
  adapterDefaults: Record<string, AdapterModelPref>;
  globalPersonas: GlobalPersona[];
  preferredHandle?: string;
  pending?: PendingDraftSession;
}) {
  const readyProbes = probes.filter(probe => chatAdapterAvailable(probe, remote));
  const roster = session ? members ?? [] : pending?.members;
  const availableMembers = roster
    ? roster.filter(member => readyProbes.some(probe => probe.adapter_id === member.adapter_id))
    : draftMembers(readyProbes, adapterDefaults, globalPersonas);
  const available = (handle: string | null | undefined) =>
    availableMembers.find(member => member.handle === handle);

  if (session) {
    return {
      availableMembers,
      currentHandle: session.orchestrator_member,
      orchestrator: available(session.orchestrator_member),
    };
  }

  const orchestrator = available(preferredHandle) ?? available(pending?.session.orchestrator_member)
    ?? available("antigravity") ?? availableMembers[0];
  return { availableMembers, currentHandle: orchestrator?.handle, orchestrator };
}
