import { DraftSessionSettings } from "./DraftSessionSettings";
import { Tooltip } from "../common/Tooltip";
import { Button } from "../common/Button";
import { IconButton } from "../common/IconButton";
import { confirm } from "../common/confirm";
import { useShallow } from "zustand/react/shallow";
import { ModalDialog } from "./ModalDialog";
import { notifyInApp, reportInAppError } from "../../inAppNotifications";
import { lazy, Suspense, useEffect, useId, useMemo, useRef, useState } from "react";
import {
  Archive,
  ArrowLeft,
  Check,
  ChevronRight,
  Crown,
  Keyboard,
  Plus,
  RefreshCw,
  Trash2,
  UserPlus,
  X,
} from "lucide-react";
import { api } from "../../api/client";
import type { DarkThemeId, SessionMember, ThemeId } from "../../types/api";
import { chatAdapterAvailable, DEFAULT_EDITOR_FONT_SIZE, useAppStore } from "../../store/useAppStore";
import { HarnessAvatar, QuotaSnapshotSummary, THEMES } from "../common/Badges";
import { saveGeneratedFile } from "../common/FileDownload";
import { Disclosure, Select, Switch } from "../common/FormControls";
import { SessionBehaviorSettings } from "./SessionBehaviorSettings";
import { useSessionHopLimit } from "./useSessionHopLimit";
import { updateAndReloadSession } from "../../store/sessionSlice";
import { HarnessMaintenance, HarnessUpdates } from "./HarnessMaintenance";
import { HarnessConfigEditor } from "./HarnessConfigEditor";
import { PersonaModelFields, type PersonaModel } from "./PersonaModelFields";
import { GlobalPersonas } from "./GlobalPersonas";
import { MemberAccessEditor } from "../common/AccessScopeFields";
import { SettingsNavigation, settingsSectionLabel } from "./SettingsNavigation";
import { SettingsBackup } from "./SettingsBackup";
import { BuildOutputSettings } from "./BuildOutputSettings";
import { SkillsSettings } from "./SkillsSettings";
import { AboutUpdates } from "./AboutUpdates";
import { ProblemReport } from "./ProblemReport";
import { ExperimentalSettings } from "./ExperimentalSettings";
import { Badge } from "../common/Badge";
import { HarnessModelDefaults } from "./HarnessModelDefaults";
import { NotificationSettings } from "./NotificationSettings";
import { AuthenticationSettings } from "./AuthenticationSettings";
import { PackagesSettings } from "./PackagesSettings";
import { NetworkSettings } from "./NetworkSettings";
import { GitHubSettings } from "./GitHubSettings";
import { LicenseNotices } from "./LicenseNotices";
import { SharedAntigravityUsage } from "./SharedAntigravityUsage";
import { LoadingRows } from "../common/LoadingRows";
import { AdvancedSettings } from "../common/AdvancedSettings";
import { SettingRow } from "../common/SettingRow";
import { version } from "../../../package.json";

const InterruptedGit = lazy(() => import("./InterruptedGit").then(module => ({ default: module.InterruptedGit })));
const JobsSettings = lazy(() => import("./JobsSettings").then(module => ({ default: module.JobsSettings })));
const BackgroundTaskSettings = lazy(() => import("./BackgroundTaskSettings").then(module => ({ default: module.BackgroundTaskSettings })));
function HarnessConversationLink({ adapter, onOpen }: { adapter: string; onOpen: () => void }) {
  const [count, setCount] = useState<number>();
  useEffect(() => {
    const request = new AbortController();
    void api.harnessConversationSummary(adapter, request.signal).then(result => {
      if (!request.signal.aborted) setCount(result.count);
    }).catch(() => undefined);
    return () => request.abort();
  }, [adapter]);
  return <Button size="sm" variant="ghost" onClick={onOpen}>Conversations{count !== undefined && (" · " + count)}</Button>;
}

const HarnessConversations = lazy(() => import("./HarnessConversations").then(module => ({ default: module.HarnessConversations })));

function formatBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) return "0 B";
  const units = ["B", "KiB", "MiB", "GiB", "TiB"];
  let idx = 0;
  let val = bytes;
  while (val >= 1024 && idx < units.length - 1) {
    val /= 1024;
    idx++;
  }
  return `${idx === 0 ? val.toFixed(0) : val.toFixed(val >= 10 ? 1 : 2)} ${units[idx]}`;
}

