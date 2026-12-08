import type { ButtonHTMLAttributes } from "react";
import { cn } from "@/utils/cn";

type Variant = "primary" | "secondary" | "ghost";

interface Props extends ButtonHTMLAttributes<HTMLButtonElement> {
  variant?: Variant;
}

const VARIANTS: Record<Variant, string> = {
  primary: "bg-accent text-surface hover:bg-accent-strong disabled:hover:bg-accent",
  secondary: "bg-elevated text-fg hover:bg-hover disabled:hover:bg-elevated",
  ghost: "text-fg-dim hover:bg-white/5 hover:text-fg disabled:hover:bg-transparent",
};

export function Button({ variant = "secondary", className, type = "button", ...props }: Props) {
  return (
    <button
      type={type}
      className={cn(
        "inline-flex h-9 items-center justify-center gap-2 rounded-md px-4 text-sm font-medium transition-colors disabled:cursor-not-allowed disabled:opacity-45",
        VARIANTS[variant],
        className,
      )}
      {...props}
    />
  );
}
