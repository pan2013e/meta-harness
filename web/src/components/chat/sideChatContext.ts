import { createContext } from "react";
import type { SessionMember } from "../../types/api";

export interface SideChatAgentControl {
  choices: SessionMember[];
  currentHandle?: string;
  switching: boolean;
  disabled: boolean;
  onSwitch: (handle: string) => Promise<void>;
}

export const SideChatAgentContext = createContext<SideChatAgentControl | null>(null);
