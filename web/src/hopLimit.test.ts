import { describe, expect, it } from "vitest";
import { hopLimitLabel, isUnlimitedHops, UNLIMITED_HOPS } from "./hopLimit";

describe("hop limit", () => {
  it("matches the Rust u32::MAX sentinel and labels it", () => {
    expect(UNLIMITED_HOPS).toBe(2 ** 32 - 1);
    expect(isUnlimitedHops(UNLIMITED_HOPS)).toBe(true);
    expect(isUnlimitedHops(32)).toBe(false);
    expect(isUnlimitedHops(undefined)).toBe(false);
    expect(hopLimitLabel(UNLIMITED_HOPS)).toBe("Unlimited");
    expect(hopLimitLabel(12)).toBe("12 hops");
  });
});
