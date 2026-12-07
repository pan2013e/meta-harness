import { useShallow } from "zustand/react/shallow";
import { ModalDialog } from "./ModalDialog";
import { notifyInApp, reportInAppError } from "../../inAppNotifications";
import { useEffect, useMemo, useRef, useState } from "react";
import {
  Archive,
  Bell,
  Check,
  ChevronRight,
  Crown,
  Github,
  Globe,
  HardDrive,
  KeyRound,
  Package,
  Info,
  Palette,
  Plus,
  RefreshCw,
  Sliders,
  Sparkles,
  Terminal,
  Trash2,
  UserPlus,
  X,
} from "lucide-react";
import { api } from "../../api/client";
import type { SessionMember } from "../../types/api";
import { chatAdapterAvailable, useAppStore, type SettingsSection } from "../../store/useAppStore";
import { HarnessAvatar, QuotaSnapshotSummary, THEMES } from "../common/Badges";
import { saveGeneratedFile } from "../common/FileDownload";
import { SessionBehaviorSettings } from "./SessionBehaviorSettings";
import { HarnessMaintenance } from "./HarnessMaintenance";
import { HarnessConfigEditor } from "./HarnessConfigEditor";
import { PersonaModelFields, type PersonaModel } from "./PersonaModelFields";
import { GlobalPersonas } from "./GlobalPersonas";
import { MemberAccessEditor } from "../common/AccessScopeFields";
import { SettingsBackup } from "./SettingsBackup";
import { SkillsSettings } from "./SkillsSettings";
import { AboutUpdates } from "./AboutUpdates";
import { NotificationSettings } from "./NotificationSettings";
import { AuthenticationSettings } from "./AuthenticationSettings";
import { PackagesSettings } from "./PackagesSettings";
import { NetworkSettings } from "./NetworkSettings";
import { GitHubSettings } from "./GitHubSettings";
import { LicenseNotices } from "./LicenseNotices";
import { SharedAntigravityUsage } from "./SharedAntigravityUsage";
import { version } from "../../../package.json";

const allSections = [
  ["session", "Session", Sliders],
  ["harnesses", "Harnesses & Models", Terminal],
  ["personas", "Global Personas", UserPlus],
  ["skills", "Skills", Sparkles],
  ["github", "GitHub", Github],
  ["network", "Network", Globe],
  ["authentication", "Authentication", KeyRound],
  ["packages", "Packages", Package],
  ["appearance", "Appearance", Palette],
  ["notifications", "Notifications", Bell],
  ["storage", "Storage & Data", HardDrive],
  ["about", "About", Info],
] as const satisfies ReadonlyArray<[SettingsSection, string, typeof X]>;

function formatBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) return "0 B";
  const units = ["B", "KB", "MB", "GB", "TB"];
  let idx = 0;
  let val = bytes;
  while (val >= 1024 && idx < units.length - 1) {
    val /= 1024;
    idx++;
  }
  return `${idx === 0 ? val.toFixed(0) : val.toFixed(val >= 10 ? 1 : 2)} ${units[idx]}`;
}

