import { technicalInput } from "./textInput";
import { useId, useState } from "react";
import { reportInAppError } from "../../inAppNotifications";
import type { AccessScope } from "../../types/api";
import { Disclosure, Switch } from "./FormControls";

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
  const readOnlyId = useId();
  return (
    <fieldset className="space-y-2.5 text-xs text-ink-soft" disabled={disabled}>
      <legend className="pb-0.5 text-xs font-semibold uppercase tracking-wider text-ink-muted">Workspace access</legend>
      <div className="flex items-center justify-between gap-3 rounded-md border border-line bg-inset/60 px-2.5 py-2">
        <label htmlFor={readOnlyId} className="cursor-pointer font-medium text-ink">Read-only</label>
        <Switch
          id={readOnlyId}
          checked={value.read_only ?? false}
          disabled={disabled}
          onChange={(checked) => onChange({ ...value, read_only: checked })}
        />
      </div>
      <div className="grid gap-2.5 sm:grid-cols-2">
        <label className="block space-y-1">
          <span className="block text-xs font-medium text-ink-soft">Writable paths</span>
          <textarea {...technicalInput}
            className="mh-textarea font-mono"
            rows={2}
            placeholder="web/**"
            value={(value.writable_paths ?? []).join("\n")}
            onChange={(event) => onChange({ ...value, writable_paths: event.currentTarget.value.split("\n") })}
          />
        </label>
        <label className="block space-y-1">
          <span className="block text-xs font-medium text-ink-soft">Read-only paths</span>
          <textarea {...technicalInput}
            className="mh-textarea font-mono"
            rows={2}
            placeholder="web/generated/**"
            value={(value.read_only_paths ?? []).join("\n")}
            onChange={(event) => onChange({ ...value, read_only_paths: event.currentTarget.value.split("\n") })}
          />
        </label>
      </div>
      <p className="text-xs text-ink-muted">One workspace-relative glob per line. Read-only paths take precedence.</p>
    </fieldset>
  );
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
  return (
    <Disclosure label="Edit workspace access" className="border-t border-line pt-2" contentClassName="settings-inset">
      <AccessScopeFields value={draft ?? access} onChange={setDraft} disabled={disabled || saving} />
      <button type="button" className="settings-button" disabled={disabled || saving || !draft} onClick={() => void save()}>
        Save workspace access
      </button>
    </Disclosure>
  );
}

export function AccessScopeBadges({ value }: { value: AccessScope }) {
  const labels = [
    value.read_only ? "Read-only" : null,
    value.writable_paths?.length ? `Writable: ${value.writable_paths.join(", ")}` : null,
    value.read_only_paths?.length ? `Protected: ${value.read_only_paths.join(", ")}` : null,
  ].filter((label): label is string => label !== null);
  if (labels.length === 0) return null;
  return (
    <div className="flex flex-wrap gap-1">
      {labels.map((label) => (
        <span key={label} className="rounded-sm border border-line bg-panel px-1.5 py-0.5 text-xs text-ink-soft">
          {label}
        </span>
      ))}
    </div>
  );
}
