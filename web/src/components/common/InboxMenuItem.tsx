import { Inbox } from "lucide-react";
import { useAppStore } from "../../store/useAppStore";
import { Badge } from "./Badge";
import { Button } from "./Button";

export function InboxMenuItem({ onOpen }: { onOpen: () => void }) {
  const waiting = useAppStore(state => state.inboxWaiting);
  return (
    <Button variant="ghost" icon={Inbox} className="w-full justify-start pointer-coarse:min-h-11"
      aria-label={waiting ? `Inbox, ${waiting} waiting` : "Inbox"}
      onClick={() => { onOpen(); useAppStore.getState().setInboxOpen(true); }}>
      Inbox
      {waiting > 0 && <span className="ml-auto"><Badge tone="brand">{waiting}</Badge></span>}
    </Button>
  );
}
