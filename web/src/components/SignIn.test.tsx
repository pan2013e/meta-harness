import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import * as client from "../api/client";
import { setupAppTest } from "../appTestFixtures";
import { useAppStore } from "../store/useAppStore";
import { SignIn } from "./SignIn";

setupAppTest();
const original = location.href;
afterEach(() => window.history.replaceState({}, "", original));

it("removes recovery material before contacting the Hub and waits for explicit registration and sign-in", async () => {
  const code = "ab".repeat(24);
  window.history.replaceState({}, "", "/?layout=wide#recover=" + code);
  vi.spyOn(client, "supportsPasskeys").mockReturnValue(true);
  vi.spyOn(client.api, "authStatus").mockImplementation(async () => {
    expect(location.hash).toBe("");
    expect(location.search).toBe("?layout=wide");
    return { required: true, authenticated: false, remote: true, passkey_only: true };
  });
  const pair = vi.spyOn(client.api, "createAuthSession");
  const login = vi.spyOn(client.api, "loginWithPasskey").mockResolvedValue(undefined);
  const register = vi.spyOn(client.api, "registerPasskey").mockResolvedValue(undefined);
  const connected = vi.fn().mockResolvedValue(undefined);
  await useAppStore.getState().init();
  render(<SignIn remote onConnected={connected} />);
  expect(location.hash).toBe("");
  expect(document.body.textContent).not.toContain(code);
  expect(localStorage.getItem("recover")).toBeNull();
  expect(register).not.toHaveBeenCalled();
  expect(screen.queryByLabelText("Remote access token")).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: "Register replacement passkey" }));
  const signIn = await screen.findByRole("button", { name: "Sign in with a passkey" });
  expect(register).toHaveBeenCalledExactlyOnceWith(undefined, { recoveryCode: code });
  expect(login).not.toHaveBeenCalled();
  expect(connected).not.toHaveBeenCalled();
  expect(pair).not.toHaveBeenCalled();
  expect(screen.queryByLabelText("Remote access token")).toBeNull();
  fireEvent.click(signIn);
  await waitFor(() => expect(connected).toHaveBeenCalledOnce());
  expect(login).toHaveBeenCalledOnce();
});

it("never falls back to pairing when the locked Hub needs another browser", async () => {
  vi.spyOn(client, "supportsPasskeys").mockReturnValue(false);
  vi.spyOn(client.api, "authStatus").mockResolvedValue({
    required: true, authenticated: false, remote: true, passkey_only: true,
  });
  await useAppStore.getState().init();
  render(<SignIn remote onConnected={vi.fn()} />);
  expect(screen.getByRole("alert").textContent).toMatch(/browser.*passkeys/i);
  expect(screen.queryByRole("button", { name: "Connect" })).toBeNull();
  expect(screen.queryByLabelText("Remote access token")).toBeNull();
});
