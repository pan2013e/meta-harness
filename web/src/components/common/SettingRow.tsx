import type { ReactNode } from "react";

export function SettingRow({ label, description, htmlFor, descriptionId, stacked, children }: {
  label: ReactNode;
  description?: ReactNode;
  htmlFor?: string;
  descriptionId?: string;
  stacked?: boolean | "mobile";
  children: ReactNode;
}) {
  const layout = stacked === "mobile"
    ? "grid min-w-0 gap-2 sm:flex sm:items-start sm:justify-between sm:gap-3"
    : stacked ? "grid min-w-0 gap-2" : "flex min-w-0 items-start justify-between gap-3";
  const control = stacked === "mobile" ? "min-w-0 sm:shrink-0" : stacked ? "min-w-0" : "shrink-0";
  return (
    <div className={layout}>
      <div className="min-w-0">
        {htmlFor ? <label htmlFor={htmlFor} className="setting-label text-sm font-medium text-ink">{label}</label>
          : <div className="setting-label text-sm font-medium text-ink">{label}</div>}
        {description && <p id={descriptionId} className="mt-0.5 text-xs text-ink-muted">{description}</p>}
      </div>
      <div className={control}>{children}</div>
    </div>
  );
}
