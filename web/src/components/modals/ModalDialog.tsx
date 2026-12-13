import { useEffect, useRef, type KeyboardEventHandler, type ReactNode, type RefObject } from "react";
import { createPortal } from "react-dom";

export function ModalDialog({ label, describedBy, initialFocus, className, onClose, onKeyDown, children, dismissible = true, presentation = "centered" }: {
  label: string;
  describedBy?: string;
  initialFocus?: RefObject<HTMLElement | null>;
  className: string;
  onClose: () => void;
  onKeyDown?: KeyboardEventHandler<HTMLDialogElement>;
  children: ReactNode;
  dismissible?: boolean;
  presentation?: "centered" | "ios-sheet" | "mobile-sheet" | "mobile-full-height" | "responsive-panel";
}) {
  const dialog = useRef<HTMLDialogElement>(null);
  const pressedBackdrop = useRef(false);

  useEffect(() => {
    const element = dialog.current;
    if (element && !element.open) {
      element.showModal();
      initialFocus?.current?.focus({ preventScroll: true });
    }
  }, [initialFocus]);

  return createPortal(
    <dialog
      ref={dialog}
      aria-label={label}
      aria-describedby={describedBy}
      aria-modal="true"
      data-presentation={presentation}
      className={`mh-modal rounded-2xl p-0 text-ink ${className}`}
      onKeyDown={onKeyDown}
      onCancel={(event) => {
        event.stopPropagation();
        if (!dismissible) event.preventDefault();
      }}
      onClose={(event) => { event.stopPropagation(); onClose(); }}
      onPointerDown={(event) => { pressedBackdrop.current = event.target === event.currentTarget; }}
      onClick={(event) => {
        if (dismissible && pressedBackdrop.current && event.target === event.currentTarget) dialog.current?.close();
        pressedBackdrop.current = false;
      }}
    >
      {children}
    </dialog>,
    document.body,
  );
}