export function SettingsDialog({ onClose }: { onClose: () => void }) {
  const remote = useAppStore((state) => state.remoteAccess);
  const sections = allSections.filter(([id]) => remote || (id !== "authentication" && id !== "packages"));
  const section = useAppStore((state) => state.settingsSection);
  const setSection = useAppStore((state) => state.setSettingsSection);
  const [showLicenses, setShowLicenses] = useState(false);
  const [exportingDiagnostics, setExportingDiagnostics] = useState(false);
  const page = useRef<HTMLDivElement>(null);
  const sectionNav = useRef<HTMLElement>(null);
  const [saving, setSaving] = useState<string | null>(null);
  const [hopDraft, setHopDraft] = useState<{ id: string; value: number } | null>(null);
  const hopWrites = useRef(Promise.resolve());
  const [confirmArchivedDelete, setConfirmArchivedDelete] = useState(false);
  const [confirmRecovery, setConfirmRecovery] = useState<string | null>(null);
  const [discardingRecovery, setDiscardingRecovery] = useState(false);
  const [showUninstalled, setShowUninstalled] = useState(false);
  const [buildInfo, setBuildInfo] = useState<Awaited<ReturnType<typeof api.buildInfo>> | null>(null);

  const exportDiagnostics = async () => {
    setExportingDiagnostics(true);
    try {
      await saveGeneratedFile("meta-harness-diagnostics.json", api.exportDiagnostics);
    } catch (error) {
      reportInAppError(error);
    } finally {
      setExportingDiagnostics(false);
    }
  };

  const [personaHandle, setPersonaHandle] = useState("codex-reviewer");
  const [personaAdapter, setPersonaAdapter] = useState("codex");
  const [personaOptions, setPersonaOptions] = useState<PersonaModel>({ active_model: null, active_effort: null });
  const [personaName, setPersonaName] = useState("Codex Reviewer");
  const [personaPrompt, setPersonaPrompt] = useState(
    "Focus on architecture, race conditions, and thorough test coverage."
  );

  const {
    theme,
    setTheme,
    probes,
    adapters,
    quotas,
    adapterCatalogs,
    adapterDefaults,
    savedProfiles,
    quotasRefreshing,
    refreshQuotasLive,
    updateAdapterDefaults,
    updateMemberConfig,
    activeProjectId,
    activeSession,
    members,
    permissionRules,
    selectSession,
    storageSummary,
    storageLoading,
    loadStorage,
    cleanupStorage,
  } = useAppStore(useShallow((state) => ({
    theme: state.theme,
    setTheme: state.setTheme,
    probes: state.probes,
    adapters: state.adapters,
    quotas: state.quotas,
    adapterCatalogs: state.adapterCatalogs,
    adapterDefaults: state.adapterDefaults,
    savedProfiles: state.savedProfiles,
    quotasRefreshing: state.quotasRefreshing,
    refreshQuotasLive: state.refreshQuotasLive,
    updateAdapterDefaults: state.updateAdapterDefaults,
    updateMemberConfig: state.updateMemberConfig,
    activeProjectId: state.activeProjectId,
    activeSession: state.activeSession,
    members: state.members,
    permissionRules: state.permissionRules,
    selectSession: state.selectSession,
    storageSummary: state.storageSummary,
    storageLoading: state.storageLoading,
    loadStorage: state.loadStorage,
    cleanupStorage: state.cleanupStorage,
  })));

  const hopTimer = useRef<number | undefined>(undefined);
  const saveHops = (draft: { id: string; value: number }) => {
    window.clearTimeout(hopTimer.current);
    hopTimer.current = undefined;
    hopWrites.current = hopWrites.current.then(async () => {
      try {
        const { session } = await api.patchSession(draft.id, { max_hops: draft.value });
        useAppStore.setState((state) => ({
          activeSession: state.activeSession?.id === draft.id
            ? { ...state.activeSession, max_hops: session.max_hops }
            : state.activeSession,
        }));
      } catch (error) {
        reportInAppError(error);
      } finally {
        setHopDraft((current) => current === draft ? null : current);
      }
    });
  };
  const closeSettings = () => {
    if (hopDraft && hopTimer.current !== undefined) saveHops(hopDraft);
    onClose();
  };
  const maxHops = hopDraft && hopDraft.id === activeSession?.id ? hopDraft.value : activeSession?.max_hops;

  const installedProbes = probes.filter((p) => p.installed);
  const uninstalledProbes = probes.filter((p) => !p.installed);
  const readyAdapters = useMemo(
    () => probes.filter((p) => chatAdapterAvailable(p, remote)).map((p) => p.adapter_id),
    [probes, remote],
  );
  const visibleMembers = members.filter((m) =>
    readyAdapters.includes(m.adapter_id)
  );

  useEffect(() => () => window.clearTimeout(hopTimer.current), []);


  useEffect(() => {
    page.current?.scrollTo?.(0, 0);
    const nav = sectionNav.current;
    if (!nav) return;
    const reveal = () => {
      if (nav.scrollWidth > nav.clientWidth) {
        nav.querySelector('[aria-pressed="true"]')?.scrollIntoView?.({ block: "nearest", inline: "center" });
      }
    };
    reveal();
    const media = window.matchMedia?.("(min-width: 640px)");
    media?.addEventListener("change", reveal);
    return () => media?.removeEventListener("change", reveal);
  }, [section, showLicenses]);

  useEffect(() => {
    if (section === "storage") {
      void loadStorage();
    }
  }, [section, loadStorage]);

  useEffect(() => {
    if (section !== "about" || buildInfo) return;
    const controller = new AbortController();
    void api.buildInfo(controller.signal).then((info) => {
      if (!controller.signal.aborted) setBuildInfo(info);
    }).catch(() => undefined);
    return () => controller.abort();
  }, [section, buildInfo]);

  useEffect(() => {
    if (readyAdapters.length > 0 && !readyAdapters.includes(personaAdapter)) {
      setPersonaAdapter(readyAdapters[0]);
    }
  }, [readyAdapters, personaAdapter]);

  const handleDefaultChange = async (
    adapterId: string,
    payload: { default_model?: string | null; default_effort?: string | null }
  ) => {
    setSaving(adapterId);
    try {
      await updateAdapterDefaults(adapterId, payload);
    } catch (cause) {
      reportInAppError(cause);
    } finally {
      setSaving(null);
    }
  };

  const handleCleanup = async (action: "clear_caches" | "delete_archived") => {
    try {
      const res = await cleanupStorage(action);
      if (action === "clear_caches") {
        const freed = res.cache_freed_bytes ?? res.freed_bytes;
        const remaining = res.remaining_cache_bytes ?? 0;
        const retained = res.retained_cache_bytes ?? 0;
        const report = freed > 0
          ? `Reclaimed ${formatBytes(freed)} from caches and orphan directories.`
          : "Cache cleanup reclaimed 0 B.";
        const detail = remaining > 0
          ? ` ${formatBytes(remaining)} remains, including ${formatBytes(retained)} in protected or in-use caches.`
          : " The cache and orphan inventory is empty.";
        notifyInApp(report + detail, freed > 0 ? "success" : "info");
      } else {
        notifyInApp(`Deleted ${res.removed_sessions} archived sessions & ${res.removed_dirs} worktree dirs (freed ${formatBytes(res.freed_bytes)}).`, "success");
      }
      if (res.harness_warnings?.length) notifyInApp(res.harness_warnings.join(" "), "warning");
    } catch (cause) {
      reportInAppError(cause);
    }
  };

  const discardRecovery = async (id: string) => {
    setDiscardingRecovery(true);
    try {
      await api.discardWorkspaceRecovery(id);
      setConfirmRecovery(null);
      await loadStorage();
      notifyInApp("Discarded the selected recovery bundle.", "success");
    } catch (cause) {
      reportInAppError(cause);
    } finally {
      setDiscardingRecovery(false);
    }
  };

  const addPersona = async () => {
    if (!activeSession || !personaHandle.trim()) return;
    setSaving("persona");
    try {
      await api.upsertMember(activeSession.id, {
        handle: personaHandle.trim(),
        adapter_id: personaAdapter,
        display_name: personaName.trim() || personaHandle.trim(),
        persona_prompt: personaPrompt.trim(),
        ...personaOptions,
      });
      if (useAppStore.getState().activeSession?.id === activeSession.id) await selectSession(activeSession.id);
      setPersonaHandle("");
      setPersonaOptions({ active_model: null, active_effort: null });
    } catch (cause) {
      reportInAppError(cause);
    } finally {
      setSaving(null);
    }
  };

  const changePersona = async (handle: string, values: Partial<PersonaModel>) => {
    setSaving(handle);
    try {
      await updateMemberConfig(handle, values);
    } catch (cause) {
      reportInAppError(cause);
    } finally {
      setSaving(null);
    }
  };

  const removePersona = async (handle: string) => {
    if (!activeSession) return;
    const sid = activeSession.id;
    setSaving(handle);
    try {
      const result = await api.deleteMember(sid, handle);
      if (result.harness_warnings?.length) notifyInApp(result.harness_warnings.join("\n"), "warning");
      if (useAppStore.getState().activeSession?.id === sid) {
        await selectSession(sid);
      }
    } catch (cause) {
      reportInAppError(cause);
    } finally {
      setSaving(null);
    }
  };

  const updateSession = async (change: (id: string) => Promise<unknown>) => {
    if (!activeSession) return;
    const id = activeSession.id;
    try {
      await change(id);
      if (useAppStore.getState().activeSession?.id === id) await selectSession(id);
    } catch (cause) {
      reportInAppError(cause);
    }
  };

  return (
    <ModalDialog label="Settings" className="h-[min(calc(var(--workspace-height,100dvh)*0.82),680px)] max-w-4xl rounded-2xl border border-line-strong bg-panel text-ink shadow-2xl overflow-hidden" onClose={closeSettings}>
      <div className="flex h-full flex-col">
        {/* Top Title Strip */}
        <header className="flex items-center justify-between gap-4 border-b border-line px-5 py-3.5 sm:px-6 shrink-0 bg-elevated/40">
          <div>
            <h1 id="settings-title" className="text-base font-semibold tracking-tight">
              Settings
            </h1>
          </div>
          <button
            type="button"
            aria-label="Close settings"
            onClick={closeSettings}
            className="rounded-lg p-2 text-ink-muted hover:bg-hover hover:text-ink"
          >
            <X size={17} />
          </button>
        </header>

        {/* 2-Column Body */}
        <div className="flex flex-1 min-h-0 flex-col sm:flex-row">
          <nav
            ref={sectionNav}
            aria-label="Settings sections"
            className="w-full sm:w-52 shrink-0 border-b sm:border-b-0 sm:border-r border-line bg-inset/45 p-3 flex sm:flex-col gap-1 overflow-x-auto sm:overflow-y-auto"
          >
            {sections.map(([id, label, Icon]) => (
              <button
                key={id}
                type="button"
                aria-pressed={section === id}
                onClick={() => { setShowLicenses(false); setSection(id); }}
                className={`inline-flex items-center gap-2.5 rounded-xl px-3 py-2 text-xs font-medium shrink-0 text-left transition-colors ${
                  section === id
                    ? "bg-brand-soft text-brand-ink border border-brand/30"
                    : "text-ink-soft hover:bg-hover hover:text-ink border border-transparent"
                }`}
              >
                <Icon size={14} className="shrink-0" />
                <span>{label}</span>
              </button>
            ))}
          </nav>

          <div ref={page} className="flex-1 min-w-0 overflow-y-auto bg-app/55 px-5 py-5 sm:px-7 sm:py-6">
            {section === "personas" ? <GlobalPersonas /> : section === "skills" ?
              <SkillsSettings key={activeProjectId ?? "standalone"} /> : <header className="mb-5 border-b border-line pb-4">
              <div className="flex items-center gap-1">
                <h2 className="text-lg font-semibold tracking-tight text-ink">
                  {sections.find(([id]) => id === section)?.[1]}
                </h2>
              </div>
              {section === "session" && activeSession && <p className="mt-1 truncate text-xs text-ink-soft">{activeSession.title}</p>}
            </header>}
            {section === "notifications" && <NotificationSettings />}
            {remote && section === "authentication" && <AuthenticationSettings />}
            {remote && section === "packages" && <PackagesSettings />}
            {section === "network" && <NetworkSettings />}
            {section === "github" && <GitHubSettings />}
            {section === "about" && (showLicenses ? (
              <LicenseNotices onBack={() => setShowLicenses(false)} />
            ) : (
              <section className="settings-card space-y-5 text-sm">
                <div className="flex items-center gap-3">
                  <img src="/meta-harness.svg" alt="" className="h-12 w-12" />
                  <div>
                    <h3 className="text-base font-semibold">Meta-Harness</h3>
                    <p className="flex items-center gap-2 text-xs text-ink-muted">
                      Version {buildInfo?.version ?? version}
                      {buildInfo?.commit && <code aria-label={"Commit " + buildInfo.commit}>{buildInfo.commit}</code>}
                    </p>
                  </div>
                </div>
                <div className="space-y-1">
                  <p>Created by Zhiyuan Pan</p>
                  <p className="text-ink-muted">© 2026 Zhiyuan Pan</p>
                  <div className="flex flex-wrap gap-x-4 gap-y-1 text-brand-ink">
                    <a className="underline" href="https://github.com/pan2013e/meta-harness" target="_blank" rel="noreferrer">GitHub repository</a>
                    <a className="underline" href="https://github.com/pan2013e/meta-harness/blob/main/LICENSE" target="_blank" rel="noreferrer">MIT License</a>
                  </div>
                </div>
                {remote ? <AboutUpdates container /> : (window.metaHarnessDesktop?.windowsStore ||
                  (buildInfo?.release_build && (buildInfo.deployment !== "desktop" || window.metaHarnessDesktop))) && <AboutUpdates />}
                <div className="space-y-2 border-t border-line pt-4">
                  <h3 className="font-medium">Diagnostics</h3>
                  <p className="text-xs text-ink-muted">Download system and app status to include in a support report.</p>
                  <button type="button" className="settings-button" disabled={exportingDiagnostics}
                    onClick={() => void exportDiagnostics()}>
                    {exportingDiagnostics ? "Preparing diagnostics…" : "Export diagnostics"}
                  </button>
                </div>
                <div className="space-y-2 border-t border-line pt-4">
                  <h3 className="font-medium">Licenses</h3>
                  <button type="button" className="settings-button" onClick={() => setShowLicenses(true)}>Third-party license notices</button>
                </div>
              </section>
            ))}

            {section === "storage" && (
              <div className="space-y-4 text-xs">
                <SettingsBackup />
                <div className="flex items-center justify-between gap-2">
                  <h2 className="settings-heading">
                    Disk Usage &amp; Cleanup
                  </h2>
                  <button
                    type="button"
                    disabled={storageLoading}
                    onClick={() => void loadStorage()}
                    className="settings-button"
                  >
                    <RefreshCw
                      size={13}
                      className={storageLoading ? "animate-spin" : ""}
                    />
                    <span>{storageLoading ? "Scanning…" : "Recalculate"}</span>
                  </button>
                </div>

                {storageSummary ? (
                  <>
                    <div className="rounded-xl border border-line bg-elevated/55 p-4 flex items-center justify-between gap-4">
                      <div>
                        <div className="text-[11px] text-ink-muted">
                          Total Meta-Harness Storage
                        </div>
                        <div className="text-xl font-semibold font-mono text-ink mt-0.5">
                          {formatBytes(storageSummary.total_bytes)}
                        </div>
                      </div>
                      <div className="text-right font-mono text-[10.5px] text-ink-muted space-y-0.5 min-w-0">
                        <div className="truncate" title={storageSummary.data_dir}>
                          Data: {storageSummary.data_dir}
                        </div>
                        <div className="truncate" title={storageSummary.workspaces_dir}>
                          Workspaces: {storageSummary.workspaces_dir}
                        </div>
                      </div>
                    </div>

                    {storageSummary.accounting_incomplete && (
                      <p className="text-ink-muted text-xs">Storage totals may omit database backups or workspace recovery files that could not be read.</p>
                    )}
                    <div className="grid grid-cols-1 sm:grid-cols-2 gap-2.5">
                      <div className="rounded-xl border border-line bg-inset p-3">
                        <div className="text-ink-muted text-[11px]">SQLite Database &amp; WAL</div>
                        <div className="font-mono text-sm font-semibold text-ink mt-0.5">
                          {formatBytes(storageSummary.database_bytes)}
                        </div>
                      </div>
                      <div className="rounded-xl border border-line bg-inset p-3">
                        <div className="text-ink-muted text-[11px]">
                          Active project sessions ({storageSummary.active_worktrees_count})
                        </div>
                        <div className="font-mono text-sm font-semibold text-ink mt-0.5">
                          {formatBytes(storageSummary.active_worktrees_bytes)}
                        </div>
                      </div>
                      <div className="rounded-xl border border-line bg-inset p-3">
                        <div className="text-ink-muted text-[11px]">
                          Standalone Sessions ({storageSummary.standalone_count})
                        </div>
                        <div className="font-mono text-sm font-semibold text-ink mt-0.5">
                          {formatBytes(storageSummary.standalone_workspaces_bytes)}
                        </div>
                      </div>
                      <div className="rounded-xl border border-line bg-inset p-3">
                        <div className="text-ink-muted text-[11px]">
                          Archived Sessions ({storageSummary.archived_sessions_count})
                        </div>
                        <div className="font-mono text-sm font-semibold text-ink mt-0.5">
                          {formatBytes(storageSummary.archived_bytes)}
                        </div>
                      </div>
                      {(storageSummary.recovered_workspace_bytes ?? 0) > 0 && (
                        <div className="rounded-xl border border-line bg-inset p-3 sm:col-span-2">
                          <div className="text-ink-muted text-[11px]">Recovered workspaces</div>
                          <div className="font-mono text-sm font-semibold text-ink mt-0.5">
                            {formatBytes(storageSummary.recovered_workspace_bytes ?? 0)}
                          </div>
                          <p className="text-ink-muted text-xs mt-1">Cleanup retains these files and excludes them from reclaimed space.</p>
                        </div>
                      )}
                      {!!storageSummary.workspace_recovery_bundles?.length && (
                        <div className="space-y-2 rounded-xl border border-line bg-inset p-3 sm:col-span-2">
                          <div>
                            <div className="text-ink-muted text-[11px]">Private session recovery bundles</div>
                            <div className="mt-0.5 font-mono text-sm font-semibold text-ink">
                              {formatBytes(storageSummary.workspace_recovery_bytes ?? 0)}
                            </div>
                            <p className="mt-1 text-xs text-ink-muted">
                              Review the files at the saved path before discarding a bundle. Cache cleanup keeps them.
                            </p>
                          </div>
                          {storageSummary.workspace_recovery_bundles.map((bundle) => (
                            <div key={bundle.id} className="space-y-2 border-t border-line pt-2">
                              <div className="flex items-center justify-between gap-2">
                                <div className="min-w-0">
                                  <div className="truncate text-xs font-medium">{bundle.id} · {formatBytes(bundle.bytes)}</div>
                                  <div className="select-text break-all font-mono text-[11px] text-ink-muted">{bundle.path}</div>
                                </div>
                                {confirmRecovery !== bundle.id && (
                                  <button type="button" disabled={discardingRecovery} onClick={() => setConfirmRecovery(bundle.id)}
                                    className="rounded-lg border border-line px-2 py-1 text-xs text-neg hover:bg-hover">
                                    Discard
                                  </button>
                                )}
                              </div>
                              {confirmRecovery === bundle.id && (
                                <div className="flex flex-wrap items-center gap-2 text-xs">
                                  <span>Permanently discard this recovery bundle?</span>
                                  <button type="button" disabled={discardingRecovery} onClick={() => setConfirmRecovery(null)}
                                    className="rounded-lg px-2 py-1 hover:bg-hover">Cancel</button>
                                  <button type="button" disabled={discardingRecovery} onClick={() => void discardRecovery(bundle.id)}
                                    className="rounded-lg bg-neg-soft px-2 py-1 text-neg">Discard bundle</button>
                                </div>
                              )}
                            </div>
                          ))}
                        </div>
                      )}
                      <div className="rounded-xl border border-line bg-inset p-3 sm:col-span-2 flex items-center justify-between gap-2">
                        <div>
                          <div className="text-ink-muted text-[11px]">
                            Caches &amp; Orphan Directories ({storageSummary.orphan_dirs_count})
                          </div>
                          <div className="font-mono text-sm font-semibold text-ink mt-0.5">
                            {formatBytes(storageSummary.cache_and_orphans_bytes)}
                          </div>
                          {storageSummary.reclaimable_cache_bytes != null && (
                            <p className="mt-1 text-xs text-ink-muted">
                              {formatBytes(storageSummary.reclaimable_cache_bytes)} eligible for cleanup · {formatBytes(storageSummary.retained_cache_bytes ?? 0)} protected or in use
                            </p>
                          )}
                        </div>
                        {storageSummary.blob_cache_bytes != null && <div className="text-right">
                          <div className="text-ink-muted text-[11px]">Git Blob Cache</div>
                          <div className="font-mono text-sm font-semibold text-ink mt-0.5">
                            {formatBytes(storageSummary.blob_cache_bytes)}
                          </div>
                        </div>}
                      </div>
                    </div>

                    <div className="flex flex-wrap items-center gap-2.5 pt-2 border-t border-line">
                      <button
                        type="button"
                        disabled={storageLoading}
                        onClick={() => void handleCleanup("clear_caches")}
                        className="inline-flex items-center gap-1.5 rounded-xl border border-line bg-elevated hover:bg-hover px-3.5 py-2 text-xs font-medium text-ink disabled:opacity-50 transition-colors"
                      >
                        <Trash2 className="w-3.5 h-3.5 text-brand-ink" />
                        <span>Clear Caches &amp; Orphans</span>
                      </button>

                      <button
                        type="button"
                        disabled={
                          storageLoading || storageSummary.archived_sessions_count === 0
                        }
                        onClick={() => setConfirmArchivedDelete(true)}
                        className="inline-flex items-center gap-1.5 rounded-xl bg-neg-soft hover:bg-neg/20 border border-neg/30 px-3.5 py-2 text-xs font-medium text-neg disabled:opacity-40 transition-colors"
                      >
                        <Archive className="w-3.5 h-3.5" />
                        <span>
                          Delete Archived Sessions ({storageSummary.archived_sessions_count})
                        </span>
                      </button>
                    </div>
                    {confirmArchivedDelete && (
                      <div className="flex flex-wrap items-center justify-between gap-3 rounded-xl border border-neg/30 bg-neg-soft p-3">
                        <p>Permanently delete the archived sessions and their linked conversations in supported harnesses?</p>
                        <div className="flex gap-2">
                          <button type="button" onClick={() => setConfirmArchivedDelete(false)} className="rounded-lg px-3 py-1.5 hover:bg-hover">Cancel</button>
                          <button
                            type="button"
                            disabled={storageLoading || storageSummary.archived_sessions_count === 0}
                            onClick={() => {
                              setConfirmArchivedDelete(false);
                              void handleCleanup("delete_archived");
                            }}
                            className="rounded-lg bg-neg px-3 py-1.5 font-medium text-white disabled:opacity-40"
                          >
                            Delete sessions
                          </button>
                        </div>
                      </div>
                    )}
                  </>
                ) : (
                  <div className="rounded-xl border border-line bg-inset p-6 text-center text-ink-muted">
                    {storageLoading ? "Calculating storage usage…" : "No storage summary available."}
                  </div>
                )}
              </div>
            )}

            {section === "appearance" && (
              <div className="settings-card space-y-3">
                <h2 className="settings-heading">
                  Workspace Theme
                </h2>
                <div className="grid gap-3 sm:grid-cols-2" aria-label="Color theme">
                  {THEMES.map((choice) => (
                    <button
                      key={choice.id}
                      type="button"
                      aria-pressed={theme === choice.id}
                      onClick={() => setTheme(choice.id)}
                      className={`flex items-center gap-3 rounded-xl border p-3 text-left transition-colors ${
                        theme === choice.id
                          ? "border-brand/55 bg-brand-soft"
                          : "border-line bg-elevated hover:bg-hover"
                      }`}
                    >
                      <span
                        aria-hidden="true"
                        className="flex h-9 w-12 shrink-0 overflow-hidden rounded-md border border-line"
                      >
                        {choice.swatch.map((color) => (
                          <span
                            key={color}
                            className="flex-1"
                            style={{ background: color }}
                          />
                        ))}
                      </span>
                      <div className="min-w-0 flex-1">
                        <div className="text-sm font-medium">{choice.label}</div>
                        <div className="text-[11px] text-ink-muted">{choice.desc}</div>
                      </div>
                      {theme === choice.id && (
                        <Check size={15} className="text-brand-ink shrink-0" />
                      )}
                    </button>
                  ))}
                </div>
              </div>
            )}

            {section === "harnesses" && (
              <div className="space-y-4">
                <div className="flex items-center justify-between gap-2">
                  <h2 className="settings-heading">
                    Installed harnesses
                  </h2>
                  <button
                    type="button"
                    disabled={quotasRefreshing || saving !== null}
                    aria-busy={quotasRefreshing || undefined}
                    onClick={() => void refreshQuotasLive()}
                    className="settings-button"
                  >
                    <RefreshCw
                      size={13}
                      className={quotasRefreshing ? "motion-safe:animate-spin" : ""}
                    />
                    {quotasRefreshing ? "Refreshing…" : "Refresh Models & Quotas"}
                  </button>
                </div>

                {installedProbes.length === 0 ? (
                  <div className="rounded-xl border border-line bg-inset p-4 text-xs text-ink-muted">
                    No installed CLI harnesses were detected on PATH. Expand &ldquo;Not installed&rdquo; below to see setup instructions.
                  </div>
                ) : (
                  installedProbes.map((probe) => {
                    const quota = quotas[probe.adapter_id];
                    const adapter = adapters[probe.adapter_id];
                    const needsSignIn = !probe.auth_detected && probe.auth_required === true;
                    const isAntigravityCli = adapter?.quota_provider === "google_local"
                      && /(?:^|[\\/])(?:agy|antigravity)(?:\.(?:exe|cmd|bat|ps1))?$/i.test(probe.resolved_command ?? "");
                    const catalog = adapterCatalogs[probe.adapter_id];
                    const pref = adapterDefaults[probe.adapter_id];
                    const modelDetails =
                      catalog?.model_details && catalog.model_details.length > 0
                        ? catalog.model_details
                        : (catalog?.models ?? []).map((m) => ({
                            value: m.value,
                            label: m.label,
                            description: "",
                            is_default: false,
                            default_effort: null,
                            supported_efforts: catalog?.efforts ?? [],
                          }));
                    const activeDetail = modelDetails.find(
                      (m) => m.value === (pref?.default_model ?? "")
                    );
                    const efforts =
                      activeDetail && activeDetail.supported_efforts.length > 0
                        ? activeDetail.supported_efforts
                        : catalog?.efforts ?? [];

                    return (
                      <section
                        key={probe.adapter_id}
                        className="settings-card space-y-3"
                      >
                        <div className="flex items-start gap-3">
                          <HarnessAvatar
                            handle={probe.adapter_id}
                            accentColor={probe.accent_color}
                            size="sm"
                          />
                          <div className="min-w-0 flex-1">
                            <div className="flex items-center gap-2 flex-wrap">
                              <h3 className="text-sm font-semibold">{probe.display_name}</h3>
                              {quota?.plan_label && (
                                <span className="rounded-md bg-inset border border-line px-1.5 py-0.5 text-[10px] font-mono text-ink-soft">
                                  {quota.plan_label}
                                </span>
                              )}
                            </div>
                            <p className="mt-0.5 text-xs text-ink-muted">
                              {probe.auth_hint}
                            </p>
                            {adapters[probe.adapter_id]?.profile_dir && (
                              <p className="mt-1 truncate text-[11px] text-ink-muted" title={adapters[probe.adapter_id].profile_dir ?? undefined}>
                                Separate profile · {adapters[probe.adapter_id].profile_dir}
                              </p>
                            )}
                            {probe.resolved_command && (
                              <p
                                className="mt-1 truncate font-mono text-[11px] text-ink-muted"
                                title={probe.resolved_command}
                              >
                                {probe.resolved_command}
                              </p>
                            )}
                          </div>
                          <span className={`shrink-0 rounded-full px-2 py-0.5 text-[11px] ${
                            needsSignIn ? "bg-warn-soft text-warn" : probe.auth_detected ? "bg-pos-soft text-pos" : "bg-inset text-ink-muted"
                          }`}>
                            {needsSignIn ? "Require sign-in" : probe.auth_detected ? "Available" : "Sign-in unverified"}
                          </span>
                        </div>
                        <HarnessMaintenance
                          adapterId={probe.adapter_id}
                          profile={adapter?.profile_dir}
                          hasSavedProfile={savedProfiles.includes(probe.adapter_id)}
                          offersDeviceCode={adapter?.quota_provider === "codex_local"}
                          offersSignIn={["codex_local", "claude_local"].includes(adapter?.quota_provider ?? "") || isAntigravityCli}
                        />

                        {adapter?.config_file_editable && <HarnessConfigEditor key={adapter.profile_dir ?? "default"} adapterId={probe.adapter_id} />}

                        {quota && (
                          <div className="border-t border-line pt-3">
                            <QuotaSnapshotSummary quota={quota} />
                            <QuotaControls key={probe.adapter_id} quota={quota} />
                          </div>
                        )}
                        {isAntigravityCli && adapter?.profile_dir && <SharedAntigravityUsage adapterId={probe.adapter_id} />}

                        <div className="grid grid-cols-1 sm:grid-cols-2 gap-3 border-t border-line pt-3 text-xs">
                          <label className="space-y-1">
                            <span className="block text-[11px] font-medium text-ink-soft">
                              Default Model
                            </span>
                            <select
                              aria-label={`${probe.display_name} default model`}
                              value={pref?.default_model ?? ""}
                              disabled={saving !== null}
                              onChange={(e) => {
                                const nextModel = e.target.value || null;
                                const nextDetail = modelDetails.find(
                                  (m) => m.value === nextModel
                                );
                                const allowed =
                                  nextDetail && nextDetail.supported_efforts.length > 0
                                    ? nextDetail.supported_efforts
                                    : catalog?.efforts ?? [];
                                const curEff = pref?.default_effort ?? null;
                                const validEff =
                                  curEff === null || allowed.some((x) => x.value === curEff);
                                void handleDefaultChange(probe.adapter_id, {
                                  default_model: nextModel,
                                  ...(validEff ? {} : { default_effort: null }),
                                });
                              }}
                              className="w-full rounded-lg border border-line bg-inset px-2.5 py-1.5 font-mono text-xs text-ink"
                            >
                              <option value="">Harness Default</option>
                              {pref?.default_model &&
                                !modelDetails.some((m) => m.value === pref.default_model) && (
                                  <option value={pref.default_model}>
                                    {pref.default_model}
                                  </option>
                                )}
                              {modelDetails.map((m) => (
                                <option key={m.value} value={m.value}>
                                  {m.label}
                                </option>
                              ))}
                            </select>
                          </label>

                          <label className="space-y-1">
                            <span className="block text-[11px] font-medium text-ink-soft">
                              Default Reasoning Effort
                            </span>
                            <select
                              aria-label={`${probe.display_name} default effort`}
                              value={pref?.default_effort ?? ""}
                              disabled={saving !== null}
                              onChange={(e) =>
                                void handleDefaultChange(probe.adapter_id, {
                                  default_effort: e.target.value || null,
                                })
                              }
                              className="w-full rounded-lg border border-line bg-inset px-2.5 py-1.5 text-xs text-ink"
                            >
                              <option value="">Harness Default</option>
                              {efforts.map((eff) => (
                                <option key={eff.value} value={eff.value}>
                                  {eff.label}
                                </option>
                              ))}
                            </select>
                          </label>
                        </div>
                      </section>
                    );
                  })
                )}

                {uninstalledProbes.length > 0 && (
                  <div className="pt-2">
                    <button
                      type="button"
                      onClick={() => setShowUninstalled((v) => !v)}
                      className="inline-flex items-center gap-1.5 text-xs text-ink-muted hover:text-ink transition-colors"
                    >
                      <ChevronRight
                        size={14}
                        className={`transition-transform ${showUninstalled ? "rotate-90" : ""}`}
                      />
                      <span>Not installed ({uninstalledProbes.length})</span>
                    </button>

                    {showUninstalled && (
                      <div className="mt-2.5 space-y-2">
                        {uninstalledProbes.map((probe) => (
                          <div
                            key={probe.adapter_id}
                            className="space-y-2 rounded-xl border border-line bg-inset/60 p-3 text-xs"
                          >
                            <div className="flex items-start justify-between gap-3">
                            <div className="flex items-start gap-2.5 min-w-0">
                              <HarnessAvatar
                                handle={probe.adapter_id}
                                accentColor={probe.accent_color}
                                size="sm"
                              />
                              <div className="min-w-0">
                                <div className="font-semibold text-ink">
                                  {probe.display_name}
                                </div>
                                <p className="text-[11px] text-ink-muted mt-0.5">
                                  {probe.auth_hint}
                                </p>
                              </div>
                            </div>
                            <span className="rounded-full bg-elevated px-2 py-0.5 text-[10.5px] text-ink-muted shrink-0">
                              Not Installed
                            </span>
                            </div>
                            {adapters[probe.adapter_id]?.config_file_editable && <HarnessConfigEditor adapterId={probe.adapter_id} />}
                          </div>
                        ))}
                      </div>
                    )}
                  </div>
                )}
              </div>
            )}


            {section === "session" && (
              <div className="space-y-5 text-xs">
                {!activeSession ? (
                  <div className="rounded-xl border border-line bg-inset/60 p-6 text-center text-ink-muted">
                    Start or select a session to configure its Orchestrator, custom personas, and permission rules.
                  </div>
                ) : (
                  <>
                    <SessionBehaviorSettings key={activeSession.id} session={activeSession} hops={maxHops ?? activeSession.max_hops}
                      onHopsChange={(value) => {
                        const draft = { id: activeSession.id, value };
                        setHopDraft(draft);
                        window.clearTimeout(hopTimer.current);
                        hopTimer.current = window.setTimeout(() => saveHops(draft), 250);
                      }} />
                    {readyAdapters.length > 0 && <section className="space-y-2.5">
                      <h2 className="settings-heading">
                        Session members
                      </h2>
                      <div className="space-y-1.5">
                        {visibleMembers.map((m) => {
                          const isOrch = activeSession.orchestrator_member === m.handle;
                          return (
                            <div
                              key={m.handle}
                              className="settings-card space-y-2.5"
                            >
                              <div className="flex items-center justify-between gap-2">
                              <div className="min-w-0">
                                <div className="flex items-center gap-2">
                                  <span className="font-mono font-semibold text-ink">
                                    @{m.handle}
                                  </span>
                                  <span className="text-ink-muted">({m.adapter_id})</span>
                                </div>
                                {m.persona_prompt && (
                                  <p className="text-[11px] text-ink-muted truncate mt-0.5">
                                    {m.persona_prompt}
                                  </p>
                                )}
                              </div>

                              <button
                                type="button"
                                aria-pressed={isOrch}
                                onClick={() => void updateSession((id) => api.patchSession(id, {
                                  orchestrator_member: isOrch ? null : m.handle,
                                }))}
                                className={`inline-flex items-center gap-1 px-2.5 py-1 rounded-lg border text-[11px] shrink-0 transition-colors ${
                                  isOrch
                                    ? "bg-warn-soft border-warn/40 text-warn font-medium"
                                    : "bg-elevated border-line text-ink-soft hover:text-ink"
                                }`}
                              >
                                <Crown className="w-3 h-3" />
                                <span>{isOrch ? "Orchestrator" : "Make Orchestrator"}</span>
                              </button>
                              {(m.handle !== m.adapter_id || Boolean(m.persona_prompt)) && (
                                <button type="button" aria-label={"Remove persona @" + m.handle}
                                  disabled={saving !== null} onClick={() => {
                                    if (window.confirm(`Remove @${m.handle} from this session?`)) void removePersona(m.handle);
                                  }}
                                  className="shrink-0 rounded-lg p-1.5 text-ink-muted hover:bg-neg-soft hover:text-neg">
                                  <Trash2 className="h-3.5 w-3.5" />
                                </button>
                              )}
                              </div>
                              <PersonaModelFields label={"@" + m.handle} catalog={adapterCatalogs[m.adapter_id]}
                                model={m.active_model} effort={m.active_effort} disabled={saving !== null}
                                onChange={(values) => void changePersona(m.handle, values)} />
                              <MemberIdentityEditor sessionId={activeSession.id} member={m} />
                              <MemberAccessEditor access={m} disabled={saving !== null}
                                onSave={(access) => updateMemberConfig(m.handle, access)} />
                            </div>
                          );
                        })}
                      </div>

                      {/* Add Persona */}
                      {readyAdapters.length > 0 && (
                        <div className="settings-card space-y-2.5">
                          <div className="flex items-center gap-1.5 font-medium text-ink">
                            <UserPlus className="w-3.5 h-3.5 text-brand-ink" />
                            <span>Add Custom Persona</span>
                          </div>
                          <div className="grid grid-cols-1 sm:grid-cols-3 gap-2">
                            <input
                              type="text"
                              value={personaHandle}
                              onChange={(e) => setPersonaHandle(e.target.value)}
                              placeholder="@handle"
                              className="rounded-lg bg-inset border border-line px-2.5 py-1.5 font-mono text-ink"
                            />
                            <select
                              aria-label="Persona adapter"
                              value={personaAdapter}
                              onChange={(e) => {
                                setPersonaAdapter(e.target.value);
                                setPersonaOptions({ active_model: null, active_effort: null });
                              }}
                              className="rounded-lg bg-inset border border-line px-2.5 py-1.5 text-ink"
                            >
                              {readyAdapters.map((a) => (
                                <option key={a} value={a}>
                                  {a}
                                </option>
                              ))}
                            </select>
                            <input
                              type="text"
                              value={personaName}
                              onChange={(e) => setPersonaName(e.target.value)}
                              placeholder="Display name"
                              className="rounded-lg bg-inset border border-line px-2.5 py-1.5 text-ink"
                            />
                          </div>
                          <PersonaModelFields label="New persona" catalog={adapterCatalogs[personaAdapter]}
                            model={personaOptions.active_model} effort={personaOptions.active_effort}
                            disabled={saving !== null}
                            onChange={(values) => setPersonaOptions((previous) => ({ ...previous, ...values }))} />
                          <div className="flex gap-2">
                            <textarea
                              rows={3}
                              aria-label="Persona guidance"
                              value={personaPrompt}
                              onChange={(e) => setPersonaPrompt(e.target.value)}
                              placeholder="Persona system guidance..."
                              className="flex-1 rounded-lg bg-inset border border-line px-2.5 py-1.5 text-ink"
                            />
                            <button
                              type="button"
                              disabled={saving !== null || !personaHandle.trim()}
                              onClick={() => void addPersona()}
                              className="inline-flex items-center gap-1 px-3 py-1.5 rounded-lg bg-brand hover:bg-brand-hover disabled:opacity-40 text-white font-medium"
                            >
                              <Plus className="w-3.5 h-3.5" />
                              <span>Add</span>
                            </button>
                          </div>
                        </div>
                      )}
                    </section>}

                      {permissionRules.length > 0 && (
                        <section className="space-y-2.5">
                          <h3 className="settings-heading">Approved commands</h3>
                          {permissionRules.map((r) => (
                            <div
                              key={r.id}
                              className="flex items-center justify-between px-3 py-1.5 rounded-lg bg-inset border border-line font-mono text-[11px] text-ink-soft"
                            >
                              <span className="min-w-0 break-all">
                                {r.tool_kind}: {r.pattern}
                              </span>
                              <button
                                type="button"
                                aria-label={`Remove approval for ${r.pattern}`}
                                onClick={() => void updateSession((id) => api.deletePermissionRule(id, r.id))}
                                className="text-ink-muted hover:text-neg"
                              >
                                <Trash2 className="w-3 h-3" />
                              </button>
                            </div>
                          ))}
                        </section>
                      )}
                  </>
                )}
              </div>
            )}
          </div>
        </div>
      </div>
    </ModalDialog>
  );
}

