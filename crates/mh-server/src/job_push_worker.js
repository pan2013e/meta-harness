const titles = {
  test: "Meta-Harness mobile push test",
  needs_review: "Scheduled job ready for review",
  needs_approval: "Scheduled job needs approval",
  failed: "Scheduled job failed",
  skipped: "Scheduled job skipped",
};

self.addEventListener("push", event => {
  try {
    const data = event.data?.json();
    if (!data || !Object.hasOwn(titles, data.kind)) return;
    event.waitUntil(self.registration.showNotification(titles[data.kind], {
      data,
      tag: `scheduled-${data.job_id}-${data.kind}`,
      actions: data.kind === "test" ? [] : [{ action: "dismiss", title: "Dismiss" }, { action: "snooze", title: "Snooze 1h" }],
    }));
  } catch {
    // Ignore malformed envelopes.
  }
});

self.addEventListener("notificationclick", event => {
  event.notification.close();
  const data = event.notification.data;
  if (event.action === "dismiss" || !data) return;
  const workspace = new URL("/", self.location.origin);
  if (data.project_id) workspace.searchParams.set("job_project", data.project_id);
  if (data.session_id) workspace.searchParams.set("job_session", data.session_id);
  if (data.permission_request_id) workspace.searchParams.set("job_permission", data.permission_request_id);
  if (event.action === "snooze") {
    event.waitUntil(fetch("/api/job-push/snooze", {
      method: "POST", credentials: "same-origin", headers: { "content-type": "application/json" },
      body: JSON.stringify(data),
    }).then(reply => {
      if (!reply.ok) return clients.openWindow(workspace.href);
    }).catch(() => clients.openWindow(workspace.href)));
  } else {
    event.waitUntil(clients.openWindow(workspace.href));
  }
});
