import { cleanup, render, screen } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { useAppStore } from "../../store/useAppStore";
import { NotificationSettings } from "./NotificationSettings";

const original = useAppStore.getState().notificationPreferences;
afterEach(() => { cleanup(); vi.unstubAllGlobals(); useAppStore.setState({ notificationPreferences: original }); });

it("keeps saved event choices visible and disables them when browser alerts are off", () => {
  vi.stubGlobal("Notification", { permission: "granted" });
  useAppStore.setState({ notificationPreferences: { enabled: false, approval_requests: true, turn_completions: false } });
  render(<NotificationSettings />);
  const approval = screen.getByRole("switch", { name: "Approval requests" }) as HTMLInputElement;
  expect(approval.checked).toBe(true);
  expect(approval.disabled).toBe(true);
});
