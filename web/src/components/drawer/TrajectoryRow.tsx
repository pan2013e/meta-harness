import { Tooltip } from "../common/Tooltip";
import { InlineImage } from "../common/InlineImage";
import { memo, useState } from "react";
import { ChevronRight, FileCode, LayoutTemplate, ListChecks, MessageCircleQuestion, Network, Terminal, Wrench } from "lucide-react";
import { DiffViewer } from "../common/DiffViewer";
import { MarkdownBlock } from "../common/MarkdownBlock";
import { asRecord, groupTrajectoryEvents, questionOutcome, switchToolLabel, type TrajectoryEntry } from "./trajectory";
import type { ChatMessage, QuestionField } from "../../types/api";
import { useAppStore } from "../../store/useAppStore";
import { sketchboardTitle } from "../../sketchboardLinks";

function QuestionStep({ message }: { message: ChatMessage }) {
  const state = message.metadata.question_state;
  const status = questionOutcome(message);
  const fields = Array.isArray(message.metadata.fields) ? message.metadata.fields as QuestionField[] : [];
  const answers = asRecord(message.metadata.answer);
  return (
    <details className="group rounded-lg border border-line bg-elevated/50 text-xs">
      <summary className="flex list-none items-center gap-2 rounded-md px-3 py-2.5 hover:bg-hover [&::-webkit-details-marker]:hidden">
        <MessageCircleQuestion size={15} aria-hidden="true" className="shrink-0 text-brand-ink" />
        <span className="flex-1 font-medium">Question for you</span>
        <span className="text-ink-muted">{status}</span>
        <ChevronRight size={13} aria-hidden="true" className="shrink-0 text-ink-muted group-open:rotate-90" />
      </summary>
      <div className="space-y-2 border-t border-line p-3">
        <p className="select-text whitespace-pre-wrap break-words">{message.content}</p>
        {state === "accept" && (
          <dl className="space-y-2">
            {fields.map((field) => {
              const value = answers[field.key];
              if (typeof value !== "string" && typeof value !== "boolean" && typeof value !== "number") return null;
              const label = typeof value === "boolean"
                ? (value ? "Yes" : "No")
                : field.choices.find((choice) => choice.value === value)?.label ?? value;
              return (
                <div key={field.key} className="whitespace-pre-wrap break-words">
                  <dt className="font-medium text-ink">{field.label}</dt>
                  <dd className="mt-0.5 select-text text-ink-soft">{label}</dd>
                </div>
              );
            })}
          </dl>
        )}
      </div>
    </details>
  );
}

function TrajectoryImage({ src, name }: { src: string; name: string }) {
  const [failed, setFailed] = useState(false);
  return failed ? (
    <p className="text-ink-muted">Image unavailable at its original location.</p>
  ) : (
    <InlineImage
      images={[{ src, name }]}
      onError={() => setFailed(true)}
      className="max-h-96 max-w-full rounded-lg border border-line object-contain"
    />
  );
}

