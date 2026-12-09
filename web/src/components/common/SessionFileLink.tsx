import { Tooltip } from "./Tooltip";
import type { ReactNode } from "react";
import { sessionFileUrl } from "../../api/client";
import { useAppStore, type FileLocation } from "../../store/useAppStore";

export function SessionFileLink({ sessionId, path, location, tooltip, ariaLabel, className, children }: {
  sessionId: string;
  path: string;
  location?: FileLocation;
  tooltip?: string;
  ariaLabel?: string;
  className?: string;
  children: ReactNode;
}) {
  return (
    <Tooltip asChild text={tooltip ?? path}><a
      href={sessionFileUrl(sessionId, path)}
      data-link-kind="file"
      data-link-path={path}
      aria-label={ariaLabel}
      className={className}
      onClick={(event) => {
        if (event.altKey || event.metaKey || event.ctrlKey || event.shiftKey) return;
        event.preventDefault();
        useAppStore.getState().openFileTab(sessionId, path, location);
      }}
    >
      {children}
    </a></Tooltip>
  );
}
