import { confirm } from "../common/confirm";
import { SessionReference } from "../common/SessionReference";
import { ModalDialog } from "./ModalDialog";
import { reportInAppError } from "../../inAppNotifications";
import { useEffect, useState } from "react";
import { useShallow } from "zustand/react/shallow";
import { Brain, Pencil, Pin, Plus, Search, Trash2, X } from "lucide-react";
import { api } from "../../api/client";
import { useAppStore } from "../../store/useAppStore";
import type { ProjectFact } from "../../types/api";

export function MemoryModal({ onClose }: { onClose: () => void }) {
  const {
    projects,
    activeProjectId,
    memoryJobs: allJobs,
    memoryFacts: allFacts,
    refreshMemory,
  } = useAppStore(useShallow((state) => ({
    projects: state.projects,
    activeProjectId: state.activeProjectId,
    memoryJobs: state.memoryJobs,
    memoryFacts: state.memoryFacts,
    refreshMemory: state.refreshMemory,
  })));

  const [memQuery, setMemQuery] = useState("");
  const [search, setSearch] = useState<{ projectId: string; query: string; jobs: typeof allJobs; facts: typeof allFacts; failed?: boolean } | null>(null);
  const query = memQuery.trim();
  const matches = search && search.projectId === activeProjectId && search.query === query ? search : null;
  const memoryJobs = query ? matches?.jobs ?? [] : allJobs;
  const memoryFacts = query ? matches?.facts ?? [] : allFacts;

  useEffect(() => {
    if (!activeProjectId || !query) return;
    let current = true;
    const timer = window.setTimeout(() => {
      void api.getMemory(activeProjectId, query).then((result) => {
        if (current) setSearch({ projectId: activeProjectId, query, ...result });
      }).catch((error: unknown) => {
        if (!current) return;
        setSearch({ projectId: activeProjectId, query, jobs: [], facts: [], failed: true });
        reportInAppError(error);
      });
    }, 180);
    return () => { current = false; window.clearTimeout(timer); };
  }, [activeProjectId, query, allJobs, allFacts]);
  const [newFact, setNewFact] = useState("");
  const [factCategory, setFactCategory] = useState("architecture");
  const [editingFact, setEditingFact] = useState<ProjectFact | null>(null);
  const [savingFact, setSavingFact] = useState(false);

  useEffect(() => {
    setEditingFact(null);
    setNewFact("");
  }, [activeProjectId]);

  const saveFact = async () => {
    const summary = newFact.trim();
    if (!activeProjectId || !summary || savingFact || (editingFact && editingFact.project_id !== activeProjectId)) return;
    setSavingFact(true);
    try {
      if (editingFact) await api.reviseFact(editingFact, factCategory, summary);
      else await api.createFact(activeProjectId, factCategory, summary);
      if (activeProjectId === useAppStore.getState().activeProjectId) {
        setNewFact("");
        setEditingFact(null);
        await refreshMemory();
      }
    } catch (error) {
      reportInAppError(error);
    } finally {
      setSavingFact(false);
    }
  };

  const activeProject = projects.find((p) => p.id === activeProjectId) ?? null;

  return (
    <ModalDialog label={"Project Memory"} className="w-[calc(100%-2rem)] max-w-3xl rounded-2xl border border-line-strong bg-panel shadow-2xl overflow-hidden" onClose={onClose}>
      <div className="flex max-h-[calc(var(--workspace-height,100dvh)*0.84)] min-h-0 flex-col overflow-hidden">
        <header className="px-5 py-4 border-b border-line bg-elevated/60 flex items-center justify-between gap-3">
          <div className="flex items-center gap-2.5">
            <div className="w-8 h-8 rounded-xl bg-brand-soft border border-brand/30 flex items-center justify-center text-brand-ink">
              <Brain className="w-4 h-4" />
            </div>
            <div>
              <h2 id="project-memory-title" className="text-sm font-semibold text-ink">
                Project Memory{activeProject ? ` · ${activeProject.name}` : ""}
              </h2>
            </div>
          </div>
          <button
            type="button"
            aria-label="Close memory"
            onClick={onClose}
            className="p-2 rounded-lg text-ink-muted hover:text-ink hover:bg-hover transition-colors"
          >
            <X className="w-4 h-4" />
          </button>
        </header>

        {activeProjectId ? <div className="min-h-0 min-w-0 flex-1 overflow-x-hidden overflow-y-auto p-4 sm:p-5 space-y-5 text-xs wrap-anywhere">
          <div className="relative">
            <Search className="w-3.5 h-3.5 text-ink-muted absolute left-3 top-2.5" />
            <input
              type="text"
              value={memQuery}
              onChange={(e) => setMemQuery(e.target.value)}
              placeholder="Search jobs and project facts"
              className="w-full rounded-xl bg-inset border border-line focus:border-brand pl-9 pr-3 py-2 text-xs text-ink placeholder-ink-muted focus:outline-none"
            />
          </div>

          {/* Completed Episodic Jobs */}
          <section className="space-y-2.5">
            <div className="flex items-center justify-between">
              <h3 className="text-xs uppercase tracking-wider text-ink-muted font-semibold">
                Recent Jobs
              </h3>
              <span className="text-xs text-ink-muted font-mono">
                {memoryJobs.length} recorded
              </span>
            </div>

            {query && !matches ? (
              <p role="status" className="py-2 text-ink-muted">Searching project memory...</p>
            ) : memoryJobs.length === 0 ? (
              <div className="rounded-xl border border-line bg-inset/60 p-4 text-center text-ink-muted">
                {matches?.failed ? "Could not search project memory." : query ? "No matching jobs." : "No curated jobs yet."}
              </div>
            ) : (
              <div className="space-y-2">
                {memoryJobs.map((j) => (
                  <div
                    key={j.id}
                    className="rounded-xl border border-line bg-inset p-3.5 space-y-2"
                  >
                    <div className="flex flex-wrap items-center justify-between gap-2">
                      <div className="flex items-center gap-2 flex-wrap">
                        <span className="font-semibold text-brand-ink">
                          @{j.member_handle}
                        </span>
                        {j.model && (
                          <span className="font-mono text-xs px-1.5 py-0.2 rounded bg-elevated border border-line text-ink-soft">
                            {j.model}{j.effort ? ` · ${j.effort}` : ""}
                          </span>
                        )}
                        <span className="text-xs text-ink-muted">
                          curated by {j.curated_by}
                        </span>
                        {j.outcome && <span className="rounded bg-elevated px-1.5 text-xs text-ink-soft">{j.outcome}</span>}
                        {j.session_id && <SessionReference id={j.session_id} />}
                      </div>
                      <div className="flex items-center gap-1.5 shrink-0">
                        <span className="text-2xs font-mono text-ink-muted">
                          {new Date(j.created_at).toLocaleString([], { dateStyle: "medium", timeStyle: "short" })}
                        </span>
                        <button
                          type="button"
                          title={j.pinned ? "Unpin job" : "Pin job"}
                          aria-label={j.pinned ? "Unpin job" : "Pin job"}
                          onClick={() => void api.pinJob(j.id, !j.pinned)
                            .then(() => refreshMemory()).catch(reportInAppError)}
                          className={`p-1 rounded hover:bg-hover ${
                            j.pinned ? "text-warn" : "text-ink-muted hover:text-ink"
                          }`}
                        >
                          <Pin className="w-3.5 h-3.5" />
                        </button>
                        <button
                          type="button"
                          title="Delete job entry"
                          aria-label="Delete job entry"
                          onClick={async () => {
                            if (await confirm({
                              title: "Delete this memory entry?",
                              body: "This entry will be removed from project memory.",
                              confirmLabel: "Delete entry",
                              tone: "danger",
                            })) {
                              void api.deleteJob(j.id).then(() => refreshMemory()).catch(reportInAppError);
                            }
                          }}
                          className="p-1 rounded text-ink-muted hover:text-neg hover:bg-hover"
                        >
                          <Trash2 className="w-3.5 h-3.5" />
                        </button>
                      </div>
                    </div>

                    <p className="select-text text-ink leading-relaxed">{j.curated_summary}</p>

                    {j.touched_modules.length > 0 && (
                      <div className="flex flex-wrap gap-1">
                        {j.touched_modules.map((mod) => (
                          <span
                            key={mod}
                            className="px-1.5 py-0.5 rounded bg-elevated border border-line select-text font-mono text-xs text-ink-soft"
                          >
                            {mod}
                          </span>
                        ))}
                      </div>
                    )}
                  </div>
                ))}
              </div>
            )}
          </section>

          {/* Pinned Facts */}
          <section className="space-y-2.5 pt-3 border-t border-line">
            <h3 className="text-xs uppercase tracking-wider text-ink-muted font-semibold">
              Pinned Architecture & Rules
            </h3>

            {activeProjectId && (
              <div className="space-y-2">
                <div className="flex flex-wrap gap-1">
                  {[
                    ["architecture", "Arch"],
                    ["ownership", "Owner"],
                    ["harness_affinity", "Harness"],
                    ["convention", "Rule"],
                  ].map(([val, lbl]) => (
                    <button
                      key={val}
                      type="button"
                      onClick={() => setFactCategory(val)}
                      className={`px-2 py-0.5 rounded-md border text-xs transition-colors ${
                        factCategory === val
                          ? "bg-brand-soft border-brand text-brand-ink font-medium"
                          : "bg-inset border-line text-ink-muted hover:text-ink"
                      }`}
                    >
                      {lbl}
                    </button>
                  ))}
                </div>
                <form className="flex gap-1.5 text-xs" onSubmit={(event) => { event.preventDefault(); void saveFact(); }}>
                  <input
                    type="text"
                    aria-label={editingFact ? "Edit project fact" : "New project fact"}
                    value={newFact}
                    disabled={savingFact}
                    onChange={(e) => setNewFact(e.target.value)}
                    placeholder="Add a project convention, owner rule, or architectural note..."
                    className="flex-1 rounded-xl bg-inset border border-line focus:border-brand px-3 py-2 text-ink focus:outline-none"
                  />
                  <button
                    type="submit"
                    disabled={savingFact || !newFact.trim()}
                    className="inline-flex items-center gap-1 px-3 py-2 rounded-xl bg-brand hover:bg-brand-hover text-white font-medium"
                  >
                    {!editingFact && <Plus className="w-3.5 h-3.5" />}
                    <span>{editingFact ? "Save" : "Pin"}</span>
                  </button>
                  {editingFact && <button type="button" disabled={savingFact}
                    onClick={() => { setEditingFact(null); setNewFact(""); }}
                    className="rounded-lg border border-line px-2">Cancel</button>}
                </form>
              </div>
            )}

            <div className="space-y-1.5">
              {memoryFacts.map((f) => (
                <div
                  key={f.id}
                  className="rounded-xl border border-line bg-inset p-3 flex items-start justify-between gap-2"
                >
                  <div className="space-y-1">
                    <span className="text-2xs uppercase px-1.5 py-0.5 rounded bg-brand-soft text-brand-ink font-mono mr-2">
                      {f.category}
                    </span>
                    <span className="select-text text-ink">{f.summary}</span>
                  </div>
                  {activeProjectId && (
                    <div className="flex shrink-0 gap-1">
                    <button type="button" aria-label="Edit fact" disabled={savingFact}
                      onClick={() => { setEditingFact(f); setFactCategory(f.category); setNewFact(f.summary); }}
                      className="p-1 text-ink-muted hover:text-ink"><Pencil className="h-3.5 w-3.5" /></button>
                    <button
                      type="button"
                      aria-label="Delete fact"
                      disabled={savingFact}
                      onClick={async () => {
                        try {
                          await api.deleteFact(activeProjectId, f.id);
                          if (editingFact?.id === f.id) { setEditingFact(null); setNewFact(""); }
                          await refreshMemory();
                        } catch (error) {
                          reportInAppError(error);
                        }
                      }}
                      className="text-ink-muted hover:text-neg p-1"
                    >
                      <Trash2 className="w-3.5 h-3.5" />
                    </button>
                    </div>
                  )}
                </div>
              ))}
            </div>
          </section>
        </div> : (
          <p className="p-5 text-sm text-ink-muted">
            Open a project to view its saved jobs and pinned notes.
          </p>
        )}
      </div>
    </ModalDialog>
  );
}
