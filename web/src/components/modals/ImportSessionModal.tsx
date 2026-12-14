import { Tooltip } from "../common/Tooltip";
import { Button } from "../common/Button";
import { useEffect, useRef, useState, type KeyboardEvent } from "react";
import { Download, RefreshCw, Upload, X } from "lucide-react";
import { api } from "../../api/client";
import { notifyInApp, reportInAppError } from "../../inAppNotifications";
import { chatAdapterAvailable, useAppStore } from "../../store/useAppStore";
import type { NativeImportPreview, NativeImportTarget, NativeProfile, NativeSessionCandidate } from "../../types/api";
import { HarnessAvatar } from "../common/Badges";
import { Checkbox, Disclosure, SearchInput, Select } from "../common/FormControls";
import { LoadingRows } from "../common/LoadingRows";
import { ModalDialog } from "./ModalDialog";

const adapters = [
  { value: "", label: "All" }, { value: "codex", label: "Codex" },
  { value: "claude", label: "Claude" }, { value: "antigravity", label: "Antigravity" },
];
const labels: Record<NativeProfile, string> = { default: "Default profile", separate: "Separate profile" };
const relative = new Intl.RelativeTimeFormat(undefined, { numeric: "auto" });
const MAX_TRAJECTORY_BYTES = 64 * 1024 * 1024;

function stamp(timestamp: number) {
  const minutes = Math.round((timestamp - Date.now()) / 60_000);
  if (Math.abs(minutes) < 60) return relative.format(minutes, "minute");
  const hours = Math.round(minutes / 60);
  return Math.abs(hours) < 24 ? relative.format(hours, "hour") : relative.format(Math.round(hours / 24), "day");
}

function rowKey(row: NativeSessionCandidate) {
  return [row.adapter_id, row.profile, row.native_id].join(":");
}

