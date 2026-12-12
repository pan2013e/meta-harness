import { useCallback, useEffect, useRef, useState } from "react";
import { BookOpen, X } from "lucide-react";
import { api, type InboxRecap } from "../../api/client";
import { reportInAppError } from "../../inAppNotifications";
import { useAppStore } from "../../store/useAppStore";
import type { Session, SessionMember } from "../../types/api";
import { Button } from "../common/Button";
import { IconButton } from "../common/IconButton";
import { Select } from "../common/FormControls";
import { ModalDialog } from "../modals/ModalDialog";
import { OPEN_SESSION_RECAP } from "../../recapActions";

export function SessionRecap({ session, members, through, canMark, pane, onJump }: {
  session: Session;
  members: SessionMember[];
  through: number;
  canMark: boolean;
  pane: { current: HTMLElement | null };
  onJump: (id: string, seq: number) => void;
}) {
  const [visit, setVisit] = useState<InboxRecap | null>(null);
  const [page, setPage] = useState<InboxRecap | null>(null);
  const [open, setOpen] = useState(false);
  const [confirmAgent, setConfirmAgent] = useState(false);
  const [agent, setAgent] = useState(() => session.orchestrator_member ?? members[0]?.handle ?? "");
  const [working, setWorking] = useState(false);
  const [seen, setSeen] = useState(0);
  const [caughtUp, setCaughtUp] = useState(false);
  const sent = useRef(0);
  const visitCursor = visit?.since;

  useEffect(() => {
    const element = pane.current;
    if (!element) return;
    const controller = new AbortController();
    let requested = false;
    const initialize = () => {
      if (requested || element.closest("[hidden], [inert]") || document.visibilityState !== "visible") return;
      requested = true;
      void api.inboxRecap(session.id, {}, controller.signal).then(recap => {
        if (!controller.signal.aborted) {
          setVisit(recap);
          setSeen(recap.since);
          sent.current = recap.since;
        }
      }).catch(() => { requested = false; });
    };
    const observer = new MutationObserver(initialize);
    for (let ancestor: HTMLElement | null = element; ancestor; ancestor = ancestor.parentElement) {
      observer.observe(ancestor, { attributes: true, attributeFilter: ["hidden", "inert"] });
    }
    initialize();
    document.addEventListener("visibilitychange", initialize);
    return () => {
      controller.abort();
      observer.disconnect();
      document.removeEventListener("visibilitychange", initialize);
    };
  }, [pane, session.id]);

  const storeSeen = useCallback(async (seq: number) => {
    if (seq <= sent.current) return;
    const previous = sent.current;
    sent.current = seq;
    try {
      const { seen: confirmed } = await api.markInboxSeen(session.id, seq);
      if (sent.current === seq) sent.current = confirmed;
      setSeen(value => Math.max(value, confirmed));
    }
    catch (cause) {
      if (sent.current === seq) sent.current = previous;
      throw cause;
    }
  }, [session.id]);

  useEffect(() => {
    if (visitCursor === undefined || !canMark || through <= sent.current) return;
    const markIfVisible = () => {
      const element = pane.current;
      if (element && document.visibilityState === "visible" && !element.closest("[hidden], [inert]") &&
          !document.querySelector("dialog[open]")) void storeSeen(through).catch(() => undefined);
    };
    const timer = window.setTimeout(markIfVisible, 550);
    document.addEventListener("visibilitychange", markIfVisible);
    return () => {
      window.clearTimeout(timer);
      document.removeEventListener("visibilitychange", markIfVisible);
    };
  }, [canMark, pane, through, visitCursor, open, storeSeen]);

  const current = page ?? visit;
  const fetchPage = useCallback(async (since: number | undefined, before?: number) => {
    setWorking(true);
    try { setPage(await api.inboxRecap(session.id, { since, before })); }
    catch (cause) { reportInAppError(cause); }
    finally { setWorking(false); }
  }, [session.id]);
  const show = useCallback(() => {
    setOpen(true);
    setPage(null);
    void fetchPage(visitCursor);
  }, [fetchPage, visitCursor]);
  useEffect(() => {
    const onOpen = (event: Event) => {
      if ((event as CustomEvent<string>).detail === session.id && pane.current && !pane.current.closest("[hidden], [inert]")) show();
    };
    window.addEventListener(OPEN_SESSION_RECAP, onOpen);
    return () => window.removeEventListener(OPEN_SESSION_RECAP, onOpen);
  }, [pane, session.id, show]);
  const close = () => {
    setOpen(false);
    setConfirmAgent(false);
  };
  const jump = (target: { id: string; seq: number }) => {
    close();
    onJump(target.id, target.seq);
  };
  const summarize = async () => {
    if (!current || !agent || working) return;
    setWorking(true);
    try {
      const { session: side } = await api.summarizeInboxRecap(session.id, agent, current.since, current.through, current.before);
      await useAppStore.getState().openReferencedChat(session.project_id, session.id, { id: side.id, title: side.title });
      close();
    } catch (cause) { reportInAppError(cause); }
    finally { setWorking(false); }
  };

  const updates = (visit?.entries.length ?? 0) + (visit?.requests.filter(request => !request.snoozed_until).length ?? 0);
  const check = current?.check;
  const showCheck = check && (check.status === "failed" || check.commit_sha === current?.review?.revision?.head);
  return <>
    {updates > 0 && !(caughtUp && visit && seen >= visit.through) && <div className="relative z-10 mx-auto w-full max-w-[52rem] shrink-0 px-4 sm:px-6">
      <Button variant="ghost" size="sm" icon={BookOpen} onClick={show}>
        {updates} {updates === 1 ? "update" : "updates"} since you were away
      </Button>
    </div>}
    {open && <ModalDialog label="Since you were away" presentation="mobile-full-height" onClose={close}
      className="flex max-w-[42rem] flex-col border border-line bg-panel">
      <header className="flex shrink-0 items-center justify-between gap-2 border-b border-line p-4">
        <h2 className="text-lg font-semibold">Since you were away</h2>
        <IconButton icon={X} label="Close recap" onClick={close} />
      </header>
      <div className="min-h-0 flex-1 space-y-4 overflow-y-auto p-4">
        {!current && <p role="status" className="text-sm text-ink-muted">{working ? "Loading changes…" : "Recap unavailable."}</p>}
        {current?.requests.length ? <section className="space-y-1">
          <h3 className="settings-heading">Waiting for you</h3>
          {current.requests.map(request => {
            const target = request.message;
            return target
              ? <Button key={request.id} variant="ghost" size="sm" className="block max-w-full truncate text-left" onClick={() => jump(target)}>{request.title}</Button>
              : <p key={request.id} className="text-sm">{request.title}</p>;
          })}
        </section> : null}
        {showCheck && !current?.entries.some(entry => entry.kind === "failure" && entry.excerpt === check.summary) &&
          <p className="text-sm text-ink" role="status">{check.summary}</p>}
        {current?.review?.state === "unverified" && <p className="text-sm text-warn">Current changes unverified</p>}
        {current?.shared_files && <p className="text-xs text-ink-muted">Agents in this chat may have changed shared files directly.</p>}
        {current?.entries.length ? <ul className="divide-y divide-line">
          {current.entries.map(entry => <li key={entry.message.id} className="py-2">
            <Button variant="plain" className="block w-full space-y-1 text-left" onClick={() => jump(entry.message)}>
              <span className="block text-xs text-ink-muted">{entry.kind === "failure" ? "Recorded failure" : entry.kind === "git" ? "Git activity" : "Agent report · @" + entry.actor}</span>
              <span className={current.entries.length === 1 ? "block truncate text-sm" : "block line-clamp-2 text-sm"}>{entry.excerpt}</span>
              {entry.files.length > 0 && <span className="block truncate text-xs text-ink-muted">{entry.files.join(", ")}</span>}
            </Button>
          </li>)}
        </ul> : current && !current.requests.length && <p className="text-sm text-ink-muted">No new results in this visit.</p>}
      </div>
      {current && <footer className="flex shrink-0 flex-wrap items-center gap-2 border-t border-line p-4">
        <Button size="sm" disabled={working || (caughtUp && current.through <= seen)} onClick={() => void storeSeen(current.through).then(() => setCaughtUp(true)).catch(reportInAppError)}>Mark caught up</Button>
        {(current.older_before || current.since > 0) && <Button size="sm" variant="ghost" disabled={working}
          onClick={() => void fetchPage(0, current.older_before ?? current.since + 1)}>Earlier changes</Button>}
        {current.entries.length > 0 && session.archived_at == null && !session.side_chat_parent_id && members.length > 0 &&
          <Button size="sm" variant="ghost" onClick={() => setConfirmAgent(true)}>Summarize with agent…</Button>}
        {confirmAgent && <div className="w-full space-y-2 rounded-card border border-line p-3">
          <p className="text-sm">Summarize this chat’s recorded changes in a read-only side chat.</p>
          <div className="flex flex-wrap items-center gap-2">
            <Select size="sm" ariaLabel="Summarizing agent" value={agent} options={members.map(member => ({ value: member.handle, label: "@" + member.handle }))} onChange={setAgent} />
            <Button size="sm" disabled={working} onClick={() => setConfirmAgent(false)}>Cancel</Button>
            <Button size="sm" variant="primary" disabled={working || !agent} onClick={() => void summarize()}>Start summary</Button>
          </div>
        </div>}
      </footer>}
    </ModalDialog>}
  </>;
}
