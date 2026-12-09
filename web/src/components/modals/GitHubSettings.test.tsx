import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { api } from "../../api/client";
import * as desktop from "../../desktop";
import { useAppStore } from "../../store/useAppStore";
import type { GitHubSettings as Settings } from "../../types/api";
import { GitHubSettings } from "./GitHubSettings";

const agents = { available: true, enabled: false, revocation_pending: false };
const connected: Settings = { status: "connected", login: "fixture", agents };
const signedOut: Settings = { status: "signed_out", login: null, agents };

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  vi.useRealTimers();
  useAppStore.setState(useAppStore.getInitialState(), true);
});

describe("GitHub settings", () => {
  it("uses an existing account, confirms Git helper changes, and reflects agent revocation", async () => {
    vi.useFakeTimers();
    useAppStore.setState({ remoteAccess: true });
    const status = vi.spyOn(api, "githubSettings").mockResolvedValue(connected);
    const setup = vi.spyOn(api, "setupGithubGit").mockResolvedValue({ ok: true });
    const toggle = vi.spyOn(api, "setGithubAgentAccess")
      .mockResolvedValueOnce({ ...agents, enabled: true })
      .mockResolvedValueOnce({ ...agents, revocation_pending: true });
    await act(async () => { render(<GitHubSettings />); });
    expect(screen.getByText("Signed in as fixture")).toBeTruthy();
    expect(screen.queryByRole("button", { name: "Connect to GitHub" })).toBeNull();
    expect(screen.queryByText("gh auth switch --hostname github.com")).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "Switch or sign out" }));
    expect(screen.getByText("gh auth switch --hostname github.com")).toBeTruthy();
    expect(screen.getByText("gh auth logout --hostname github.com")).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: /^Advanced\b/ }));
    expect(screen.getByText(/global HTTPS credential helper for GitHub and Gist/)).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "Configure Git HTTPS" }));
    expect(setup).not.toHaveBeenCalled();
    await act(async () => { fireEvent.click(screen.getByRole("button", { name: "Apply Git HTTPS helpers" })); });
    expect(setup).toHaveBeenCalledOnce();

    const access = screen.getByRole("switch", { name: "Allow container agents to use GitHub" });
    expect(access.getAttribute("aria-checked")).toBe("false");
    fireEvent.click(access);
    expect(toggle).not.toHaveBeenCalled();
    await act(async () => { fireEvent.click(screen.getByRole("button", { name: "Enable agent access" })); });
    expect(toggle).toHaveBeenCalledWith(true);
    expect(access.getAttribute("aria-checked")).toBe("true");

    fireEvent.click(access);
    await act(async () => { fireEvent.click(screen.getByRole("button", { name: "Turn off agent access" })); });
    expect(toggle).toHaveBeenLastCalledWith(false);
    expect(access.getAttribute("aria-checked")).toBe("false");
    expect((access as HTMLButtonElement).disabled).toBe(true);
    expect(screen.getByText(/Waiting for existing agent services to stop/)).toBeTruthy();
    await act(async () => { await vi.advanceTimersByTimeAsync(1200); });
    expect(status).toHaveBeenCalledTimes(2);
    expect((access as HTMLButtonElement).disabled).toBe(false);
    expect(screen.queryByText(/Waiting for existing agent services to stop/)).toBeNull();
  });

  it("uses the fixed device activation link and refreshes the account after sign-in", async () => {
    vi.useFakeTimers();
    const ticket = { id: "job-id", ticket: "fixture-ticket" };
    vi.spyOn(api, "githubSettings").mockResolvedValueOnce(signedOut).mockResolvedValue(connected);
    const start = vi.spyOn(api, "startGithubLogin").mockResolvedValue(ticket);
    const poll = vi.spyOn(api, "githubLogin")
      .mockResolvedValueOnce({ status: "pending", code: "EXAM-PLE1" })
      .mockResolvedValueOnce({ status: "connected", code: null });
    const copy = vi.spyOn(desktop, "copyPlainText").mockResolvedValue(undefined);
    await act(async () => { render(<GitHubSettings />); });
    await act(async () => { fireEvent.click(screen.getByRole("button", { name: "Connect to GitHub" })); });
    expect(start).toHaveBeenCalledOnce();
    expect(poll).toHaveBeenCalledWith(ticket, expect.any(AbortSignal));
    const activation = screen.getByRole("link", { name: "Open GitHub" });
    expect(activation.getAttribute("href")).toBe("https://github.com/login/device");
    expect(activation.getAttribute("target")).toBe("_blank");
    expect(activation.getAttribute("rel")).toBe("noopener noreferrer");
    await act(async () => { fireEvent.click(screen.getByRole("button", { name: "Copy code" })); });
    expect(copy).toHaveBeenCalledExactlyOnceWith("EXAM-PLE1");
    await act(async () => { await vi.advanceTimersByTimeAsync(1200); });
    expect(screen.getByText("Signed in as fixture")).toBeTruthy();
    expect(screen.queryByText("EXAM-PLE1")).toBeNull();
    expect(screen.queryByRole("switch")).toBeNull();
  });

  it("cancels a pending login on Settings exit and confines its ticket to headers", async () => {
    const ticket = { id: "job-id", ticket: "fixture-ticket" };
    vi.spyOn(api, "githubSettings").mockResolvedValue(signedOut);
    vi.spyOn(api, "startGithubLogin").mockResolvedValue(ticket);
    const fetch = vi.fn().mockResolvedValueOnce(Response.json({ status: "pending", code: "EXAM-PLE1" }))
      .mockResolvedValueOnce(new Response(null, { status: 204 }));
    vi.stubGlobal("fetch", fetch);
    const view = render(<GitHubSettings />);
    const button = await screen.findByRole("button", { name: "Connect to GitHub" });
    await act(async () => { fireEvent.click(button); });
    expect(screen.getByText("EXAM-PLE1")).toBeTruthy();
    await act(async () => { view.unmount(); });
    const calls = fetch.mock.calls as [string, RequestInit][];
    expect(calls.map(([url, options]) => [url, options.method, new Headers(options.headers).get("X-MH-GitHub-Ticket")])).toEqual([
      ["/api/settings/github/login/job-id", undefined, "fixture-ticket"],
      ["/api/settings/github/login/job-id", "DELETE", "fixture-ticket"],
    ]);
  });

  it("drops unconfirmed consent on exit and cancels a ticket delivered after exit", async () => {
    useAppStore.setState({ remoteAccess: true });
    let completeStatus!: (value: Settings) => void;
    const status = vi.spyOn(api, "githubSettings")
      .mockImplementationOnce(() => new Promise((resolve) => { completeStatus = resolve; }))
      .mockResolvedValue(signedOut);
    const toggle = vi.spyOn(api, "setGithubAgentAccess");
    const cancel = vi.spyOn(api, "cancelGithubLogin").mockResolvedValue(undefined);
    const ticket = { id: "late-job", ticket: "fixture-ticket" };
    let deliver!: (value: typeof ticket) => void;
    vi.spyOn(api, "startGithubLogin").mockImplementation(() => new Promise((resolve) => { deliver = resolve; }));
    const first = render(<GitHubSettings />);
    const access = screen.getByRole<HTMLButtonElement>("switch", { name: "Allow container agents to use GitHub" });
    expect(access.disabled).toBe(true);
    fireEvent.click(access);
    expect(screen.queryByRole("button", { name: "Enable agent access" })).toBeNull();
    await act(async () => { completeStatus(connected); });
    expect(access.disabled).toBe(false);
    fireEvent.click(access);
    expect(screen.getByRole("button", { name: "Enable agent access" })).toBeTruthy();
    first.unmount();
    expect(toggle).not.toHaveBeenCalled();
    const reopened = render(<GitHubSettings />);
    expect(status).toHaveBeenCalledTimes(2);
    fireEvent.click(await screen.findByRole("button", { name: "Connect to GitHub" }));
    reopened.unmount();
    await act(async () => { deliver(ticket); });
    expect(cancel).toHaveBeenCalledExactlyOnceWith(ticket);
  });

  it("offers reconnection when the installed CLI cannot verify its saved account", async () => {
    vi.spyOn(api, "githubSettings").mockResolvedValue({ ...signedOut, status: "unavailable" });
    const start = vi.spyOn(api, "startGithubLogin").mockResolvedValue({ id: "reconnect-job", ticket: "fixture-ticket" });
    vi.spyOn(api, "githubLogin").mockResolvedValue({ status: "failed", code: null });
    render(<GitHubSettings />);
    expect(await screen.findByText(/couldn't verify the backend account/)).toBeTruthy();
    await act(async () => { fireEvent.click(screen.getByRole("button", { name: "Connect to GitHub" })); });
    expect(start).toHaveBeenCalledOnce();
    expect(screen.getByRole("alert").textContent).toMatch(/failed or expired/);
    expect(screen.getByRole("button", { name: "Connect to GitHub" })).toBeTruthy();
  });

  it("refreshes the account when cancelling a sign-in that may already have succeeded", async () => {
    vi.spyOn(api, "githubSettings").mockResolvedValueOnce(signedOut).mockResolvedValue(connected);
    const ticket = { id: "completed-while-cancelling", ticket: "fixture-ticket" };
    vi.spyOn(api, "startGithubLogin").mockResolvedValue(ticket);
    vi.spyOn(api, "githubLogin").mockResolvedValue({ status: "pending", code: "EXAM-PLE1" });
    const cancel = vi.spyOn(api, "cancelGithubLogin").mockResolvedValue(undefined);
    render(<GitHubSettings />);
    const connect = await screen.findByRole("button", { name: "Connect to GitHub" });
    await act(async () => { fireEvent.click(connect); });
    await act(async () => { fireEvent.click(screen.getByRole("button", { name: "Cancel sign-in" })); });
    expect(cancel).toHaveBeenCalledOnce();
    expect(screen.getByText("Signed in as fixture")).toBeTruthy();
    expect(screen.getByText("GitHub sign-in attempt closed.")).toBeTruthy();
    expect(screen.queryByText("EXAM-PLE1")).toBeNull();
  });
});
