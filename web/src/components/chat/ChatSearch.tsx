import { useEffect, useRef, useState } from "react";
import { ChevronDown, ChevronUp, X } from "lucide-react";
import { api, type MessageSearchResult } from "../../api/client";
import { SearchInput } from "../common/FormControls";

export function useMessageSearch(query: string, sessionId?: string) {
  const [results, setResults] = useState<MessageSearchResult[]>([]);
  const [failed, setFailed] = useState(false);
  useEffect(() => {
    setResults([]);
    setFailed(false);
    if (query.trim().length < 2) return;
    const controller = new AbortController();
    const timer = window.setTimeout(() => {
      void api.searchMessages(query.trim(), { sessionId, limit: 100, signal: controller.signal })
        .then(({ results }) => { if (!controller.signal.aborted) setResults(results); })
        .catch(() => { if (!controller.signal.aborted) setFailed(true); });
    }, 200);
    return () => { window.clearTimeout(timer); controller.abort(); };
  }, [query, sessionId]);
  return { results, failed };
}

export function ChatSearch({ sessionId, onClose, onSelect }: {
  sessionId: string;
  onClose: () => void;
  onSelect: (result: MessageSearchResult) => void;
}) {
  const [query, setQuery] = useState("");
  const [index, setIndex] = useState(-1);
  const { results, failed } = useMessageSearch(query, sessionId);
  const input = useRef<HTMLInputElement>(null);

  useEffect(() => { input.current?.focus(); }, []);
  const move = (direction: number) => {
    if (!results.length) return;
    const next = index < 0 ? (direction > 0 ? 0 : results.length - 1)
      : (index + direction + results.length) % results.length;
    setIndex(next);
    onSelect(results[next]);
  };
  return (
    <div
      role="search"
      aria-label="Find in chat"
      className="flex shrink-0 items-center justify-end gap-1.5 border-b border-line bg-panel/80 px-3 py-1.5"
      onKeyDown={(event) => {
        if (event.key === "Escape") { event.stopPropagation(); onClose(); }
        else if (event.key === "Enter") { event.preventDefault(); move(event.shiftKey ? -1 : 1); }
      }}
    >
      <SearchInput
        inputRef={input}
        size="sm"
        ariaLabel="Find in chat"
        placeholder="Find in chat…"
        value={query}
        maxLength={128}
        className="w-56 max-w-full"
        onChange={(value) => { setIndex(-1); setQuery(value); }}
      />
      <output className="shrink-0 rounded bg-elevated px-1.5 py-0.5 font-mono text-[11px] text-ink-muted" aria-live="polite">
        {failed ? "Search failed" : index >= 0 ? `${index + 1} of ${results.length}` : `${results.length} matches`}
      </output>
      <button type="button" className="settings-button h-7 w-7 px-0" disabled={!results.length} aria-label="Previous match" onClick={() => move(-1)}>
        <ChevronUp size={14} />
      </button>
      <button type="button" className="settings-button h-7 w-7 px-0" disabled={!results.length} aria-label="Next match" onClick={() => move(1)}>
        <ChevronDown size={14} />
      </button>
      <button type="button" className="mh-btn-ghost h-7 w-7 px-0" aria-label="Close search" onClick={onClose}>
        <X size={14} />
      </button>
    </div>
  );
}
