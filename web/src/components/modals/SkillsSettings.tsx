import { Tooltip } from "../common/Tooltip";
import { Button } from "../common/Button";
import { IconButton } from "../common/IconButton";
import { Switch } from "../common/FormControls";
import { contextMenuLocation, useContextMenu } from "../common/ContextMenu";
import { copyPlainText } from "../../desktop";
import { technicalInput } from "../common/textInput";
import { ModalDialog } from "./ModalDialog";
import { LoadingRows } from "../common/LoadingRows";
import { useShallow } from "zustand/react/shallow";
import { notifyInApp, reportInAppError } from "../../inAppNotifications";
import { useId, useRef, useState } from "react";
import {
  ChevronDown,
  Copy,
  X,
  ChevronRight,
  FolderOpen,
  GitBranch,
  Plus,
  RefreshCw,
  RotateCcw,
  Save,
  Trash2,
} from "lucide-react";
import { api, type GitSkillUpdate } from "../../api/client";
import { useAppStore } from "../../store/useAppStore";
import type { SkillDetail, SkillSource, SkillSummary } from "../../types/api";
import { HelpBubble } from "../common/HelpBubble";
import { FolderPickerModal } from "./FolderPickerModal";

const actionClass = "settings-button";


function sourceLabel(source: SkillSource): { text: string; cls: string } {
  switch (source) {
    case "builtin":
      return { text: "Built-in", cls: "bg-brand-soft text-brand-ink border-brand/30" };
    case "git":
      return { text: "Git", cls: "bg-pos-soft text-pos border-pos/30" };
    case "project":
      return { text: "Repo .agents/skills", cls: "bg-warn-soft text-warn border-warn/30" };
    case "custom":
      return { text: "Custom", cls: "bg-skill-soft text-skill border-skill/30" };
    default:
      return { text: "Local", cls: "bg-elevated text-ink-soft border-line" };
  }
}

