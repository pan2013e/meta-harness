import type { ReactNode } from "react";

export function SettingRow({ label, description, htmlFor, descriptionId, stacked, children }: {
  label: ReactNode;
  description?: ReactNode;
  htmlFor?: string;
  descriptionId?: string;
  stacked?: boolean;
  children: ReactNode;
}) {
  return (
    <div className={stacked ? "grid min-w-0 gap-2" : "flex min-w-0 items-start justify-between gap-3"}>
      <div className="min-w-0">
        {htmlFor ? <label htmlFor={htmlFor} className="setting-label text-sm font-medium text-ink">{label}</label>
          : <div className="setting-label text-sm font-medium text-ink">{label}</div>}
        {description && <p id={descriptionId} className="mt-0.5 text-xs text-ink-muted">{description}</p>}
      </div>
      <div className={stacked ? "min-w-0" : "shrink-0"}>{children}</div>
    </div>
  );
}
