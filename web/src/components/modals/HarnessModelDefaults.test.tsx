import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import type { AdapterModelCatalog } from "../../types/api";
import { HarnessModelDefaults } from "./HarnessModelDefaults";

afterEach(cleanup);

it("offers a retry for built-in choices and displays the live default after discovery", () => {
  const onRetry = vi.fn();
  const catalog: AdapterModelCatalog = {
    adapter_id: "claude", live_catalog: false, default_context_window: 200_000,
    efforts: [], models: [{ value: "opus", label: "Claude Opus" }],
  };
  const props = { name: "Claude Code", saving: false, loading: false, retrying: false, onRetry, onChange: vi.fn() };
  const { rerender } = render(<HarnessModelDefaults {...props} catalog={catalog} />);
  expect(screen.getByRole("combobox", { name: "Claude Code default model" }).textContent).toBe("Harness default");
  expect(screen.getByText(/showing built-in models/i)).toBeDefined();
  fireEvent.click(screen.getByRole("button", { name: "Retry" }));
  expect(onRetry).toHaveBeenCalledTimes(1);

  rerender(<HarnessModelDefaults {...props} catalog={{ ...catalog, live_catalog: true, default_model_label: "Opus 5.5" }} />);
  expect(screen.getByRole("combobox", { name: "Claude Code default model" }).textContent).toBe("Harness default · Opus 5.5");
  expect(screen.queryByRole("button", { name: "Retry" })).toBeNull();
});
