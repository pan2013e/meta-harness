import { ModalDialog } from "./ModalDialog";
import { HelpBubble } from "../common/HelpBubble";
import { useCallback, useEffect, useId, useMemo, useRef, useState } from "react";
import {
  ArrowUp,
  ChevronRight,
  FolderGit2,
  FolderOpen,
  FolderPlus,
  GitFork,
  Loader2,
  Search,
  X,
} from "lucide-react";
import { notifyInApp, reportInAppError } from "../../inAppNotifications";
import { api } from "../../api/client";
import { useAppStore } from "../../store/useAppStore";
import { GitHubRepositoryPicker } from "./GitHubRepositoryPicker";
import type { FsEntry, SshFolderListing, SshProjectCheck, SshProjectLocation, VfsDriverStatus } from "../../types/api";

const betaBadge = "shrink-0 rounded border border-warn/30 bg-warn-soft px-1 py-0.5 text-[9px] leading-none text-warn";

function stripOuterQuotes(raw: string): string {
  const s = raw.trim();
  if (
    s.length >= 2 &&
    ((s.startsWith('"') && s.endsWith('"')) || (s.startsWith("'") && s.endsWith("'")))
  ) {
    return s.slice(1, -1).trim();
  }
  return s;
}

function splitBreadcrumbs(pathStr: string): Array<{ label: string; path: string }> {
  if (!pathStr) return [];
  const isWin = pathStr.includes("\\") || /^[a-zA-Z]:/.test(pathStr);
  if (isWin) {
    const normalized = pathStr.replace(/\//g, "\\");
    const driveMatch = normalized.match(/^([a-zA-Z]:\\)(.*)$/);
    if (!driveMatch) return [{ label: pathStr, path: pathStr }];
    const drive = driveMatch[1];
    const rest = driveMatch[2].split("\\").filter(Boolean);
    const crumbs: Array<{ label: string; path: string }> = [
      { label: drive.slice(0, 2), path: drive },
    ];
    let acc = drive;
    for (const part of rest) {
      acc = acc.endsWith("\\") ? `${acc}${part}` : `${acc}\\${part}`;
      crumbs.push({ label: part, path: acc });
    }
    return crumbs;
  }

  const parts = pathStr.split("/").filter(Boolean);
  const crumbs: Array<{ label: string; path: string }> = [{ label: "/", path: "/" }];
  let acc = "";
  for (const part of parts) {
    acc = `${acc}/${part}`;
    crumbs.push({ label: part, path: acc });
  }
  return crumbs;
}

export function FolderPickerModal({
  onClose,
  onSelect,
  onClone,
  onOpenSsh,
  initialMode = "open",
  purpose = "project",
}: {
  onClose: () => void;
  purpose?: "project" | "skill";
  onSelect: (path: string, signal: AbortSignal) => Promise<void>;
  onClone?: (source: string, destination: string, signal: AbortSignal, githubRepository?: string) => Promise<void>;
  onOpenSsh?: (location: SshProjectLocation, signal: AbortSignal) => Promise<void>;
  initialMode?: "open" | "clone" | "ssh";
}) {
  const projects = useAppStore((state) => state.projects);
  const pickingSkill = purpose === "skill";
  const [mode, setMode] = useState(() => pickingSkill ? "open" : initialMode === "ssh" && !onOpenSsh || initialMode === "clone" && !onClone ? "open" : initialMode);
  const cloning = mode === "clone";
  const remote = mode === "ssh";
  const pickerTitle = pickingSkill ? "Select Skill Folder" : remote ? "Open SSH Repository" : cloning ? "Clone Repository" : "Open Project Folder";
  const cloneFormId = useId();
  const sshFormId = useId();
  const locationId = useId();
  const canChooseLocation = !pickingSkill && Boolean(onOpenSsh);
  const activeLocation = remote ? "ssh" : "open";
  const localTab = useRef<HTMLButtonElement>(null);
  const remoteTab = useRef<HTMLButtonElement>(null);
  const [browseLocal, setBrowseLocal] = useState(!remote);
  const [sshTarget, setSshTarget] = useState("");
  const [sshPath, setSshPath] = useState("");
  const [sshDriver, setSshDriver] = useState<VfsDriverStatus | null>(null);
  const [sshRepository, setSshRepository] = useState<SshProjectCheck["repository_state"]>();
  const [sshRepositoryMessage, setSshRepositoryMessage] = useState("");
  const [sshFolders, setSshFolders] = useState<SshFolderListing | null>(null);
  const [sshError, setSshError] = useState("");
  const location = { ssh_target: sshTarget.trim(), ssh_remote_path: sshPath.trim() };
  const sshReady = Boolean(location.ssh_target && location.ssh_remote_path);
  const [manualRepository, setManualRepository] = useState("");
  const [cloneSource, setCloneSource] = useState<"url" | "github">("url");
  const [githubRepository, setGithubRepository] = useState<string | null>(null);
  const githubSelection = cloneSource === "github" ? githubRepository : null;
  const repository = cloneSource === "url" ? manualRepository : githubSelection ? `https://github.com/${githubSelection}.git` : "";
  const [destinationDraft, setDestinationDraft] = useState<string | null>(null);
  const [cloneError, setCloneError] = useState("");
  const [sharedRoot, setSharedRoot] = useState<string | null>(null);
  const [current, setCurrent] = useState("");
  const [parent, setParent] = useState<string | null>(null);
  const [entries, setEntries] = useState<FsEntry[]>([]);
  const [filterQuery, setFilterQuery] = useState("");
  const [loading, setLoading] = useState(true);
  const [submitting, setSubmitting] = useState(false);
  const [manualPath, setManualPath] = useState("");
  const [selectedPath, setSelectedPath] = useState("");
  const [folderName, setFolderName] = useState<string | null>(null);
  const [creating, setCreating] = useState(false);
  const browseRequest = useRef<AbortController | null>(null);
  const openRequest = useRef<AbortController | null>(null);
  const folderRequest = useRef<AbortController | null>(null);
  const folderParent = current || sharedRoot;
  const repoName = repository.trim().replace(/[\\/]+$/, "").split(/[\\/:]/).at(-1)?.replace(/\.git$/i, "");
  const separator = folderParent?.includes("\\") ? "\\" : "/";
  const suggestedDestination = folderParent && repoName && repoName !== "." && repoName !== ".."
    ? `${folderParent}${folderParent.endsWith(separator) ? "" : separator}${repoName}` : "";
  const destination = stripOuterQuotes(destinationDraft ?? suggestedDestination);

  const load = useCallback(async (rawPath?: string) => {
    if (folderRequest.current || openRequest.current) return;
    const target = rawPath ? stripOuterQuotes(rawPath) : undefined;
    browseRequest.current?.abort();
    const request = new AbortController();
    browseRequest.current = request;
    const timeout = AbortSignal.timeout(10_000);
    const signal = AbortSignal.any([request.signal, timeout]);
    setLoading(true);
    setFilterQuery("");
    setFolderName(null);
    try {
      const res = await api.listFs(target, signal);
      if (signal.aborted) return;
      setCurrent(res.current);
      setSharedRoot(res.root ?? null);
      setParent(res.parent);
      setEntries(res.entries);
      setManualPath(res.current);
      setSelectedPath(res.current);
      setDestinationDraft(null);
      setCloneError("");
    } catch (e) {
      if (!request.signal.aborted) {
        const message = e instanceof Error ? e.message : String(e);
        notifyInApp(timeout.aborted ? "Reading folders timed out. Try entering the folder path directly." : message, "error");
      }
    } finally {
      if (browseRequest.current === request) {
        browseRequest.current = null;
        if (!request.signal.aborted) setLoading(false);
      }
    }
  }, []);

  useEffect(() => {
    if (browseLocal) void load();
  }, [browseLocal, load]);

  useEffect(() => {
    return () => {
      browseRequest.current?.abort();
      openRequest.current?.abort();
      folderRequest.current?.abort();
    };
  }, []);

  const submit = async (action: (signal: AbortSignal) => Promise<void>, onError = reportInAppError) => {
    if (openRequest.current || folderRequest.current) return;
    const request = new AbortController();
    openRequest.current = request;
    setSubmitting(true);
    try {
      await action(request.signal);
    } catch (e) {
      if (!request.signal.aborted) onError(e);
    } finally {
      openRequest.current = null;
      if (!request.signal.aborted) setSubmitting(false);
    }
  };

  const submitPath = (raw: string) => {
    const cleaned = stripOuterQuotes(raw);
    if (cleaned) void submit((signal) => onSelect(cleaned, signal));
  };

  const submitClone = () => {
    if (!onClone || !repository.trim() || !destination) return;
    setCloneError("");
    void submit((signal) => githubSelection
      ? onClone(repository.trim(), destination, signal, githubSelection)
      : onClone(repository.trim(), destination, signal), (error) => {
      setCloneError(error instanceof Error ? error.message : String(error));
    });
  };

  const showSshError = (error: unknown) => {
    setSshDriver(null);
    setSshError(error instanceof Error ? error.message : String(error));
  };
  const resetSshCheck = () => {
    setSshDriver(null);
    setSshRepository(undefined);
    setSshRepositoryMessage("");
    setSshError("");
  };
  const acceptSshCheck = (result: SshProjectCheck) => {
    if (result.ssh_remote_path !== sshPath) setSshFolders(null);
    setSshPath(result.ssh_remote_path);
    setSshDriver(result.driver);
    setSshRepository(result.repository_state ?? "ready");
    setSshRepositoryMessage(result.repository_message ?? "");
  };
  const browseSsh = (path: string) => {
    if (!location.ssh_target) return;
    setSshError("");
    void submit(async (signal) => {
      const folders = await api.browseSshFolders(location.ssh_target, path, signal);
      if (signal.aborted) return;
      if (folders.current !== location.ssh_remote_path) resetSshCheck();
      setSshFolders(folders);
      setSshPath(folders.current);
    }, (error) => setSshError(error instanceof Error ? error.message : String(error)));
  };
  const checkSsh = () => {
    if (!sshReady) return;
    resetSshCheck();
    void submit(async (signal) => {
      const result = await api.checkSshProject(location, signal);
      if (signal.aborted) return;
      acceptSshCheck(result);
    }, showSshError);
  };
  const initializeSsh = () => {
    if (!sshReady || (sshRepository !== "missing" && sshRepository !== "empty")) return;
    setSshError("");
    void submit(async (signal) => {
      const result = await api.initializeSshProject(
        location, sshRepository === "missing" ? "initialize" : "initial_commit", signal,
      );
      if (!signal.aborted) acceptSshCheck(result);
    }, showSshError);
  };
  const submitSsh = () => {
    if (!onOpenSsh || !sshReady || sshDriver?.available === false
        || (sshRepository && sshRepository !== "ready")) return;
    setSshError("");
    void submit(async (signal) => {
      if (sshRepository === "ready") {
        await onOpenSsh(location, signal);
        return;
      }
      const result = await api.checkSshProject(location, signal);
      if (signal.aborted) return;
      acceptSshCheck(result);
      if (result.driver.available && (!result.repository_state || result.repository_state === "ready")) {
        await onOpenSsh({ ssh_target: result.ssh_target, ssh_remote_path: result.ssh_remote_path }, signal);
      }
    }, showSshError);
  };

  const selectCloneDestination = (path: string) => {
    setDestinationDraft(path);
    setCloneError("");
  };

  const createFolder = async () => {
    const name = folderName?.trim();
    if (!folderParent || !name || loading || openRequest.current || folderRequest.current) return;
    const request = new AbortController();
    folderRequest.current = request;
    setCreating(true);
    let path: string | undefined;
    try {
      ({ path } = await api.createFolder(folderParent, name, request.signal));
    } catch (error) {
      if (!request.signal.aborted) reportInAppError(error);
    } finally {
      folderRequest.current = null;
      if (!request.signal.aborted) setCreating(false);
    }
    if (path && !request.signal.aborted) {
      setManualPath(path);
      setSelectedPath(path);
      void load(path);
    }
  };

  const breadcrumbs = useMemo(() => {
    const crumbs = splitBreadcrumbs(current);
    return sharedRoot ? crumbs.filter((crumb) => crumb.path === sharedRoot || crumb.path.startsWith(sharedRoot + "/")) : crumbs;
  }, [current, sharedRoot]);
  const visibleEntries = useMemo(() => {
    const q = filterQuery.trim().toLowerCase();
    return q
      ? entries.filter((item) => item.name.toLowerCase().includes(q))
      : entries;
  }, [entries, filterQuery]);
  const effectiveTarget = stripOuterQuotes(manualPath || selectedPath || current);
  const footerPath = remote ? "" : cloning ? destination : effectiveTarget;
  const locationUnavailable = submitting || creating;
  const pickLocation = (location: "open" | "ssh") => {
    setMode(location);
    if (location === "open") setBrowseLocal(true);
  };

  return (
    <ModalDialog label={remote ? pickerTitle + " (Beta)" : pickerTitle} className="max-w-2xl rounded-2xl border border-line-strong bg-panel shadow-2xl overflow-hidden" onClose={onClose}>
      <div className="flex max-h-[calc(var(--workspace-height,100dvh)*0.84)] min-h-0 flex-col overflow-hidden">
        {/* Header */}
        <div className="px-5 py-3.5 border-b border-line flex items-center justify-between bg-elevated/60">
          <div className="flex items-center gap-2.5">
            <div className="w-7 h-7 rounded-lg bg-brand-soft border border-brand/30 flex items-center justify-center text-brand-ink">
              <FolderOpen className="w-4 h-4" />
            </div>
            <div className="flex items-center gap-1">
              <h2 className="text-sm font-semibold text-ink">{pickerTitle}</h2>
              {remote && <span aria-hidden="true" className={betaBadge}>Beta</span>}
              <HelpBubble topic={pickerTitle}>
                {pickingSkill ? "Browse directories or paste the path to a skill folder." : remote
                  ? "Connect using your existing OpenSSH configuration and host keys. Enter a Git repository path on the remote host."
                  : cloning
                  ? "Browse to a parent folder to suggest a new checkout path, or select an empty folder to clone into it. Cloning continues if you close the picker."
                  : "Browse directories or paste the path to a local repository."}
              </HelpBubble>
            </div>
          </div>
          <button
            type="button"
            aria-label="Close folder picker"
            onClick={onClose}
            className="p-1.5 rounded-lg text-ink-muted hover:text-ink hover:bg-hover transition-colors"
          >
            <X className="w-4 h-4" />
          </button>
        </div>

        {canChooseLocation && (
          <div className="shrink-0 border-b border-line px-4 py-2.5 sm:px-5">
            <div role="tablist" aria-label="Project location"
              className="inline-grid max-w-full grid-cols-2 gap-1 rounded-xl border border-line bg-inset p-1"
              onKeyDown={(event) => {
                if (locationUnavailable) return;
                const next = event.key === "Home" ? "open" : event.key === "End" ? "ssh"
                  : event.key === "ArrowLeft" || event.key === "ArrowRight" ? (remote ? "open" : "ssh")
                  : null;
                if (!next) return;
                event.preventDefault();
                if (next !== activeLocation) pickLocation(next);
                (next === "open" ? localTab : remoteTab).current?.focus();
              }}>
              {(["open", "ssh"] as const).map((location) => (
                <button key={location} ref={location === "open" ? localTab : remoteTab}
                  id={`${locationId}-${location}`} type="button" role="tab"
                  aria-label={location === "ssh" ? "Remote SSH (Beta)" : undefined}
                  aria-controls={`${locationId}-panel`} aria-selected={location === activeLocation}
                  tabIndex={location === activeLocation ? 0 : -1} disabled={locationUnavailable}
                  className="inline-flex min-w-0 items-center justify-center gap-1.5 rounded-lg border border-transparent px-3 py-1.5 text-xs font-medium text-ink-muted transition-colors hover:bg-hover hover:text-ink focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-brand disabled:opacity-50 aria-selected:border-brand/30 aria-selected:bg-brand-soft aria-selected:text-brand-ink"
                  onClick={() => pickLocation(location)}>
                  {location === "open" ? "Local Folder" : "Remote SSH"}
                  {location === "ssh" && <span aria-hidden="true" className={betaBadge}>Beta</span>}
                </button>
              ))}
            </div>
          </div>
        )}
        {remote ? (
          <div id={`${locationId}-panel`} role="tabpanel" aria-labelledby={`${locationId}-ssh`} className="min-h-0 overflow-y-auto">
            <form id={sshFormId} aria-label="Remote SSH" className="grid gap-3 p-4 text-xs"
              onSubmit={(event) => { event.preventDefault(); submitSsh(); }}>
              <p className="text-ink-muted">Harnesses run on the Meta-Harness host, which needs FUSE on Linux, WinFsp on Windows, or FUSE-T on macOS.</p>
              <label className="grid gap-1.5">
                <span className="font-medium">SSH target</span>
                <input value={sshTarget} disabled={submitting} placeholder="user@host or SSH alias" spellCheck={false} autoCapitalize="off"
                  className="rounded-lg border border-line bg-inset p-2 font-mono" onChange={(event) => { setSshTarget(event.target.value); resetSshCheck(); setSshFolders(null); }} />
              </label>
              <label className="grid gap-1.5">
                <span className="font-medium">Remote repository path</span>
                <input value={sshPath} disabled={submitting} placeholder="/home/user/repository" spellCheck={false} autoCapitalize="off"
                  className="rounded-lg border border-line bg-inset p-2 font-mono" onChange={(event) => { setSshPath(event.target.value); resetSshCheck(); setSshFolders(null); }} />
              </label>
              <div className="flex flex-wrap gap-2">
                <button type="button" className="settings-button" disabled={!location.ssh_target || submitting}
                  onClick={() => browseSsh(location.ssh_remote_path)}>Browse Remote Folders</button>
                <button type="button" className="settings-button" disabled={!sshReady || submitting} onClick={checkSsh}>Test Connection &amp; Driver</button>
              </div>
              {sshFolders && (
                <section aria-label="Remote folders" className="overflow-hidden rounded-xl border border-line bg-inset">
                  <div className="flex flex-wrap items-center justify-between gap-2 border-b border-line p-2">
                    <span aria-live="polite" className="select-text break-all font-mono">{sshFolders.current}</span>
                    <button type="button" className="settings-button" disabled={submitting} onClick={() => browseSsh("")}>
                      SSH Home
                    </button>
                  </div>
                  <div className="max-h-52 overflow-y-auto divide-y divide-line">
                    {sshFolders.parent && (
                      <button type="button" disabled={submitting} onClick={() => browseSsh(sshFolders.parent!)}
                        className="flex w-full items-center gap-2 px-3 py-2 text-left hover:bg-hover disabled:opacity-50">
                        <ArrowUp aria-hidden="true" className="h-3.5 w-3.5 text-ink-muted" /> Up to parent
                      </button>
                    )}
                    {sshFolders.entries.map((folder) => (
                      <button key={folder.path} type="button" disabled={submitting}
                        onClick={() => browseSsh(folder.path)}
                        className="flex w-full items-center gap-2 px-3 py-2 text-left hover:bg-hover disabled:opacity-50">
                        <FolderOpen aria-hidden="true" className="h-3.5 w-3.5 shrink-0 text-ink-muted" />
                        <span className="break-all">{folder.name}</span>
                      </button>
                    ))}
                    {sshFolders.entries.length === 0 && <p className="px-3 py-2 text-ink-muted">No subdirectories here.</p>}
                  </div>
                  {sshFolders.truncated && <p className="border-t border-line px-3 py-2 text-ink-muted">
                    Showing up to 400 folders. Enter a path to open a folder outside this list.
                  </p>}
                </section>
              )}
              {sshError && <p role="alert" className="select-text break-words text-neg">{sshError}</p>}
              {sshDriver && <p role={sshDriver.available ? "status" : "alert"} className={`select-text ${sshDriver.available ? "text-pos" : "text-neg"}`}>
                SSH connection verified. {sshDriver.detail}
              </p>}
              {(sshRepository === "missing" || sshRepository === "empty") && (
                <div className="grid gap-2 rounded-lg border border-line bg-inset p-3">
                  <p>{sshRepositoryMessage}</p>
                  <p className="text-ink-muted">
                    This creates an empty initial commit. Existing files and staged changes stay as they are.
                  </p>
                  <div>
                    <button type="button" className="settings-button" disabled={submitting} onClick={initializeSsh}>
                      {sshRepository === "missing" ? "Initialize Git" : "Create Initial Commit"}
                    </button>
                  </div>
                </div>
              )}
            </form>
          </div>
        ) : <div id={canChooseLocation ? `${locationId}-panel` : undefined}
          role={canChooseLocation ? "tabpanel" : undefined}
          aria-labelledby={canChooseLocation ? `${locationId}-open` : undefined}
          className="p-4 space-y-3 overflow-y-auto">
          {/* Path Input + Go */}
          <div className="flex gap-2">
            <input
              type="text"
              value={manualPath}
              onChange={(e) => setManualPath(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === "Enter") {
                  e.preventDefault();
                  void load(manualPath);
                }
              }}
              placeholder="Paste path or type ~/projects/app..."
              className="min-w-0 flex-1 rounded-xl bg-inset border border-line focus:border-brand px-3 py-2 text-xs font-mono text-ink placeholder-ink-muted focus:outline-none transition-colors"
            />
            <button
              type="button"
              onClick={() => void load(manualPath)}
              className="px-3.5 py-2 rounded-xl bg-elevated hover:bg-hover border border-line text-xs font-medium text-ink transition-colors"
            >
              Go
            </button>
          </div>

          {/* Quick Breadcrumbs & Subdirectory Filter */}
          <div className="flex flex-wrap items-center justify-between gap-2 px-1">
            <div className="flex items-center gap-1 flex-wrap text-[11px] text-ink-muted">
              <button
                type="button"
                onClick={() => void load("")}
                className="px-1.5 py-0.5 rounded hover:bg-hover hover:text-ink transition-colors font-medium"
              >
                Locations
              </button>
              {breadcrumbs.map((b, idx) => (
                <span key={b.path} className="inline-flex items-center gap-1">
                  <ChevronRight className="w-3 h-3 opacity-60" />
                  <button
                    type="button"
                    onClick={() => void load(b.path)}
                    className={`px-1.5 py-0.5 rounded font-mono transition-colors ${
                      idx === breadcrumbs.length - 1
                        ? "text-ink bg-elevated font-medium"
                        : "hover:bg-hover hover:text-ink"
                    }`}
                  >
                    {b.label}
                  </button>
                </span>
              ))}
            </div>

            <div className="flex flex-wrap items-center gap-2">
              {!pickingSkill && onClone && (
                <button type="button" className="settings-button" aria-pressed={cloning} disabled={submitting || creating}
                  onClick={() => {
                    if (!cloning && selectedPath && selectedPath !== current) setDestinationDraft(selectedPath);
                    setMode(cloning ? "open" : "clone");
                    setCloneError("");
                  }}>
                  {cloning ? <FolderOpen aria-hidden="true" className="h-3.5 w-3.5" /> : <GitFork aria-hidden="true" className="h-3.5 w-3.5" />}
                  {cloning ? "Open existing folder" : "Clone repository"}
                </button>
              )}
              {folderParent && (
                <button type="button" className="settings-button" aria-expanded={folderName !== null}
                  disabled={loading || creating || submitting}
                  onClick={() => setFolderName((name) => name === null ? "" : null)}>
                  <FolderPlus aria-hidden="true" className="h-3.5 w-3.5" /> New folder
                </button>
              )}
              {entries.length > 5 && (
                <div className="relative w-44">
                  <Search className="w-3 h-3 text-ink-muted absolute left-2.5 top-1/2 -translate-y-1/2" />
                  <input
                    type="text"
                    value={filterQuery}
                    onChange={(e) => setFilterQuery(e.target.value)}
                    placeholder="Filter folders…"
                    className="w-full rounded-lg bg-inset border border-line focus:border-brand pl-7 pr-2 py-1 text-[11px] text-ink focus:outline-none"
                  />
                </div>
              )}
            </div>
          </div>

          {cloning && (
            <form id={cloneFormId} className="space-y-2.5 rounded-xl border border-line bg-elevated/50 p-3 text-xs"
              onSubmit={(event) => { event.preventDefault(); submitClone(); }}>
              <div role="group" aria-label="Repository source" className="flex flex-wrap gap-2">
                <button type="button" aria-pressed={cloneSource === "url"} disabled={submitting}
                  className="settings-button aria-pressed:border-brand/50 aria-pressed:bg-brand-soft aria-pressed:text-ink"
                  onClick={() => { setCloneSource("url"); setCloneError(""); }}>Repository URL</button>
                <button type="button" aria-pressed={cloneSource === "github"} disabled={submitting}
                  className="settings-button aria-pressed:border-brand/50 aria-pressed:bg-brand-soft aria-pressed:text-ink"
                  onClick={() => { setCloneSource("github"); setCloneError(""); }}>GitHub</button>
              </div>
              {cloneSource === "github" ? <fieldset disabled={submitting} className="min-w-0">
                <GitHubRepositoryPicker selected={githubRepository} onSelect={setGithubRepository} />
              </fieldset> : <label className="block space-y-1">
                <span className="font-medium text-ink">Repository URL</span>
                <input autoFocus type="text" value={manualRepository} disabled={submitting} autoCapitalize="off" spellCheck={false}
                  placeholder="https://github.com/owner/repo.git" onChange={(event) => { setManualRepository(event.target.value); setCloneError(""); }}
                  className="w-full rounded-lg border border-line bg-inset px-2.5 py-1.5 font-mono text-ink" />
              </label>}
              <div className="flex flex-wrap items-end gap-2">
                <label className="w-full space-y-1 sm:min-w-36 sm:flex-1">
                  <span className="block font-medium text-ink">Destination folder</span>
                  <input type="text" value={destinationDraft ?? suggestedDestination} disabled={submitting} spellCheck={false}
                    placeholder="New or empty folder" onChange={(event) => selectCloneDestination(event.target.value)}
                    className="w-full rounded-lg border border-line bg-inset px-2.5 py-1.5 font-mono text-ink" />
                </label>
                <button type="button" className="settings-button" disabled={!folderParent || loading || submitting}
                  onClick={() => { if (folderParent) selectCloneDestination(folderParent); }}>Use current folder</button>
              </div>
              {cloneError && <p role="alert" className="select-text break-words text-neg">{cloneError}</p>}
            </form>
          )}

          {folderName !== null && (
            <form className="flex flex-wrap items-center gap-2" onSubmit={(event) => { event.preventDefault(); void createFolder(); }}>
              <input type="text" aria-label="New folder name" placeholder="Folder name" autoFocus value={folderName} disabled={creating}
                onChange={(event) => setFolderName(event.target.value)}
                className="min-w-32 flex-1 rounded-lg border border-line bg-inset px-3 py-2 text-xs focus:border-brand focus:outline-none" />
              <button className="settings-button" disabled={creating || !folderName.trim()} aria-busy={creating || undefined}>
                {creating && <Loader2 aria-hidden="true" className="h-3.5 w-3.5 motion-safe:animate-spin" />}
                {creating ? "Creating…" : "Create"}
              </button>
            </form>
          )}

          {/* Recent Projects */}
          {projects.some((project) => project.kind !== "ssh") && (
            <div className="flex items-center gap-1.5 flex-wrap">
              <span className="text-[10px] uppercase tracking-wider font-semibold text-ink-muted mr-1">
                Recent:
              </span>
              {projects.filter((project) => project.kind !== "ssh").slice(0, 4).map((p) => (
                <button
                  key={p.id}
                  type="button"
                  onClick={() => {
                    if (pickingSkill || cloning) void load(p.root_path);
                    else void submitPath(p.root_path);
                  }}
                  title={p.root_path}
                  className="inline-flex items-center gap-1 px-2 py-1 rounded-lg bg-elevated hover:bg-hover border border-line text-[11px] text-ink-soft hover:text-ink transition-colors"
                >
                  <FolderGit2 className="w-3 h-3 text-brand-ink" />
                  <span className="truncate max-w-[140px]">{p.name}</span>
                </button>
              ))}
            </div>
          )}

          {/* Directory Browser */}
          <div className="h-64 overflow-y-auto rounded-xl border border-line bg-inset divide-y divide-line">
            {current && (
              <button
                type="button"
                onClick={() => void load(parent ?? "")}
                className="w-full px-3.5 py-2 text-left text-xs text-ink-soft hover:bg-hover flex items-center gap-2 transition-colors"
              >
                <ArrowUp className="w-3.5 h-3.5 text-ink-muted" />
                <span>.. (Up to parent)</span>
              </button>
            )}

            {loading ? (
              <div className="h-48 flex items-center justify-center gap-2 text-xs text-ink-muted">
                <Loader2 className="w-4 h-4 animate-spin" />
                <span>Reading directories...</span>
              </div>
            ) : visibleEntries.length === 0 ? (
              <div className="h-48 flex items-center justify-center text-xs text-ink-muted px-4 text-center">
                {entries.length === 0
                  ? cloning ? "No subdirectories here. You can use this folder as the destination." : 'No subdirectories here — click "Open Project" below to use this folder.'
                  : "No folders match your filter."}
              </div>
            ) : (
              visibleEntries.map((entry) => {
                const isSelected = selectedPath === entry.path;
                return (
                  <div
                    key={entry.path}
                    onClick={() => {
                      setSelectedPath(entry.path);
                      setManualPath(entry.path);
                      if (cloning && !submitting) selectCloneDestination(entry.path);
                    }}
                    onDoubleClick={() => void load(entry.path)}
                    className={`group w-full px-3.5 py-2 text-xs flex items-center justify-between gap-2 cursor-pointer transition-colors ${
                      isSelected ? "bg-brand-soft" : "hover:bg-hover"
                    }`}
                  >
                    <div className="flex items-center gap-2.5 min-w-0 flex-1">
                      {entry.is_git_repo ? (
                        <FolderGit2 className="w-4 h-4 text-pos shrink-0" />
                      ) : (
                        <FolderOpen className="w-4 h-4 text-ink-muted shrink-0" />
                      )}
                      <span className="truncate font-medium text-ink">{entry.name}</span>
                      {entry.is_git_repo && (
                        <span className="text-[10px] px-1.5 py-0.5 rounded bg-pos-soft text-pos font-mono shrink-0">
                          git
                        </span>
                      )}
                    </div>

                    <div className="flex items-center gap-1 shrink-0">
                      {!cloning && <button
                        type="button"
                        onClick={(e) => {
                          e.stopPropagation();
                          void submitPath(entry.path);
                        }}
                        aria-label={`Open ${entry.name} as a project`}
                        className="pointer-fine:opacity-0 group-hover:opacity-100 focus:opacity-100 px-2 py-1 rounded-md bg-brand hover:bg-brand-hover text-[11px] text-white font-medium transition-opacity"
                      >
                        Open
                      </button>}
                      <button
                        type="button"
                        title="Open folder contents"
                        aria-label={`Browse ${entry.name}`}
                        onClick={(e) => {
                          e.stopPropagation();
                          void load(entry.path);
                        }}
                        className="p-1 rounded-md hover:bg-elevated text-ink-muted hover:text-ink transition-colors"
                      >
                        <ChevronRight className="w-3.5 h-3.5" />
                      </button>
                    </div>
                  </div>
                );
              })
            )}
          </div>
        </div>}

        {/* Footer */}
        <div className="px-5 py-3 border-t border-line bg-elevated/50 flex items-center justify-between gap-3">
          <span className={`${cloning ? "hidden sm:block " : ""}truncate font-mono text-[11px] text-ink-muted`}>
            {footerPath ? <span className="select-text">Target: {footerPath}</span>
              : remote ? null : cloning ? "Use a new or empty folder" : "Select a folder above or paste path"}
          </span>
          <div className="ml-auto flex shrink-0 items-center gap-2">
            <button
              type="button"
              onClick={onClose}
              className="px-3.5 py-1.5 rounded-lg text-xs text-ink-soft hover:text-ink hover:bg-hover transition-colors"
            >
              {cloning && submitting ? "Close" : "Cancel"}
            </button>
            <button
              type={cloning || remote ? "submit" : "button"}
              form={remote ? sshFormId : cloning ? cloneFormId : undefined}
              disabled={(remote ? !sshReady || sshDriver?.available === false || Boolean(sshRepository && sshRepository !== "ready") : cloning ? !repository.trim() || !destination : !effectiveTarget) || submitting || creating}
              onClick={remote || cloning ? undefined : () => void submitPath(effectiveTarget)}
              className="inline-flex items-center gap-1.5 px-4 py-1.5 rounded-lg bg-brand hover:bg-brand-hover disabled:opacity-40 text-xs font-medium text-white shadow-sm transition-colors"
            >
              {submitting && <Loader2 className="w-3.5 h-3.5 animate-spin" />}
              <span>{cloning ? (submitting ? "Cloning…" : "Clone & Open") : pickingSkill ? (submitting ? "Installing..." : "Install Skill") : (submitting ? "Opening..." : "Open Project")}</span>
            </button>
          </div>
        </div>
      </div>
    </ModalDialog>
  );
}