export function ImportSessionModal({ onClose }: { onClose: () => void }) {
  const [adapter, setAdapter] = useState("");
  const [profile, setProfile] = useState("");
  const [query, setQuery] = useState("");
  const [includeManaged, setIncludeManaged] = useState(false);
  const [reload, setReload] = useState(0);
  const [results, setResults] = useState<Awaited<ReturnType<typeof api.listNativeSessions>>>();
  const [loading, setLoading] = useState(true);
  const [listError, setListError] = useState("");
  const [selection, setSelection] = useState("");
  const list = useRef<HTMLDivElement>(null);
  const selected = results?.sessions.find((row) => rowKey(row) === selection);
  const [busy, setBusy] = useState(false);
  const [valid, setValid] = useState(false);
  const uploadInput = useRef<HTMLInputElement>(null);
  const [upload, setUpload] = useState<File | null>(null);
  const [uploadProject, setUploadProject] = useState("");
  const [uploadProgress, setUploadProgress] = useState<number>();
  const [uploadError, setUploadError] = useState("");
  const refresh = () => setReload((count) => count + 1);
  const close = () => { if (!busy) onClose(); };

  useEffect(() => {
    const controller = new AbortController();
    const params = new URLSearchParams({ include_managed: String(includeManaged), q: query });
    if (adapter) params.set("adapter", adapter);
    if (profile) params.set("profile", profile);
    const timer = window.setTimeout(() => {
      setLoading(true);
      setListError("");
      void api.listNativeSessions(params, controller.signal).then((response) => {
        setResults(response);
        setSelection((key) => response.sessions.some((row) => rowKey(row) === key) ? key : "");
      }).catch((error: Error) => {
        if (!controller.signal.aborted) setListError(error.message);
      }).finally(() => { if (!controller.signal.aborted) setLoading(false); });
    }, query ? 220 : 0);
    return () => { controller.abort(); window.clearTimeout(timer); };
  }, [adapter, includeManaged, profile, query, reload]);

  const navigate = (event: KeyboardEvent<HTMLElement>) => {
    const rows = results?.sessions ?? [];
    if (busy || !rows.length || !["ArrowUp", "ArrowDown"].includes(event.key)) return;
    event.preventDefault();
    const index = rows.findIndex((row) => rowKey(row) === selection);
    const next = index < 0 ? (event.key === "ArrowDown" ? 0 : rows.length - 1)
      : (index + (event.key === "ArrowDown" ? 1 : rows.length - 1)) % rows.length;
    setSelection(rowKey(rows[next]));
    const button = list.current?.querySelectorAll<HTMLButtonElement>("[data-native-session]")[next];
    if (event.currentTarget === list.current) button?.focus();
    button?.scrollIntoView({ block: "nearest" });
  };

  const profileOptions = results?.profiles[adapter || selected?.adapter_id || ""] ?? [];
  const openImportedSession = (session: Awaited<ReturnType<typeof api.importNativeSession>>["session"]) => {
    notifyInApp(`Imported “${session.title}”.`, "success");
    onClose();
    void useAppStore.getState().selectProject(session.project_id, session.id).catch(reportInAppError);
  };
  const submitUpload = async () => {
    if (!upload || busy) return;
    setBusy(true);
    setUploadProgress(undefined);
    setUploadError("");
    try {
      const { session } = await api.uploadNativeSession(upload, uploadProject, setUploadProgress);
      openImportedSession(session);
    } catch (cause) {
      const message = cause instanceof Error ? cause.message : "Could not import the trajectory.";
      setUploadError(message);
      reportInAppError(message);
    } finally {
      setBusy(false);
    }
  };

  return (
    <ModalDialog presentation="ios-sheet" label="Import harness session" onClose={close} dismissible={!busy}
      className="max-w-4xl h-[min(80dvh,680px)] flex flex-col overflow-hidden border border-line-strong bg-panel shadow-2xl">
      <header className="h-12 shrink-0 px-4 border-b border-line flex items-center justify-between">
        <div className="flex items-baseline gap-2">
          <h2 className="text-base font-semibold text-ink">Import harness session</h2>
          <span className="text-xs text-ink-muted">{results?.sessions.length ?? 0} sessions found</span>
        </div>
        <div className="flex items-center gap-1">
          <Button variant="plain" type="button" className="mh-btn-ghost p-1.5" tooltip="Refresh list" aria-label="Refresh list" onClick={refresh} disabled={busy}>
            <RefreshCw className={`h-4 w-4 ${loading ? "animate-spin" : ""}`} />
          </Button>
          <Button variant="plain" type="button" className="mh-btn-ghost p-1.5" tooltip="Close" aria-label="Close" onClick={close} disabled={busy}>
            <X className="h-4 w-4" />
          </Button>
        </div>
      </header>
      <div className="px-4 py-2.5 border-b border-line bg-elevated/40 flex flex-wrap items-center gap-2">
        <Button size="sm" icon={Upload} disabled={busy} onClick={() => uploadInput.current?.click()}>Upload trajectory file…</Button>
        <input type="file" ref={uploadInput} accept=".jsonl,.ndjson" hidden
          onChange={(event) => {
            const file = event.currentTarget.files?.[0];
            event.currentTarget.value = "";
            if (!file || busy) return;
            setUpload(file);
            setUploadError(file.size > MAX_TRAJECTORY_BYTES ? "The trajectory exceeds the 64 MiB upload limit." : "");
            setUploadProgress(undefined);
          }} />
        {!upload && <>
        <SearchInput className="flex-1 min-w-[180px]" size="sm" autoFocus ariaLabel="Filter native sessions"
          placeholder="Filter by title, message, or folder…" value={query} onChange={(text) => { if (!busy) setQuery(text); }} onKeyDown={navigate} />
        <div role="group" aria-label="Harness" className="flex items-center gap-1">
          {adapters.map(({ value, label }) => (
            <Button variant="plain" key={value} type="button" aria-pressed={value === adapter}
              className={`h-7 px-2.5 rounded-md text-xs font-medium border ${value === adapter ? "bg-brand-soft text-brand-ink border-brand/30" : "border-transparent text-ink-soft hover:bg-hover"}`}
              onClick={() => { setAdapter(value); setProfile(""); setSelection(""); }} disabled={busy}>{label}</Button>
          ))}
        </div>
        {profileOptions.length > 1 && <Select size="sm" ariaLabel="Harness profile" value={profile} disabled={busy}
          onChange={(value) => { if (!adapter && selected && value) setAdapter(selected.adapter_id); setProfile(value); setSelection(""); }}
          options={[{ value: "", label: "Active profile" }, ...profileOptions.map((value) => ({ value, label: labels[value] }))]} />}
        <label className="flex items-center gap-1.5 text-xs text-ink-soft">
          <Checkbox checked={includeManaged} onChange={setIncludeManaged} disabled={busy} /> Show already imported
        </label>
        </>}
      </div>
      {upload ? (
        <form id="import-session-form" className="min-h-0 flex-1 space-y-4 overflow-y-auto p-4"
          onSubmit={(event) => { event.preventDefault(); void submitUpload(); }}>
          <div className="settings-card space-y-2">
            <h3 className="settings-heading">Trajectory file</h3>
            <p className="wrap-break-word text-sm">{upload.name}</p>
            <p className="text-xs text-ink-muted">Codex, Claude Code, and Antigravity JSONL histories up to 64 MiB. The imported chat starts with fresh agent context.</p>
          </div>
          <div className="settings-card space-y-2">
            <h3 className="settings-heading">Target workspace</h3>
            <Select size="sm" ariaLabel="Target workspace" value={uploadProject} disabled={busy}
              onChange={setUploadProject}
              options={[{ value: "", label: "Quick Session" }, ...(results?.projects ?? []).map(({ id, name }) => ({ value: id, label: name }))]} />
          </div>
          {busy && <div>
            <progress className="w-full accent-brand" aria-label="Trajectory upload"
              max={100} value={uploadProgress === 100 ? undefined : uploadProgress} />
            <p role="status" className="text-xs text-ink-muted">
              {uploadProgress === 100 ? "Creating chat…" : uploadProgress == null ? "Uploading…" : `Uploading… ${uploadProgress}%`}
            </p>
          </div>}
          {uploadError && <p role="alert" className="text-sm text-neg">{uploadError}</p>}
        </form>
      ) : (
      <div className="flex-1 min-h-0 grid grid-cols-1 grid-rows-[minmax(0,1fr)_minmax(0,1fr)] md:grid-rows-1 md:grid-cols-[minmax(0,1.05fr)_minmax(0,1fr)] divide-y md:divide-y-0 md:divide-x divide-line">
        <div className="overflow-y-auto p-2 space-y-1" ref={list} onKeyDown={navigate} aria-label="Native sessions">
          {(listError || Boolean(results?.errors.length)) && <div role="alert" className="rounded-md bg-neg-soft px-3 py-2 text-xs text-neg">
            {listError || results?.errors.join(" · ")}
            <Button variant="plain" className="mh-btn-ghost ml-2" type="button" onClick={refresh}>Retry</Button>
          </div>}
          {loading ? <LoadingRows label="Scanning native sessions" /> : !results?.sessions.length && !listError ? (
            <div className="flex h-full min-h-28 flex-col items-center justify-center gap-2 text-center text-xs text-ink-muted">
              <Download className="h-4 w-4" />
              <p className="font-medium text-ink">No local harness sessions found</p>
              <p>Check the selected CLI profile and filters.</p>
            </div>
          ) : results?.sessions.map((row) => (
            <Button variant="plain" key={rowKey(row)} type="button" disabled={busy} data-native-session aria-pressed={selection === rowKey(row)}
              onClick={() => setSelection(rowKey(row))}
              className={`w-full text-left rounded-md px-3 py-2.5 border transition-colors ${selection === rowKey(row) ? "border-brand/40 bg-brand-soft/60" : "border-transparent hover:bg-hover"}`}>
              <div className="flex min-w-0 items-center gap-2">
                <HarnessAvatar handle={row.adapter_id} adapterId={row.adapter_id} size="sm" />
                <span className="min-w-0 flex-1 truncate text-xs font-semibold text-ink">{row.title}</span>
                <time className="shrink-0 text-xs text-ink-muted">{stamp(row.updated_at)}</time>
              </div>
              {row.cwd ? (
                <Tooltip asChild text={row.cwd}><div className="truncate font-mono text-xs text-ink-soft">{row.cwd}</div></Tooltip>
              ) : <div className="text-xs text-ink-muted">No workspace path</div>}
              <div className="flex items-center gap-1.5 truncate text-xs text-ink-muted">
                <span>{row.message_count} messages</span>
                <span className={`rounded-sm px-1.5 ${row.matched_project ? "bg-pos-soft text-pos" : "bg-elevated"}`}>
                  {row.matched_project ? "Matched project" : row.new_project_root ? "New project" : "Quick Session"}
                </span>
                {row.already_managed && <span className="rounded-sm bg-elevated px-1.5">Imported</span>}
              </div>
            </Button>
          ))}
        </div>
        <div className="overflow-y-auto p-4 space-y-4 bg-app/40">
          {selected ? <ImportInspector key={rowKey(selected)} row={selected} projects={results?.projects ?? []}
            onBusy={setBusy} onValid={setValid} busy={busy} onImported={openImportedSession} /> : (
            <p className="grid h-full place-items-center text-center text-xs text-ink-muted">Select a session to inspect and configure import.</p>
          )}
        </div>
      </div>
      )}
      <footer className="px-4 py-3 border-t border-line bg-panel flex items-center justify-between gap-3">
        <span className="text-xs text-ink-muted">Your original CLI session stays untouched.</span>
        <div className="dialog-actions flex shrink-0 items-center gap-2">
          <Button type="button" onClick={upload ? () => setUpload(null) : close} disabled={busy}>{upload ? "Back" : "Cancel"}</Button>
          <Button variant="primary" type="submit" form="import-session-form" loading={busy}
            disabled={upload ? upload.size > MAX_TRAJECTORY_BYTES : !selected || !valid}>
            {busy ? "Importing…" : "Import session"}
          </Button>
        </div>
      </footer>
    </ModalDialog>
  );
}

