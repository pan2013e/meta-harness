import { expect, it } from "vitest";
import { appearancePlatform } from "./platformAppearance";

it.each([
  ["windows", "Windows NT 10.0; Win64; x64", "Win32", 0],
  ["macos", "Macintosh; Intel Mac OS X 10_15_7", "MacIntel", 0],
  ["linux", "X11; Linux x86_64", "Linux x86_64", 0],
  ["ios", "iPhone; CPU iPhone OS 18_0 like Mac OS X", "iPhone", 5],
  ["ios", "Macintosh; Intel Mac OS X 10_15_7", "MacIntel", 5],
  ["android", "Linux; Android 15; Pixel 7", "Linux armv8l", 5],
  [undefined, "Unknown browser", "Unknown", 0],
] as const)("selects %s for %s", (expected, userAgent, platform, maxTouchPoints) => {
  expect(appearancePlatform({ userAgent, platform, maxTouchPoints })).toBe(expected);
});

it("recognizes Android from client hints in desktop browser mode", () => {
  expect(appearancePlatform({ userAgent: "X11; Linux x86_64", platform: "Linux x86_64", maxTouchPoints: 5,
    userAgentData: { platform: "Android" } })).toBe("android");
});
