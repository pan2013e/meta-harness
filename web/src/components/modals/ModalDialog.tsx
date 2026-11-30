import { useEffect, useRef, type ReactNode } from "react";
import { createPortal } from "react-dom";

export function ModalDialog({ label, className, onClose, children }: {
  label: string;
  className: string;
  onClose: () => void;
  children: ReactNode;
}) {
  const dialog = useRef<HTMLDialogElement>(null);
  const pressedBackdrop = useRef(false);

  useEffect(() => {
    const element = dialog.current;
    if (element && !element.open) element.showModal();
  }, []);

  return createPortal(
    <dialog
      ref={dialog}
      aria-label={label}
      aria-modal="true"
      className={`mh-modal m-auto w-[calc(100%-2rem)] p-0 text-ink ${className}`}
      onCancel={(event) => event.stopPropagation()}
      onClose={(event) => { event.stopPropagation(); onClose(); }}
      onPointerDown={(event) => { pressedBackdrop.current = event.target === event.currentTarget; }}
      onClick={(event) => {
        if (pressedBackdrop.current && event.target === event.currentTarget) dialog.current?.close();
        pressedBackdrop.current = false;
      }}
    >
      {children}
    </dialog>,
    document.body,
  );
}
