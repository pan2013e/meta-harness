import type { MemberContextBreakdown } from "../../types/api";
import { Button } from "../common/Button";

export default function ContextUsagePopover({
  activeContextBreakdown, contextMembersList, setContextMemberHandle, usageLabel, reportedUsage,
}: {
  activeContextBreakdown: MemberContextBreakdown;
  contextMembersList: MemberContextBreakdown[];
  setContextMemberHandle: (handle: string) => void;
  usageLabel: string;
  reportedUsage: boolean;
}) {
  return (
    <div className="absolute bottom-full right-0 z-30 mb-2 w-72 max-w-full space-y-2 whitespace-normal rounded-menu border border-line-strong bg-panel p-3 text-xs shadow-xl @min-[48rem]:max-w-none">
      <p className="font-semibold">Context usage · @{activeContextBreakdown.handle}</p>
      <p className="tabular-nums">{usageLabel}{!reportedUsage && " (estimated)"}</p>
      {contextMembersList.length > 1 && <div className="flex flex-wrap gap-1">
        {contextMembersList.map(({ handle }) => (
          <Button key={handle} size="sm" variant="ghost"
            aria-pressed={activeContextBreakdown.handle === handle}
            onClick={() => setContextMemberHandle(handle)}>@{handle}</Button>
        ))}
      </div>}
    </div>
  );
}
