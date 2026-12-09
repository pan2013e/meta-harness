import type { LucideIcon } from "lucide-react";
import { Button, type ButtonProps } from "./Button";
import { Tooltip } from "./Tooltip";

export function IconButton({
  label, tooltip = label, icon, size = "md", className = "", variant = "ghost", ...props
}: Omit<ButtonProps, "children" | "icon" | "size"> & {
  label: string;
  tooltip?: string;
  icon: LucideIcon;
  size?: "sm" | "md";
}) {
  return (
    <Tooltip text={tooltip}>
      <Button
        {...props}
        variant={variant}
        size={size}
        icon={icon}
        aria-label={label}
        className={`${size === "sm" ? "w-7" : "w-8"} px-0 ${className}`}
      />
    </Tooltip>
  );
}
