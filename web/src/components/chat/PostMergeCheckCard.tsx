import { openSessionVersions } from "../../sessionVersionActions";
import { useState } from "react";
import { api } from "../../api/client";
import { reportInAppError } from "../../inAppNotifications";
import type { ChatMessage } from "../../types/api";

export function PostMergeCheckCard({ message, currentCommit }: { message: ChatMessage; currentCommit?: string }) {
  const [fix, setFix] = useState<"idle" | "requesting" | "requested">("idle");
  const { commit_sha: commit, command, output_excerpt: output } = message.metadata;
  const request = async () => {
    if (typeof commit !== "string") return;
    setFix("requesting");
    try {
      await api.requestCheckFix(message.session_id, commit);
      setFix("requested");
    } catch (error) {
      reportInAppError(error);
      setFix("idle");
    }
  };
  return <aside className="mx-auto my-2 max-w-[50rem] space-y-2 rounded-lg border border-neg/25 bg-neg-soft p-3 text-xs">
    <div className="flex flex-wrap items-center justify-between gap-2">
      <p className="select-text font-semibold text-neg">{message.content}</p>
      {typeof commit === "string" && currentCommit === commit && <button type="button"
        className="rounded-md border border-line bg-panel px-3 py-1.5 font-medium text-ink disabled:opacity-60"
        disabled={fix !== "idle"} onClick={() => void request()}>
        {fix === "requested" ? "Fix requested" : fix === "requesting" ? "Requesting fix…" : "Request fix"}
      </button>}
      {typeof commit === "string" && currentCommit === commit && message.chain_id.startsWith("undo-") &&
        <button type="button" className="rounded-md border border-line bg-panel px-3 py-1.5 font-medium text-ink"
          onClick={() => openSessionVersions(message.session_id, commit)}>Undo reversal</button>}
    </div>
    {typeof command === "string" && <code className="block break-all select-text text-ink-soft">{command}</code>}
    {typeof output === "string" && output.length > 0 && <details className="text-ink-muted">
      <summary className="cursor-pointer">Check output</summary>
      <pre className="mt-2 max-h-48 overflow-auto whitespace-pre-wrap break-words">{output}</pre>
    </details>}
  </aside>;
}