function ImportInspector({ row, projects, busy, onBusy, onValid, onImported }: {
  row: NativeSessionCandidate; projects: Awaited<ReturnType<typeof api.listNativeSessions>>["projects"];
  busy: boolean; onBusy: (busy: boolean) => void; onValid: (valid: boolean) => void;
  onImported: (session: Awaited<ReturnType<typeof api.importNativeSession>>["session"]) => void;
}) {
  const config = useAppStore((state) => state.adapters);
  const probes = useAppStore((state) => state.probes);
  const remote = useAppStore((state) => state.remoteAccess);
  const personas = useAppStore((state) => state.globalPersonas);
  const [title, setTitle] = useState(row.title);
  const [target, setTarget] = useState(row.matched_project || row.new_project_root ? "auto" : "quick");
  const [project, setProject] = useState(projects[0]?.id ?? "");
  const [members, setMembers] = useState([row.adapter_id]);
  const [orchestrator, setOrchestrator] = useState(row.adapter_id);
  const [preview, setPreview] = useState<NativeImportPreview>();
  const [previewError, setPreviewError] = useState("");
  const [error, setError] = useState("");
  const valid = Boolean(title.trim()) && (target !== "project" || Boolean(project));
  useEffect(() => { onValid(valid); }, [onValid, valid]);
  const installed = new Set(probes.filter((probe) => chatAdapterAvailable(probe, remote)).map(({ adapter_id }) => adapter_id));
  const roster = [
    { handle: row.adapter_id, name: config[row.adapter_id]?.display_name ?? row.adapter_id },
    ...Object.entries(config).filter(([id]) => id !== row.adapter_id && installed.has(id))
      .map(([handle, adapter]) => ({ handle, name: adapter.display_name })),
    ...personas.filter((persona) => installed.has(persona.adapter_id) && !(persona.handle in config))
      .map(({ handle, display_name }) => ({ handle, name: display_name })),
  ];

  useEffect(() => {
    const controller = new AbortController();
    void api.previewNativeSession(row, controller.signal).then(setPreview)
      .catch((cause: Error) => { if (!controller.signal.aborted) setPreviewError(cause.message); });
    return () => controller.abort();
  }, [row]);

  const submit = async () => {
    if (busy || !title.trim() || (target === "project" && !project)) return;
    onBusy(true);
    setError("");
    try {
      const destination: NativeImportTarget = target === "project" ? { kind: "project", project_id: project }
        : { kind: target === "auto" ? "auto" : "quick" };
      const { session } = await api.importNativeSession({
        adapter_id: row.adapter_id, native_id: row.native_id, profile: row.profile, title,
        target: destination, members, orchestrator_member: orchestrator,
      });
      onImported(session);
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : String(cause));
      reportInAppError(cause);
    } finally {
      onBusy(false);
    }
  };

  return (
    <form id="import-session-form" className="space-y-4" onSubmit={(event) => { event.preventDefault(); void submit(); }}>
      <div className="settings-card space-y-2">
        <label className="settings-heading block" htmlFor="native-session-title">Session title</label>
        <input id="native-session-title" className="mh-input w-full" value={title} required disabled={busy}
          onChange={(event) => setTitle(event.currentTarget.value)} />
        <div className="flex flex-wrap gap-x-2 gap-y-1 text-xs text-ink-muted">
          <span>{roster[0].name}</span>{!remote && <span>{labels[row.profile]}</span>}<span>{row.message_count} messages</span>
          <span>{row.step_count} Turn Steps</span>
          {preview && <span className={preview.native_fork_available ? "text-pos" : "text-ink-muted"}>
            {preview.native_fork_available ? "Native fork available" : "Transcript copy (fresh context)"}
          </span>}
        </div>
        {preview ? <Disclosure label="Recent messages" defaultOpen>
          <div className="max-h-36 overflow-y-auto rounded-md border border-line bg-inset p-2.5 space-y-2 text-xs">
            {preview.messages.map((message, index) => <div key={index}>
              <span className="font-medium text-ink">{message.sender === "user" ? "User" : roster[0].name}</span>
              <p className="whitespace-pre-wrap break-words text-ink-soft">{message.content}</p>
            </div>)}
          </div>
        </Disclosure> : previewError ? <p className="text-xs text-neg">{previewError}</p> : <LoadingRows label="Loading preview" rows={2} />}
      </div>
      <div className="settings-card space-y-2">
        <h3 className="settings-heading">Target workspace</h3>
        <Select size="sm" ariaLabel="Target workspace" value={target} disabled={busy} onChange={setTarget}
          options={[
            ...(row.matched_project ? [{ value: "auto", label: row.matched_project.name }]
              : row.new_project_root ? [{ value: "auto", label: "Auto-create project" }] : []),
            { value: "project", label: "Existing project…", disabled: !projects.length },
            { value: "quick", label: "Quick Session" },
          ]} />
        {target === "auto" && <p className="break-all text-xs font-mono text-ink-muted">{row.matched_project?.root_path ?? row.new_project_root}</p>}
        {target === "project" && <Select size="sm" ariaLabel="Existing project" value={project} disabled={busy}
          onChange={setProject} options={projects.map(({ id, name }) => ({ value: id, label: name }))} />}
      </div>
      <div className="settings-card space-y-2">
        <h3 className="settings-heading">Session roster</h3>
        {roster.map(({ handle, name }) => <label key={handle} className="flex items-center gap-2 text-xs text-ink-soft">
          <Checkbox checked={members.includes(handle)} disabled={busy || handle === row.adapter_id}
            onChange={(checked) => {
              setMembers((current) => checked ? [...current, handle] : current.filter((member) => member !== handle));
              if (!checked && orchestrator === handle) setOrchestrator(row.adapter_id);
            }} />
          {name}
          {handle === row.adapter_id && <span className="rounded-sm bg-brand-soft px-1.5 text-xs text-brand-ink">Source</span>}
        </label>)}
        <label className="settings-group-label block" htmlFor="native-orchestrator">Orchestrator</label>
        <Select size="sm" id="native-orchestrator" value={orchestrator} onChange={setOrchestrator} disabled={busy}
          options={roster.filter(({ handle }) => members.includes(handle)).map(({ handle, name }) => ({ value: handle, label: name }))} />
      </div>
      {error && <div role="alert" className="rounded-md bg-neg-soft px-3 py-2 text-xs text-neg">{error}</div>}
    </form>
  );
}
