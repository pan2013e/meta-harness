import { useEffect, useId, useState } from "react";
import { api } from "../../api/client";
import { useAppStore } from "../../store/useAppStore";
import type { Project, Session, WorkspaceBackend } from "../../types/api";
import { WorkspaceBackendPicker } from "./WorkspaceBackendPicker";

const input = "block min-h-10 w-full min-w-0 rounded-lg border border-line bg-elevated px-3 py-2 text-base text-ink sm:text-sm";
const label = "block space-y-1 text-xs font-medium text-ink-soft";
const help = "text-xs leading-relaxed text-ink-soft [overflow-wrap:anywhere]";
const fields = "min-w-0 space-y-4 rounded-xl border border-line bg-panel p-3 sm:p-4";
type Feedback = { text: string; failed?: boolean };

function SaveSettings({ scope, saving, changed, invalid, feedback, onDiscard }: {
  scope: string;
  saving: boolean;
  changed: boolean;
  invalid?: boolean;
  feedback: Feedback | null;
  onDiscard: () => void;
}) {
  return <div className="space-y-2 border-t border-line pt-3">
    <div className="flex flex-wrap gap-2">
      <button type="submit" className="settings-button min-h-10" disabled={!changed || invalid}>
        {saving ? "Saving…" : `Save ${scope}`}
      </button>
      <button type="button" className="settings-button min-h-10" disabled={!changed} onClick={onDiscard}>
        Discard changes
      </button>
    </div>
    {feedback && <p role={feedback.failed ? "alert" : "status"} className={`${help} ${feedback.failed ? "text-neg" : ""}`}>{feedback.text}</p>}
  </div>;
}

type CheckMode = "project" | "custom" | "disabled";
type SessionDraft = { mode: CheckMode; command: string; backend: WorkspaceBackend | null };

function sessionDraft(check: string | null, backend: WorkspaceBackend | null, hasProject: boolean): SessionDraft {
  if (check) return { mode: "custom", command: check, backend };
  return { mode: check === null && hasProject ? "project" : "disabled", command: "", backend };
}

export function SessionGitSettings({ session, project }: { session: Session; project?: Project }) {
  const heading = useId();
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

  return <section aria-labelledby={heading} className="min-w-0 space-y-2">
    <h3 id={heading} className="settings-heading">This session</h3>
    <form aria-labelledby={heading} onSubmit={(event) => { event.preventDefault(); void save(); }}>
      <fieldset className={fields} disabled={saving}>
        <label className={label}>
          Post-merge check
          <select className={input} value={draft.mode} aria-describedby={checkHelp}
            onChange={(event) => edit({ mode: event.currentTarget.value as CheckMode })}>
            {hasProject && <option value="project">Use project check</option>}
            <option value="custom">Run a custom check</option>
            <option value="disabled">Disable checks for this session</option>
          </select>
        </label>
        {draft.mode === "project" && <p className={help}>
          {project?.check_command ? <>Inherited command <code className="text-ink">{project.check_command}</code></> : "The project has no check command."}
        </p>}
        {draft.mode === "custom" && <label className={label}>
          Session check command
          <input className={input} required placeholder="npm test" aria-describedby={checkHelp}
            value={draft.command} onChange={(event) => edit({ command: event.currentTarget.value })} />
        </label>}
        <p id={checkHelp} className={help}>
          After a successful integration, run a command such as <code>npm test</code> in this session’s integration worktree{ssh && " on the SSH host"}.
        </p>
        {session.last_check_status && <p className={help}>Latest check result. {session.last_check_status.summary}</p>}
        {ssh ? <p className={help}>SSH projects use virtual worktrees. The integration checkout lives on the SSH host.</p>
          : <WorkspaceBackendPicker label="Session workspace backend" value={draft.backend}
              onChange={(backend) => edit({ backend })} projectDefault={hasProject ? project?.workspace_backend ?? "native" : undefined} />}
        <SaveSettings scope="session settings" saving={saving} changed={changed} invalid={invalid} feedback={feedback}
          onDiscard={() => { setEdits({}); setFeedback(null); }} />
      </fieldset>
    </form>
  </section>;
}

