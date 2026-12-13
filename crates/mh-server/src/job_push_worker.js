const jobTitles = {
  test: "Meta-Harness mobile push test",
  needs_review: "Scheduled job ready for review",
  needs_approval: "Scheduled job needs approval",
  failed: "Scheduled job failed",
  skipped: "Scheduled job skipped",
};
const chatTitles = {
  blocker: "A chat needs your attention",
  failed: "Chat work failed",
  ready: "Chat changes ready for review",
  reply: "Chat reply finished",
  catch_up: "Chat work needs your attention",
};
const has = (table, key) => Object.prototype.hasOwnProperty.call(table, key);
const chatNotice = data => has(chatTitles, data?.chat_alert) && /^[a-f0-9]{32}$/.test(data.notice_id ?? "");

self.addEventListener("push", event => {
  try {
    const data = event.data?.json();
    if (!data || (!chatNotice(data) && !has(jobTitles, data.kind))) return;
    const chat = chatNotice(data);
    const reply = chat && data.chat_alert === "reply";
    const notificationActions = [{ action: "dismiss", title: "Dismiss" }];
    if (!reply) notificationActions.push({ action: "snooze", title: "Snooze 1h" });
    const actions = data.kind !== "test" && self.Notification?.maxActions > 0
      ? notificationActions.slice(0, self.Notification.maxActions)
      : [];
    const chatTag = reply && /^[a-f0-9]{32}$/.test(data.reply_tag ?? "")
      ? `chat-reply-${data.reply_tag}`
      : `chat-${data.notice_id}`;
    event.waitUntil(self.registration.showNotification(chat ? chatTitles[data.chat_alert] : jobTitles[data.kind], {
      data,
      tag: chat ? chatTag : `scheduled-${data.job_id}-${data.kind}`,
      actions,
    }));
  } catch {
    // Ignore malformed envelopes.
  }
});

async function openWorkspace(url) {
  const windows = await clients.matchAll({ type: "window", includeUncontrolled: true });
  for (const window of windows) {
    if (new URL(window.url).origin !== url.origin) continue;
    try {
      const target = await window.navigate(url.href);
      if (target) return target.focus();
    } catch {
      // A closing or unready window can be replaced.
    }
  }
  return clients.openWindow(url.href);
}

self.addEventListener("notificationclick", event => {
  event.notification.close();
  const data = event.notification.data;
  if (event.action === "dismiss" || !data) return;
  const workspace = new URL("/", self.location.origin);
  const chat = chatNotice(data);
  if (chat) {
    workspace.searchParams.set("chat_alert", data.notice_id);
  } else if (has(jobTitles, data.kind) && data.kind !== "test") {
    workspace.searchParams.set("job_alert", data.kind);
    if (data.job_id) workspace.searchParams.set("job_id", data.job_id);
    if (data.project_id) workspace.searchParams.set("job_project", data.project_id);
    if (data.session_id) workspace.searchParams.set("job_session", data.session_id);
    if (data.permission_request_id) workspace.searchParams.set("job_permission", data.permission_request_id);
  } else if (data.kind !== "test") {
    return;
  }
  if (event.action === "snooze" && (!chat || data.chat_alert !== "reply")) {
    const path = chat ? `/api/chat-push/notices/${data.notice_id}/snooze` : "/api/job-push/snooze";
    event.waitUntil(fetch(path, {
      method: "POST", credentials: "same-origin",
      ...(chat ? {} : { headers: { "content-type": "application/json" }, body: JSON.stringify(data) }),
    }).then(reply => {
      if (!reply.ok) return openWorkspace(workspace);
    }).catch(() => openWorkspace(workspace)));
  } else {
    event.waitUntil(openWorkspace(workspace));
  }
});