function QuotaControls({ quota }: { quota: import("../../types/api").QuotaSnapshot }) {
  const [saving, setSaving] = useState(false);
  const [shortWindow, setShortWindow] = useState(quota.source === "user_calibrated" ? String(quota.window_5h_remaining_pct ?? "") : "");
  const [week, setWeek] = useState(quota.source === "user_calibrated" ? String(quota.weekly_remaining_pct ?? "") : "");
  const save = async (patch: Parameters<typeof api.updateQuota>[1]) => {
    if (saving) return;
    setSaving(true);
    try {
      const { quota: updated } = await api.updateQuota(quota.adapter_id, patch);
      useAppStore.getState().handleWsEvent({ type: "quota.updated", snapshot: updated });
    } catch (error) {
      reportInAppError(error);
    } finally { setSaving(false); }
  };
  return <div className="mt-2 space-y-2 border-t border-line pt-2 text-xs">
    <label className="flex items-center gap-2">
      <input type="checkbox" checked={quota.exact_probe_opt_in} disabled={saving}
        onChange={(event) => void save({ exact_probe_opt_in: event.currentTarget.checked })} />
      Use live provider quota
    </label>
    <form className="flex flex-wrap items-end gap-2" onSubmit={(event) => {
      event.preventDefault();
      void save({ manual_5h_pct: shortWindow ? Number(shortWindow) : null, manual_weekly_pct: week ? Number(week) : null });
    }}>
      <label className="space-y-1"><span className="block text-ink-muted">5-hour remaining %</span>
        <input type="number" min="0" max="100" step="any" value={shortWindow} className="settings-input w-20"
          onChange={(event) => setShortWindow(event.currentTarget.value)} /></label>
      <label className="space-y-1"><span className="block text-ink-muted">Weekly remaining %</span>
        <input type="number" min="0" max="100" step="any" value={week} className="settings-input w-20"
          onChange={(event) => setWeek(event.currentTarget.value)} /></label>
      <button type="submit" className="settings-button" disabled={saving}>Save calibration</button>
    </form>
  </div>;
}

