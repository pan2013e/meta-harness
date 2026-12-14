import { expect, type Locator, type Page } from "@playwright/test";
import { clickWorkspaceAction, openWorkspace, test } from "./fixtures";

const viewport = { width: 390, height: 844 };
const topInset = 59;
const bottomInset = 34;
const bottomEdge = viewport.height - bottomInset;

async function sampleInsets(page: Page, columns = [40, 360]) {
  const screenshot = await page.screenshot({ animations: "disabled", scale: "css" });
  return page.evaluate(async ({ png, rows, columns }) => {
    const image = new Image();
    image.src = `data:image/png;base64,${png}`;
    await image.decode();
    const canvas = document.createElement("canvas");
    canvas.width = image.width;
    canvas.height = image.height;
    const context = canvas.getContext("2d")!;
    context.drawImage(image, 0, 0);
    return columns.map(x => ({ x, colors: rows.map(y => Array.from(context.getImageData(x, y, 1, 1).data)) }));
  }, { png: screenshot.toString("base64"), columns, rows: [topInset - 4, topInset + 4, bottomEdge - 3, bottomEdge + 3] });
}

function colorDistance(left: number[], right: number[]) {
  return Math.max(...left.map((value, index) => Math.abs(value - right[index])));
}

function expectContinuousEdges(pixels: Awaited<ReturnType<typeof sampleInsets>>, surface: string) {
  for (const { x, colors: [top, header, footer, bottom] } of pixels) {
    expect(colorDistance(top, header), `${surface} top edge at x=${x}: ${top} / ${header}`).toBeLessThanOrEqual(2);
    expect(colorDistance(footer, bottom), `${surface} bottom edge at x=${x}: ${footer} / ${bottom}`).toBeLessThanOrEqual(2);
  }
}

function inspectTopSurface(locator: Locator, column?: number) {
  return locator.evaluate((element, x) => {
    const style = getComputedStyle(element);
    const { y, width, height } = element.getBoundingClientRect();
    const context = document.createElement("canvas").getContext("2d")!;
    context.fillStyle = style.backgroundColor;
    context.fillRect(0, 0, 1, 1);
    const alpha = context.getImageData(0, 0, 1, 1).data[3];
    let blurred = false;
    for (let node: Element | null = element; node; node = node.parentElement) {
      const backdrop = getComputedStyle(node).backdropFilter;
      blurred ||= backdrop !== "none" && backdrop !== "";
    }
    return {
      position: style.position,
      top: style.top,
      y,
      width,
      height,
      alpha,
      blurred,
      containsHit: element.contains(document.elementFromPoint(x ?? innerWidth / 2, 4)),
    };
  }, column);
}

async function expectOpaqueTopSurface(locator: Locator, position: "sticky" | "fixed") {
  const surface = await inspectTopSurface(locator);
  expect(surface).toMatchObject({ position, top: "0px", y: 0, alpha: 255, blurred: false, containsHit: true });
  expect(surface.width).toBeGreaterThanOrEqual(viewport.width * 0.9);
  expect(surface.height).toBeGreaterThan(10);
}

test.use({ viewport, reducedMotion: "reduce" });

test("paints an opaque top edge when the live connection is unavailable", async ({ page, workspace, hasTouch }) => {
  await page.addInitScript(() => Object.defineProperty(navigator, "onLine", { get: () => false }));
  await openWorkspace(page, workspace, hasTouch);
  const banner = page.getByRole("status", { name: "Live connection" });
  await expect(banner.getByText("Live updates disconnected.")).toBeVisible();
  const headerColor = await page.getByRole("banner").evaluate(element => getComputedStyle(element).backgroundColor);
  const status = page.locator(".workspace-status");
  await expectOpaqueTopSurface(status, "sticky");
  await expect(banner).toHaveCSS("background-color", headerColor);

  await page.addStyleTag({ content: `:root { --mh-safe-area-top: ${topInset}px; }` });
  await expectOpaqueTopSurface(status, "sticky");
  await expect(status).toHaveCSS("background-color", headerColor);
  expect((await banner.boundingBox())?.y).toBe(topInset);
  for (const { x, colors: [top, header] } of await sampleInsets(page)) {
    expect(colorDistance(top, header), `Connection banner top edge at x=${x}`).toBeLessThanOrEqual(2);
  }
});

