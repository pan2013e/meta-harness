import type { LucideIcon } from "lucide-react";
import { Button, type ButtonProps } from "./Button";

export function IconButton({
  label, tooltip = label, icon, size = "md", className = "", variant = "ghost", ...props
}: Omit<ButtonProps, "children" | "icon" | "size"> & {
  label: string;
  tooltip?: string;
  icon: LucideIcon;
  size?: "sm" | "md";
}) {
  return (
    <Button
      {...props}
      tooltip={tooltip}
      variant={variant}
      size={size}
      icon={icon}
      aria-label={label}
      className={`${size === "sm" ? "w-7" : "w-8"} px-0 ${className}`}
    />
  );
}
