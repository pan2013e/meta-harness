import type { ReactNode } from "react";

export type BadgeTone = "neutral" | "brand" | "pos" | "warn" | "neg" | "info";

const tones: Record<BadgeTone, string> = {
  neutral: "bg-inset text-ink-soft",
  brand: "bg-brand-soft text-brand-ink",
  pos: "bg-pos-soft text-pos",
  warn: "bg-warn-soft text-warn",
  neg: "bg-neg-soft text-neg",
  info: "bg-skill-soft text-skill",
};

export function Badge({ children, tone = "neutral", size = "sm" }: {
  children: ReactNode;
  tone?: BadgeTone;
  size?: "sm" | "md";
}) {
  return (
    <span className={`inline-flex shrink-0 items-center whitespace-nowrap rounded-full px-2 py-0.5
      font-medium ${size === "sm" ? "text-2xs" : "text-xs"} ${tones[tone]}`}>
      {children}
    </span>
  );
}
