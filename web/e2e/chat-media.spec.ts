import { expect } from "@playwright/test";
import { openWorkspace, sendChatMessage, test } from "./fixtures";

const png = Buffer.from("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+XlXcAAAAASUVORK5CYII=", "base64");

test("opens Markdown link actions and previews attached images", async ({ page, workspace, hasTouch }) => {
  await openWorkspace(page, workspace, hasTouch);
  await sendChatMessage(page, "[Example link](https://example.test/page?term=x#heading)", hasTouch);
  const link = page.getByRole("link", { name: "Example link" });
  if (hasTouch) {
    await link.dispatchEvent("pointerdown", { pointerType: "touch", pointerId: 1, isPrimary: true, clientX: 100, clientY: 300 });
  } else await link.click({ button: "right" });
  const menu = page.getByRole("menu", { name: "Link actions" });
  await expect(menu.getByRole("menuitem", { name: "Copy link address" })).toBeVisible();
  await expect(menu.getByRole("menuitem", { name: "Open link" })).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(menu).toBeHidden();

  if (!hasTouch) {
    await link.evaluate(element => {
      const selection = window.getSelection()!;
      const range = document.createRange();
      range.selectNodeContents(element);
      selection.removeAllRanges();
      selection.addRange(range);
    });
    await link.click({ button: "right" });
    const textMenu = page.getByRole("menu", { name: "Message actions" });
    await expect(textMenu.getByRole("menuitem", { name: "Quote in composer" })).toBeVisible();
    await page.keyboard.press("Escape");
  }

  await page.locator('input[type="file"]').first().setInputFiles([
    { name: "first.png", mimeType: "image/png", buffer: png },
    { name: "second.png", mimeType: "image/png", buffer: png },
  ]);
  const opener = page.getByRole("button", { name: "View image: first.png" });
  await opener.click();
  const viewer = page.getByRole("dialog", { name: "Image viewer" });
  await expect(viewer).toBeVisible();
  if (hasTouch) {
    await page.setViewportSize({ width: 393, height: 839 });
    const close = viewer.getByRole("button", { name: "Close image viewer" });
    const toolbar = viewer.getByRole("toolbar", { name: "Image controls" });
    const zoom = toolbar.getByRole("button", { name: "Zoom out" });
    const open = toolbar.getByRole("button", { name: "Open image in new tab" });
    await expect.poll(async () => {
      const [closeBox, zoomBox, openBox] = await Promise.all([
        close.boundingBox(), zoom.boundingBox(), open.boundingBox(),
      ]);
      return !!closeBox && !!zoomBox && !!openBox &&
        closeBox.width >= 44 && closeBox.height >= 44 &&
        closeBox.y + closeBox.height <= zoomBox.y &&
        Math.abs(zoomBox.y - openBox.y) <= 1;
    }).toBe(true);
  }
  await expect(viewer.getByText("1 / 2", { exact: true })).toBeVisible();
  await viewer.getByRole("button", { name: "Zoom in" }).click();
  await expect(viewer.getByRole("button", { name: /^\d+%$/ })).not.toHaveText("100%");
  await viewer.getByRole("button", { name: "Next image" }).click();
  await expect(viewer.getByText("2 / 2", { exact: true })).toBeVisible();
  const download = viewer.getByRole("button", { name: "Download image" });
  await expect(download).toBeVisible();
  if (!hasTouch) {
    const [file] = await Promise.all([page.waitForEvent("download"), download.click()]);
    expect(file.suggestedFilename()).toBe("second.png");
  }
  await page.keyboard.press("ArrowLeft");
  await expect(viewer.getByText("1 / 2", { exact: true })).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(viewer).toBeHidden();
  await expect(opener).toBeFocused();
  await page.getByRole("button", { name: "Send", exact: true }).click();
  await page.getByRole("button", { name: "View image: Attached image 1" }).click();
  await expect(viewer.getByText("1 / 2", { exact: true })).toBeVisible();
});
