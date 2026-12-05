import type { ChatMessage, TrajectoryEvent, TrajectoryEventKind } from "../../types/api";

const OUTPUT_LIMIT = 24_000;
const SUBAGENT_EVENT_KINDS: readonly TrajectoryEventKind[] = ["thought", "tool_call", "terminal", "diff", "plan"];
const EMPTY_RECORD: Readonly<Record<string, unknown>> = Object.freeze({});

export interface ToolEntry {
  type: "tool";
  key: string;
  time: number;
  title?: string;
  name?: string;
  category?: string;
  status?: string;
  cwd?: string;
  exitCode?: number;
  input?: unknown;
  result?: unknown;
  output: string;
  outputTruncated: boolean;
  payloadTruncated?: boolean;
  content: string[];
  image?: { src: string; name: string };
  subagentSessions?: Map<string, TrajectoryEvent[]>;
  edits: Array<{ path: string; diff?: string; before?: string; after?: string }>;
}

export type TrajectoryEntry =
  | ToolEntry
  | { type: "event"; key: string; event: TrajectoryEvent }
  | { type: "question"; key: string; message: ChatMessage };

const entryTime = (entry: TrajectoryEntry) =>
  entry.type === "tool" ? entry.time : entry.type === "question" ? entry.message.created_at : entry.event.created_at;

const switchActions: Record<string, [action: string, completed: string]> = {
  chat_list_peers: ["list group members", "listed group members"],
  chat_read_messages: ["read group chat messages", "read group chat messages"],
  session_read: ["read a shared session", "read a shared session"],
  user_ask_question: ["ask you a question", "asked you a question"],
  chat_send_message: ["send a group message", "sent a group message"],
  peer_consult: ["consult another agent", "consulted another agent"],
  trajectory_list: ["list agent activity", "listed agent activity"],
  trajectory_read: ["review an agent's activity", "reviewed an agent's activity"],
  memory_recall: ["look up project memory", "looked up project memory"],
  memory_record_fact: ["save a project note", "saved a project note"],
  quota_get_status: ["check subscription usage", "checked subscription usage"],
  models_list_catalog: ["check available models", "checked available models"],
  skill_list: ["list installed skills", "listed installed skills"],
  skill_read: ["read an agent skill", "read an agent skill"],
  orchestrator_dispatch: ["request a task handoff", "requested a task handoff"],
  memory_curate_job: ["save a job summary", "saved a job summary"],
  whiteboard_list: ["list Sketchboards", "listed Sketchboards"],
  whiteboard_read: ["read the Sketchboard", "read the Sketchboard"],
  whiteboard_mutate: ["update the Sketchboard", "updated the Sketchboard"],
  whiteboard_create_board: ["create a Sketchboard", "created a Sketchboard"],
};

type ToolLabelFields = Pick<ToolEntry, "title" | "name" | "status">;

function switchToolName(entry: ToolLabelFields): string | undefined {
  const switchName = /^(?:Run\s+)?(?:mcp_meta-harness-switch_|mcp__meta-harness-switch__|mcp\.meta-harness-switch\.|meta-harness-switch[/:]\s*)([a-z][a-z_]+)$/i;
  return (switchName.exec(entry.name ?? "")?.[1] ?? switchName.exec(entry.title ?? "")?.[1])?.toLowerCase();
}

export function questionOutcome(message: ChatMessage): "Answered" | "Declined" | "Cancelled" {
  const decision = message.metadata.question_state;
  return decision === "accept" ? "Answered" : decision === "decline" ? "Declined" : "Cancelled";
}

export function switchToolLabel(entry: ToolLabelFields, actor?: string): string | undefined {
  const name = switchToolName(entry);
  if (!name) return;
  const [action, completed] = Object.hasOwn(switchActions, name) ? switchActions[name] : ["use group tools", "used group tools"];
  if (entry.status === "completed") return actor ? `${actor} ${completed}` : capitalize(completed);
  if (entry.status === "failed") return `Couldn’t ${action}`;
  return capitalize(action);
}

function capitalize(text: string) {
  return text.charAt(0).toUpperCase() + text.slice(1);
}

export const asRecord = (value: unknown): Record<string, unknown> =>
  value && typeof value === "object" && !Array.isArray(value) ? value as Record<string, unknown> : EMPTY_RECORD;

const asText = (value: unknown) => typeof value === "string" ? value : undefined;

export function cleanWorktreePath(raw: string): string {
  const slash = raw.replace(/\\/g, "/");
  const idx = slash.toLowerCase().indexOf(".meta-harness/worktrees/");
  if (idx !== -1) {
    const rest = slash.slice(idx + ".meta-harness/worktrees/".length);
    const parts = rest.split("/");
    if (parts.length >= 3) {
      return parts.slice(2).join("/");
    }
  }
  return slash;
}