export const TrajectoryRow = memo(function TrajectoryRow({ entry, sessionId, actor }: { entry: TrajectoryEntry; sessionId?: string; actor?: string }) {
  const [expanded, setExpanded] = useState(false);
  if (entry.type === "question") return <QuestionStep message={entry.message} />;
  if (entry.type === "tool") {
    const result = asRecord(entry.result);
    if (result.kind === "sketchboard_update" && typeof result.board_id === "string") {
      const boardId = result.board_id;
      const focusNodeIds = Array.isArray(result.changed_node_ids)
        ? result.changed_node_ids.filter((item): item is string => typeof item === "string") : [];
      return (
        <button type="button" onClick={() => void useAppStore.getState().openWhiteboard({ boardId, focusNodeIds })}
          className="flex w-full items-start gap-2 rounded-md border border-line bg-elevated/40 px-3 py-2 text-left text-xs hover:bg-hover">
          <LayoutTemplate aria-hidden="true" size={15} className="shrink-0 text-brand-ink" />
          <span className="min-w-0 space-y-0.5 break-words">
            <span className="block font-medium">{sketchboardTitle(String(result.board_title ?? "Sketchboard"))}</span>
            <span className="block text-ink-muted">{String(result.summary ?? "")}</span>
          </span>
        </button>
      );
    }
    const activity = switchToolLabel(entry, actor);
    if (activity) {
      return (
        <div className="flex items-center gap-2 rounded-lg border border-line bg-elevated/40 px-3 py-2.5 text-xs">
          <Network size={15} aria-hidden="true" className="shrink-0 text-brand-ink" />
          <span className={`flex-1 font-medium ${entry.status === "failed" ? "text-neg" : ""}`}>{activity}</span>
          {entry.status && entry.status !== "failed" && entry.status !== "completed" && (
            <span className="shrink-0 capitalize text-ink-muted">{entry.status.replaceAll("_", " ")}</span>
          )}
        </div>
      );
    }
    const terminal = entry.category === "execute" || entry.exitCode != null || !!entry.output;
    const Icon = terminal ? Terminal : entry.edits.length ? FileCode : Wrench;
    const status = entry.exitCode != null ? `Exit ${entry.exitCode}` : entry.status?.replaceAll("_", " ");
    const failed = entry.status === "failed" || (entry.exitCode != null && entry.exitCode !== 0);
    const command = asRecord(entry.input).command;
    const title = entry.title ?? entry.name ?? (terminal ? "Terminal command" : "Tool call");
    const subagent = Boolean(entry.subagentSessions?.size) ||
      [entry.name, entry.title].some((name) => name?.toLowerCase().includes("invoke_subagent"));
    const input = asRecord(entry.input);
    const showCommand = typeof command === "string" && command !== title;
    const output = entry.output || entry.content.join("\n") || (typeof entry.result === "string" ? entry.result : "");
    return (
      <details
        className="group rounded-lg border border-line bg-elevated/50 text-xs"
        onToggle={(event) => setExpanded(event.currentTarget.open)}
      >
        <summary className="flex list-none items-center gap-2 rounded-md px-3 py-2.5 hover:bg-hover [&::-webkit-details-marker]:hidden">
          <Icon size={15} className="shrink-0 text-brand-ink" />
          <Tooltip asChild text={title}><span className={`min-w-0 flex-1 truncate ${terminal ? "font-mono" : "font-medium"}`} >
            {subagent ? `Subagent${typeof input.Role === "string" && input.Role ? ` · ${input.Role}` : ""}` : title}
          </span></Tooltip>
          {status && <span className={`shrink-0 capitalize ${failed ? "text-neg" : "text-ink-muted"}`}>{status}</span>}
          <ChevronRight size={13} className="shrink-0 text-ink-muted group-open:rotate-90" />
        </summary>
        <div className="space-y-2 border-t border-line p-3">
          {entry.payloadTruncated && <p className="text-ink-muted">Large step shortened. The chat export includes the full details.</p>}
          {entry.cwd && <p className="break-all select-text font-mono text-xs text-ink-muted">{entry.cwd}</p>}
          {showCommand && <pre className="whitespace-pre-wrap break-words rounded-lg bg-inset p-2 font-mono text-ink-soft">{command}</pre>}
          {subagent && typeof input.Prompt === "string" && (
            <div><h4 className="mb-1 text-ink-muted">Task</h4><MarkdownBlock content={input.Prompt} sessionId={sessionId} /></div>
          )}
          {!subagent && !showCommand && entry.input !== undefined && !terminal && (
            <details><summary className="text-ink-muted">Input</summary><pre className="overflow-x-auto p-1">{JSON.stringify(entry.input, null, 2)}</pre></details>
          )}
          {expanded && entry.image && <TrajectoryImage key={entry.image.src} {...entry.image} />}
          {output && (
            <div>
              <h4 className="mb-1 text-ink-muted">{entry.outputTruncated ? "Output (last 24,000 characters)" : "Output"}</h4>
              {terminal ? (
                <pre className="max-h-64 overflow-auto whitespace-pre-wrap break-words rounded-lg bg-inset p-2 leading-relaxed text-ink-soft">{output}</pre>
              ) : <MarkdownBlock content={output.trim()} sessionId={sessionId} />}
            </div>
          )}
          {!output && entry.result != null && !(entry.exitCode != null && Object.keys(asRecord(entry.result)).length === 1) && (
            <details><summary className="text-ink-muted">Result</summary><pre className="overflow-x-auto p-1">{JSON.stringify(entry.result, null, 2)}</pre></details>
          )}
          {subagent && (entry.subagentSessions?.size ? (
            <div className="space-y-2">
              <h4 className="text-ink-muted">Subagent activity</h4>
              {[...entry.subagentSessions].map(([id, events]) => (
                <div key={id} className="space-y-1.5">
                  {groupTrajectoryEvents(events).map((child) => (
                    <TrajectoryRow key={child.key} entry={child} sessionId={sessionId} />
                  ))}
                </div>
              ))}
            </div>
          ) : <p className="text-ink-muted">The harness has supplied the invocation details so far.</p>)}
          {entry.edits.map((edit, index) => edit.diff ? (
            <DiffViewer key={`${edit.path}-${index}`} diffText={edit.diff} />
          ) : (
            <details key={`${edit.path}-${index}`} className="rounded-lg bg-inset p-2">
              <summary className="break-all font-mono">{edit.path}</summary>
              {edit.before !== undefined && <pre className="max-h-48 overflow-auto whitespace-pre-wrap text-neg">{edit.before}</pre>}
              {edit.after !== undefined && <pre className="max-h-48 overflow-auto whitespace-pre-wrap text-pos">{edit.after}</pre>}
            </details>
          ))}
        </div>
      </details>
    );
  }

  const { event } = entry;
  const { payload } = event;
  if (event.event_kind === "diff" && typeof payload.diff === "string") return <DiffViewer diffText={payload.diff} />;
  if (event.event_kind === "skill") {
    return <div className="px-3 py-2 text-ink-soft">Loaded skill {String(payload.skill_name ?? payload.skill_id ?? "")}</div>;
  }
  const plan = event.event_kind === "plan" && Array.isArray(payload.entries) ? payload.entries.map(asRecord) : null;
  if (event.event_kind === "thought" && typeof payload.text === "string") {
    const text = payload.text.trim();
    return <details className="group rounded-sm px-3 py-2 text-xs text-ink-soft">
      <summary className="cursor-pointer">
        <span className="font-medium text-ink-muted">{payload.kind === "narration" ? "Progress note" : "Reasoning"}</span>
        <span className="mt-0.5 line-clamp-2 break-words group-open:hidden">{text}</span>
      </summary>
      <div className="mt-1.5"><MarkdownBlock content={text} sessionId={sessionId} /></div>
    </details>;
  }
  const label = payload.kind === "network" ? "Connection"
    : payload.kind === "narration" ? "Progress note" : event.event_kind.replaceAll("_", " ");
  return (
    <div className="space-y-1.5 rounded-lg border border-line bg-elevated/40 px-3 py-2 text-xs">
      <div className="flex items-center justify-between gap-2 text-ink-muted">
        <span className="font-medium capitalize">{label}</span>
        <time className="text-2xs">{new Date(event.created_at).toLocaleTimeString()}</time>
      </div>
      {payload.truncated === true && <p className="text-ink-muted">Large step shortened. The chat export includes the full details.</p>}
      {plan ? (
        <ul className="space-y-1.5">
          {plan.map((item, index) => <li key={index} className="flex items-start gap-2"><ListChecks size={13} className="shrink-0 text-brand-ink" /><div className="min-w-0 flex-1"><MarkdownBlock content={String(item.content ?? "").trim()} sessionId={sessionId} /></div><span className="shrink-0 text-ink-muted">{String(item.status ?? "").replaceAll("_", " ")}</span></li>)}
        </ul>
      ) : typeof payload.text === "string" ? (
        <MarkdownBlock content={payload.text.trim()} sessionId={sessionId} />
      ) : (
        <pre className="overflow-x-auto whitespace-pre-wrap font-mono text-ink-soft">{JSON.stringify(payload, null, 2)}</pre>
      )}
      {payload.kind === "network" && typeof payload.detail === "string" && (
        <details className="text-ink-muted">
          <summary>Details</summary>
          <p className="mt-1 select-text whitespace-pre-wrap break-words font-mono">{payload.detail}</p>
        </details>
      )}
    </div>
  );
});
