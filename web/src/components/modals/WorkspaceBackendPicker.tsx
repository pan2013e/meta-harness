import { useEffect, useState } from "react";
import { api } from "../../api/client";
import type { VfsDriverStatus, WorkspaceBackend } from "../../types/api";

export function WorkspaceBackendPicker({ label, value, onChange, inherit, disabled }: {
  label: string;
  value: WorkspaceBackend | null;
  onChange: (value: WorkspaceBackend | null) => void;
  inherit?: boolean;
  disabled?: boolean;
}) {
  const [status, setStatus] = useState<VfsDriverStatus | null>(null);
  useEffect(() => {
    let active = true;
    void api.vfsStatus().then(({ status }) => { if (active) setStatus(status); }).catch(() => {});
    return () => { active = false; };
  }, []);
  return <div className="space-y-1">
    <label className="block space-y-1 text-xs font-medium text-ink-soft">
      <span>{label}</span>
      <select value={value ?? (inherit ? "inherit" : "native")} disabled={disabled}
        className="block w-full rounded-lg border border-line bg-elevated px-3 py-2 text-xs text-ink"
        onChange={(event) => onChange(event.currentTarget.value === "inherit" ? null
          : event.currentTarget.value === "vfs" ? "vfs" : "native")}>
        {inherit && <option value="inherit">Use project default</option>}
        <option value="native">Native Git worktree</option>
        <option value="vfs" disabled={!status?.available}>Virtual copy-on-write worktree (Beta)</option>
      </select>
    </label>
    {value === "vfs" && <p className="text-xs text-ink-muted">Requires a compatible virtual filesystem driver.</p>}
    {status && !status.available && <p className="text-xs text-ink-muted">{status.detail}</p>}
  </div>;
}