/** Groups ACP tool patches, including Codex's terminal metadata in previously saved turns. */
export function groupTrajectoryEvents(events: TrajectoryEvent[], questions: readonly ChatMessage[] = []): TrajectoryEntry[] {
  const entries: TrajectoryEntry[] = [];
  const tools = new Map<string, ToolEntry>();
  const terminalLinks = new Map<string, string>();
  for (const { payload } of events) {
    const toolId = asText(payload.toolCallId);
    if (!toolId || !Array.isArray(payload.content)) continue;
    for (const item of payload.content) {
      const content = asRecord(item);
      if (content.type === "terminal" && typeof content.terminalId === "string") {
        terminalLinks.set(content.terminalId, toolId);
      }
    }
  }

  for (const event of events) {
    const { payload, event_kind: kind } = event;
    const toolId = asText(payload.toolCallId) ?? asText(payload.tool_call_id);
    const terminalId = asText(payload.terminal_id);
    const linkedId = toolId ?? (terminalId ? terminalLinks.get(terminalId) : undefined);
    if (kind !== "tool_call" && kind !== "terminal" && !(kind === "diff" && linkedId)) {
      entries.push({ type: "event", key: `event:${event.id}`, event });
      continue;
    }

    const key = linkedId ? `tool:${linkedId}` : terminalId ? `terminal:${terminalId}` : `event:${event.id}`;
    let tool = tools.get(key);
    if (!tool) {
      tool = { type: "tool", key, time: event.created_at, output: "", outputTruncated: false, content: [], edits: [] };
      tools.set(key, tool);
      entries.push(tool);
    }
    const child = asRecord(payload.subagent_update);
    tool.payloadTruncated ||= payload.truncated === true;
    const childKind = SUBAGENT_EVENT_KINDS.find((kind) => kind === child.event_kind);
    if (typeof child.session_id === "string" && childKind) {
      tool.subagentSessions ??= new Map();
      const updates = tool.subagentSessions.get(child.session_id) ?? [];
      updates.push({ ...event, event_kind: childKind, payload: asRecord(child.payload) });
      tool.subagentSessions.set(child.session_id, updates);
      continue;
    }

    const meta = asRecord(payload._meta);
    const legacyOutput = asRecord(meta.terminal_output_delta ?? meta.terminal_output);
    const terminalInfo = asRecord(meta.terminal_info);
    const terminalExit = asRecord(meta.terminal_exit);
    const input = asRecord(payload.rawInput);
    const result = asRecord(payload.rawOutput);
    const exitCode = payload.exit_code ?? terminalExit.exit_code ?? result.exit_code;
    if (typeof exitCode === "number") tool.exitCode = exitCode;
    tool.title = asText(payload.title) ?? asText(payload.command) ?? tool.title;
    tool.name = asText(payload.name) ?? tool.name;
    tool.category = asText(payload.kind) ?? tool.category;
    tool.cwd = asText(payload.cwd ?? terminalInfo.cwd ?? input.cwd) ?? tool.cwd;
    tool.status = asText(payload.status) ?? tool.status;
    if (payload.rawInput != null) tool.input = payload.rawInput;
    if (payload.rawOutput != null) tool.result = payload.rawOutput;
    const imagePath = asText(input.path);
    if (payload.status === "completed" && imagePath &&
        (payload.name === "view_image" || payload.title === `View Image ${imagePath}`)) {
      tool.image = {
        src: `/api/trajectories/${encodeURIComponent(event.turn_id)}/events/${event.id}/image`,
        name: imagePath.split(/[/\\]/).at(-1) || "Viewed image",
      };
    }

    const delta = asText(payload.output_delta ?? legacyOutput.data ?? payload.output_tail);
    if (delta) {
      const output = tool.output + delta;
      tool.outputTruncated ||= output.length > OUTPUT_LIMIT;
      tool.output = output.slice(-OUTPUT_LIMIT);
    }

    if (kind === "diff" && typeof payload.diff === "string") {
      const path = cleanWorktreePath(asText(payload.path) ?? "File edit");
      if (!tool.edits.some((edit) => edit.path === path && edit.diff === payload.diff)) {
        tool.edits.push({ path, diff: payload.diff });
      }
    }
    if (Array.isArray(payload.content)) {
      for (const item of payload.content) {
        const block = asRecord(item);
        const text = asText(asRecord(block.content).text ?? block.text);
        if (text && !tool.content.includes(text)) tool.content.push(text);
        if (block.type === "diff" && typeof block.path === "string") {
          const path = cleanWorktreePath(block.path);
          const before = asText(block.oldText);
          const after = asText(block.newText);
          if (!tool.edits.some((edit) => edit.path === path && edit.before === before && edit.after === after)) {
            tool.edits.push({ path, before, after });
          }
        }
      }
    }
  }
  if (!questions.length) return entries;

  const pending = [...questions].sort((a, b) => a.seq - b.seq);
  const questionEntry = (message: ChatMessage): TrajectoryEntry => ({
    type: "question", key: `question:${message.id}`, message,
  });
  const grouped = entries.map((entry) => {
    if (entry.type !== "tool" || entry.status === "failed" || switchToolName(entry) !== "user_ask_question") return entry;
    const input = asRecord(entry.input);
    const prompt = asText(input.question ?? asRecord(input.arguments).question)?.trim();
    if (!prompt) return entry;
    const index = pending.findIndex((message) => message.content.trim() === prompt);
    if (index < 0) return entry;
    return questionEntry(pending.splice(index, 1)[0]);
  });
  grouped.push(...pending.map(questionEntry));
  return grouped.sort((a, b) => entryTime(a) - entryTime(b));
}
