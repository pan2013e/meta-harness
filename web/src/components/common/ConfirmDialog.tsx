import { useId, useRef } from "react";
import { ModalDialog } from "../modals/ModalDialog";
import { Button } from "./Button";
import { finishConfirmation, useConfirmationQueue, type Confirmation } from "./confirm";

export function ConfirmDialog({ title, body, confirmLabel, tone, details, onDecide }: Confirmation & {
  onDecide: (confirmed: boolean) => void;
}) {
  const descriptionId = useId();
  const initialFocus = useRef<HTMLButtonElement>(null);
  const danger = tone === "danger";
  return (
    <ModalDialog
      label={title}
      describedBy={descriptionId}
      initialFocus={initialFocus}
      onClose={() => onDecide(false)}
      className="max-w-md space-y-4 rounded-xl border border-line-strong bg-panel p-4 shadow-xl sm:p-6"
    >
      <div className="space-y-2">
        <h2 className="text-lg font-semibold">{title}</h2>
        <div id={descriptionId} className="text-base text-ink-soft">{body}</div>
      </div>
      {details && details.length > 0 && (
        <ul className="max-h-40 space-y-1 overflow-auto rounded-md bg-inset p-3 text-xs text-ink-soft">
          {details.map((detail) => <li key={detail}>{detail}</li>)}
        </ul>
      )}
      <div className="dialog-actions flex flex-wrap items-center justify-end gap-2">
        <Button ref={danger ? initialFocus : undefined} size="lg" onClick={() => onDecide(false)}>Cancel</Button>
        <Button ref={danger ? undefined : initialFocus} size="lg"
          variant={danger ? "danger" : "primary"} onClick={() => onDecide(true)}>
          {confirmLabel}
        </Button>
      </div>
    </ModalDialog>
  );
}

export function ConfirmDialogViewport() {
  const request = useConfirmationQueue((state) => state.requests[0]);
  return request ? (
    <ConfirmDialog key={request.id} {...request.options} onDecide={(confirmed) => finishConfirmation(request, confirmed)} />
  ) : null;
}