for (const theme of ["obsidian", "tokyo-night", "catppuccin", "daylight"]) {
  test(`paints through the iPhone safe areas in ${theme}`, async ({ page, workspace, hasTouch }) => {
    await page.addInitScript(value => localStorage.setItem("mh_theme", value), theme);
    await openWorkspace(page, workspace, hasTouch);
    await page.addStyleTag({ content: `:root { --mh-safe-area-top: ${topInset}px; --mh-safe-area-bottom: ${bottomInset}px; }` });
    await expect(page.getByRole("textbox", { name: "Message group chat" })).toBeVisible();
    await expect(page.getByRole("status", { name: "Workspace startup" })).toHaveCount(0);
    await expect(page.getByRole("status", { name: "Live connection" })).toHaveCount(0);
    await expect(page.locator('meta[name="apple-mobile-web-app-status-bar-style"]')).toHaveCount(0);
    await expectOpaqueTopSurface(page.getByRole("banner"), "sticky");
    const resting = await sampleInsets(page);

    await page.getByRole("button", { name: "Toggle sidebar" }).click();
    const drawer = page.getByRole("complementary", { name: "Workspace navigation" });
    await expect(drawer).toBeVisible();
    expect(await inspectTopSurface(drawer)).toMatchObject({ y: 0, alpha: 255, blurred: false, containsHit: true });
    const scrim = page.getByRole("button", { name: "Dismiss sidebar" });
    await expect(scrim).toBeEmpty();
    expect(await scrim.locator(":scope > *").count()).toBe(0);
    const dim = await inspectTopSurface(scrim, 360);
    expect(dim).toMatchObject({ position: "fixed", top: "0px", y: 0, ...viewport, blurred: false, containsHit: true });
    expect(dim.alpha).toBeGreaterThan(0);
    expect(dim.alpha).toBeLessThan(255);
    const open = await sampleInsets(page);
    expectContinuousEdges(open, "Drawer and scrim");
    expect(colorDistance(open[0].colors[0], resting[0].colors[0]), "Drawer uses the workspace header color").toBeLessThanOrEqual(2);
    // Both edges on the scrim side must darken, including on the dark themes.
    for (const row of [0, 3]) expect(colorDistance(open[1].colors[row], resting[1].colors[row])).toBeGreaterThan(4);
    expectContinuousEdges(resting, "Workspace");

    await drawer.getByRole("button", { name: "Close sidebar" }).click();
    await clickWorkspaceAction(page, "Settings", hasTouch);
    const settings = page.getByRole("dialog", { name: "Settings", exact: true });
    await expect(settings).toBeVisible();
    await expectOpaqueTopSurface(settings, "fixed");
    expectContinuousEdges(await sampleInsets(page), "Settings");
    await settings.getByRole("button", { name: "Appearance", exact: true }).click();
    // Use the page gutters so scrolling cards and the scrollbar cannot cover the background samples.
    expectContinuousEdges(await sampleInsets(page, [4, 373]), "Settings detail");
    await settings.getByRole("button", { name: "Close settings" }).click();

    await clickWorkspaceAction(page, "Inbox", hasTouch);
    const inbox = page.getByRole("dialog", { name: "Inbox", exact: true });
    await expect(inbox).toBeVisible();
    expectContinuousEdges(await sampleInsets(page), "Inbox");
    await inbox.getByRole("button", { name: "Close Inbox" }).click();

    await clickWorkspaceAction(page, "Memory", hasTouch);
    await expect(page.getByRole("dialog", { name: "Project memory" })).toBeVisible();
    expectContinuousEdges(await sampleInsets(page), "Project Memory sheet");
  });
}

test("pads drawer controls while keeping the landscape left edge covered", async ({ page, workspace, hasTouch }) => {
  await openWorkspace(page, workspace, hasTouch);
  await page.setViewportSize({ width: 844, height: 390 });
  await page.addStyleTag({ content: ":root { --mh-safe-area-left: 47px; --mh-safe-area-right: 47px; }" });
  await page.getByRole("button", { name: "Toggle sidebar" }).click();
  const drawer = page.getByRole("complementary", { name: "Workspace navigation" });
  await expect(drawer).toHaveCSS("padding-left", "47px");
  expect((await drawer.boundingBox())?.x).toBe(0);
  expect(await page.getByRole("button", { name: "Dismiss sidebar" }).boundingBox())
    .toMatchObject({ x: 0, y: 0, width: 844, height: 390 });
  await page.touchscreen.tap(838, 100);
  await expect(drawer).toBeHidden();
});
