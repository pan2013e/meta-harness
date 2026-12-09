import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, expect, it } from "vitest";
import { InputContextMenu } from "./InputContextMenu";
import { linkMenuItems } from "./LinkContextMenu";

afterEach(cleanup);

it.each([
  [undefined, ["Open link", "Copy link address", "Copy link text"]],
  ["file", ["Open file", "Copy path", "Copy link text"]],
  ["sketchboard", ["Open Sketchboard", "Copy link"]],
  ["preview", ["Open preview", "Open in new tab", "Copy URL"]],
])("has the expected actions for %s links", (kind, labels) => {
  const link = document.createElement("a");
  link.href = "https://example.test/page?term=x#heading";
  if (kind) link.dataset.linkKind = kind;
  expect(linkMenuItems(link).map(item => item.label)).toEqual(labels);
});

it("leaves the browser menu available on an unmanaged link", () => {
  render(<><InputContextMenu /><a href="https://example.test/">External help</a><span>Surface</span></>);
  expect(fireEvent.contextMenu(screen.getByRole("link", { name: "External help" }))).toBe(true);
  expect(fireEvent.contextMenu(screen.getByText("Surface"))).toBe(false);
});
