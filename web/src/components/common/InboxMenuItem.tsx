import type { Ref } from "react";
import { Inbox } from "lucide-react";
import { useAppStore } from "../../store/useAppStore";
import { Badge } from "./Badge";
import { Button } from "./Button";

export function InboxMenuItem({ onOpen, ref }: { onOpen: () => void; ref?: Ref<HTMLButtonElement> }) {
  const unread = useAppStore(state => state.inboxUnread);
  return (
    <Button ref={ref} variant="ghost" icon={Inbox} className="w-full justify-start pointer-coarse:min-h-11"
      aria-label={unread ? `Inbox, ${unread} unread` : "Inbox"}
      onClick={() => { onOpen(); useAppStore.getState().setInboxOpen(true); }}>
      Inbox
      {unread > 0 && <span className="ml-auto"><Badge tone="brand">{unread}</Badge></span>}
    </Button>
  );
}
