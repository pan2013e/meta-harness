import { useEffect, useId, useMemo, useState } from "react";
import { api } from "../../api/client";
import type { VfsDriverStatus, WorkspaceBackend } from "../../types/api";
import { Select } from "../common/FormControls";
import { HelpBubble } from "../common/HelpBubble";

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
  const selectId = useId();
  const helpId = useId();
  useEffect(() => {
    let active = true;
    void api.vfsStatus().then(({ status }) => { if (active) setStatus(status); }).catch(() => {});
    return () => { active = false; };
  }, []);

  const options = useMemo(() => [
    ...(projectDefault ? [{ value: "inherit", label: "Use project backend" }] : []),
    { value: "native", label: backendNames.native },
    { value: "vfs", label: backendNames.vfs, disabled: !status?.available },
  ], [projectDefault, status?.available]);

  return (
    <div className="space-y-1">
      <div className="flex items-center gap-1">
        <label htmlFor={selectId} className="text-xs font-medium text-ink-soft">{label}</label>
        <HelpBubble topic={label}>
          <p>Choose native Git for a standard local checkout. Virtual worktrees load files on demand and require FUSE on Linux, WinFsp on Windows, or FUSE-T on macOS.</p>
          <p>The selection applies the next time Meta-Harness prepares the worktree. Commit pending changes before switching backends.</p>
        </HelpBubble>
      </div>
      <Select
        id={selectId}
        value={value ?? (projectDefault ? "inherit" : "native")}
        disabled={disabled}
        ariaDescribedBy={helpId}
        options={options}
        onChange={(next) => onChange(next === "inherit" ? null : next === "vfs" ? "vfs" : "native")}
      />
      <div id={helpId} className="space-y-1 text-[11px] leading-relaxed text-ink-muted [overflow-wrap:anywhere]">
        {value === null && projectDefault && (
          <p>Project default is <strong className="text-ink-soft">{backendNames[projectDefault]}</strong>.</p>
        )}
        {status && !status.available && <p>{status.detail}</p>}
      </div>
    </div>
  );
}
