import { technicalInput } from "../common/textInput";
import { LoadingRows } from "../common/LoadingRows";
import { useEffect, useState } from "react";
import { Check, Lock, Search } from "lucide-react";
import { api } from "../../api/client";
import { useAppStore } from "../../store/useAppStore";
import type { GitHubRepository, GitHubSettings } from "../../types/api";

const PAGE_SIZE = 25;

export function GitHubRepositoryPicker({ selected, onSelect }: {
  selected: string | null;
  onSelect: (repository: string | null) => void;
}) {
  const settingsOpen = useAppStore((state) => state.settingsOpen);
  const [account, setAccount] = useState<GitHubSettings | null>(null);
  const [accountFailed, setAccountFailed] = useState(false);
  const [accountRevision, reloadAccount] = useState(0);
  const [repos, setRepos] = useState<GitHubRepository[]>([]);
  const [next, setNext] = useState<number | null>(1);
  const [loaded, setLoaded] = useState(0);
  const [requested, setRequested] = useState(1);
  const [pageFailed, setPageFailed] = useState(false);
  const [query, setQuery] = useState("");
  const [search, setSearch] = useState("");
  const [visibleCount, setVisibleCount] = useState(PAGE_SIZE);

  useEffect(() => {
    if (settingsOpen) return;
    const controller = new AbortController();
    onSelect(null);
    setAccount(null);
    setAccountFailed(false);
    setPageFailed(false);
    setRepos([]);
    setLoaded(0);
    setRequested(1);
    setNext(1);
    void api.githubSettings(controller.signal).then((nextAccount) => {
      if (controller.signal.aborted) return;
      setAccount(nextAccount);
    }).catch(() => {
      if (!controller.signal.aborted) setAccountFailed(true);
    });
    return () => controller.abort();
  }, [settingsOpen, accountRevision, onSelect]);

  useEffect(() => {
    const handle = window.setTimeout(() => setSearch(query.trim().toLowerCase()), 220);
    return () => window.clearTimeout(handle);
  }, [query]);

  const fetching = !settingsOpen && account?.status === "connected" && next !== null && !pageFailed && (loaded < requested || search !== "");
  useEffect(() => {
    if (!fetching || next === null) return;
    const controller = new AbortController();
    void api.githubRepositories(next, controller.signal).then((page) => {
      if (controller.signal.aborted) return;
      setRepos((current) => {
        const unique = new Map(current.map((repo) => [repo.full_name, repo]));
        for (const repo of page.repositories) unique.set(repo.full_name, repo);
        return [...unique.values()];
      });
      setNext(page.next_page !== null && page.next_page > next ? page.next_page : null);
      setLoaded((count) => count + 1);
    }).catch(() => {
      if (!controller.signal.aborted) setPageFailed(true);
    });
    return () => controller.abort();
  }, [fetching, next]);

  if (accountFailed) return <div className="space-y-2 text-ink-muted">
    <p role="alert">Could not check GitHub access.</p>
    <button type="button" className="settings-button" onClick={() => reloadAccount((count) => count + 1)}>Retry GitHub</button>
  </div>;
  if (!account) return <LoadingRows label="Checking GitHub CLI" rows={3} />;
  if (account.status !== "connected") return <div className="space-y-2 text-ink-muted">
    <p>{account.status === "missing" ? "Install GitHub CLI on the backend to browse repositories."
      : account.status === "unavailable" ? "GitHub CLI couldn't verify the backend account. Reconnect to browse your repositories."
        : "Connect the backend's GitHub CLI account to browse your repositories."}</p>
    <button type="button" className="settings-button" onClick={() => {
      const actions = useAppStore.getState();
      actions.setSettingsOpen(true);
      actions.setSettingsSection("github");
    }}>{account.status === "missing" ? "Open GitHub settings" : "Connect to GitHub"}</button>
  </div>;

  const filter = query.trim().toLowerCase();
  const filtered = repos.filter((repo) => repo.full_name.toLowerCase().includes(filter));
  return <div className="space-y-2">
    <label className="block space-y-1">
      <span className="font-medium text-ink">Search GitHub repositories</span>
      <span className="relative block">
        <Search className="pointer-events-none absolute left-2.5 top-2 h-3.5 w-3.5 text-ink-muted" aria-hidden="true" />
        <input type="search" {...technicalInput} value={query} placeholder="Search by owner or repository"
          className="w-full rounded-md border border-line bg-inset py-1.5 pl-8 pr-2 text-ink"
          onChange={(event) => { setQuery(event.target.value); setVisibleCount(PAGE_SIZE); }}
          onKeyDown={(event) => { if (event.key === "Enter") event.preventDefault(); }} />
      </span>
    </label>
    {selected && <p className="break-all text-ink-muted">Selected <span className="font-medium text-ink">{selected}</span></p>}
    {filtered.length > 0 && <ul aria-label="GitHub repositories" className="max-h-36 divide-y divide-line overflow-y-auto rounded-lg border border-line bg-inset">
      {filtered.slice(0, visibleCount).map((repo) => <li key={repo.full_name}>
        <button type="button" aria-label={repo.private ? `${repo.full_name} Private` : repo.full_name}
          aria-pressed={selected === repo.full_name} onClick={() => onSelect(repo.full_name)}
          className={`flex w-full items-center gap-2 px-2.5 py-1.5 text-left hover:bg-hover ${selected === repo.full_name ? "bg-brand-soft text-ink" : "text-ink-soft"}`}>
          <span className="min-w-0 flex-1 [overflow-wrap:anywhere]">{repo.full_name}</span>
          {repo.private && <span className="flex shrink-0 items-center gap-1 text-2xs text-ink-muted"><Lock className="h-3 w-3" aria-hidden="true" /> Private</span>}
          {selected === repo.full_name && <Check className="h-3.5 w-3.5 shrink-0 text-brand-ink" aria-hidden="true" />}
        </button>
      </li>)}
    </ul>}
    {fetching && <p role="status" className="text-ink-muted">{filter ? "Searching more repositories…" : "Loading repositories…"}</p>}
    {!fetching && !pageFailed && filtered.length === 0 && next === null && <p className="text-ink-muted">{filter ? "No repositories match your search." : "No repositories are available for this account."}</p>}
    {pageFailed && <p role="alert" className="text-neg">Could not load repositories. Check the account’s organization access if the problem continues.</p>}
    <div className="flex flex-wrap gap-2">
      {filtered.length > visibleCount && <button type="button" className="settings-button" onClick={() => setVisibleCount((count) => count + PAGE_SIZE)}>
        {filter ? "Show more matches" : "Show more repositories"}
      </button>}
      {pageFailed ? <button type="button" className="settings-button" onClick={() => {
        setRequested((count) => Math.max(count, loaded + 1));
        setPageFailed(false);
      }}>Retry loading repositories</button>
        : next !== null && !filter && !fetching && filtered.length <= visibleCount && <button type="button" className="settings-button"
          onClick={() => setRequested((count) => Math.max(count, loaded) + 1)}>Load more repositories</button>}
    </div>
  </div>;
}
