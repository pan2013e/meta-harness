/** Session hop limit meaning "never pause for confirmation". Matches `UNLIMITED_HOPS` in mh-core. */
export const UNLIMITED_HOPS = 4_294_967_295;

export function isUnlimitedHops(hops: number | null | undefined): boolean {
  return hops != null && hops >= UNLIMITED_HOPS;
}

export function hopLimitLabel(hops: number): string {
  return isUnlimitedHops(hops) ? "Unlimited" : `${hops} hops`;
}
