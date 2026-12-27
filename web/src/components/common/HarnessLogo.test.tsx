import { render } from "@testing-library/react";
import { expect, it } from "vitest";
import { HarnessAvatar } from "./Badges";

it.each(["claude", "codex", "antigravity", "gemini"])("uses the %s mark for a renamed member", adapterId => {
  const { container } = render(<HarnessAvatar handle="reviewer" adapterId={adapterId} />);
  const logo = container.querySelector("svg");
  expect(logo?.dataset.harness).toBe(adapterId);
  expect(logo?.getAttribute("viewBox")).toBe("0 0 24 24");
  if (adapterId === "claude" || adapterId === "codex") {
    expect(logo?.querySelector("path")?.getAttribute("fill")).toBe(adapterId === "claude" ? "#D97757" : "#10A37F");
  }
  expect(logo?.querySelector("path")?.getAttribute("d")).toBeTruthy();
});

it("infers known handles only when the adapter is absent", () => {
  const { container, rerender } = render(<HarnessAvatar handle="@claude-reviewer" />);
  expect(container.querySelector("svg")?.dataset.harness).toBe("claude");
  rerender(<HarnessAvatar handle="@claude-reviewer" adapterId="custom" />);
  expect(container.querySelector("svg")).toBeNull();
  expect(container.textContent).toBe("CL");
  rerender(<HarnessAvatar handle="@marin" />);
  expect(container.textContent).toBe("MA");
});

it.each(["gemini", "antigravity"])("keeps %s color definitions local to each avatar", adapterId => {
  const { container } = render(<>{["a", "b"].map(handle =>
    <HarnessAvatar key={handle} handle={handle} adapterId={adapterId} />)}</>);
  const ids = Array.from(container.querySelectorAll("[id]"), el => el.id);
  expect(ids.length).toBeGreaterThan(1);
  expect(new Set(ids).size).toBe(ids.length);
  for (const svg of container.querySelectorAll("svg")) {
    const references = [...svg.innerHTML.matchAll(/url\(#([^)]+)\)/g)];
    expect(references.length).toBeGreaterThan(0);
    for (const [, id] of references) expect(svg.querySelector(`[id="${id}"]`)).toBeTruthy();
  }
});
