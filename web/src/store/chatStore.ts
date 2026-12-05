import { createContext, useContext } from "react";
import { useStore } from "zustand";
import { useAppStore } from "./useAppStore";

export const ChatStoreContext = createContext<typeof useAppStore | null>(null);

export function useChatStoreApi() {
  return useContext(ChatStoreContext) ?? useAppStore;
}

export function useChatStore<T>(selector: (state: ReturnType<typeof useAppStore.getState>) => T): T {
  return useStore(useChatStoreApi(), selector);
}
