import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { api } from "../../api/client";
import type { ScheduledJobSettings } from "../../types/api";
import { initialJobSettings, JobEditor } from "./JobEditor";

beforeEach(() => {
  HTMLDialogElement.prototype.showModal ??= function () { this.open = true; };
});

afterEach(() => { cleanup(); vi.restoreAllMocks(); });

it("previews and submits the same structured schedule with an automatic title", async () => {
  const preview = vi.spyOn(api, "previewJobSchedule").mockImplementation(async schedule => ({
    cron: "0 9 * * MON-FRI",
    description: schedule.descriptor?.frequency === "weekdays" ? "Every weekday at 9:00 AM" : "Every day at 9:00 AM",
    next_runs: ["2026-12-09T09:00:00Z", "2026-12-10T09:00:00Z", "2026-12-11T09:00:00Z"],
    descriptor: schedule.descriptor ?? null,
  }));
  const save = vi.fn<(settings: ScheduledJobSettings) => void>();
  render(<JobEditor initial={initialJobSettings()} editing={false} targets={[]} harnesses={[]}
    saving={false} error="" onCancel={vi.fn()} onSave={save} />);
  fireEvent.change(screen.getByRole("textbox", { name: "What should happen?" }), {
    target: { value: "Review the dependency update\nCheck the tests first" },
  });
  fireEvent.click(screen.getByRole("button", { name: "Weekdays" }));
  expect((screen.getByRole("textbox", { name: "Title" }) as HTMLInputElement).value).toBe("Review the dependency update");
  await screen.findByText(/Every weekday at 9:00 AM/, {}, { timeout: 5000 });
  fireEvent.click(screen.getByRole("button", { name: "Create job" }));
  await waitFor(() => expect(save).toHaveBeenCalledOnce());
  expect(save.mock.calls[0][0].schedule).toEqual(preview.mock.calls.at(-1)?.[0]);
}, 15_000);
