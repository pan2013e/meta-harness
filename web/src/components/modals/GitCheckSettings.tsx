import { technicalInput } from "../common/textInput";
import { useEffect, useId, useMemo, useState } from "react";
import { api } from "../../api/client";
import { useAppStore } from "../../store/useAppStore";
import type { Project, Session, WorkspaceBackend } from "../../types/api";
import { Select, Switch } from "../common/FormControls";
import { AdvancedSettings } from "../common/AdvancedSettings";
import { HelpBubble } from "../common/HelpBubble";
import { WorkspaceBackendPicker } from "./WorkspaceBackendPicker";

const labelClass = "block space-y-1 text-xs font-medium text-ink-soft";
const helpClass = "text-xs leading-relaxed text-ink-muted [overflow-wrap:anywhere]";
const fieldsClass = "min-w-0 space-y-3 rounded-lg border border-line bg-panel p-3.5";
type Feedback = { text: string; failed?: boolean };

function SaveSettings({ scope, saving, changed, invalid, feedback, onDiscard }: {
  scope: string;
  saving: boolean;
  changed: boolean;
  invalid?: boolean;
  feedback: Feedback | null;
  onDiscard: () => void;
}) {
  return (
    <div className="space-y-2 border-t border-line pt-3">
      <div className="flex flex-wrap items-center justify-end gap-2">
        <button type="button" className="settings-button" disabled={!changed} onClick={onDiscard}>
          Discard changes
        </button>
        <button type="submit" className={changed && !invalid ? "mh-btn-primary" : "settings-button"} disabled={!changed || invalid}>
          {saving ? "Saving…" : `Save ${scope}`}
        </button>
      </div>
      {feedback && (
        <p role={feedback.failed ? "alert" : "status"} className={`${helpClass} ${feedback.failed ? "text-neg" : "text-pos"}`}>
          {feedback.text}
        </p>
      )}
    </div>
  );
}

type CheckMode = "project" | "custom" | "disabled";
type SessionDraft = { mode: CheckMode; command: string; backend: WorkspaceBackend | null };

function sessionDraft(check: string | null, backend: WorkspaceBackend | null, hasProject: boolean): SessionDraft {
  if (check) return { mode: "custom", command: check, backend };
  return { mode: check === null && hasProject ? "project" : "disabled", command: "", backend };
}