type ProjectDraft = { command: string; directories: string; backend: WorkspaceBackend };

export function ProjectGitSettings({ project }: { project: Project }) {
  const heading = useId();
  const seedHelp = useId();
  const ssh = project.kind === "ssh";
  const savedCommand = project.check_command ?? "";
  const savedDirectories = project.cow_seed_dirs?.join("\n") ?? "";
  const savedBackend = project.workspace_backend ?? "native";
  const [saved, setSaved] = useState<ProjectDraft>({ command: savedCommand, directories: savedDirectories, backend: savedBackend });
  const [edits, setEdits] = useState<Partial<ProjectDraft>>({});
  const [saving, setSaving] = useState(false);
  const [feedback, setFeedback] = useState<Feedback | null>(null);
  useEffect(() => setSaved({ command: savedCommand, directories: savedDirectories, backend: savedBackend }),
    [savedCommand, savedDirectories, savedBackend]);

  const draft = { ...saved, ...edits };
  const command = draft.command.trim();
  const directories = draft.directories.split(/\r?\n/).map((path) => path.trim()).filter(Boolean);
  const commandChanged = command !== saved.command;
  const directoriesChanged = !ssh && directories.join("\n") !== saved.directories;
  const backendChanged = !ssh && draft.backend !== saved.backend;
  const changed = commandChanged || directoriesChanged || backendChanged;
  const edit = (next: Partial<ProjectDraft>) => {
    setEdits((current) => ({ ...current, ...next }));
    setFeedback(null);
  };

  const save = async () => {
    if (!changed || saving) return;
    setSaving(true);
    try {
      const { project: updated } = await api.patchProject(project.id, {
        ...(commandChanged && { check_command: command || null }),
        ...(directoriesChanged && { cow_seed_dirs: directories }),
        ...(backendChanged && { workspace_backend: draft.backend }),
      });
      setSaved({
        command: updated.check_command ?? "",
        directories: updated.cow_seed_dirs?.join("\n") ?? "",
        backend: updated.workspace_backend ?? "native",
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

  return <section aria-labelledby={heading} className="min-w-0 space-y-2">
    <h3 id={heading} className="settings-heading">Project defaults</h3>
    <form aria-labelledby={heading} onSubmit={(event) => { event.preventDefault(); void save(); }}>
      <fieldset className={fields} disabled={saving}>
        <label className={label}>
          Project check command
          <input className={input} value={draft.command} placeholder="npm test"
            onChange={(event) => edit({ command: event.currentTarget.value })} />
        </label>
        <p className={help}>Sessions that inherit this command run it in their integration worktree after a successful integration. Clear it to remove the project default.</p>
        {ssh ? <p className={help}>Seed directories are unavailable for SSH projects, which use virtual worktrees.</p>
          : <>
            <WorkspaceBackendPicker label="Project workspace backend" value={draft.backend}
              onChange={(backend) => edit({ backend: backend ?? "native" })} />
            <label className={label}>
              Copy-on-write seed directories
              <textarea className={input} rows={3} value={draft.directories} placeholder="web/node_modules" aria-describedby={seedHelp}
                onChange={(event) => edit({ directories: event.currentTarget.value })} />
            </label>
            <div id={seedHelp} className={help}>
              <p>Reuse local dependencies or build caches when creating a native worktree. Enter one project-relative path per line, such as <code>web/node_modules</code>.</p>
              <p className="mt-1">Seeding requires copy-on-write cloning support on the project filesystem. Virtual worktrees skip it{draft.backend === "vfs" && ", including sessions that inherit this project’s backend"}.</p>
            </div>
          </>}
        <SaveSettings scope="project defaults" saving={saving} changed={changed} feedback={feedback}
          onDiscard={() => { setEdits({}); setFeedback(null); }} />
      </fieldset>
    </form>
  </section>;
}
