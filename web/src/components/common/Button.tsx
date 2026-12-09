import { LoaderCircle, type LucideIcon } from "lucide-react";
import type { ComponentPropsWithRef, ReactNode } from "react";

type ButtonVariant = "primary" | "secondary" | "ghost" | "danger";
type ButtonSize = "sm" | "md" | "lg";

const variants: Record<ButtonVariant, string> = {
  primary: "bg-brand text-on-brand hover:bg-brand-hover",
  secondary: "border border-line bg-elevated text-ink hover:bg-hover",
  ghost: "text-ink-soft hover:bg-hover hover:text-ink",
  danger: "bg-neg-soft text-neg hover:bg-neg hover:text-on-neg",
};

const sizes: Record<ButtonSize, string> = {
  sm: "h-7 px-2 text-xs",
  md: "h-8 px-3 text-sm",
  lg: "h-10 px-4 text-sm",
};

export interface ButtonProps extends ComponentPropsWithRef<"button"> {
  variant?: ButtonVariant;
  size?: ButtonSize;
  icon?: LucideIcon;
  loading?: boolean;
  children?: ReactNode;
}

export function Button({
  variant = "secondary", size = "md", icon: Icon, loading, children, className = "",
  type = "button", disabled, ...props
}: ButtonProps) {
  return (
    <button
      {...props}
      type={type}
      disabled={disabled || loading}
      aria-busy={loading || undefined}
      className={`inline-flex shrink-0 items-center justify-center gap-2 whitespace-nowrap rounded-md font-medium
        motion-safe:transition-colors motion-safe:duration-150 motion-safe:ease-out
        pointer-coarse:min-h-10 pointer-coarse:min-w-10 disabled:cursor-not-allowed disabled:opacity-50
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
}
