import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { Inbox as InboxIcon, X } from "lucide-react";
import { api, ApiError, type InboxChat, type InboxRequest, type InboxSnapshot } from "../../api/client";
import { useAppStore } from "../../store/useAppStore";
import { Button } from "./Button";
import { IconButton } from "./IconButton";
import { Switch } from "./FormControls";
import { SettingRow } from "./SettingRow";
import { ModalDialog } from "../modals/ModalDialog";
import { reportInAppError } from "../../inAppNotifications";

const STARTUP_KEY = "mh.inboxOnStartup";
const REFRESH_DELAY_MS = 1000;
const CLOSED_REFRESH_MIN_MS = 5000;
const OPEN_REFRESH_MIN_MS = 10000;
const FALLBACK_REFRESH_MS = 60_000;
const RECENT_RESULTS_LIMIT = 10;
const RECENT_RESULTS_WINDOW_MS = 24 * 60 * 60 * 1000;
const requestLabels = { question: "Question", permission: "Permission", dispatch: "Dispatch confirmation", handoff: "Paused handoff" };

function groupChats(chats: InboxChat[], now: number) {
  const waiting: InboxChat[] = [];
  const snoozed: InboxChat[] = [];
  const followUp: InboxChat[] = [];
  const review: InboxChat[] = [];
  const working: InboxChat[] = [];
  const results: InboxChat[] = [];
  for (const chat of chats) {
    if (chat.requests.length) {
      const awake = chat.requests.filter(request => (request.snoozed_until ?? 0) <= now)
        .map(request => request.snoozed_until === null ? request : { ...request, snoozed_until: null });
      const sleeping = chat.requests.filter(request => (request.snoozed_until ?? 0) > now);
      if (awake.length) waiting.push({ ...chat, requests: awake });
      if (sleeping.length) snoozed.push({ ...chat, requests: sleeping });
    } else if (chat.failed_check || chat.recovery || chat.turn_recovery || chat.review?.state === "unverified" || chat.review?.state === "failed") {
      followUp.push(chat);
    } else if (chat.review?.state === "ready") {
      review.push(chat);
    } else if (chat.active || chat.review?.state === "working" || chat.review?.state === "checking") {
      working.push(chat);
    } else if (chat.review?.state !== "reviewed" && chat.review?.state !== "applied" && chat.result_at != null && chat.result_at >= now - RECENT_RESULTS_WINDOW_MS) {
      results.push(chat);
    }
  }
  waiting.sort((a, b) => a.requests[0].created_at - b.requests[0].created_at);
  results.sort((a, b) => (b.result_at ?? 0) - (a.result_at ?? 0));
  return { waiting, snoozed, followUp, review, working, results: results.slice(0, RECENT_RESULTS_LIMIT) };
}

function location(chat: InboxChat) {
  return [chat.project_name, chat.parent?.[1]].filter(Boolean).join(" · ");
}

