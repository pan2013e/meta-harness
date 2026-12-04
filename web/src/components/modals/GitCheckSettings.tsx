import { useEffect, useState } from "react";
import { api } from "../../api/client";
import { reportInAppError } from "../../inAppNotifications";
import { useAppStore } from "../../store/useAppStore";
import type { Project, Session, WorkspaceBackend } from "../../types/api";
import { WorkspaceBackendPicker } from "./WorkspaceBackendPicker";

const input = "block w-full rounded-lg border border-line-strong bg-elevated px-3 py-2 text-xs text-ink";
const action = "rounded-lg border border-line bg-elevated px-3 py-2 text-xs font-medium text-ink disabled:opacity-50";
const label = "block space-y-1 text-xs font-medium text-ink-soft";

export function SessionGitSettings({ session }: { session: Session }) {
  const ssh = useAppStore((state) => state.projects.some((project) => project.id === session.project_id && project.kind === "ssh"));
  const [command, setCommand] = useState(session.check_command_override ?? "");
  const [saving, setSaving] = useState(false);
  const save = async (override: string | null) => {
    setSaving(true);
    try {
      const result = await api.patchSession(session.id, { check_command_override: override });
      useAppStore.getState().handleWsEvent({ type: "session.updated", session: result.session });
      setCommand(result.session.check_command_override ?? "");
    } catch (error) {
      reportInAppError(error);
    } finally {
      setSaving(false);
    }
  };
  const changeBackend = async (backend: WorkspaceBackend | null) => {
    setSaving(true);
    try {
      const { session: updated } = await api.patchSession(session.id, { workspace_backend_override: backend });
      useAppStore.getState().handleWsEvent({ type: "session.updated", session: updated });
    } catch (error) {
      reportInAppError(error);
    } finally {
      setSaving(false);
    }
  };
  return <section className="space-y-2">
    <h3 className="settings-heading">Session post-merge check</h3>
    <form className="space-y-3 rounded-xl border border-line bg-panel p-4"
      onSubmit={(event) => { event.preventDefault(); void save(command.trim()); }}>
      <label className={label}>
        Session check command
        <input className={input} value={command} onChange={(event) => setCommand(event.currentTarget.value)} />
      </label>
      <p className="text-xs text-ink-muted">The check runs in the integration worktree. Save a blank command to disable it for this session.</p>
      {session.last_check_status && <p className="text-xs text-ink-soft" role="status">{session.last_check_status.summary}</p>}
      {!ssh && <WorkspaceBackendPicker label="Session workspace backend" value={session.workspace_backend_override ?? null}
        onChange={(value) => void changeBackend(value)}
        inherit={session.project_id != null} disabled={saving} />}
      <div className="flex flex-wrap gap-2">
        <button type="submit" className={action} disabled={saving}>Save session check</button>
        {session.project_id && <button type="button" className={action} disabled={saving}
          onClick={() => void save(null)}>Use project default</button>}
      </div>
    </form>
  </section>;
}

export function ProjectGitSettings({ project }: { project: Project }) {
  const ssh = project.kind === "ssh";
  const [command, setCommand] = useState(project.check_command ?? "");
  const [directories, setDirectories] = useState(project.cow_seed_dirs?.join("\n") ?? "");
  const [saving, setSaving] = useState(false);
  const [backend, setBackend] = useState<WorkspaceBackend>(project.workspace_backend ?? "native");
  useEffect(() => setBackend(project.workspace_backend ?? "native"), [project.id, project.workspace_backend]);
  const save = async () => {
    setSaving(true);
    try {
      const result = await api.patchProject(project.id, {
        check_command: command.trim() || null,
        ...(!ssh && { cow_seed_dirs: directories.split(/\r?\n/).map((path) => path.trim()).filter(Boolean) }),
        ...(!ssh && backend !== (project.workspace_backend ?? "native") && { workspace_backend: backend }),
      });
      setCommand(result.project.check_command ?? "");
      setDirectories(result.project.cow_seed_dirs?.join("\n") ?? "");
      setBackend(result.project.workspace_backend ?? "native");
      useAppStore.getState().handleWsEvent({ type: "projects.changed" });
    } catch (error) {
      reportInAppError(error);
    } finally {
      setSaving(false);
    }
  };
  return <section className="space-y-2">
    <h3 className="settings-heading">Project worktrees</h3>
    <form className="space-y-3 rounded-xl border border-line bg-panel p-4"
      onSubmit={(event) => { event.preventDefault(); void save(); }}>
      <label className={label}>
        Project check command
        <input className={input} value={command} onChange={(event) => setCommand(event.currentTarget.value)} />
      </label>
      {!ssh && <><label className={label}>
        Copy-on-write seed directories
        <textarea className={input} rows={3} value={directories} onChange={(event) => setDirectories(event.currentTarget.value)} />
      </label>
      <p className="text-xs text-ink-muted">Enter one workspace-relative directory per line. Seeding requires filesystem support.</p>
      <WorkspaceBackendPicker label="Project workspace backend" value={backend}
        onChange={(value) => setBackend(value ?? "native")} disabled={saving} /></>}
      <button type="submit" className={action} disabled={saving}>Save project worktree settings</button>
    </form>
  </section>;
}
