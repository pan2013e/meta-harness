import type { LucideIcon } from "lucide-react";
import type { ReactNode } from "react";

export function EmptyState({ icon: Icon, title, hint, action }: {
  icon: LucideIcon;
  title: string;
  hint: string;
  action?: ReactNode;
}) {
  return (
    <div className="grid justify-items-center gap-2 p-4 text-center">
      <Icon size={24} strokeWidth={1.75} className="text-ink-muted" aria-hidden="true" />
      <h3 className="text-sm font-medium text-ink">{title}</h3>
      <p className="text-xs text-ink-muted">{hint}</p>
      {action}
    </div>
  );
}
