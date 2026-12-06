import { useEffect, useId, useState } from "react";
import { api } from "../../api/client";
import type { VfsDriverStatus, WorkspaceBackend } from "../../types/api";

const backendNames = {
  native: "Native Git worktree",
  vfs: "Virtual copy-on-write worktree (Beta)",
} satisfies Record<WorkspaceBackend, string>;

export function WorkspaceBackendPicker({ label, value, onChange, projectDefault, disabled }: {
  label: string;
  value: WorkspaceBackend | null;
  onChange: (value: WorkspaceBackend | null) => void;
  projectDefault?: WorkspaceBackend;
  disabled?: boolean;
}) {
  const [status, setStatus] = useState<VfsDriverStatus | null>(null);
  const helpId = useId();
  useEffect(() => {
    let active = true;
    void api.vfsStatus().then(({ status }) => { if (active) setStatus(status); }).catch(() => {});
    return () => { active = false; };
  }, []);
  return <div className="space-y-1">
    <label className="block space-y-1 text-xs font-medium text-ink-soft">
      <span>{label}</span>
      <select value={value ?? (projectDefault ? "inherit" : "native")} disabled={disabled} aria-describedby={helpId}
        className="block min-h-10 w-full min-w-0 rounded-lg border border-line bg-elevated px-3 py-2 text-base text-ink sm:text-sm"
        onChange={(event) => onChange(event.currentTarget.value === "inherit" ? null
          : event.currentTarget.value === "vfs" ? "vfs" : "native")}>
        {projectDefault && <option value="inherit">Use project backend</option>}
        <option value="native">{backendNames.native}</option>
        <option value="vfs" disabled={!status?.available}>{backendNames.vfs}</option>
      </select>
    </label>
    <div id={helpId} className="space-y-1.5 text-xs leading-relaxed text-ink-soft">
      {value === null && projectDefault && <p>Project default is <strong>{backendNames[projectDefault]}</strong>.</p>}
      <p>Choose native Git for a standard local checkout. Virtual worktrees load files on demand and require FUSE on Linux, WinFsp on Windows, or FUSE-T on macOS.</p>
      {status && !status.available && <p>{status.detail}</p>}
      <p>The selection applies the next time Meta-Harness prepares the worktree. Commit pending changes before switching backends.</p>
    </div>
  </div>;
}