function MemberIdentityEditor({ sessionId, member }: { sessionId: string; member: SessionMember }) {
  const [name, setName] = useState(member.display_name);
  const [guidance, setGuidance] = useState(member.persona_prompt);
  const [saving, setSaving] = useState(false);
  const details = useRef<HTMLDetailsElement>(null);
  const save = async () => {
    setSaving(true);
    try {
      await api.patchMemberConfig(sessionId, member.handle, { display_name: name, persona_prompt: guidance });
      const state = useAppStore.getState();
      if (state.activeSession?.id === sessionId) await state.selectSession(sessionId);
      if (details.current) details.current.open = false;
    } catch (error) {
      reportInAppError(error);
    } finally {
      setSaving(false);
    }
  };
  return <details ref={details} className="text-xs" onToggle={(event) => {
    if (event.currentTarget.open) { setName(member.display_name); setGuidance(member.persona_prompt); }
  }}>
    <summary className="cursor-pointer text-ink-soft">Edit display name and guidance</summary>
    <form className="mt-2 space-y-2" onSubmit={(event) => { event.preventDefault(); void save(); }}>
      <label className="block space-y-1">
        <span>Display name for @{member.handle}</span>
        <input required maxLength={128} className="settings-input block w-full" value={name}
          onChange={(event) => setName(event.currentTarget.value)} disabled={saving} />
      </label>
      <label className="block space-y-1">
        <span>Guidance for @{member.handle}</span>
        <textarea rows={3} maxLength={16000} className="settings-input block w-full" value={guidance}
          onChange={(event) => setGuidance(event.currentTarget.value)} disabled={saving} />
      </label>
      <button type="submit" className="settings-button" disabled={saving || !name.trim()}>Save member details</button>
    </form>
  </details>;
}
