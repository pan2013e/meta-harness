import { MemoryJobCard } from "./MemoryJobCard";
import { MemorySuggestions, useMemorySuggestions } from "./MemorySuggestions";
import { Button } from "../common/Button";
import { Badge } from "../common/Badge";
import { Checkbox, Select } from "../common/FormControls";
import { confirm } from "../common/confirm";
import { SessionReference } from "../common/SessionReference";
import { ModalDialog } from "./ModalDialog";
import { reportInAppError } from "../../inAppNotifications";
import { useEffect, useState } from "react";
import { useShallow } from "zustand/react/shallow";
import { Brain, Pencil, Plus, Search, Trash2, X } from "lucide-react";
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
  const { suggestions, setSuggestions } = useMemorySuggestions(activeProjectId);
  const [tab, setTab] = useState<"jobs" | "facts" | "suggested">("facts");
  const [member, setMember] = useState("");
  const [age, setAge] = useState("");
  const [jobType, setJobType] = useState("all");
  const [selected, setSelected] = useState<string[]>([]);
  const [deleting, setDeleting] = useState(false);
  const cutoff = age ? Date.now() - Number(age) * 86_400_000 : 0;
  const visibleJobs = memoryJobs.filter(job => {
    if ((member && job.member_handle !== member) || job.created_at < cutoff) return false;
    switch (jobType) {
      case "pinned": return job.pinned;
      case "curated": return job.curated_by !== "system";
      case "recorded": return job.curated_by === "system";
      default: return true;
    }
  });
  const members = [...new Set(memoryJobs.map(job => job.member_handle))].sort();
  const removeJobs = async () => {
    if (!selected.length || deleting) return;
    const jobs = visibleJobs.filter(job => selected.includes(job.id));
    if (!jobs.length || !await confirm({ title: `Delete ${jobs.length} ${jobs.length === 1 ? "job record" : "job records"}?`,
      body: "This removes the selected entries from Project memory.", confirmLabel: "Delete records", tone: "danger" })) return;
    setDeleting(true);
    try {
      const results = await Promise.allSettled(jobs.map(job => api.deleteJob(job.id)));
      for (const result of results) if (result.status === "rejected") reportInAppError(result.reason);
      setSelected([]);
      await refreshMemory();
    } finally { setDeleting(false); }
  };

  useEffect(() => {
    setEditingFact(null);
    setNewFact("");
    setSelected([]);
    setMember("");
    setAge("");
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
    <ModalDialog presentation="ios-sheet" label="Project memory" className="max-w-3xl border border-line-strong bg-panel shadow-2xl overflow-hidden" onClose={onClose}>
      <div className="flex max-h-[calc(var(--workspace-height,100dvh)*0.84)] min-h-0 flex-col overflow-hidden">
        <header className="px-5 py-4 border-b border-line bg-elevated/60 flex items-center justify-between gap-3">
          <div className="flex items-center gap-2.5">
            <div className="w-8 h-8 rounded-md bg-brand-soft border border-brand/30 flex items-center justify-center text-brand-ink">
              <Brain className="w-4 h-4" />
            </div>
            <div>
              <h2 id="project-memory-title" className="text-sm font-semibold text-ink">
                Project memory{activeProject ? ` · ${activeProject.name}` : ""}
              </h2>
            </div>
          </div>
          <Button variant="plain"
            type="button"
            aria-label="Close memory"
            onClick={onClose}
            className="p-2 rounded-md text-ink-muted hover:text-ink hover:bg-hover transition-colors"
          >
            <X className="w-4 h-4" />
          </Button>
        </header>

        {activeProjectId ? <div className="min-h-0 min-w-0 flex-1 overflow-x-hidden overflow-y-auto p-4 sm:p-5 space-y-5 text-xs wrap-anywhere">
          <div className="relative">
            <Search className="w-3.5 h-3.5 text-ink-muted absolute left-3 top-2.5" />
            <input
              type="text"
              value={memQuery}
              onChange={(e) => setMemQuery(e.target.value)}
              placeholder="Search jobs and project facts"
              className="w-full rounded-md bg-inset border border-line focus:border-brand pl-9 pr-3 py-2 text-xs text-ink placeholder-ink-muted focus:outline-none"
            />
          </div>

          <div className="flex flex-wrap gap-2" role="group" aria-label="Project memory sections">
            <Button className="pointer-coarse:min-h-11 pointer-coarse:min-w-11" aria-pressed={tab === "jobs"} onClick={() => setTab("jobs")}>Jobs</Button>
            <Button className="pointer-coarse:min-h-11 pointer-coarse:min-w-11" aria-pressed={tab === "facts"} onClick={() => setTab("facts")}>Facts</Button>
            <Button className="pointer-coarse:min-h-11 pointer-coarse:min-w-11" aria-pressed={tab === "suggested"} onClick={() => setTab("suggested")}>Suggested{suggestions?.length ? ` (${suggestions.length})` : ""}</Button>
          </div>
          {tab === "suggested" && <MemorySuggestions suggestions={suggestions} onDecide={async (fact, accept, summary) => {
            await api.decideProjectFact(fact.project_id, fact.id, accept, summary);
            setSuggestions(current => current?.filter(item => item.id !== fact.id));
            if (accept) await refreshMemory();
          }} />}

          {tab === "jobs" && <section className="space-y-2.5">
            <div className="flex flex-wrap items-center gap-2">
              <Select className="pointer-coarse:min-h-11!" ariaLabel="Filter jobs by member" value={member} onChange={setMember}
                options={[{ value: "", label: "All members" }, ...members.map(value => ({ value, label: `@${value}` }))]} />
              <Select className="pointer-coarse:min-h-11!" ariaLabel="Filter jobs by date" value={age} onChange={setAge}
                options={[{ value: "", label: "Any time" }, { value: "7", label: "Last 7 days" }, { value: "30", label: "Last 30 days" }, { value: "90", label: "Last 90 days" }]} />
              <Select className="pointer-coarse:min-h-11!" ariaLabel="Filter jobs by type" value={jobType} onChange={setJobType}
                options={[{ value: "all", label: "All records" }, { value: "pinned", label: "Pinned" }, { value: "curated", label: "Agent curated" }, { value: "recorded", label: "Automatically recorded" }]} />
              {selected.length > 0 && <Button variant="danger" disabled={deleting} onClick={() => void removeJobs()}>Delete selected</Button>}
            </div>
            <div className="flex items-center justify-between">
              <h3 className="text-xs text-ink-muted font-semibold">
                Recent jobs
              </h3>
              <span className="text-xs text-ink-muted font-mono">
                {visibleJobs.length} recorded
              </span>
            </div>

            {query && !matches ? (
              <p role="status" className="py-2 text-ink-muted">Searching project memory…</p>
            ) : visibleJobs.length === 0 ? (
              <div className="rounded-lg border border-line bg-inset/60 p-4 text-center text-ink-muted">
                {matches?.failed ? "Could not search project memory." : query ? "No matching jobs." : "No curated jobs yet."}
              </div>
            ) : (
              <div className="space-y-2">
                {visibleJobs.map((job) => (
                  <div className="flex items-start gap-2" key={job.id}>
                    <Checkbox ariaLabel={`Select ${job.curated_summary}`} checked={selected.includes(job.id)}
                      onChange={checked => setSelected(ids => checked ? [...ids, job.id] : ids.filter(id => id !== job.id))} />
                    <div className="min-w-0 flex-1"><MemoryJobCard job={job}
                    sessionLink={job.session_id ? <SessionReference id={job.session_id} /> : undefined}
                    onChanged={() => void refreshMemory()} />
                    {query && job.recall_reason && <p className="mt-1 text-xs text-ink-muted">{job.recall_reason}</p>}</div>
                  </div>
                ))}
              </div>
            )}
          </section>}

          {/* Pinned Facts */}
          {tab === "facts" && <section className="space-y-2.5 pt-3 border-t border-line">
            <h3 className="text-xs text-ink-muted font-semibold">
              Pinned architecture and rules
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
                    <Button variant="plain"
                      key={val}
                      type="button"
                      aria-pressed={factCategory === val}
                      onClick={() => setFactCategory(val)}
                      className={`min-h-6 border px-2 py-0.5 text-xs transition-colors pointer-coarse:min-h-11 pointer-coarse:min-w-11 ${
                        factCategory === val
                          ? "bg-brand-soft border-brand text-brand-ink font-medium"
                          : "bg-inset border-line text-ink-muted hover:text-ink"
                      }`}
                    >
                      {lbl}
                    </Button>
                  ))}
                </div>
                <form className="flex gap-1.5 text-xs" onSubmit={(event) => { event.preventDefault(); void saveFact(); }}>
                  <input
                    type="text"
                    aria-label={editingFact ? "Edit project fact" : "New project fact"}
                    value={newFact}
                    disabled={savingFact}
                    onChange={(e) => setNewFact(e.target.value)}
                    placeholder="Add a project convention, owner rule, or architectural note…"
                    className="flex-1 rounded-md bg-inset border border-line focus:border-brand px-3 py-2 text-ink focus:outline-none"
                  />
                  <Button variant="primary" type="submit" icon={editingFact ? undefined : Plus} disabled={savingFact || !newFact.trim()}>
                    {editingFact ? "Save" : "Pin"}
                  </Button>
                  {editingFact && <Button variant="plain" type="button" disabled={savingFact}
                    onClick={() => { setEditingFact(null); setNewFact(""); }}
                    className="rounded-md border border-line px-2">Cancel</Button>}
                </form>
              </div>
            )}

            <div className="space-y-1.5">
              {memoryFacts.map((f) => (
                <div
                  key={f.id}
                  className="rounded-lg border border-line bg-inset p-3 flex items-start justify-between gap-2"
                >
                  <div className="flex min-w-0 flex-col items-start gap-1">
                    <Badge tone="brand">{f.category.charAt(0).toUpperCase() + f.category.slice(1).replaceAll("_", " ")}</Badge>
                    <span className="select-text text-ink">{f.summary}</span>
                  </div>
                  {activeProjectId && (
                    <div className="flex shrink-0 gap-1">
                    <Button variant="plain" type="button" aria-label="Edit fact" disabled={savingFact}
                      onClick={() => { setEditingFact(f); setFactCategory(f.category); setNewFact(f.summary); }}
                      className="p-1 text-ink-muted hover:text-ink"><Pencil className="h-3.5 w-3.5" /></Button>
                    <Button variant="plain"
                      type="button"
                      aria-label="Delete fact"
                      disabled={savingFact}
                      onClick={async () => {
                        if (!await confirm({ title: "Delete this fact?", body: "This removes the fact from Project memory.", confirmLabel: "Delete fact", tone: "danger" })) return;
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
                    </Button>
                    </div>
                  )}
                </div>
              ))}
            </div>
          </section>}
        </div> : (
          <p className="p-5 text-sm text-ink-muted">
            Open a project to view its saved jobs and pinned notes.
          </p>
        )}
      </div>
    </ModalDialog>
  );
}