export function SettingsDialog({ onClose, onOpenShortcuts }: { onClose: () => void; onOpenShortcuts?: () => void }) {
  const checkMessageSpelling = useAppStore((state) => state.checkMessageSpelling);
  const setCheckMessageSpelling = useAppStore((state) => state.setCheckMessageSpelling);
  const codeLigatures = useAppStore((state) => state.codeLigatures);
  const setCodeLigatures = useAppStore((state) => state.setCodeLigatures);
  const remote = useAppStore((state) => state.remoteAccess);
  const [conversationHarness, setConversationHarness] = useState<string | null>(null);
  const section = useAppStore((state) => state.settingsSection);
  const setSection = useAppStore((state) => state.setSettingsSection);
  const [mobileDetail, setMobileDetail] = useState(false);
  useEffect(() => {
    const activate = () => {
      const field = window.location.hash.slice(1);
      if (field === "session-guidance" || field === "project-check-command") {
        setSection("session");
        setMobileDetail(true);
      }
    };
    activate();
    window.addEventListener("hashchange", activate);
    return () => window.removeEventListener("hashchange", activate);
  }, [setSection]);
  const [showLicenses, setShowLicenses] = useState(false);
  const [exportingDiagnostics, setExportingDiagnostics] = useState(false);
  const page = useRef<HTMLDivElement>(null);
  const heading = useRef<HTMLHeadingElement>(null);
  const sectionNav = useRef<HTMLElement>(null);
  const [saving, setSaving] = useState<string | null>(null);
  const [confirmArchivedDelete, setConfirmArchivedDelete] = useState(false);
  const [confirmRecovery, setConfirmRecovery] = useState<string | null>(null);
  const [discardingRecovery, setDiscardingRecovery] = useState(false);
  const [cleanupAction, setCleanupAction] = useState<"clear_caches" | "delete_archived" | "dependencies" | null>(null);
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
    systemDarkTheme,
    setSystemDarkTheme,
    editorFontSize,
    setEditorFontSize,
    editorAutoSave,
    setEditorAutoSave,
    probes,
    adapters,
    quotas,
    adapterCatalogs,
    adapterDefaults,
    savedProfiles,
    quotasRefreshing,
    refreshQuotasLive,
    retryAdapterCatalogs,
    loadingModels,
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
    systemDarkTheme: state.systemDarkTheme,
    setSystemDarkTheme: state.setSystemDarkTheme,
    editorFontSize: state.editorFontSize,
    setEditorFontSize: state.setEditorFontSize,
    editorAutoSave: state.editorAutoSave,
    setEditorAutoSave: state.setEditorAutoSave,
    probes: state.probes,
    adapters: state.adapters,
    quotas: state.quotas,
    adapterCatalogs: state.adapterCatalogs,
    adapterDefaults: state.adapterDefaults,
    savedProfiles: state.savedProfiles,
    quotasRefreshing: state.quotasRefreshing,
    refreshQuotasLive: state.refreshQuotasLive,
    retryAdapterCatalogs: state.retryAdapterCatalogs,
    loadingModels: state.startupTasks.includes("models"),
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

  const { maxHops, setHops, flushHops } = useSessionHopLimit(activeSession);
  const closeSettings = () => {
    flushHops();
    if (["#project-check-command", "#session-guidance"].includes(window.location.hash)) {
      window.history.replaceState(window.history.state, "", window.location.pathname + window.location.search);
    }
    onClose();
  };

  const showAppUpdates = remote || window.metaHarnessDesktop?.windowsStore ||
    (buildInfo?.release_build && (buildInfo.deployment !== "desktop" || !!window.metaHarnessDesktop));
  const installedProbes = probes.filter((p) => p.installed);
  const uninstalledProbes = probes.filter((p) => !p.installed);
  const readyAdapters = useMemo(
    () => probes.filter((p) => chatAdapterAvailable(p, remote)).map((p) => p.adapter_id),
    [probes, remote],
  );
  const visibleMembers = members.filter((m) =>
    readyAdapters.includes(m.adapter_id)
  );

  useEffect(() => {
    page.current?.scrollTo?.(0, 0);
    const nav = sectionNav.current;
    if (!nav) return;
    const reveal = () => {
      if (nav.scrollWidth > nav.clientWidth) {
        nav.querySelector('[aria-current="page"]')?.scrollIntoView?.({ block: "nearest", inline: "center" });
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
    setCleanupAction(action);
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
    } finally {
      setCleanupAction(null);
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
      await updateAndReloadSession(useAppStore.getState, id, change);
    } catch (cause) {
      reportInAppError(cause);
    }
  };

  return (
    <ModalDialog presentation="mobile-full-height" label="Settings" initialFocus={heading} className="h-[min(calc(var(--workspace-height,100dvh)*0.88),920px)] max-w-4xl border border-line-strong bg-panel text-ink shadow-2xl overflow-hidden" onClose={closeSettings}>
      <div className="flex h-full flex-col">
        {/* Top Title Strip */}
        <div className="flex shrink-0 items-center justify-between gap-2 border-b border-line bg-elevated/40 px-5 sm:gap-4 sm:px-6 sm:py-3">
          <div className="flex min-w-0 items-center gap-2">
            {mobileDetail && <div className="sm:hidden">
              <IconButton icon={ArrowLeft} label="Back to Settings sections" className="pointer-coarse:min-h-11 pointer-coarse:min-w-11" onClick={() => {
                setMobileDetail(false);
                requestAnimationFrame(() => sectionNav.current
                  ?.querySelector<HTMLElement>(`[data-settings-section="${section}"]`)?.focus({ preventScroll: true }));
              }} />
            </div>}
            <h1 id="settings-title" ref={heading} tabIndex={-1}
              className={`truncate text-base font-semibold leading-tight text-ink outline-none ${mobileDetail ? "sr-only sm:not-sr-only" : ""}`}>
              Settings
            </h1>
            {mobileDetail && <h2 className="min-w-0 text-base font-semibold leading-tight text-ink sm:hidden">{settingsSectionLabel(section)}</h2>}
          </div>
          <IconButton label="Close settings" icon={X} className="pointer-coarse:min-h-11 pointer-coarse:min-w-11" onClick={closeSettings} />
        </div>

        {/* 2-Column Body */}
        <div className="flex flex-1 min-h-0 flex-col sm:flex-row">
          <SettingsNavigation navRef={sectionNav} remote={remote} section={section} mobileDetail={mobileDetail}
            onSelect={(id) => { setShowLicenses(false); setSection(id); setMobileDetail(true); }} />

          <div ref={page} className={`settings-detail ${mobileDetail ? "block" : "hidden sm:block"} flex-1 min-w-0 overflow-y-auto bg-app/55 px-4 py-4 sm:px-6 sm:py-5`}>
            {section === "personas" ? <GlobalPersonas /> : section === "skills" ?
              <SkillsSettings key={activeProjectId ?? "standalone"} /> : <header className={`mb-4 border-b border-line pb-3 ${
                section === "session" && activeSession ? "" : "hidden sm:block"
              }`}>
              <div className="flex items-center gap-1">
                <h2 className="hidden text-base font-semibold leading-tight text-ink sm:block">
                  {settingsSectionLabel(section)}
                </h2>
              </div>
              {section === "session" && activeSession && <p className="mt-0.5 truncate text-xs text-ink-muted">{activeSession.title}</p>}
            </header>}
            {section === "experimental" && <ExperimentalSettings />}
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
                {(installedProbes.length > 0 || showAppUpdates) && (
                  <section aria-label="Updates" className="space-y-3 border-t border-line pt-4">
                    <h3 className="font-medium">Updates</h3>
                    {showAppUpdates && <AboutUpdates container={remote} />}
                    <HarnessUpdates />
                  </section>
                )}
                {onOpenShortcuts && (
                  <div className="space-y-2 border-t border-line pt-4">
                    <h3 className="font-medium">Keyboard shortcuts</h3>
                    <div className="flex items-center gap-2.5">
                      <Button variant="plain" type="button" className="settings-button" onClick={onOpenShortcuts}>
                        <Keyboard className="h-3.5 w-3.5" />
                        <span>View shortcuts</span>
                      </Button>
                      <kbd className="mh-kbd">?</kbd>
                    </div>
                  </div>
                )}
                <div className="space-y-2 border-t border-line pt-4">
                  <h3 className="font-medium">Diagnostics</h3>
                  <p className="text-xs text-ink-muted">Download system and app status to include in a support report.</p>
                  <div className="flex flex-wrap gap-2">
                    <ProblemReport build={buildInfo} fallbackVersion={version} />
                    <Button variant="plain" type="button" className="settings-button" disabled={exportingDiagnostics}
                      onClick={() => void exportDiagnostics()}>
                      {exportingDiagnostics ? "Preparing diagnostics…" : "Export diagnostics"}
                    </Button>
                  </div>
                </div>
                <div className="space-y-2 border-t border-line pt-4">
                  <h3 className="font-medium">Licenses</h3>
                  <Button variant="plain" type="button" className="settings-button" onClick={() => setShowLicenses(true)}>Third-party license notices</Button>
                </div>
              </section>
            ))}

            {section === "jobs" && <Suspense fallback={<LoadingRows label="Loading scheduled jobs" />}>
              <JobsSettings key={activeProjectId ?? "no-project"} project={activeProjectId} remote={remote} />
            </Suspense>}

            {section === "storage" && (
              <div className="space-y-4 text-xs">
                <SettingsBackup />
                <div className="flex items-center justify-between gap-2">
                  <h3 className="settings-heading">
                    Disk usage and cleanup
                  </h3>
                  <Button variant="plain"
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
                  </Button>
                </div>

                {storageSummary ? (
                  <>
                    <div className="settings-card flex flex-col gap-3 sm:flex-row sm:items-center sm:justify-between">
                      <div>
                        <div className="text-xs text-ink-muted">
                          Total Meta-Harness storage
                        </div>
                        <div className="mt-0.5 whitespace-nowrap text-lg font-semibold tabular-nums text-ink">
                          {formatBytes(storageSummary.total_bytes)}
                        </div>
                      </div>
                      <div className="min-w-0 space-y-0.5 font-mono text-xs text-ink-muted sm:text-right">
                        <Tooltip asChild text={storageSummary.data_dir}><div className="truncate" >
                          Data: {storageSummary.data_dir}
                        </div></Tooltip>
                        <Tooltip asChild text={storageSummary.workspaces_dir}><div className="truncate" >
                          Workspaces: {storageSummary.workspaces_dir}
                        </div></Tooltip>
                      </div>
                    </div>

                    {storageSummary.shared_dependency_cache_max_gib != null && <div className="flex flex-wrap items-center justify-between gap-2">
                      <span>Shared dependency caches · {formatBytes(storageSummary.shared_dependency_cache_bytes ?? 0)}</span>
                      <Button size="sm" loading={cleanupAction === "dependencies"}
                        disabled={cleanupAction !== null || !storageSummary.shared_dependency_cache_bytes} onClick={async () => {
                        if (await confirm({ title: "Clean shared dependency caches?", body: `Clear ${formatBytes(storageSummary.shared_dependency_cache_bytes ?? 0)} from the shared cache. The next build will download packages again.`, confirmLabel: "Clean dependency caches", tone: "default" })) {
                          setCleanupAction("dependencies");
                          try {
                            await api.cleanDependencyCaches();
                            await loadStorage();
                            notifyInApp("Shared dependency caches cleaned.", "success");
                          } catch (error) {
                            reportInAppError(error);
                          } finally {
                            setCleanupAction(null);
                          }
                        }
                      }}>Clean dependency caches</Button>
                    </div>}
                    <BuildOutputSettings formatBytes={formatBytes} onCleaned={() => void loadStorage()} />
                    {storageSummary.accounting_incomplete && (
                      <p className="text-ink-muted text-xs">Storage totals may omit database backups or workspace recovery files that could not be read.</p>
                    )}
                    <div className="flex flex-wrap items-center gap-2 pt-2 border-t border-line">
                      <Button size="sm" icon={Trash2} loading={cleanupAction === "clear_caches"}
                        disabled={storageLoading || cleanupAction !== null}
                        onClick={async () => {
                          if (await confirm({ title: "Clean up caches and orphan directories?", body: "Eligible temporary files will be removed. Active workspaces, chats, and recovery bundles are kept.", confirmLabel: "Clean up", tone: "default" })) void handleCleanup("clear_caches");
                        }}
                      >
                        {cleanupAction === "clear_caches" ? "Cleaning up…" : "Clean up"}
                      </Button>

                    </div>
                    <AdvancedSettings section="storage">
                    {storageSummary.shared_dependency_cache_max_gib != null &&
                      <section aria-label="Shared dependency cache details" className="space-y-1">
                        <h3 className="settings-heading">Shared dependency caches</h3>
                        <p className="text-ink-muted">
                          {storageSummary.shared_dependency_cache_max_gib > 0
                            ? `Cache limit · ${storageSummary.shared_dependency_cache_max_gib} GiB`
                            : "Automatic eviction is off"}
                        </p>
                        <dl className="divide-y divide-line">
                          {Object.entries(storageSummary.shared_dependency_cache_by_tool ?? {}).map(([name, bytes]) =>
                            <div key={name} className="flex justify-between gap-2 py-2">
                              <dt>{name}</dt><dd>{formatBytes(bytes)}</dd>
                            </div>
                          )}
                        </dl>
                      </section>}
                    {activeSession?.isolation_mode === "worktree_per_member" && <Disclosure label="Interrupted Git work in this chat">
                      <Suspense fallback={<LoadingRows label="Loading interrupted Git work" rows={2} />}><InterruptedGit key={activeSession.id} session={activeSession.id} archived={activeSession.archived_at != null} onNavigate={closeSettings} /></Suspense>
                    </Disclosure>}
                  <section aria-label="Harness conversations" className="settings-card space-y-2">
                    <h3 className="settings-heading">Harness conversations</h3>
                    <Suspense fallback={<LoadingRows label="Loading harness conversations" />}>
                      {Object.entries(adapters).filter(([, adapter]) => adapter.enabled).map(([id, adapter]) =>
                        <HarnessConversations key={id} adapter={id} name={adapter.display_name} showName />)}
                    </Suspense>
                  </section>
                    <div className="grid grid-cols-1 sm:grid-cols-2 gap-2.5">
                      <div className="rounded-lg border border-line bg-inset p-3">
                        <div className="text-ink-muted text-xs">SQLite database and WAL</div>
                        <div className="font-mono text-sm font-semibold text-ink mt-0.5">
                          {formatBytes(storageSummary.database_bytes)}
                        </div>
                      </div>
                      <div className="rounded-lg border border-line bg-inset p-3">
                        <div className="text-ink-muted text-xs">
                          Active project sessions ({storageSummary.active_worktrees_count})
                        </div>
                        <div className="font-mono text-sm font-semibold text-ink mt-0.5">
                          {formatBytes(storageSummary.active_worktrees_bytes)}
                        </div>
                      </div>
                      <div className="rounded-lg border border-line bg-inset p-3">
                        <div className="text-ink-muted text-xs">
                          Standalone sessions ({storageSummary.standalone_count})
                        </div>
                        <div className="font-mono text-sm font-semibold text-ink mt-0.5">
                          {formatBytes(storageSummary.standalone_workspaces_bytes)}
                        </div>
                      </div>
                      <div className="rounded-lg border border-line bg-inset p-3">
                        <div className="text-ink-muted text-xs">
                          Archived sessions ({storageSummary.archived_sessions_count})
                        </div>
                        <div className="font-mono text-sm font-semibold text-ink mt-0.5">
                          {formatBytes(storageSummary.archived_bytes)}
                        </div>
                      </div>
                      {(storageSummary.recovered_workspace_bytes ?? 0) > 0 && (
                        <div className="rounded-lg border border-line bg-inset p-3 sm:col-span-2">
                          <div className="text-ink-muted text-xs">Recovered workspaces</div>
                          <div className="font-mono text-sm font-semibold text-ink mt-0.5">
                            {formatBytes(storageSummary.recovered_workspace_bytes ?? 0)}
                          </div>
                          <p className="text-ink-muted text-xs mt-1">Cleanup retains these files and excludes them from reclaimed space.</p>
                        </div>
                      )}
                      {!!storageSummary.workspace_recovery_bundles?.length && (
                        <div className="space-y-2 rounded-lg border border-line bg-inset p-3 sm:col-span-2">
                          <div>
                            <div className="text-ink-muted text-xs">Private session recovery bundles</div>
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
                                  <div className="select-text break-all font-mono text-xs text-ink-muted">{bundle.path}</div>
                                </div>
                                {confirmRecovery !== bundle.id && (
                                  <Button variant="plain" type="button" disabled={discardingRecovery} onClick={() => setConfirmRecovery(bundle.id)}
                                    className="settings-button h-7 text-neg">
                                    Discard
                                  </Button>
                                )}
                              </div>
                              {confirmRecovery === bundle.id && (
                                <div className="flex flex-wrap items-center gap-2 text-xs">
                                  <span>Permanently discard this recovery bundle?</span>
                                  <Button variant="plain" type="button" disabled={discardingRecovery} onClick={() => setConfirmRecovery(null)}
                                    className="settings-button h-7">Cancel</Button>
                                  <Button variant="plain" type="button" disabled={discardingRecovery} onClick={() => void discardRecovery(bundle.id)}
                                    className="inline-flex h-7 items-center rounded-md bg-neg-soft px-2.5 text-xs font-medium text-neg hover:bg-neg/20">Discard bundle</Button>
                                </div>
                              )}
                            </div>
                          ))}
                        </div>
                      )}
                      <div className="rounded-lg border border-line bg-inset p-3 sm:col-span-2 flex items-center justify-between gap-2">
                        <div>
                          <div className="text-ink-muted text-xs">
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
                          <div className="text-ink-muted text-xs">Git Blob Cache</div>
                          <div className="font-mono text-sm font-semibold text-ink mt-0.5">
                            {formatBytes(storageSummary.blob_cache_bytes)}
                          </div>
                        </div>}
                      </div>
                    </div>

                      <Button variant="plain"
                        type="button"
                        disabled={
                          storageLoading || storageSummary.archived_sessions_count === 0
                        }
                        onClick={() => setConfirmArchivedDelete(true)}
                        className="inline-flex h-8 items-center gap-1.5 rounded-md bg-neg-soft hover:bg-neg/20 border border-neg/30 px-2.5 text-xs font-medium text-neg disabled:opacity-40 transition-colors"
                      >
                        <Archive className="w-3.5 h-3.5" />
                        <span>
                          Delete archived sessions ({storageSummary.archived_sessions_count})
                        </span>
                      </Button>
                    {confirmArchivedDelete && (
                      <div className="flex flex-wrap items-center justify-between gap-3 rounded-lg border border-neg/30 bg-neg-soft p-3">
                        <p>Permanently delete the archived sessions and their linked conversations in supported harnesses?</p>
                        <div className="flex gap-2">
                          <Button variant="plain" type="button" onClick={() => setConfirmArchivedDelete(false)} className="settings-button">Cancel</Button>
                          <Button variant="plain"
                            type="button"
                            disabled={storageLoading || storageSummary.archived_sessions_count === 0}
                            onClick={() => {
                              setConfirmArchivedDelete(false);
                              void handleCleanup("delete_archived");
                            }}
                            className="inline-flex h-8 items-center rounded-md bg-neg px-3 text-xs font-medium text-white disabled:opacity-40"
                          >
                            Delete sessions
                          </Button>
                        </div>
                      </div>
                    )}
                    </AdvancedSettings>
                  </>
                ) : (
                  <div className="rounded-lg border border-line bg-inset p-6 text-center text-ink-muted">
                    {storageLoading ? "Calculating storage usage…" : "No storage summary available."}
                  </div>
                )}
              </div>
            )}

            {section === "appearance" && (() => {
              const darkThemeOptions = THEMES.filter(
                (choice): choice is (typeof THEMES)[number] & { id: DarkThemeId } =>
                  choice.id === "obsidian" || choice.id === "tokyo-night" || choice.id === "catppuccin",
              );
              const selectedDarkTheme =
                darkThemeOptions.find((choice) => choice.id === systemDarkTheme) ?? darkThemeOptions[0];
              return (
              <div className="space-y-4">
                <section className="settings-card space-y-2">
                  <h3 className="settings-heading">Composer</h3>
                  <SettingRow htmlFor="check-message-spelling" label="Check spelling in messages">
                    <Switch id="check-message-spelling" checked={checkMessageSpelling}
                      className="pointer-coarse:min-h-11 pointer-coarse:min-w-11" onChange={setCheckMessageSpelling} />
                  </SettingRow>
                </section>
                <div className="settings-card space-y-3">
                  <h3 className="settings-heading">
                    Color theme
                  </h3>
                  <div className="grid gap-2.5 sm:grid-cols-2" aria-label="Color theme">
                    {THEMES.map((choice) => {
                      const desc = choice.id === "system"
                        ? `Light: Paper Daylight · Dark: ${selectedDarkTheme.label}`
                        : choice.desc;
                      return (
                      <Button variant="plain"
                        key={choice.id}
                        type="button"
                        aria-pressed={theme === choice.id}
                        onClick={() => setTheme(choice.id)}
                        className={`flex items-center gap-3 rounded-md border p-3 text-left transition-colors ${
                          theme === choice.id
                            ? "border-brand/55 bg-brand-soft"
                            : "border-line bg-elevated hover:bg-hover"
                        }`}
                      >
                        <ThemeSwatch choice={choice.id} systemDarkTheme={selectedDarkTheme.id} />
                        <div className="min-w-0 flex-1">
                          <div className="text-sm font-medium">{choice.label}</div>
                          <div className="text-xs text-ink-muted">{desc}</div>
                        </div>
                        {theme === choice.id && (
                          <Check size={15} className="text-brand-ink shrink-0" />
                        )}
                      </Button>
                      );
                    })}
                  </div>
                  {theme === "system" && (
                    <div className="space-y-2 border-t border-line/70 pt-3">
                      <div className="flex flex-wrap items-center justify-between gap-2">
                        <span className="text-xs font-medium text-ink">
                          Dark theme when following system
                        </span>
                        <span className="text-xs text-ink-muted">
                          Light mode uses Paper Daylight
                        </span>
                      </div>
                      <div className="grid gap-2 sm:grid-cols-3" role="group" aria-label="Follow system dark theme">
                        {darkThemeOptions.map((option) => (
                          <Button variant="plain"
                            key={option.id}
                            type="button"
                            aria-pressed={systemDarkTheme === option.id}
                            onClick={() => setSystemDarkTheme(option.id)}
                            className={`flex items-center gap-2.5 rounded-md border px-2.5 py-2 text-left transition-colors ${
                              systemDarkTheme === option.id
                                ? "border-brand/55 bg-brand-soft"
                                : "border-line bg-elevated hover:bg-hover"
                            }`}
                          >
                            <ThemeSwatch choice={option.id} compact />
                            <span className="min-w-0 flex-1 truncate text-xs font-medium">{option.label}</span>
                            {systemDarkTheme === option.id && (
                              <Check size={13} className="text-brand-ink shrink-0" />
                            )}
                          </Button>
                        ))}
                      </div>
                    </div>
                  )}
                </div>

                <div className="settings-card space-y-3">
                  <div className="flex items-center justify-between gap-2">
                    <h3 className="settings-heading">Code editor</h3>
                    {editorFontSize !== DEFAULT_EDITOR_FONT_SIZE && (
                      <Button variant="plain"
                        type="button"
                        onClick={() => setEditorFontSize(DEFAULT_EDITOR_FONT_SIZE)}
                        className="text-xs font-medium text-brand-ink hover:underline"
                      >
                        Reset to {DEFAULT_EDITOR_FONT_SIZE}px
                      </Button>
                    )}
                  </div>
                  <div className="space-y-2">
                    <div className="flex flex-wrap items-center justify-between gap-3">
                      <label htmlFor="editor-font-size" className="text-xs font-medium text-ink">
                        Editor font size
                      </label>
                      <div className="flex items-center gap-1.5">
                        <Button variant="plain"
                          type="button"
                          aria-label="Decrease editor font size"
                          disabled={editorFontSize <= 10}
                          onClick={() => setEditorFontSize(editorFontSize - 1)}
                          className="settings-button h-7 w-7 justify-center px-0 font-mono"
                        >
                          −
                        </Button>
                        <input
                          id="editor-font-size"
                          type="range"
                          aria-label="Editor font size"
                          aria-valuetext={`${editorFontSize}px`}
                          min={10}
                          max={24}
                          step={1}
                          value={editorFontSize}
                          onChange={(event) => setEditorFontSize(event.currentTarget.valueAsNumber)}
                          className="w-32 cursor-pointer accent-brand focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-brand-ink sm:w-40"
                        />
                        <Button variant="plain"
                          type="button"
                          aria-label="Increase editor font size"
                          disabled={editorFontSize >= 24}
                          onClick={() => setEditorFontSize(editorFontSize + 1)}
                          className="settings-button h-7 w-7 justify-center px-0 font-mono"
                        >
                          +
                        </Button>
                        <span className="w-11 text-right font-mono text-xs text-ink-soft">
                          {editorFontSize}px
                        </span>
                      </div>
                    </div>
                    <p className="text-xs text-ink-muted">
                      Applies immediately to the Monaco file editor and diff viewer.
                    </p>
                    <SettingRow htmlFor="code-ligatures" label="Code ligatures"
                      description="Join symbols such as => and != into single glyphs in code, diffs and the editor. The terminal always shows plain characters.">
                      <Switch id="code-ligatures" checked={codeLigatures}
                        className="pointer-coarse:min-h-11 pointer-coarse:min-w-11" onChange={setCodeLigatures} />
                    </SettingRow>
                    <pre
                      role="region"
                      aria-label="Editor font size preview"
                      tabIndex={0}
                      className="overflow-x-auto rounded-md border border-line bg-inset px-3 py-2 font-mono leading-relaxed text-ink-soft"
                      style={{ fontSize: `${editorFontSize}px` }}
                    >
                      <code>{`const workbench = { radius: "6px", fontSize: ${editorFontSize} };\nconst ready = (size) => size !== 0 && size >= 10;`}</code>
                    </pre>
                    <div className="flex items-center justify-between gap-4 border-t border-line/70 pt-3">
                      <div className="space-y-0.5">
                        <label htmlFor="editor-auto-save" className="text-xs font-medium text-ink">
                          Auto-save edited files
                        </label>
                        <p className="text-xs text-ink-muted">
                          Automatically save changes after a short pause while editing files.
                        </p>
                      </div>
                      <Switch
                        id="editor-auto-save"
                        checked={editorAutoSave}
                        onChange={setEditorAutoSave}
                      />
                    </div>
                  </div>
                </div>
              </div>
              );
            })()}

            {section === "harnesses" && (
              <div className="space-y-4">
                <div className="flex flex-wrap items-center justify-between gap-2">
                  <h3 className="settings-heading">
                    Installed harnesses
                  </h3>
                  <Button variant="plain"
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
                    {quotasRefreshing ? "Refreshing…" : "Refresh models and quotas"}
                  </Button>
                </div>

                {installedProbes.length === 0 ? (
                  <div className="rounded-lg border border-line bg-inset p-4 text-xs text-ink-muted">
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
                    const identityDetails = [
                      adapter?.outbound_proxy ? `Proxy ${adapter.outbound_proxy}` : null,
                      adapter?.timezone ? `TZ ${adapter.timezone}` : null,
                      adapter?.locale ? `Locale ${adapter.locale}` : null,
                    ].filter((part): part is string => Boolean(part));
                    return (
                      <section
                        key={probe.adapter_id}
                        className="settings-card space-y-3"
                      >
                        <HarnessMaintenance
                          adapterId={probe.adapter_id}
                          profile={adapter?.profile_dir}
                          signedIn={probe.profile_signed_in}
                          hasSavedProfile={savedProfiles.includes(probe.adapter_id)}
                          offersDeviceCode={adapter?.quota_provider === "codex_local"}
                          offersSignOut={["codex_local", "claude_local"].includes(adapter?.quota_provider ?? "")}
                          offersSignIn={["codex_local", "claude_local"].includes(adapter?.quota_provider ?? "") || isAntigravityCli}
                          header={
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
                                    <Badge>{quota.plan_label}</Badge>
                                  )}
                                </div>
                                <p className="mt-0.5 wrap-break-word text-xs text-ink-muted">{probe.profile_email ?? probe.auth_hint}</p>
                                {!remote && adapter?.profile_dir && <p className="mt-0.5 text-xs text-ink-muted">Separate profile in use</p>}
                              </div>
                              <Badge tone={needsSignIn ? "warn" : probe.auth_detected ? "pos" : "neutral"}>
                                {needsSignIn ? "Sign-in required" : probe.auth_detected ? "Available" : "Sign-in unverified"}
                              </Badge>
                            </div>
                          }
                        />

                        {quota && <QuotaSnapshotSummary quota={quota} />}
                        <HarnessModelDefaults
                          name={probe.display_name}
                          catalog={catalog}
                          preferences={pref}
                          saving={saving !== null}
                          loading={loadingModels}
                          retrying={quotasRefreshing}
                          onRetry={() => void retryAdapterCatalogs()}
                          onChange={(values) => void handleDefaultChange(probe.adapter_id, values)}
                        />
                        {adapter?.enabled && <HarnessConversationLink adapter={probe.adapter_id} onOpen={() => setConversationHarness(probe.adapter_id)} />}
                        <AdvancedSettings reveal={conversationHarness === probe.adapter_id} section={`harness.${probe.adapter_id}`}
                          changed={Number(!remote && !!adapter?.profile_dir) + Number(quota?.source === "user_calibrated")}
                          reset={quota?.source === "user_calibrated" || (!remote && adapter?.profile_dir && savedProfiles.includes(probe.adapter_id)) ? () => {
                            void (async () => {
                              const app = useAppStore.getState();
                              if (quota?.source === "user_calibrated") {
                                const { quota: updated } = await api.updateQuota(probe.adapter_id, { manual_5h_pct: null, manual_weekly_pct: null, plan_label: null });
                                app.handleWsEvent({ type: "quota.updated", snapshot: updated });
                              }
                              if (!remote && adapter?.profile_dir && savedProfiles.includes(probe.adapter_id)) {
                                await app.selectHarnessProfile(probe.adapter_id, "default");
                              }
                            })().catch(reportInAppError);
                          } : undefined}>
                          <dl className="space-y-2">
                            <div>
                              <dt className="text-sm font-medium">Profile path</dt>
                              {adapter?.profile_dir
                                ? <dd><ProfilePath path={adapter.profile_dir} /></dd>
                                : <dd className="text-xs text-ink-muted">Default CLI profile</dd>}
                            </div>
                            {probe.resolved_command && <div>
                              <dt className="text-sm font-medium">CLI binary path</dt>
                              <dd><ProfilePath path={probe.resolved_command} /></dd>
                            </div>}
                          </dl>
                          {identityDetails.length > 0 && <p className="break-words text-xs text-ink-muted">{identityDetails.join(" · ")}</p>}
                          {adapter?.enabled && <Suspense fallback={<LoadingRows label="Loading harness conversations" />}>
                            <HarnessConversations key={probe.adapter_id + String(conversationHarness === probe.adapter_id)} adapter={probe.adapter_id} name={adapter.display_name}
                              openInitially={conversationHarness === probe.adapter_id} onCloseManager={() => setConversationHarness(null)} />
                          </Suspense>}
                          {quota && <QuotaControls key={probe.adapter_id + quota.source} quota={quota} />}
                          {!remote && isAntigravityCli && adapter?.profile_dir && <SharedAntigravityUsage adapterId={probe.adapter_id} />}
                        </AdvancedSettings>
                        {adapter?.config_file_editable && <HarnessConfigEditor key={adapter.profile_dir ?? "default"} adapterId={probe.adapter_id} />}
                      </section>
                    );
                  })
                )}

                {uninstalledProbes.length > 0 && (
                  <div className="pt-2">
                    <Button variant="plain"
                      type="button"
                      onClick={() => setShowUninstalled((v) => !v)}
                      className="inline-flex items-center gap-1.5 text-xs text-ink-muted hover:text-ink transition-colors"
                    >
                      <ChevronRight
                        size={14}
                        className={`transition-transform ${showUninstalled ? "rotate-90" : ""}`}
                      />
                      <span>Not installed ({uninstalledProbes.length})</span>
                    </Button>

                    {showUninstalled && (
                      <div className="mt-2.5 space-y-2">
                        {uninstalledProbes.map((probe) => (
                          <div
                            key={probe.adapter_id}
                            className="space-y-2 rounded-lg border border-line bg-inset/60 p-3 text-xs"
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
                                <p className="text-xs text-ink-muted mt-0.5">
                                  {probe.auth_hint}
                                </p>
                              </div>
                            </div>
                            <span className="rounded-sm bg-elevated px-2 py-0.5 text-xs text-ink-muted shrink-0">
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
                <Suspense fallback={<LoadingRows label="Loading background settings" rows={1} />}>
                  <BackgroundTaskSettings catalogs={adapterCatalogs} adapters={adapters} />
                </Suspense>
              </div>
            )}


            {section === "session" && (
              <div className="space-y-5 text-xs">
                {!activeSession ? (
                  <DraftSessionSettings />
                ) : (
                  <>
                    <SessionBehaviorSettings key={activeSession.id} session={activeSession} hops={maxHops ?? activeSession.max_hops}
                      onHopsChange={setHops} />
                    {readyAdapters.length > 0 && <section className="space-y-2.5">
                      <h3 className="settings-heading">
                        Session members
                      </h3>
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
                                  {m.handle !== m.adapter_id && <span className="text-ink-muted">({adapters[m.adapter_id]?.display_name ?? m.adapter_id})</span>}
                                </div>
                                {m.persona_prompt && (
                                  <p className="text-xs text-ink-muted truncate mt-0.5">
                                    {m.persona_prompt}
                                  </p>
                                )}
                              </div>

                              <Button variant="plain"
                                type="button"
                                aria-pressed={isOrch}
                                onClick={() => void updateSession((id) => api.patchSession(id, {
                                  orchestrator_member: isOrch ? null : m.handle,
                                }))}
                                className={`inline-flex h-7 items-center gap-1 rounded-md border px-2 text-xs shrink-0 transition-colors ${
                                  isOrch
                                    ? "bg-warn-soft border-warn/40 text-warn font-medium"
                                    : "bg-elevated border-line text-ink-soft hover:text-ink"
                                }`}
                              >
                                <Crown className="w-3 h-3" />
                                <span>{isOrch ? "Orchestrator" : "Make orchestrator"}</span>
                              </Button>
                              {(m.handle !== m.adapter_id || Boolean(m.persona_prompt)) && (
                                <Button variant="plain" type="button" aria-label={"Remove persona @" + m.handle}
                                  disabled={saving !== null} onClick={async () => {
                                    if (await confirm({
                                      title: `Remove @${m.handle} from this session?`,
                                      body: "The member will leave the session and its checkout will be cleaned up.",
                                      confirmLabel: "Remove member",
                                      tone: "danger",
                                    })) void removePersona(m.handle);
                                  }}
                                  className="inline-flex h-7 w-7 shrink-0 items-center justify-center rounded-md text-ink-muted hover:bg-neg-soft hover:text-neg">
                                  <Trash2 className="h-3.5 w-3.5" />
                                </Button>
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
                        <div className="settings-card space-y-3">
                          <div className="flex items-center gap-1.5 font-medium text-ink">
                            <UserPlus className="w-3.5 h-3.5 text-brand-ink" />
                            <span>Add custom persona</span>
                          </div>
                          <div className="grid grid-cols-1 gap-2.5 sm:grid-cols-3">
                            <label className="block space-y-1">
                              <span className="block text-xs font-medium text-ink-soft">Handle</span>
                              <input
                                type="text"
                                value={personaHandle}
                                onChange={(e) => setPersonaHandle(e.target.value)}
                                placeholder="@handle"
                                className="mh-input font-mono"
                              />
                            </label>
                            <div className="space-y-1">
                              <span className="block text-xs font-medium text-ink-soft">Harness</span>
                              <Select
                                ariaLabel="Persona adapter"
                                value={personaAdapter}
                                options={readyAdapters.map((a) => ({ value: a, label: adapters[a]?.display_name ?? a }))}
                                onChange={(next) => {
                                  setPersonaAdapter(next);
                                  setPersonaOptions({ active_model: null, active_effort: null });
                                }}
                              />
                            </div>
                            <label className="block space-y-1">
                              <span className="block text-xs font-medium text-ink-soft">Display name</span>
                              <input
                                type="text"
                                value={personaName}
                                onChange={(e) => setPersonaName(e.target.value)}
                                placeholder="Display name"
                                className="mh-input"
                              />
                            </label>
                          </div>
                          <PersonaModelFields label="New persona" catalog={adapterCatalogs[personaAdapter]}
                            model={personaOptions.active_model} effort={personaOptions.active_effort}
                            disabled={saving !== null}
                            onChange={(values) => setPersonaOptions((previous) => ({ ...previous, ...values }))} />
                          <label className="block space-y-1">
                            <span className="block text-xs font-medium text-ink-soft">System guidance</span>
                            <textarea
                              rows={3}
                              aria-label="Persona guidance"
                              value={personaPrompt}
                              onChange={(e) => setPersonaPrompt(e.target.value)}
                              placeholder="Persona system guidance…"
                              className="mh-textarea"
                            />
                          </label>
                          <div className="flex justify-end pt-0.5">
                            <Button variant="plain"
                              type="button"
                              disabled={saving !== null || !personaHandle.trim()}
                              onClick={() => void addPersona()}
                              className="mh-btn-primary"
                            >
                              <Plus className="h-3.5 w-3.5" />
                              <span>Add persona</span>
                            </Button>
                          </div>
                        </div>
                      )}
                    </section>}

                    <SessionBehaviorSettings advanced key={activeSession.id} session={activeSession} hops={maxHops ?? activeSession.max_hops}
                      onHopsChange={setHops} />
                      {permissionRules.length > 0 && (
                        <AdvancedSettings label="Approved commands">
                          {permissionRules.map((r) => (
                            <div
                              key={r.id}
                              className="flex items-center justify-between px-3 py-1.5 rounded-md bg-inset border border-line font-mono text-xs text-ink-soft"
                            >
                              <span className="min-w-0 break-all">
                                {r.tool_kind}: {r.pattern}
                              </span>
                              <Button variant="plain"
                                type="button"
                                aria-label={`Remove approval for ${r.pattern}`}
                                onClick={() => void updateSession((id) => api.deletePermissionRule(id, r.id))}
                                className="text-ink-muted hover:text-neg"
                              >
                                <Trash2 className="w-3 h-3" />
                              </Button>
                            </div>
                          ))}
                        </AdvancedSettings>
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

function ProfilePath({ path }: { path: string }) {
  const boundary = Math.max(path.lastIndexOf("/"), path.lastIndexOf("\\")) + 1;
  return (
    <Tooltip asChild text={path}><p className="mt-1 flex min-w-0 font-mono text-xs text-ink-muted" >
      <span className="truncate">{path.slice(0, boundary)}</span>
      <span className="max-w-full shrink-0 truncate">{path.slice(boundary)}</span>
    </p></Tooltip>
  );
}

function ThemeSwatch({ choice, systemDarkTheme = "obsidian", compact }: {
  choice: ThemeId;
  systemDarkTheme?: DarkThemeId;
  compact?: boolean;
}) {
  return (
    <span aria-hidden="true" data-theme={choice === "system" ? systemDarkTheme : choice}
      className={`flex shrink-0 overflow-hidden rounded-md border border-line ${compact ? "h-6 w-8" : "h-9 w-12"}`}>
      <span className="flex-1 bg-[var(--mh-app)]" />
      <span data-theme={choice === "system" ? "daylight" : undefined} className="flex-1 bg-[var(--mh-elevated)]" />
      <span className="flex-1 bg-[var(--mh-brand)]" />
    </span>
  );
}

function QuotaControls({ quota }: { quota: import("../../types/api").QuotaSnapshot }) {
  const [saving, setSaving] = useState(false);
  const [shortWindow, setShortWindow] = useState(quota.source === "user_calibrated" ? String(quota.window_5h_remaining_pct ?? "") : "");
  const [week, setWeek] = useState(quota.source === "user_calibrated" ? String(quota.weekly_remaining_pct ?? "") : "");
  const liveId = useId();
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

  const liveActive = quota.exact_probe_opt_in
    && quota.source !== "unavailable"
    && quota.source !== "user_calibrated"
    && (quota.window_5h_remaining_pct != null || quota.weekly_remaining_pct != null);

  const calibrationForm = (
    <form className="flex flex-wrap items-end gap-2.5" onSubmit={(event) => {
      event.preventDefault();
      void save({ manual_5h_pct: shortWindow ? Number(shortWindow) : null, manual_weekly_pct: week ? Number(week) : null });
    }}>
      <label className="space-y-1">
        <span className="block text-xs text-ink-muted">5-hour remaining</span>
        <div className="relative flex items-center">
          <input type="number" min="0" max="100" step="any" value={shortWindow} className="mh-input w-24 pr-6 font-mono"
            onChange={(event) => setShortWindow(event.currentTarget.value)} />
          <span aria-hidden="true" className="pointer-events-none absolute right-2 font-mono text-xs text-ink-muted">%</span>
        </div>
      </label>
      <label className="space-y-1">
        <span className="block text-xs text-ink-muted">Weekly remaining</span>
        <div className="relative flex items-center">
          <input type="number" min="0" max="100" step="any" value={week} className="mh-input w-24 pr-6 font-mono"
            onChange={(event) => setWeek(event.currentTarget.value)} />
          <span aria-hidden="true" className="pointer-events-none absolute right-2 font-mono text-xs text-ink-muted">%</span>
        </div>
      </label>
      <Button variant="plain" type="submit" className="settings-button" disabled={saving}>Save calibration</Button>
    </form>
  );

  return (
    <div className="mt-2.5 space-y-2.5 border-t border-line pt-2.5 text-xs">
      <SettingRow htmlFor={liveId} label="Use live provider quota"
        description="Read quota windows from the signed-in provider when available.">
        <Switch id={liveId} checked={quota.exact_probe_opt_in} disabled={saving}
          onChange={checked => void save({ exact_probe_opt_in: checked })} />
      </SettingRow>
      {liveActive ? (
        <AdvancedSettings label="Manual quota calibration">
          {calibrationForm}
        </AdvancedSettings>
      ) : (
        calibrationForm
      )}
    </div>
  );
}

function MemberIdentityEditor({ sessionId, member }: { sessionId: string; member: SessionMember }) {
  const [open, setOpen] = useState(false);
  const [name, setName] = useState(member.display_name);
  const [guidance, setGuidance] = useState(member.persona_prompt);
  const [saving, setSaving] = useState(false);
  const save = async () => {
    setSaving(true);
    try {
      await api.patchMemberConfig(sessionId, member.handle, { display_name: name, persona_prompt: guidance });
      const state = useAppStore.getState();
      if (state.activeSession?.id === sessionId) await state.selectSession(sessionId);
      setOpen(false);
    } catch (error) {
      reportInAppError(error);
    } finally {
      setSaving(false);
    }
  };
  return (
    <Disclosure
      label="Edit display name and guidance"
      open={open}
      onOpenChange={(next) => {
        if (next) {
          setName(member.display_name);
          setGuidance(member.persona_prompt);
        }
        setOpen(next);
      }}
      className="border-t border-line pt-2 text-xs"
      contentClassName="settings-inset"
    >
      <form className="space-y-2" onSubmit={(event) => { event.preventDefault(); void save(); }}>
        <label className="block space-y-1">
          <span className="block text-xs font-medium text-ink-soft">Display name for @{member.handle}</span>
          <input required maxLength={128} className="mh-input" value={name}
            onChange={(event) => setName(event.currentTarget.value)} disabled={saving} />
        </label>
        <label className="block space-y-1">
          <span className="block text-xs font-medium text-ink-soft">Guidance for @{member.handle}</span>
          <textarea rows={3} maxLength={16000} className="mh-textarea" value={guidance}
            onChange={(event) => setGuidance(event.currentTarget.value)} disabled={saving} />
        </label>
        <Button variant="plain" type="submit" className="settings-button" disabled={saving || !name.trim()}>Save member details</Button>
      </form>
    </Disclosure>
  );
}
