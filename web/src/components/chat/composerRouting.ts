import type { AdapterModelPref, AdapterProbeStatus, GlobalPersona, Session, SessionMember } from "../../types/api";

export function composerAvailableMembers(
  activeSession: Session | null,
  members: SessionMember[],
  readyProbes: AdapterProbeStatus[],
  adapterDefaults: Record<string, AdapterModelPref>,
  globalPersonas: GlobalPersona[],
): SessionMember[] {
  if (activeSession) {
    return members.filter((member) =>
      readyProbes.some((probe) => probe.adapter_id === member.adapter_id)
    );
  }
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

export function composerOrchestrator(
  activeSession: Session | null,
  availableMembers: SessionMember[],
  draftOrchestrator?: string,
): SessionMember | null {
  if (activeSession) {
    return (
      availableMembers.find(
        (member) => member.handle === activeSession.orchestrator_member
      ) ?? null
    );
  }
  return (
    availableMembers.find((m) => m.handle === draftOrchestrator) ??
    availableMembers.find((m) => m.handle === "antigravity") ??
    availableMembers[0] ??
    null
  );
}

export function routingMentions(markdown: string, handles: ReadonlySet<string>) {
  // Keep quoted mentions and code out of the inferred recipients.
  let fence: string | undefined;
  const withoutFences = markdown.split("\n").map((line) => {
    if (fence) {
      const closing = line.match(/^[ \t]*(`{3,}|~{3,})\s*$/)?.[1];
      if (closing?.startsWith(fence)) fence = undefined;
      return "";
    }
    if (/^[ \t]*>/.test(line)) return "";
    const opening = line.match(/^[ \t]*(`{3,}|~{3,})(.*)$/);
    if (opening && (opening[1][0] === "~" || !opening[2].includes("`"))) {
      fence = opening[1];
      return "";
    }
    return line;
  }).join("\n");
  const withoutCode = withoutFences.replace(/(?<!`)(`+)(?!`)[\s\S]*?(?<!`)\1(?!`)/g, " ");
  const token = /@([a-z0-9_-]+)(?![a-z0-9_/-]|\.[a-z0-9])(?:\[[^\s\]]+\])?/.source;
  const known = (handle: string) => handles.has(handle) || handle === "all" || handle === "orchestrator";
  let remaining = withoutCode.trimStart();
  const leadingSlash = /^\/[a-z0-9_-]+[,.;:!?]*(?:\s+|$)/i;
  while (leadingSlash.test(remaining)) remaining = remaining.replace(leadingSlash, "");

  const leading = new Set<string>();
  const address = new RegExp("^" + token, "i");
  for (let match = address.exec(remaining); match; match = address.exec(remaining)) {
    const handle = match[1].toLowerCase();
    if (known(handle)) leading.add(handle);
    const tail = remaining.slice(match[0].length);
    remaining = tail.replace(/^[\s,]+/, "");
    if (remaining === tail) break;
    remaining = remaining.replace(/^(?:and|&)(?:\s+|$)/i, "");
  }
  if (leading.size) return { mentions: leading, needsIntent: false };

  const mentions = new Set<string>();
  let previousEnd: number | undefined;
  let separated = false;
  for (const match of withoutCode.matchAll(new RegExp("(?:^|[\\s([{\\\"',:;>*])" + token, "gi"))) {
    const handle = match[1].toLowerCase();
    if (!known(handle) || mentions.has(handle)) continue;
    mentions.add(handle);
    if (handle === "all" || handle === "orchestrator") continue;
    const start = match.index + match[0].indexOf("@");
    if (previousEnd !== undefined) {
      const gap = withoutCode.slice(previousEnd, start).replace(/^[\s,()]+|[\s,()]+$/g, "");
      separated ||= !!gap && !/^(?:and|&)$/i.test(gap);
    }
    previousEnd = match.index + match[0].length;
  }
  return { mentions, needsIntent: separated && !mentions.has("all") && !mentions.has("orchestrator") };
}
