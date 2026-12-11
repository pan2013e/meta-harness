import { expect } from "@playwright/test";
import { openWorkspace, test } from "./fixtures";

test("warns when a sandboxed preview is served from outside the managed checkout", async ({ page, workspace, hasTouch }) => {
  const port = 8010;
  const src = `/port-preview/${port}/fixture/`;
  const checkout = `/tmp/${"a-long-review-checkout-".repeat(6)}branch`;
  await page.route(/\/api\/auth\/status(?:\?|$)/, async (route) => {
    const response = await route.fetch();
    await route.fulfill({ response, json: { ...await response.json(), preview_port_ranges: [{ start: port, end: port }] } });
  });
  await page.route(`**/api/sessions/${workspace.sessionId}?view=chat`, async (route) => {
    const response = await route.fetch();
    const chat = await response.json();
    chat.messages.push({
      id: "demo-link", seq: 10_000, session_id: workspace.sessionId, chain_id: "demo-fixture", parent_msg_id: null,
      sender_kind: "member", sender_id: "claude", recipients: [], kind: "text",
      turn_id: null, content: `[Open demo](http://localhost:${port}/)`, metadata: {}, created_at: Date.now(),
    });
    await route.fulfill({ response, json: chat });
  });
  await page.route(`**/api/sessions/${workspace.sessionId}/ports/${port}/open?**`, async (route) => {
    await route.fulfill({ json: {
      status: "ready", src, expires_at: Date.now() + 60_000,
      provenance: { owner: "outside", member: "claude", checkout, commit: "123456789abcdef123456789abcdef123456789a" },
    } });
  });
  await page.route(`**${src}`, (route) => route.fulfill({ body: "<h1>Demo page</h1>", contentType: "text/html" }));
  await openWorkspace(page, workspace, hasTouch);
  await page.getByRole("link", { name: "Open demo" }).click();
  const owner = page.getByText(/Outside managed checkout/);
  await expect(owner).toContainText("@claude");
  await expect(owner).toContainText(checkout);
  await expect(owner).toContainText("123456789abc");
  await expect(page.getByText("May differ from the integration checkout.")).toBeVisible();
  expect(await owner.evaluate((element) => element.scrollWidth <= element.clientWidth)).toBe(true);
  const frame = page.locator(`iframe[title="Port ${port} preview"]`);
  await expect(frame).toHaveAttribute("sandbox", "allow-scripts allow-forms");
  await expect(frame.contentFrame().getByRole("heading", { name: "Demo page" })).toBeVisible();
});
