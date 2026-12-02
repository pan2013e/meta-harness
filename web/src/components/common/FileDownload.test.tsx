import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { DownloadLink, FileDownloadDialog, saveGeneratedFile } from "./FileDownload";

afterEach(() => { cleanup(); vi.restoreAllMocks(); vi.unstubAllGlobals(); });
function installedPhone() {
  const share = vi.fn().mockResolvedValue(undefined);
  vi.stubGlobal("navigator", { userAgent: "iPhone", standalone: true, canShare: () => true, share });
  HTMLDialogElement.prototype.showModal ??= function () { this.setAttribute("open", ""); };
  return share;
}

it("prevents standalone navigation and waits for a fresh tap after the file is ready", async () => {
  const share = installedPhone();
  let complete!: (response: Response) => void;
  vi.stubGlobal("fetch", vi.fn().mockReturnValue(new Promise(resolve => { complete = resolve; })));
  render(<><DownloadLink href="/api/sessions/s/export" download="session.json">Export</DownloadLink><FileDownloadDialog /></>);
  const click = new MouseEvent("click", { bubbles: true, cancelable: true });
  fireEvent(screen.getByRole("link", { name: "Export" }), click);
  expect(click.defaultPrevented).toBe(true);
  expect(screen.getByRole("status").textContent).toContain("Preparing");
  await act(async () => complete(new Response("{}", { headers: { "content-type": "application/json" } })));
  expect(share).not.toHaveBeenCalled();
  fireEvent.click(await screen.findByRole("button", { name: "Share file" }));
  await waitFor(() => expect(screen.queryByRole("button", { name: "Share file" })).toBeNull());
  expect(share.mock.calls[0][0].files[0].name).toBe("session.json");
});

it("offers generated settings files through the same dismissible sheet", async () => {
  installedPhone();
  render(<FileDownloadDialog />);
  await act(async () => { await saveGeneratedFile("settings.json", async () => new Blob(["{}"])); });
  expect(await screen.findByText("settings.json")).toBeTruthy();
  fireEvent.click(screen.getByRole("button", { name: "Close" }));
  expect(screen.queryByText("settings.json")).toBeNull();
});
