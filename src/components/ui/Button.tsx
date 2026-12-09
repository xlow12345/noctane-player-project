import type { ButtonHTMLAttributes } from "react";
import { cn } from "@/utils/cn";

type Variant = "primary" | "secondary" | "ghost";

interface Props extends ButtonHTMLAttributes<HTMLButtonElement> {
  variant?: Variant;
}

const VARIANTS: Record<Variant, string> = {
  primary: "bg-action text-on-action enabled:hover:bg-action-hover enabled:active:bg-action-pressed",
  secondary: "bg-elevated text-fg enabled:hover:bg-selected",
  ghost: "text-fg-dim enabled:hover:bg-hover hover:text-fg disabled:hover:bg-transparent",
};

export function Button({ variant = "secondary", className, type = "button", ...props }: Props) {
  return (
    <button
      type={type}
      className={cn(
        "inline-flex h-9 items-center justify-center gap-2 rounded-control px-4 text-sm font-medium transition-colors duration-(--motion-feedback) disabled:cursor-not-allowed disabled:opacity-45",
        VARIANTS[variant],
        className,
      )}
      {...props}
    />
  );
}
