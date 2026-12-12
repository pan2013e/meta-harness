import { cleanup } from "@testing-library/react";
import { afterEach, vi } from "vitest";
import { useInAppNotifications } from "./inAppNotifications";
import { useAppStore } from "./store/useAppStore";
import type { ChatMessage, Session } from "./types/api";

export const testSession: Session = {
  id: "test-chat", title: "Test chat", project_id: null, isolation_mode: "shared_cwd",
  base_branch: null, base_commit_sha: null, integration_branch: null, integration_wt_path: null,
  orchestrator_member: null, confirm_before_dispatch: false, max_hops: 6,
  permission_policy: "require_approval", working_summary: "", created_at: 0, updated_at: 0,
};

export const cachedChatMessage: ChatMessage = {
  id: "cached-chat-message", seq: 1, session_id: "cached-chat", chain_id: "chain", parent_msg_id: null,
  sender_kind: "user", sender_id: "user", recipients: [], kind: "text", content: "Already loaded",
  turn_id: null, metadata: {}, created_at: 0,
};

export function setupAppTest() {
  if (!HTMLDialogElement.prototype.showModal) {
    HTMLDialogElement.prototype.showModal = function () { this.open = true; };
    HTMLDialogElement.prototype.close = function () {
      this.open = false;
      this.dispatchEvent(new Event("close"));
    };
  }

  afterEach(() => {
    cleanup();
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
    vi.useRealTimers();
    useAppStore.setState(useAppStore.getInitialState(), true);
    useInAppNotifications.setState({ items: [] });
    localStorage.clear();
  });
}
