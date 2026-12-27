import { useId } from "react";
import { composerDraftKey, useAppStore } from "../../store/useAppStore";
import { canChooseWorkspace } from "../../store/draftSlice";
import { Select } from "./FormControls";

const modes = [
  { value: "worktree_per_member", label: "Isolated worktrees" },
  { value: "shared_cwd", label: "Shared folder" },
] as const;

export function DraftWorkspaceMode({ compact = false }: { compact?: boolean }) {
  const id = useId();
  const available = useAppStore(canChooseWorkspace);
  const defaultMode = useAppStore(state => state.defaultIsolationMode);
  const project = useAppStore(state => state.activeProjectId);
  const key = useAppStore(state => composerDraftKey(undefined, state.activeProjectId));
  const draft = useAppStore(state => state.composerDrafts[key]);
  const pending = useAppStore(state => state.pendingDraftSessions.get(state.activeProjectId));
  const update = useAppStore(state => state.updateComposerDraft);
  if (!available) return null;

  const mode = pending?.session.isolation_mode ?? draft?.settings?.isolation_mode ?? defaultMode;
  const shared = mode === "shared_cwd";
  return <>
    <div className={compact ? "draft-mode-selector w-44 max-w-full" : "space-y-1"}>
      <label className={compact ? "sr-only" : undefined} htmlFor={id}>Workspace mode</label>
      <Select id={id} size={compact ? "sm" : "md"} value={mode} options={modes}
        className={compact ? "min-h-8 bg-panel! pointer-coarse:min-h-11!" : undefined}
        ariaDescribedBy={shared ? id + "-hint" : undefined}
        disabled={draft?.sending || !!pending}
        onChange={value => update(key, current => ({
          settings: { ...current.settings, isolation_mode: value === "shared_cwd" ? value : "worktree_per_member" },
        }))} />
    </div>
    {shared && <p id={id + "-hint"} className="w-full text-xs text-ink-muted">
      {project
        ? "Agents edit your project folder directly on its current branch."
        : "Agents edit the same Quick Session folder directly."} You can’t review or discard changes per chat.
    </p>}
  </>;
}
