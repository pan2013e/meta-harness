import { api } from "./api/client";
import type { ChatPushPreferences } from "./types/api";

let known: { until: number; preferences: Promise<ChatPushPreferences | null> } | undefined;

export function rememberChatPush(preferences: ChatPushPreferences | null) {
  known = { until: Date.now() + 60_000, preferences: Promise.resolve(preferences) };
}

export async function mobilePushHandlesActivity(
  activity: "approval_required" | "turn_failed" | "turn_completed",
) {
  if (!window.isSecureContext || window.location.protocol !== "https:" ||
      !("PushManager" in window) || !("Notification" in window) || Notification.permission !== "granted") return false;
  if (!known || Date.now() >= known.until) {
    known = {
      until: Date.now() + 60_000,
      preferences: api.jobPushStatus().then(({ chat }) => chat).catch(() => null),
    };
  }
  const preferences = await known.preferences;
  return Boolean(preferences?.[activity === "approval_required" ? "blockers" : activity === "turn_failed" ? "failures" : "replies"]);
}