export function SessionGitSettings({ session, project }: { session: Session; project?: Project }) {
  const heading = useId();
  const checkId = useId();
  const checkHelp = useId();
  const ssh = project?.kind === "ssh";
  const hasProject = session.project_id !== null;
  const savedCheck = session.check_command_override ?? null;
  const savedBackend = session.workspace_backend_override ?? null;
  const [saved, setSaved] = useState(() => sessionDraft(savedCheck, savedBackend, hasProject));
  const [edits, setEdits] = useState<Partial<SessionDraft>>({});
  const [saving, setSaving] = useState(false);
  const [feedback, setFeedback] = useState<Feedback | null>(null);
  useEffect(() => setSaved(sessionDraft(savedCheck, savedBackend, hasProject)), [savedCheck, savedBackend, hasProject]);

  const draft = { ...saved, ...edits };
  const command = draft.command.trim();
  const checkChanged = draft.mode !== saved.mode || (draft.mode === "custom" && command !== saved.command);
  const backendChanged = !ssh && draft.backend !== saved.backend;
  const changed = checkChanged || backendChanged;
  const invalid = draft.mode === "custom" && !command;
  const edit = (next: Partial<SessionDraft>) => {
    setEdits((current) => ({ ...current, ...next }));
    setFeedback(null);
  };

  const checkOptions = useMemo(() => [
    ...(hasProject ? [{ value: "project", label: "Use project check" }] : []),
    { value: "custom", label: "Run a custom check" },
    { value: "disabled", label: "Disable checks for this session" },
  ], [hasProject]);

  const save = async () => {
    if (!changed || invalid || saving) return;
    setSaving(true);
    try {
      const check = draft.mode === "custom" ? command : draft.mode === "project" ? null : "";
      const { session: updated } = await api.patchSession(session.id, {
        ...(checkChanged && { check_command_override: check }),
        ...(backendChanged && { workspace_backend_override: draft.backend }),
      });
      setSaved(sessionDraft(updated.check_command_override ?? null, updated.workspace_backend_override ?? null, hasProject));
      setEdits({});
      useAppStore.getState().handleWsEvent({ type: "session.updated", session: updated });
      setFeedback({ text: "Session worktree settings saved." });
    } catch (error) {
      setFeedback({ text: error instanceof Error ? error.message : String(error), failed: true });
    } finally {
      setSaving(false);
    }
  };

  return (
    <section aria-labelledby={heading} className="min-w-0 space-y-2">
      <h3 id={heading} className="settings-heading">This session</h3>
      <form aria-labelledby={heading} onSubmit={(event) => { event.preventDefault(); void save(); }}>
        <fieldset className={fieldsClass} disabled={saving}>
          <div className="space-y-1">
            <div className="flex items-center gap-1">
              <label htmlFor={checkId} className="text-xs font-medium text-ink-soft">Post-merge check</label>
              <HelpBubble topic="Post-merge check">
                Runs in this session’s integration worktree{ssh && " on the SSH host"} after a successful integration (for example, <code>npm test</code>).
              </HelpBubble>
            </div>
            <Select
              id={checkId}
              value={draft.mode}
              ariaDescribedBy={checkHelp}
              options={checkOptions}
              onChange={(next) => edit({ mode: next as CheckMode })}
            />
          </div>
          {draft.mode === "project" && (
            <p className={helpClass}>
              {project?.check_command
                ? <>Inherited command <code className="text-ink">{project.check_command}</code></>
                : "The project has no check command."}
            </p>
          )}
          {draft.mode === "custom" && (
            <label className={labelClass}>
              <span>Session check command</span>
              <input {...technicalInput}
                className="mh-input font-mono"
                required
                placeholder="npm test"
                aria-describedby={checkHelp}
                value={draft.command}
                onChange={(event) => edit({ command: event.currentTarget.value })}
              />
            </label>
          )}
          <p id={checkHelp} className={helpClass}>
            Runs in the integration worktree{ssh && " on the SSH host"} after integration.
          </p>
          {session.last_check_status && <p className={helpClass}>Latest check result: {session.last_check_status.summary}</p>}
          {ssh ? (
            <p className={helpClass}>SSH projects use virtual worktrees. The integration checkout lives on the SSH host.</p>
          ) : (
            <WorkspaceBackendPicker
              label="Session workspace backend"
              value={draft.backend}
              onChange={(backend) => edit({ backend })}
              projectDefault={hasProject ? project?.workspace_backend ?? "native" : undefined}
            />
          )}
          <SaveSettings
            scope="session settings"
            saving={saving}
            changed={changed}
            invalid={invalid}
            feedback={feedback}
            onDiscard={() => { setEdits({}); setFeedback(null); }}
          />
        </fieldset>
      </form>
    </section>
  );
}

const defaultCaches = { scope: "project", allow_unverified: false, compiled_outputs: false } as const;
type ProjectDraft = { cache: import("../../types/api").ProjectCacheSettings; command: string; directories: string; backend: WorkspaceBackend; keepUpdated: boolean; useUserGitIdentity: boolean };

