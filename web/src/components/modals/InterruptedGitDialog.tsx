import { X } from "lucide-react";
import { ModalDialog } from "./ModalDialog";
import { IconButton } from "../common/IconButton";
import { InterruptedGit } from "./InterruptedGit";

export function InterruptedGitDialog({ session, archived, focusTurn, onClose }: { session: string; archived?: boolean; focusTurn?: string; onClose: () => void }) {
  return <ModalDialog label="Interrupted Git work" presentation="mobile-sheet" onClose={onClose} className="max-w-xl space-y-4 overflow-auto border border-line bg-panel p-4 shadow-xl">
    <header className="flex items-center justify-between gap-2"><h2 className="text-lg font-semibold">Interrupted Git work</h2>
      <IconButton icon={X} label="Close interrupted Git work" onClick={onClose} /></header>
    <InterruptedGit session={session} archived={archived} focusTurn={focusTurn} onNavigate={onClose} />
  </ModalDialog>;
}
