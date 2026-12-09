import type { ReactNode } from "react";
import { sessionFileUrl } from "../../api/client";
import { useAppStore, type FileLocation } from "../../store/useAppStore";

export function SessionFileLink({ sessionId, path, location, title, className, children }: {
  sessionId: string;
  path: string;
  location?: FileLocation;
  title?: string;
  className?: string;
  children: ReactNode;
}) {
  return (
    <a
      href={sessionFileUrl(sessionId, path)}
      data-link-kind="file"
      data-link-path={path}
      title={title ?? path}
      className={className}
      onClick={(event) => {
        if (event.altKey || event.metaKey || event.ctrlKey || event.shiftKey) return;
        event.preventDefault();
        useAppStore.getState().openFileTab(sessionId, path, location);
      }}
    >
      {children}
    </a>
  );
}
