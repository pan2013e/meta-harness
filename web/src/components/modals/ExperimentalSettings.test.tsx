import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, expect, it } from "vitest";
import { useExperimentalSettings } from "../../store/useExperimentalSettings";
import { ExperimentalSettings } from "./ExperimentalSettings";

afterEach(() => {
  cleanup();
  useExperimentalSettings.getState().setSketchboardPlans(false);
  useExperimentalSettings.persist.clearStorage();
});

it("starts with plans off and restores the browser preference after rehydration", async () => {
  render(<ExperimentalSettings />);
  const toggle = screen.getByRole<HTMLInputElement>("switch", { name: "Run Sketchboard cards as a plan" });
  expect(toggle.checked).toBe(false);
  fireEvent.click(toggle);
  expect(toggle.checked).toBe(true);
  const saved = localStorage.getItem(useExperimentalSettings.persist.getOptions().name!);
  expect(saved).toBeTruthy();

  useExperimentalSettings.getState().setSketchboardPlans(false);
  localStorage.setItem(useExperimentalSettings.persist.getOptions().name!, saved!);
  await useExperimentalSettings.persist.rehydrate();
  expect(useExperimentalSettings.getState().sketchboardPlans).toBe(true);
});