export function ProjectGitSettings({ project }: { project: Project }) {
  const heading = useId();
  const seedHelp = useId();
  const ssh = project.kind === "ssh";
  const savedCommand = project.check_command ?? "";
  const savedDirectories = project.cow_seed_dirs?.join("\n") ?? "";
  const savedBackend = project.workspace_backend ?? "native";
  const savedKeepUpdated = project.keep_idle_sessions_up_to_date ?? false;
  const savedUseUserGitIdentity = project.use_user_git_identity ?? false;
  const [saved, setSaved] = useState<ProjectDraft>({ cache: project.cache_settings ?? defaultCaches, command: savedCommand, directories: savedDirectories, backend: savedBackend, keepUpdated: savedKeepUpdated, useUserGitIdentity: savedUseUserGitIdentity });
  const [edits, setEdits] = useState<Partial<ProjectDraft>>({});
  const [saving, setSaving] = useState(false);
  const [feedback, setFeedback] = useState<Feedback | null>(null);
  useEffect(() => setSaved({ cache: project.cache_settings ?? defaultCaches, command: savedCommand, directories: savedDirectories, backend: savedBackend, keepUpdated: savedKeepUpdated, useUserGitIdentity: savedUseUserGitIdentity }),
    [savedCommand, savedDirectories, savedBackend, savedKeepUpdated, savedUseUserGitIdentity, project.cache_settings]);

  const draft = { ...saved, ...edits };
  const command = draft.command.trim();
  const directories = draft.directories.split(/\r?\n/).map((path) => path.trim()).filter(Boolean);
  const commandChanged = command !== saved.command;
  const directoriesChanged = !ssh && directories.join("\n") !== saved.directories;
  const backendChanged = !ssh && draft.backend !== saved.backend;
  const cacheChanged = JSON.stringify(draft.cache) !== JSON.stringify(saved.cache);
  const identityChanged = draft.useUserGitIdentity !== saved.useUserGitIdentity;
  const changed = cacheChanged || commandChanged || directoriesChanged || backendChanged || identityChanged || draft.keepUpdated !== saved.keepUpdated;
  const edit = (next: Partial<ProjectDraft>) => {
    setEdits((current) => ({ ...current, ...next }));
    setFeedback(null);
  };

  const save = async () => {
    if (!changed || saving) return;
    setSaving(true);
    try {
      const { project: updated } = await api.patchProject(project.id, {
        ...(cacheChanged && { cache_settings: draft.cache }),
        ...(identityChanged && { use_user_git_identity: draft.useUserGitIdentity }),
        ...(commandChanged && { check_command: command || null }),
        ...(directoriesChanged && { cow_seed_dirs: directories }),
        ...(backendChanged && { workspace_backend: draft.backend }),
        ...(draft.keepUpdated !== saved.keepUpdated && { keep_idle_sessions_up_to_date: draft.keepUpdated }),
      });
      setSaved({
        cache: updated.cache_settings ?? defaultCaches,
        command: updated.check_command ?? "",
        directories: updated.cow_seed_dirs?.join("\n") ?? "",
        backend: updated.workspace_backend ?? "native",
        keepUpdated: updated.keep_idle_sessions_up_to_date ?? false,
        useUserGitIdentity: updated.use_user_git_identity ?? false,
      });
      setEdits({});
      useAppStore.setState((state) => ({ projects: state.projects.map((item) => item.id === project.id ? updated : item) }));
      setFeedback({ text: "Project worktree defaults saved." });
    } catch (error) {
      setFeedback({ text: error instanceof Error ? error.message : String(error), failed: true });
    } finally {
      setSaving(false);
    }
  };

  return (
    <section aria-labelledby={heading} className="min-w-0 space-y-2">
      <h3 id={heading} className="settings-heading">Project defaults</h3>
      <form aria-labelledby={heading} onSubmit={(event) => { event.preventDefault(); void save(); }}>
        <fieldset className={fieldsClass} disabled={saving}>
          <AdvancedSettings section="project-defaults" reveal={feedback?.failed} focusField="project-check-command"
            changed={Number(JSON.stringify(saved.cache) !== JSON.stringify(defaultCaches)) + Number(!!saved.command) + Number(!!saved.directories) + Number(!ssh && saved.backend !== "native") + Number(saved.keepUpdated) + Number(saved.useUserGitIdentity)}
            reset={() => edit({ cache: defaultCaches, command: "", directories: "", backend: "native", keepUpdated: false, useUserGitIdentity: false })}>
          <div className="space-y-1">
            <div className="flex items-center gap-1">
              <label htmlFor={`${heading}-cmd`} className="text-xs font-medium text-ink-soft">Project check command</label>
              <HelpBubble topic="Project check command">
                Sessions that inherit this command run it in their integration worktree after a successful integration. Clear it to remove the project default.
              </HelpBubble>
            </div>
            <input {...technicalInput}
              id={`${heading}-cmd`} data-advanced-field
              className="mh-input font-mono"
              value={draft.command}
              placeholder="npm test"
              onChange={(event) => edit({ command: event.currentTarget.value })}
            />
          </div>
          {ssh ? (
            <p className={helpClass}>Seed directories are unavailable for SSH projects, which use virtual worktrees.</p>
          ) : (
            <>
              <div className="space-y-2 border-t border-line pt-2">
                <label className="text-xs font-medium">Dependency cache sharing</label>
                <Select ariaLabel="Dependency cache sharing" value={draft.cache.scope}
                  options={[{ value: "project", label: "This project" }, { value: "isolated", label: "Isolate each agent" }, { value: "global", label: "All opted-in projects" }]}
                  onChange={scope => edit({ cache: { ...draft.cache, scope: scope as ProjectDraft["cache"]["scope"] } })} />
                <p className={helpClass}>Writable caches trade isolation for fewer downloads. Shared caches apply to local Git projects in the Linux container.</p>
                <div className="flex items-center justify-between gap-2"><span>Share package caches without strong verification</span>
                  <Switch ariaLabel="Share unverified download caches" disabled={draft.cache.scope === "isolated"} checked={draft.cache.allow_unverified}
                    onChange={allow_unverified => edit({ cache: { ...draft.cache, allow_unverified } })} /></div>
                <div className="flex items-center justify-between gap-2"><span>Share compiled-output caches</span>
                  <Switch ariaLabel="Share compiled-output caches" disabled={draft.cache.scope === "isolated"} checked={draft.cache.compiled_outputs}
                    onChange={compiled_outputs => edit({ cache: { ...draft.cache, compiled_outputs } })} /></div>
              </div>
              <div className="flex items-start justify-between gap-2 rounded-lg border border-line bg-panel p-3">
                <div>
                  <label htmlFor={`${heading}-git-identity`} className="text-sm font-medium">Use my Git author identity</label>
                  <p id={`${heading}-git-identity-help`} className={helpClass}>Uses the project’s configured Git author for managed agent commits in the Linux container.</p>
                </div>
                <Switch id={`${heading}-git-identity`} ariaDescribedBy={`${heading}-git-identity-help`} checked={draft.useUserGitIdentity}
                  onChange={(useUserGitIdentity) => edit({ useUserGitIdentity })} />
              </div>
              <WorkspaceBackendPicker
                label="Project workspace backend"
                value={draft.backend}
                onChange={(backend) => edit({ backend: backend ?? "native" })}
              />
              <div className="space-y-1">
                <div className="flex items-center gap-1">
                  <label htmlFor={`${heading}-seed`} className="text-xs font-medium text-ink-soft">Copy-on-write seed directories</label>
                  <HelpBubble topic="Copy-on-write seed directories">
                    <p>Reuse local dependencies or build caches when creating a native worktree. Enter one project-relative path per line, such as <code>web/node_modules</code>.</p>
                    <p>Seeding requires copy-on-write cloning support on the project filesystem. Virtual worktrees skip it.</p>
                  </HelpBubble>
                </div>
                <button className="settings-button" type="button" onClick={() => {
                  void api.projectSeedSuggestions(project.id).then(suggestions => {
                    edit({ directories: [...new Set([...directories, ...suggestions])].join("\n") });
                    if (!suggestions.length) setFeedback({ text: "No supported project manifests were detected." });
                  }).catch(error => setFeedback({ text: String(error), failed: true }));
                }}>Suggest seed directories</button>
                <textarea {...technicalInput}
                  id={`${heading}-seed`}
                  className="mh-textarea font-mono"
                  rows={2}
                  value={draft.directories}
                  placeholder="web/node_modules"
                  aria-describedby={seedHelp}
                  onChange={(event) => edit({ directories: event.currentTarget.value })}
                />
                <p id={seedHelp} className={helpClass}>
                  One project-relative path per line (e.g. <code>web/node_modules</code>)
                  {draft.backend === "vfs" && " — skipped for virtual worktrees, including sessions that inherit this backend"}.
                </p>
              </div>
            </>
          )}
            <div className="flex items-start justify-between gap-2 rounded-lg border border-line bg-panel p-3">
              <div>
                <label htmlFor={`${heading}-keep-updated`} className="text-sm font-medium">Keep idle sessions up to date</label>
                <p id={`${heading}-keep-updated-help`} className={helpClass}>Fast-forwards clean sessions with no changes of their own.</p>
              </div>
              <Switch id={`${heading}-keep-updated`} ariaDescribedBy={`${heading}-keep-updated-help`} checked={draft.keepUpdated}
                onChange={(keepUpdated) => edit({ keepUpdated })} />
            </div>
          </AdvancedSettings>
          <SaveSettings
            scope="project defaults"
            saving={saving}
            changed={changed}
            feedback={feedback}
            onDiscard={() => { setEdits({}); setFeedback(null); }}
          />
        </fieldset>
      </form>
    </section>
  );
}
