/// <reference types="node" />
// @vitest-environment node
import { expect, it } from "vitest";
import { readFileSync } from "node:fs";

const css = readFileSync(new URL("./index.css", import.meta.url), "utf8");

function luminance(rgb: number[]) {
  return rgb.reduce((sum, byte, i) => {
    const c = byte / 255;
    const linear = c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4;
    return sum + linear * [0.2126, 0.7152, 0.0722][i];
  }, 0);
}

it.each(["obsidian", "daylight", "tokyo-night", "catppuccin"])("%s text tokens meet AA contrast", theme => {
  const block = css.split(`[data-theme="${theme}"] {`)[1].split("}")[0];
  const colors = Object.fromEntries([...block.matchAll(/--mh-([\w-]+): ([^;]+);/g)].map(([, key, value]) => [key, value]));
  const rgb = (key: string) => colors[key].slice(1).match(/../g)!.map(pair => parseInt(pair, 16));
  const check = (text: string, surface: string, tint?: string) => {
    const bg = rgb(surface);
    if (tint) {
      const rgba = colors[tint].slice(5, -1).split(",").map(Number);
      bg.forEach((channel, i) => { bg[i] = channel * (1 - rgba[3]) + rgba[i] * rgba[3]; });
    }
    const a = luminance(rgb(text)) + 0.05;
    const b = luminance(bg) + 0.05;
    expect.soft(Math.max(a / b, b / a), `${text} on ${surface} ${tint ?? ""}`).toBeGreaterThanOrEqual(4.5);
  };
  for (const surface of ["app", "panel", "inset", "elevated", "hover"]) {
    for (const text of ["ink", "ink-soft", "ink-muted", "brand-ink", "pos", "warn", "neg", "skill"]) check(text, surface);
    // Shared pressed controls use brand ink over this translucent fill.
    check("brand-ink", surface, "brand-soft");
    for (const tone of ["pos", "warn", "neg", "skill"]) {
      check(tone, surface, tone + "-soft");
    }
  }
  check("on-brand", "brand");
  check("on-brand", "brand-hover");
  check("on-neg", "neg");
});
