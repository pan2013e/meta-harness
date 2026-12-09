import { create } from "zustand";
import { persist } from "zustand/middleware";

interface ExperimentalSettings {
  sketchboardPlans: boolean;
  setSketchboardPlans: (sketchboardPlans: boolean) => void;
}

export const useExperimentalSettings = create<ExperimentalSettings>()(
  persist(
    (set) => ({
      sketchboardPlans: false,
      setSketchboardPlans: (sketchboardPlans) => set({ sketchboardPlans }),
    }),
    { name: "mh_experimental", partialize: ({ sketchboardPlans }) => ({ sketchboardPlans }) },
  ),
);
