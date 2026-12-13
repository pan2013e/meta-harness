import { Inbox } from "lucide-react";
import { useAppStore } from "../../store/useAppStore";
import { Badge } from "./Badge";
import { Button } from "./Button";

export function InboxMenuItem({ onOpen }: { onOpen: () => void }) {
  const unread = useAppStore(state => state.inboxUnread);
  return (
    <Button variant="ghost" icon={Inbox} className="w-full justify-start pointer-coarse:min-h-11"
      aria-label={unread ? `Inbox, ${unread} unread` : "Inbox"}
      onClick={() => { onOpen(); useAppStore.getState().setInboxOpen(true); }}>
      Inbox
      {unread > 0 && <span className="ml-auto"><Badge tone="brand">{unread}</Badge></span>}
    </Button>
  );
}
