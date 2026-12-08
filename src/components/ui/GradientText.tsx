import type { ReactNode } from "react";
import { cn } from "@/utils/cn";

interface GradientTextProps {
  children: ReactNode;
  className?: string;
  /** Use a more subtle gradient for secondary text */
  subtle?: boolean;
}

/** Gradient text using the HTML reference's purple → pink → blue gradient. */
export function GradientText({ children, className, subtle = false }: GradientTextProps) {
  return (
    <span
      className={cn(
        subtle
          ? "text-fg-dim bg-gradient-to-r from-fg-faint/40 via-fg-faint/20 to-fg-faint/10"
          : "gradient-text",
        className,
      )}
    >
      {children}
    </span>
  );
}
