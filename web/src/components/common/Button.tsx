import { LoaderCircle, type LucideIcon } from "lucide-react";
import type { ComponentPropsWithRef, ReactNode } from "react";

import { Tooltip } from "./Tooltip";

type ButtonVariant = "primary" | "secondary" | "ghost" | "danger" | "plain";
type ButtonSize = "sm" | "md" | "lg" | "custom";

const variants: Record<ButtonVariant, string> = {
  primary: "bg-brand text-on-brand hover:bg-brand-hover",
  secondary: "border border-line bg-elevated text-ink hover:bg-hover",
  ghost: "text-ink-soft hover:bg-hover hover:text-ink",
  plain: "",
  danger: "bg-neg-soft text-neg hover:bg-neg hover:text-on-neg",
};

const sizes: Record<ButtonSize, string> = {
  sm: "h-7 px-2 text-xs",
  md: "h-8 px-3 text-sm",
  lg: "h-10 px-4 text-sm",
  custom: "",
};

export interface ButtonProps extends ComponentPropsWithRef<"button"> {
  variant?: ButtonVariant;
  size?: ButtonSize;
  icon?: LucideIcon;
  tooltip?: string;
  loading?: boolean;
  children?: ReactNode;
}

export function Button({
  variant = "secondary", size = variant === "plain" ? "custom" : "md", icon: Icon, loading, children, className = "",
  type = "button", disabled, tooltip, ...props
}: ButtonProps) {
  const button = (
    <button
      {...props}
      type={type}
      disabled={disabled || loading}
      aria-busy={loading || props["aria-busy"]}
      className={`rounded-md focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-brand-ink disabled:cursor-not-allowed
        ${variant === "plain" ? "" : `inline-flex shrink-0 items-center justify-center gap-2 whitespace-nowrap font-medium
          pointer-coarse:min-h-10 pointer-coarse:min-w-10 disabled:opacity-50
          aria-pressed:bg-brand aria-pressed:text-on-brand aria-pressed:border-brand aria-pressed:hover:bg-brand-hover`}
        motion-safe:transition-colors motion-safe:duration-150 motion-safe:ease-out
        ${sizes[size]} ${variants[variant]} ${className}`}
    >
      {(Icon || loading) && (
        <span className={size === "sm" ? "grid size-3.5 place-items-center" : "grid size-4 place-items-center"}>
          {loading ? <LoaderCircle aria-hidden="true" size={14} strokeWidth={1.75} className="motion-safe:animate-spin" />
            : Icon && <Icon aria-hidden="true" size={size === "sm" ? 14 : 16} strokeWidth={1.75} />}
        </span>
      )}
      {children}
    </button>
  );
  return tooltip ? <Tooltip text={tooltip} asChild>{button}</Tooltip> : button;
}