export function Inbox() {
  const wsStatus = useAppStore(state => state.wsStatus);
  const [open, setOpen] = useState(false);
  const [startup, setStartup] = useState(() => {
    try { return localStorage.getItem(STARTUP_KEY) === "true"; }
    catch { return false; }
  });
  const [snapshot, setSnapshot] = useState<InboxSnapshot | null>(null);
  const [now, setNow] = useState(Date.now);
  const [verified, setVerified] = useState(false);
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  const [selected, setSelected] = useState<string>();
  const [expanded, setExpanded] = useState<Record<string, boolean>>({});
  const pending = useRef<AbortController | null>(null);
  const listRef = useRef<HTMLDivElement>(null);
  const scroll = useRef(0);
  const latest = useRef<InboxSnapshot | null>(null);
  const openRef = useRef(false);
  const lastRefresh = useRef(-Infinity);
  const rescheduleAfterClose = useRef<(() => void) | null>(null);

  useEffect(() => {
    if (startup && !window.location.search && !window.location.hash) { openRef.current = true; setOpen(true); }
    // Initial browser preference applies once. Direct session and notification links take priority.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  const refresh = useCallback(async () => {
    pending.current?.abort();
    const request = new AbortController();
    pending.current = request;
    lastRefresh.current = performance.now();
    try {
      const result = await api.inbox(request.signal, openRef.current);
      if (request.signal.aborted) return;
      const unavailable = new Set(result.unavailable_projects.map(project => project.id));
      const retained = latest.current?.chats.filter(chat => chat.project_id && unavailable.has(chat.project_id)) ?? [];
      const current = { ...result, chats: [...result.chats, ...retained] };
      latest.current = current;
      setSnapshot(current);
      setNow(Date.now());
      setVerified(true);
    } catch {
      if (!request.signal.aborted) setVerified(false);
    } finally {
      if (pending.current === request) pending.current = null;
    }
  }, []);

  useEffect(() => {
    if (wsStatus !== "connected") {
      pending.current?.abort();
      setVerified(false);
      return;
    }
    void refresh();
    let scheduled: number | undefined;
    const schedule = () => {
      if (scheduled !== undefined || document.visibilityState === "hidden") return;
      scheduled = window.setTimeout(() => {
        scheduled = undefined;
        if (pending.current) schedule();
        else if (document.visibilityState === "visible") void refresh();
      }, Math.max(REFRESH_DELAY_MS, (openRef.current ? OPEN_REFRESH_MIN_MS : CLOSED_REFRESH_MIN_MS) - (performance.now() - lastRefresh.current)));
    };
    // Session activity is already broadcast for requests in other chats and projects.
    const unsubscribe = useAppStore.subscribe((state, previous) => {
      if (state.sessionActivity !== previous.sessionActivity || state.projects !== previous.projects) schedule();
    });
    rescheduleAfterClose.current = () => {
      if (scheduled === undefined) return;
      window.clearTimeout(scheduled);
      scheduled = undefined;
      schedule();
    };
    const interval = window.setInterval(() => {
      if (document.visibilityState === "visible") void refresh();
    }, FALLBACK_REFRESH_MS);
    const onVisible = () => { if (document.visibilityState === "visible") void refresh(); };
    document.addEventListener("visibilitychange", onVisible);
    return () => {
      pending.current?.abort();
      unsubscribe();
      rescheduleAfterClose.current = null;
      window.clearTimeout(scheduled);
      document.removeEventListener("visibilitychange", onVisible);
      window.clearInterval(interval);
    };
  }, [wsStatus, refresh]);

  useEffect(() => {
    let until = Infinity;
    for (const chat of snapshot?.chats ?? []) {
      for (const request of chat.requests) {
        if (request.snoozed_until != null && request.snoozed_until > now) until = Math.min(until, request.snoozed_until);
      }
    }
    if (!Number.isFinite(until)) return;
    const timer = window.setTimeout(() => setNow(Date.now()), Math.max(0, until - Date.now()));
    return () => window.clearTimeout(timer);
  }, [snapshot, now]);

  useEffect(() => {
    if (open && listRef.current) listRef.current.scrollTop = scroll.current;
  }, [open]);

  const close = () => {
    scroll.current = listRef.current?.scrollTop ?? scroll.current;
    setOpen(false);
    openRef.current = false;
    rescheduleAfterClose.current?.();
  };
  const chats = useMemo(() => groupChats(snapshot?.chats ?? [], now), [snapshot, now]);
  const unavailable = new Set(snapshot?.unavailable_projects.map(project => project.id) ?? []);
  const available = (chat: InboxChat) => verified && wsStatus === "connected" && !unavailable.has(chat.project_id ?? "");
  const count = chats.waiting.reduce((total, chat) => total + chat.requests.length, 0);
  const queue = chats.waiting.filter(available).flatMap(chat => chat.requests.map(request => ({ chat, request })))
    .sort((a, b) => a.request.created_at - b.request.created_at);
  const nextIndex = queue.findIndex(({ request }) => request.id === selected) + 1;
  const next = queue[nextIndex % queue.length];

  async function openChat(chat: InboxChat, request?: InboxRequest) {
    setBusy(true);
    setError("");
    try {
      const reviewed = request && await api.markInbox(chat.session_id, request.id, { kind: "read" });
      const app = useAppStore.getState();
      const target = request?.message ?? chat.turn_recovery ?? chat.recovery;
      await app.openReferencedChat(chat.project_id, chat.parent?.[0] ?? chat.session_id,
        chat.parent ? { id: chat.session_id, title: chat.title } : undefined,
        target ? { sessionId: chat.session_id, messageId: target.id, seq: target.seq } : undefined);
      const current = useAppStore.getState();
      if (current.activeSession?.id !== (chat.parent?.[0] ?? chat.session_id) || current.workspaceLoadError) {
        throw new Error("Could not open this chat. Retry from the Inbox.");
      }
      if (reviewed && reviewed.hop && current.activeSession?.id === chat.session_id) {
        useAppStore.setState({ hopPaused: reviewed.hop });
      }
      if (!request && (chat.failed_check || chat.review) && !chat.recovery && !chat.turn_recovery && current.activeSession?.id === chat.session_id) {
        current.setDiffModalOpen(true);
      }
      if (request) setSelected(request.id);
      close();
    } catch (cause) {
      if (cause instanceof ApiError && cause.status === 409) {
        setError("This request was resolved in another window. Choose the next request.");
        await refresh();
      } else {
        reportInAppError(cause);
      }
    } finally {
      setBusy(false);
    }
  }

  async function snooze(chat: InboxChat, request: InboxRequest) {
    setBusy(true);
    setError("");
    try {
      await api.markInbox(chat.session_id, request.id, request.snoozed_until
        ? { kind: "clear_snooze" } : { kind: "snooze", minutes: 60 });
      await refresh();
    } catch (cause) {
      if (cause instanceof ApiError && cause.status === 409) {
        setError("This request was resolved in another window. Choose the next request.");
        await refresh();
      } else reportInAppError(cause);
    } finally {
      setBusy(false);
    }
  }

  async function dismiss(chat: InboxChat, key: string) {
    setBusy(true);
    try {
      await api.dismissInboxFollowUp(chat.session_id, key);
      await refresh();
    } catch (cause) { reportInAppError(cause); }
    finally { setBusy(false); }
  }

  return <>
    <Button variant="ghost" size="sm" icon={InboxIcon} aria-label={count ? `Inbox, ${count} waiting` : "Inbox"}
      className="shrink-0 pointer-coarse:min-h-11 pointer-coarse:min-w-11" onClick={() => {
        openRef.current = true;
        setOpen(true);
        if (wsStatus === "connected") void refresh();
      }}>
      <span className="hidden sm:inline">Inbox</span>
      {count > 0 && <span className="rounded-full bg-brand-soft px-1.5 text-2xs font-medium tabular-nums text-brand-ink">{count}</span>}
    </Button>
    {open && <ModalDialog label="Inbox" onClose={close} presentation="mobile-full-height"
      className="flex max-w-[44rem] flex-col border border-line bg-panel pointer-coarse:[&_button]:min-h-11 pointer-coarse:[&_button]:min-w-11">
      <header className="flex shrink-0 items-center justify-between gap-2 border-b border-line px-4 py-3">
        <div className="min-w-0">
          <h2 className="text-lg font-semibold">Inbox</h2>
          <p className="text-xs text-ink-muted">
            {count} waiting{unavailable.size > 0 ? ` · ${unavailable.size} ${unavailable.size === 1 ? "project" : "projects"} unavailable` : ""}
          </p>
        </div>
        <div className="flex items-center gap-2">
          {next && <Button size="sm" disabled={busy} onClick={() => void openChat(next.chat, next.request)}>Next request</Button>}
          <IconButton icon={X} label="Close Inbox" onClick={close} />
        </div>
      </header>
      <div ref={listRef} className="min-h-0 flex-1 space-y-4 overflow-y-auto p-4">
        {!verified && <div role="status" className="flex items-center gap-2 text-sm">
          <span>{wsStatus === "connected" && !snapshot ? "Loading requests…" : "Reconnecting…"}</span>
          {wsStatus === "connected" && <Button size="sm" onClick={() => void refresh()}>Retry</Button>}
        </div>}
        {error && <p role="status" className="text-sm text-ink">{error}</p>}
        {unavailable.size > 0 && <div className="flex flex-wrap items-center gap-2 text-xs text-ink-muted">
          <span>Unavailable · {snapshot?.unavailable_projects.map(project => project.name).join(", ")}</span>
          <Button size="sm" variant="ghost" onClick={() => void refresh()}>Retry</Button>
        </div>}
        {([["Waiting for you", chats.waiting, "waiting"], ["Snoozed", chats.snoozed, "snoozed"]] as const)
          .filter(([, rows]) => rows.length > 0).map(([title, rows, status]) => <section key={title} className="space-y-2">
          <h3 className="settings-heading">{title}</h3>
          {rows.map(chat => {
            const key = `${status}:${chat.session_id}`;
            const expandedChat = expanded[key] ?? chat.requests.length === 1;
            return <div key={chat.session_id} className="rounded-card border border-line">
              <Button variant="plain" aria-expanded={expandedChat} onClick={() => setExpanded(previous => ({
                ...previous, [key]: !expandedChat,
              }))} className="flex w-full items-center justify-between gap-3 p-3 text-left">
                <span className="min-w-0 wrap-break-word text-sm font-medium">{chat.title}
                  <span className="block text-xs font-normal text-ink-muted">{location(chat)}</span>
                </span>
                <span className="shrink-0 text-xs tabular-nums">{chat.requests.length} {status}</span>
              </Button>
              {expandedChat && <ul className="divide-y divide-line border-t border-line">
                {chat.requests.map(request => <li key={request.id} className="flex flex-wrap items-center justify-between gap-2 p-3">
                  <div className="min-w-0 flex-1">
                    <p className="text-xs text-ink-muted">{requestLabels[request.kind]}{request.actor && ` · @${request.actor}`}
                      {request.snoozed_until && ` · Snoozed until ${new Date(request.snoozed_until).toLocaleTimeString([], { hour: "numeric", minute: "2-digit" })}`}
                    </p>
                    <p className={`line-clamp-2 wrap-break-word text-sm ${request.read ? "" : "font-medium"}`}>{request.title}</p>
                  </div>
                  <div className="flex gap-2">
                    <Button size="sm" disabled={busy || !available(chat)} onClick={() => void openChat(chat, request)}>Open request</Button>
                    <Button size="sm" variant="ghost" disabled={busy || !available(chat)} onClick={() => void snooze(chat, request)}>
                      {request.snoozed_until ? "End snooze" : "Snooze 1h"}
                    </Button>
                  </div>
                </li>)}
              </ul>}
            </div>;
          })}
        </section>)}
        {([["Needs follow-up", chats.followUp], ["Ready to review", chats.review], ["Working", chats.working], ["Recent results", chats.results]] as const)
          .filter(([, rows]) => rows.length > 0).map(([title, rows]) => <section key={title} className="space-y-2">
            <h3 className="settings-heading">{title}</h3>
            {rows.map(chat => {
              const revision = chat.review?.revision;
              const followUp = chat.recovery?.id ?? (revision && chat.review?.state === "failed" ? "check:" + revision.head
                : revision && chat.review?.state === "ready" ? "review:" + revision.head : null);
              return <div key={chat.session_id} className="flex items-center gap-1">
              <Button variant="plain" disabled={busy || !available(chat)}
              className="flex w-full items-center justify-between gap-3 rounded-md border border-line p-3 text-left hover:bg-hover"
              onClick={() => void openChat(chat)}>
              <span className="min-w-0 wrap-break-word text-sm font-medium">{chat.title}
                <span className="block text-xs font-normal text-ink-muted">{location(chat)}</span>
              </span>
              {(chat.turn_recovery || chat.recovery || chat.failed_check || chat.review) && <span className="shrink-0 text-xs text-ink-muted">
                {chat.turn_recovery ? "Paused task" : chat.recovery ? "Interrupted Git work" : chat.failed_check ? "Check failed" : chat.review?.state === "checking" ? "Check running"
                  : chat.review?.changed_since_review ? "Changes since your review" : chat.review?.state === "unverified" ? "Current changes unverified"
                    : chat.review?.state === "ready" ? (chat.review.check_configured ? "Check passed" : "No check configured") : null}
              </span>}
              </Button>
              {followUp && <Button variant="ghost" size="sm" disabled={busy || !available(chat)}
                onClick={() => void dismiss(chat, followUp)}>Dismiss</Button>}
              </div>;
            })}
          </section>)}
        {verified && Object.values(chats).every(rows => rows.length === 0) && <p className="text-sm text-ink-muted">You’re caught up.</p>}
      </div>
      <footer className="border-t border-line px-4 py-3">
        <SettingRow label="Open Inbox on startup" htmlFor="inbox-open-on-startup">
          <Switch id="inbox-open-on-startup" checked={startup} onChange={checked => {
            try { localStorage.setItem(STARTUP_KEY, String(checked)); } catch { /* Optional browser preference. */ }
            setStartup(checked);
          }} />
        </SettingRow>
      </footer>
    </ModalDialog>}
  </>;
}