export function SkillsSettings() {
  const { activeProjectId, skills, skillsDir, skillsLoading, refreshSkills, toggleSkill } =
    useAppStore(useShallow((state) => ({
    activeProjectId: state.activeProjectId,
    skills: state.skills,
    skillsDir: state.skillsDir,
    skillsLoading: state.skillsLoading,
    refreshSkills: state.refreshSkills,
    toggleSkill: state.toggleSkill,
  })));

  const [busy, setBusy] = useState(false);
  const headingId = useId();

  const [folderPickerOpen, setFolderPickerOpen] = useState(false);
  const { openMenu, contextMenu } = useContextMenu("Add skill");
  const addSkill = useRef<HTMLButtonElement>(null);
  const firstField = useRef<HTMLInputElement>(null);
  const [installMode, setInstallMode] = useState<"none" | "git" | "custom">("none");
  const [gitUrl, setGitUrl] = useState("");
  const [gitSubpath, setGitSubpath] = useState("");

  const [customName, setCustomName] = useState("");
  const [customId, setCustomId] = useState<string | null>(null);
  const [customDesc, setCustomDesc] = useState("");
  const [customBody, setCustomBody] = useState("");
  const command = customId ?? customName.trim().toLowerCase().replace(/[^a-z0-9_-]+/g, "-").replace(/^[^a-z0-9]+|-+$/g, "").slice(0, 64);
  const closeInstall = () => {
    setInstallMode("none");
    requestAnimationFrame(() => addSkill.current?.focus());
  };

  const [expandedId, setExpandedId] = useState<string | null>(null);
  const [detail, setDetail] = useState<SkillDetail | null>(null);
  const [detailLoading, setDetailLoading] = useState(false);
  const [draftContent, setDraftContent] = useState("");
  const [confirmUninstallId, setConfirmUninstallId] = useState<string | null>(null);
  const [gitUpdate, setGitUpdate] = useState<{ id: string; update: GitSkillUpdate } | null>(null);
  const detailRequest = useRef(0);

  const runAction = async (fn: () => Promise<void>) => {
    setBusy(true);
    try {
      await fn();
    } catch (cause) {
      reportInAppError(cause);
    } finally {
      setBusy(false);
    }
  };

  const openDetailFile = async (skill: SkillSummary, file?: string) => {
    const request = ++detailRequest.current;
    setExpandedId(skill.id);
    setDetail(null);
    setDetailLoading(true);
    try {
      const res = await api.getSkillDetail(skill.id, {
        projectId: activeProjectId,
        file: file ?? "SKILL.md",
      });
      if (request !== detailRequest.current) return;
      setDetail(res.detail);
      setDraftContent(res.detail.content);
    } catch (cause) {
      if (request === detailRequest.current) reportInAppError(cause);
    } finally {
      if (request === detailRequest.current) setDetailLoading(false);
    }
  };

  const toggleExpand = (skill: SkillSummary) => {
    if (expandedId === skill.id) {
      detailRequest.current++;
      setExpandedId(null);
      setDetail(null);
      setDetailLoading(false);
      return;
    }
    void openDetailFile(skill, "SKILL.md");
  };

  const handleInstallFolder = async (folderPath: string) => {
    setBusy(true);
    try {
      const res = await api.installSkillFromFolder(folderPath);
      await refreshSkills();
      setFolderPickerOpen(false);
      notifyInApp(
        `Installed ${res.installed.length} skill${res.installed.length === 1 ? "" : "s"} (${res.installed
          .map((s) => `/${s.id}`)
          .join(", ")}).`, "success",
      );
    } finally {
      setBusy(false);
    }
  };

  const openInstallFolder = async () => {
    const selectFolder = window.metaHarnessDesktop?.selectSkillsFolder;
    if (!selectFolder) {
      setFolderPickerOpen(true);
      return;
    }
    await runAction(async () => {
      const path = await selectFolder();
      if (path) await handleInstallFolder(path);
    });
  };

  const handleInstallGit = async () => {
    if (!gitUrl.trim()) return;
    await runAction(async () => {
      const res = await api.installSkillFromGit(gitUrl.trim(), gitSubpath.trim() || undefined);
      await refreshSkills();
      setGitUrl("");
      setGitSubpath("");
      closeInstall();
      notifyInApp(
        `Installed ${res.installed.length} skill${res.installed.length === 1 ? "" : "s"} (${res.installed
          .map((s) => `/${s.id}`)
          .join(", ")}).`, "success",
      );
    });
  };

  const handleCreateCustom = async () => {
    if (!customName.trim() || !customDesc.trim()) return;
    await runAction(async () => {
      const res = await api.createCustomSkill({
        id: command.trim() || undefined,
        name: customName.trim(),
        description: customDesc.trim(),
        content: customBody,
      });
      await refreshSkills();
      setCustomName("");
      setCustomId(null);
      setCustomBody("");
      setCustomDesc("");
      closeInstall();
      notifyInApp(`Created custom skill /${res.skill.id}.`, "success");
    });
  };

  const handleSaveContent = async () => {
    if (!detail) return;
    await runAction(async () => {
      const res = await api.updateSkillContent(detail.skill.id, {
        file: detail.file_path,
        content: draftContent,
      });
      await refreshSkills();
      setDetail(res.detail);
      setDraftContent(res.detail.content);
      notifyInApp(`Saved ${res.detail.file_path} for /${res.detail.skill.id}.`, "success");
    });
  };

  const handleResetBuiltin = async (id: string) => {
    await runAction(async () => {
      const res = await api.resetSkill(id);
      await refreshSkills();
      if (expandedId === id) {
        const refreshed = await api.getSkillDetail(id, { projectId: activeProjectId });
        setDetail(refreshed.detail);
        setDraftContent(refreshed.detail.content);
      }
      notifyInApp(`Restored /${res.skill.id} to built-in version.`, "success");
    });
  };

  const handleUninstall = async (id: string) => {
    await runAction(async () => {
      try {
        await api.deleteSkill(id);
      } catch (error) {
        await refreshSkills().catch(() => undefined);
        throw error;
      }
      setConfirmUninstallId(null);
      if (expandedId === id) {
        setExpandedId(null);
        setDetail(null);
      }
      await refreshSkills();
      notifyInApp(`Uninstalled /${id}.`, "success");
    });
  };

  const checkGitUpdate = (id: string) => runAction(async () => {
    setGitUpdate(null);
    const update = await api.checkGitSkillUpdate(id);
    if (update.available) setGitUpdate({ id, update });
    else notifyInApp(`/${id} is up to date with its Git source.`, "success");
  });

  const applyGitUpdate = (skill: SkillSummary, update: GitSkillUpdate) => runAction(async () => {
    await api.applyGitSkillUpdate(skill.id, update);
    setGitUpdate(null);
    await refreshSkills();
    if (expandedId === skill.id) await openDetailFile(skill);
    notifyInApp(`Updated /${skill.id} from Git.`, "success");
  });

  return (
    <section aria-labelledby={headingId} className="space-y-4 text-xs">
      <header className="flex items-center justify-between gap-3 border-b border-line pb-3">
        <div className="flex min-w-0 items-center gap-1">
          <h2 id={headingId} className="text-base font-semibold leading-tight tracking-tight text-ink">Skills</h2>
          <HelpBubble topic="Skills">
            Installed skills are available to every harness. Use <code className="font-mono text-skill">/skill</code> in the composer to apply one to your message.
          </HelpBubble>
        </div>
        <div className="flex shrink-0 items-center gap-2">
          <Button variant="ghost" size="sm" icon={RefreshCw} className="pointer-coarse:min-h-11" loading={skillsLoading} disabled={busy}
            onClick={() => void runAction(() => refreshSkills())}>Refresh</Button>
          <Button ref={addSkill} size="sm" className="pointer-coarse:min-h-11" disabled={busy} aria-haspopup="menu"
            onClick={(event) => openMenu(contextMenuLocation(event, event.currentTarget), [
              { label: "From folder…", icon: FolderOpen, action: () => void openInstallFolder() },
              { label: "From Git…", icon: GitBranch, action: () => setInstallMode("git") },
              { label: "Create skill…", icon: Plus, action: () => setInstallMode("custom") },
            ])}>Add skill <ChevronDown size={14} aria-hidden="true" /></Button>
          {contextMenu}
        </div>
      </header>
      {/* Skill List */}
      <div className="space-y-2.5">
        {skills.map((skill) => {
          const badge = sourceLabel(skill.source);
          const isExpanded = expandedId === skill.id;
          const isProject = skill.source === "project";
          const canDelete = !isProject && skill.source !== "builtin";
          return (
            <article
              key={`${skill.source}:${skill.id}`}
              className="settings-card space-y-2"
            >
              <div className="flex items-start justify-between gap-3">
                <div className="min-w-0 flex-1 space-y-1">
                  <div className="flex flex-wrap items-center gap-2">
                    <h3 className="font-semibold text-sm text-ink">{skill.name}</h3>
                    <span className="rounded-md bg-skill-soft border border-skill/35 px-1.5 py-0.2 font-mono text-xs font-semibold text-skill">
                      /{skill.id}
                    </span>
                    <span className={`rounded-sm border px-2 py-0.2 text-2xs font-medium ${badge.cls}`}>
                      {badge.text}
                    </span>
                    {skill.builtin_modified && (
                      <span className="rounded-sm border border-warn/30 bg-warn-soft px-2 py-0.2 text-2xs font-medium text-warn">
                        Modified
                      </span>
                    )}
                  </div>
                  <p className="select-text text-ink-soft leading-relaxed">{skill.description}</p>
                  <div className="flex flex-wrap items-center gap-x-3 gap-y-1 text-xs text-ink-muted">
                    <span>
                      {skill.files.length} file{skill.files.length === 1 ? "" : "s"}
                    </span>
                    {skill.origin && skill.origin !== "embedded" && (
                      <Tooltip asChild text={skill.origin}><span className="truncate max-w-sm select-text font-mono" >
                        {skill.origin}
                      </span></Tooltip>
                    )}
                  </div>
                </div>

                <label className="flex shrink-0 items-center gap-2 text-xs text-ink-soft">
                  Enabled
                  <Switch checked={skill.enabled} ariaLabel={`Enabled · ${skill.name}`} disabled={busy}
                    className="min-h-6 pointer-coarse:min-h-11 pointer-coarse:min-w-11"
                    onChange={(enabled) => void runAction(() => toggleSkill(skill.id, enabled))} />
                </label>
              </div>

              <div className="flex flex-wrap items-center justify-between gap-2 pt-1 border-t border-line/70">
                <Button size="sm"
                  type="button"
                  disabled={busy}
                  aria-expanded={isExpanded}
                  onClick={() => toggleExpand(skill)}
                  variant="ghost"
                >
                  {isExpanded ? (
                    <ChevronDown className="h-3.5 w-3.5" />
                  ) : (
                    <ChevronRight className="h-3.5 w-3.5" />
                  )}
                  <span>{isExpanded ? "Hide files" : "Inspect files"}</span>
                </Button>

                <div className="flex items-center gap-2">
                  {skill.source === "git" && skill.origin && <Button size="sm" type="button" className={actionClass} disabled={busy}
                    onClick={() => void checkGitUpdate(skill.id)}>Check for updates</Button>}
                  {skill.source === "builtin" && skill.builtin_modified && (
                    <Button size="sm"
                      type="button"
                      disabled={busy}
                      onClick={() => void handleResetBuiltin(skill.id)}
                      className="inline-flex items-center gap-1 rounded-md border border-line bg-inset px-2 py-1 text-xs text-ink-soft hover:bg-hover hover:text-ink"
                    >
                      <RotateCcw className="h-3 w-3" />
                      <span>Reset to built-in</span>
                    </Button>
                  )}

                  {canDelete &&
                    (confirmUninstallId === skill.id ? (
                      <div className="inline-flex items-center gap-1.5">
                        <Button size="sm"
                          type="button"
                          onClick={() => setConfirmUninstallId(null)}
                          variant="ghost"
                        >
                          Cancel
                        </Button>
                        <Button size="sm"
                          type="button"
                          disabled={busy}
                          onClick={() => void handleUninstall(skill.id)}
                          variant="danger"
                        >
                          Confirm uninstall
                        </Button>
                      </div>
                    ) : (
                      <Button size="sm"
                        type="button"
                        aria-label={`Uninstall skill ${skill.name}`}
                        disabled={busy}
                        onClick={() => setConfirmUninstallId(skill.id)}
                        variant="ghost"
                      >
                        <Trash2 className="h-3.5 w-3.5" />
                      </Button>
                    ))}
                </div>
              </div>
              {gitUpdate?.id === skill.id && (
                <div className="flex flex-wrap items-center gap-2 rounded-lg border border-line p-2">
                  <p role="status" className="flex-1 text-ink-soft">{gitUpdate.update.local_changes
                    ? "The Git source differs. Updating will replace the installed files and any local edits."
                    : "A newer package is available from Git."}</p>
                  <Button size="sm" type="button" className={actionClass} disabled={busy} onClick={() => setGitUpdate(null)}>Cancel</Button>
                  <Button size="sm" type="button" className={actionClass} disabled={busy || (isExpanded && !!detail && draftContent !== detail.content)} onClick={() => void applyGitUpdate(skill, gitUpdate.update)}>Update skill</Button>
                </div>
              )}

              {isExpanded && (
                <div className="settings-card space-y-3">
                  <div className="flex flex-wrap items-center gap-1.5 border-b border-line pb-2">
                    {skill.files.map((f) => (
                      <Button size="sm"
                        key={f}
                        type="button"
                        disabled={busy}
                        onClick={() => void openDetailFile(skill, f)}
                        className={`rounded-md px-2 py-1 font-mono text-xs transition-colors ${
                          detail?.file_path === f
                            ? "bg-brand-soft text-brand-ink font-semibold"
                            : "text-ink-muted hover:bg-hover hover:text-ink"
                        }`}
                      >
                        {f}
                      </Button>
                    ))}
                  </div>

                  {detailLoading ? (
                    <div className="rounded-lg border border-line bg-app p-3">
                      <LoadingRows label="Loading file" rows={6} />
                    </div>
                  ) : detail && detail.skill.id === skill.id ? (
                    <>
                      <textarea
                        aria-label={detail.file_path}
                        rows={11}
                        readOnly={isProject || busy}
                        {...technicalInput} value={draftContent}
                        onChange={(e) => setDraftContent(e.target.value)}
                        className="w-full rounded-md border border-line bg-app p-2.5 font-mono text-xs text-ink leading-relaxed focus:outline-none focus:border-brand"
                      />
                      {!isProject && (
                        <div className="flex items-center justify-between gap-2">
                          <span className="truncate select-text font-mono text-2xs text-ink-muted">
                            {detail.skill.skill_dir}/{detail.file_path}
                          </span>
                          <Button variant="primary" size="sm"
                            type="button"
                            disabled={busy || draftContent === detail.content}
                            onClick={() => void handleSaveContent()}
                          >
                            <Save className="h-3 w-3" />
                            <span>Save</span>
                          </Button>
                        </div>
                      )}
                    </>
                  ) : null}
                </div>
              )}
            </article>
          );
        })}

        {!skills.length && !skillsLoading && (
          <p className="rounded-lg border border-line bg-inset p-4 text-center text-ink-muted">
            No skills found.
          </p>
        )}
      </div>

      {skillsDir && (
        <div className="flex items-center gap-2 text-xs text-ink-muted">
          <p className="min-w-0">Skills folder: <code className="select-text [overflow-wrap:anywhere]">{skillsDir}</code></p>
          <IconButton icon={Copy} size="sm" className="pointer-coarse:min-h-11 pointer-coarse:min-w-11" label="Copy skills folder path"
            onClick={() => void copyPlainText(skillsDir).catch(reportInAppError)} />
        </div>
      )}

      {installMode !== "none" && (
        <ModalDialog label={installMode === "git" ? "Install from Git" : "Create skill"}
          initialFocus={firstField} onClose={closeInstall} presentation="mobile-sheet"
          className="w-full max-w-lg overflow-y-auto border border-line bg-panel">
          <form onSubmit={(event) => {
            event.preventDefault();
            void (installMode === "git" ? handleInstallGit() : handleCreateCustom());
          }}>
            <header className="flex items-center justify-between gap-2 border-b border-line p-4">
              <h2 className="text-lg font-semibold">{installMode === "git" ? "Install from Git" : "Create skill"}</h2>
              <IconButton icon={X} label="Close" onClick={closeInstall} />
            </header>
            <fieldset disabled={busy} className="space-y-4 p-4 text-sm">
              {installMode === "git" ? <>
                <label className="grid gap-2">Repository
                  <input {...technicalInput} ref={firstField} required value={gitUrl}
                    onChange={(event) => setGitUrl(event.target.value)} placeholder="owner/repo or URL" className="mh-input font-mono" />
                </label>
                <label className="grid gap-2">Subpath (optional)
                  <input {...technicalInput} value={gitSubpath} onChange={(event) => setGitSubpath(event.target.value)}
                    placeholder="skills/my-skill" className="mh-input font-mono" />
                </label>
              </> : <>
                <label className="grid gap-2">Name
                  <input ref={firstField} required value={customName}
                    onChange={(event) => setCustomName(event.target.value)} className="mh-input" />
                </label>
                <label className="grid gap-2">Command
                  <input {...technicalInput} value={command ? `/${command}` : ""}
                    onChange={(event) => setCustomId(event.target.value.replace(/^\/+/, ""))} className="mh-input font-mono" />
                </label>
                <label className="grid gap-2">When agents should use it
                  <input required value={customDesc} onChange={(event) => setCustomDesc(event.target.value)} className="mh-input" />
                </label>
                <label className="grid gap-2">Instructions
                  <textarea {...technicalInput} rows={10} value={customBody}
                    onChange={(event) => setCustomBody(event.target.value)} className="mh-textarea font-mono text-xs" />
                </label>
              </>}
            </fieldset>
            <footer className="flex justify-end gap-2 border-t border-line p-4">
              <Button size="lg" onClick={closeInstall}>Cancel</Button>
              <Button size="lg" type="submit" variant="primary" loading={busy}
                disabled={installMode === "git" ? !gitUrl.trim() : !customName.trim() || !customDesc.trim()}>
                {installMode === "git" ? "Install" : "Create skill"}
              </Button>
            </footer>
          </form>
        </ModalDialog>
      )}
      {folderPickerOpen && (
        <FolderPickerModal
          purpose="skill"
          onClose={() => { setFolderPickerOpen(false); requestAnimationFrame(() => addSkill.current?.focus()); }}
          onSelect={handleInstallFolder}
        />
      )}
    </section>
  );
}
