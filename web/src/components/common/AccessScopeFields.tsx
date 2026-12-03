import { useState } from "react";
import { reportInAppError } from "../../inAppNotifications";
import type { AccessScope } from "../../types/api";

const pathsClass = "w-full rounded-lg border border-line bg-inset px-2 py-1.5 font-mono text-ink";

export function normalizeAccessScope(scope: AccessScope): AccessScope {
  const paths = (value: string[] = []) => value.map((path) => path.trim()).filter(Boolean);
  return {
    read_only: scope.read_only ?? false,
    writable_paths: paths(scope.writable_paths),
    read_only_paths: paths(scope.read_only_paths),
  };
}

export function AccessScopeFields({ value, onChange, disabled }: {
  value: AccessScope;
  onChange: (value: AccessScope) => void;
  disabled?: boolean;
}) {
  return <fieldset className="space-y-2 text-xs text-ink-soft" disabled={disabled}>
    <legend className="pb-1 font-medium text-ink">Workspace access</legend>
    <label className="flex items-center gap-2">
      <input type="checkbox" checked={value.read_only ?? false}
        onChange={(event) => onChange({ ...value, read_only: event.currentTarget.checked })} /> Read-only
    </label>
    <div className="grid gap-2 sm:grid-cols-2">
      <label className="space-y-1">
        <span>Writable paths</span>
        <textarea className={pathsClass} rows={2} placeholder="web/**"
          value={(value.writable_paths ?? []).join("\n")}
          onChange={(event) => onChange({ ...value, writable_paths: event.currentTarget.value.split("\n") })} />
      </label>
      <label className="space-y-1">
        <span>Read-only paths</span>
        <textarea className={pathsClass} rows={2} placeholder="web/generated/**"
          value={(value.read_only_paths ?? []).join("\n")}
          onChange={(event) => onChange({ ...value, read_only_paths: event.currentTarget.value.split("\n") })} />
      </label>
    </div>
    <p className="text-ink-muted">Enter one workspace-relative glob per line. Read-only paths take precedence.</p>
  </fieldset>;
}

export function MemberAccessEditor({ access, onSave, disabled }: {
  access: AccessScope;
  onSave: (access: AccessScope) => Promise<void>;
  disabled?: boolean;
}) {
  const [draft, setDraft] = useState<AccessScope | null>(null);
  const [saving, setSaving] = useState(false);
  const save = async () => {
    if (!draft) return;
    setSaving(true);
    try {
      await onSave(normalizeAccessScope(draft));
      setDraft(null);
    } catch (error) {
      reportInAppError(error);
    } finally {
      setSaving(false);
    }
  };
  return <details className="border-t border-line pt-2">
    <summary className="cursor-pointer text-xs text-ink-soft">Edit workspace access</summary>
    <div className="space-y-2 pt-2">
      <AccessScopeFields value={draft ?? access} onChange={setDraft} disabled={disabled || saving} />
      <button type="button" className="settings-button" disabled={disabled || saving || !draft}
        onClick={() => void save()}>
        Save workspace access
      </button>
    </div>
  </details>;
}

export function AccessScopeBadges({ value }: { value: AccessScope }) {
  const labels = [
    value.read_only ? "Read-only" : null,
    value.writable_paths?.length ? `Writable: ${value.writable_paths.join(", ")}` : null,
    value.read_only_paths?.length ? `Protected: ${value.read_only_paths.join(", ")}` : null,
  ].filter((label): label is string => label !== null);
  if (labels.length === 0) return null;
  return <div className="flex flex-wrap gap-1">
    {labels.map((label) => <span key={label} className="rounded border border-line bg-panel px-1.5 py-0.5 text-[11px] text-ink-soft">{label}</span>)}
  </div>;
}
