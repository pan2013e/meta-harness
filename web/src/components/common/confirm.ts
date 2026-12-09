import { create } from "zustand";
import type { ReactNode } from "react";

export interface Confirmation {
  title: string;
  body: ReactNode;
  confirmLabel: string;
  tone: "default" | "danger";
  details?: readonly string[];
}

type Request = { id: number; options: Confirmation; resolve: (confirmed: boolean) => void };
let nextId = 0;

export const useConfirmationQueue = create<{ requests: Request[] }>(() => ({ requests: [] }));

export function confirm(options: Confirmation): Promise<boolean> {
  return new Promise((resolve) => {
    useConfirmationQueue.setState(({ requests }) => ({ requests: [...requests, { id: ++nextId, options, resolve }] }));
  });
}

export function finishConfirmation(request: Request, confirmed: boolean): void {
  if (useConfirmationQueue.getState().requests[0] !== request) return;
  useConfirmationQueue.setState(({ requests }) => ({ requests: requests.slice(1) }));
  request.resolve(confirmed);
}
