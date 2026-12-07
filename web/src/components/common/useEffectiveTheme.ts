import { useSyncExternalStore } from "react";
import { effectiveTheme, useAppStore } from "../../store/useAppStore";

function subscribe(listener: () => void) {
  const preference = window.matchMedia?.("(prefers-color-scheme: dark)");
  preference?.addEventListener?.("change", listener);
  return () => preference?.removeEventListener?.("change", listener);
}

export function useEffectiveTheme() {
  const theme = useAppStore((state) => state.theme);
  const systemDarkTheme = useAppStore((state) => state.systemDarkTheme);
  return useSyncExternalStore(subscribe, () => effectiveTheme(theme, systemDarkTheme),
    () => theme === "system" ? systemDarkTheme : theme);
}
