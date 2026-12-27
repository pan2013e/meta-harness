import { useEffect, useState } from "react";
import type { MemberContextBreakdown } from "../../types/api";
import { Button } from "../common/Button";
import { formatCompactTokens } from "./contextUsage";

export function PromptCacheBanner({
  sessionId, members, recipients, onCompact, onSend,
}: {
  sessionId: string;
  members: MemberContextBreakdown[];
  recipients: string[];
  onCompact: () => void;
  onSend: () => void;
}) {
  const preference = `mh:compact-resume:${sessionId}`;
  const [disabled, setDisabled] = useState(() => sessionStorage.getItem(preference) === "off");
  const [now, setNow] = useState(Date.now);
  const candidates = members.filter(({ handle, prompt_cache_resume }) =>
    recipients.includes(handle) && prompt_cache_resume);
  const nextExpiry = Math.min(...candidates.flatMap(({ prompt_cache_resume: cache }) => {
    if (!cache) return [];
    const expiry = cache.last_prompt_at + cache.ttl_secs * 1000;
    return expiry > now ? [expiry] : [];
  }));
  useEffect(() => {
    if (disabled || !Number.isFinite(nextExpiry)) return;
    const timer = window.setTimeout(() => setNow(Date.now()), Math.min(2_147_483_647, Math.max(0, nextExpiry - Date.now())));
    return () => window.clearTimeout(timer);
  }, [disabled, nextExpiry]);

  const stale = candidates.find(({ prompt_cache_resume: cache }) =>
    cache && now >= cache.last_prompt_at + cache.ttl_secs * 1000);
  if (disabled || !stale) return null;

  const minutes = Math.max(1, Math.floor((now - (stale.prompt_cache_resume?.last_prompt_at ?? now)) / 60_000));
  const idle = minutes < 60 ? `${minutes} min` : `${Math.floor(minutes / 60)} h ${minutes % 60} min`;
  return (
    <section aria-label="Compact before resuming" className="mb-2 rounded-card border border-line bg-panel px-3 py-2 text-xs">
      <p role="status" className="text-ink">
        @{stale.handle} has been idle for {idle}. Resuming may reprocess about {formatCompactTokens(stale.used_tokens)} tokens.
        Compacting summarizes this chat and starts fresh agent context.
      </p>
      <div className="mt-2 flex flex-wrap items-center gap-2">
        <Button type="button" variant="secondary" size="sm" onClick={onCompact}>Compact and send</Button>
        <Button type="button" variant="ghost" size="sm" onClick={onSend}>Send without compacting</Button>
        <Button type="button" variant="ghost" size="sm" className="text-ink-muted sm:ml-auto" onClick={() => {
          sessionStorage.setItem(preference, "off");
          setDisabled(true);
        }}>Don’t ask again</Button>
      </div>
    </section>
  );
}
