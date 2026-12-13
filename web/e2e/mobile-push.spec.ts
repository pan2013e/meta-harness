import { readFile } from "node:fs/promises";
import { runInNewContext } from "node:vm";
import { expect } from "@playwright/test";
import { test } from "./fixtures";

const noticeId = "0123456789abcdef0123456789abcdef";

test("keeps worker previews private and supports both running and closed Home Screen apps", async () => {
  const worker = await readFile(new URL("../../crates/mh-server/src/job_push_worker.js", import.meta.url), "utf8");
  const listeners = new Map<string, (event: Record<string, unknown>) => void>();
  const shown: { title: string; options: Record<string, unknown> }[] = [];
  const navigation: string[] = [];
  const posts: string[] = [];
  let running = true;
  let focused = false;
  const notification = { maxActions: 0 };
  runInNewContext(worker, {
    self: {
      Notification: notification, location: { origin: "https://workspace.example" },
      addEventListener: (type: string, fn: (event: Record<string, unknown>) => void) => listeners.set(type, fn),
      registration: { showNotification: async (title: string, options: Record<string, unknown>) => { shown.push({ title, options }); } },
    },
    clients: {
      matchAll: async () => running ? [{
        url: "https://workspace.example/",
        navigate: async (url: string) => {
          navigation.push(url);
          return { focus: async () => { focused = true; } };
        },
      }] : [],
      openWindow: async (url: string) => { navigation.push(url); },
    },
    fetch: async (path: string) => { posts.push(path); return { ok: true }; },
    URL,
  });
  const raise = async (type: string, event: Record<string, unknown>) => {
    const promises: Promise<unknown>[] = [];
    listeners.get(type)!({ ...event, waitUntil: (promise: Promise<unknown>) => promises.push(promise) });
    await Promise.all(promises);
  };
  const data = { chat_alert: "blocker", notice_id: noticeId };
  await raise("push", { data: { json: () => data } });
  expect(shown[0].title).toBe("A chat needs your attention");
  expect(shown[0].options.actions).toEqual([]);
  expect(JSON.stringify(shown[0])).not.toContain("project");
  await raise("notificationclick", { notification: { close() {}, data } });
  expect(focused).toBe(true);
  expect(navigation).toEqual(["https://workspace.example/?chat_alert=" + noticeId]);
  running = false;
  await raise("notificationclick", { notification: { close() {}, data } });
  expect(navigation).toHaveLength(2);
  expect(posts).toHaveLength(0);

  notification.maxActions = 2;
  await raise("push", { data: { json: () => data } });
  expect(shown[1].options.actions).toHaveLength(2);
  await raise("notificationclick", { action: "snooze", notification: { close() {}, data } });
  expect(posts).toEqual(["/api/chat-push/notices/" + noticeId + "/snooze"]);
  expect(navigation).toHaveLength(2);

  const reply_tag = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
  for (const notice_id of [noticeId, "fedcba9876543210fedcba9876543210"]) {
    await raise("push", { data: { json: () => ({ chat_alert: "reply", notice_id, reply_tag }) } });
  }
  expect(shown[2].options.tag).toBe("chat-reply-" + reply_tag);
  expect(shown[3].options.tag).toBe(shown[2].options.tag);
  expect(shown[3].options.actions).toEqual([{ action: "dismiss", title: "Dismiss" }]);
  await raise("push", { data: { json: () => ({ chat_alert: "reply", notice_id: noticeId, reply_tag: "malformed" }) } });
  expect(shown[4].options.tag).toBe("chat-" + noticeId);
});

test("revalidates an alert and opens the exact chat message without acting on it", async ({ page, request, workspace }) => {
  const { session } = await (await request.get(`/api/sessions/${workspace.sessionId}`)).json();
  await expect(await request.post(`/api/sessions/${workspace.sessionId}/messages`, {
    data: { content: "@codex [MOCK:ASK_USER]" },
  })).toBeOK();
  const recent = async () => (await (await request.get(`/api/sessions/${workspace.sessionId}/messages`)).json()).messages as { id: string; seq: number; kind: string; metadata: Record<string, unknown> }[];
  await expect.poll(async () => (await recent()).some(row => row.kind === "user_question")).toBe(true);
  const question = (await recent()).find(row => row.kind === "user_question")!;
  // Simulate the authenticated Docker client and its received opaque alert
  // without enrolling a real browser in a provider or sending any push.
  await page.route("**/api/auth/status**", async route => {
    const response = await route.fetch();
    await route.fulfill({ response, json: { ...await response.json(), remote: true } });
  });
  let resolves = 0;
  await page.route("**/api/chat-push/notices/" + noticeId, async route => {
    resolves++;
    await route.fulfill({ json: { kind: "blocker", session_id: session.id, project_id: session.project_id,
      title: session.title, request_id: question.id, message: { id: question.id, seq: question.seq } } });
  });
  await page.goto("/?chat_alert=" + noticeId);
  const alert = page.getByRole("dialog", { name: "Mobile alert" });
  await expect(alert.getByRole("heading", { name: "Chat needs attention" })).toBeVisible();
  await alert.getByRole("button", { name: "Open", exact: true }).click();
  await expect(page.getByText("Which strategy should I use?")).toBeVisible();
  expect(resolves).toBe(2);
  expect((await recent()).find(row => row.id === question.id)?.metadata.question_state).toBe("pending");
});
