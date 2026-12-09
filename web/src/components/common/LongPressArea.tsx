import type { ComponentPropsWithoutRef } from "react";
import type { MenuLocation } from "./ContextMenu";
import { useLongPress } from "./useLongPress";

export function LongPressArea({ onHold, className = "", ...props }: ComponentPropsWithoutRef<"div"> & {
  onHold: (location: MenuLocation) => void;
}) {
  const events = useLongPress(onHold);
  return <div {...props} {...events} className={`touch-context-row ${className}`} />;
}
