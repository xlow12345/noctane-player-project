import type { ReactNode } from "react";
import { cn } from "@/utils/cn";

interface GlassPanelProps {
  children: ReactNode;
  className?: string;
  /** Stronger glass effect for prominent panels */
  strong?: boolean;
  /** No border for internal sections */
  borderless?: boolean;
}

/** Glassmorphism panel matching the HTML reference visual style.
 *  Uses backdrop-filter blur with subtle borders and background. */
export function GlassPanel({ children, className, strong = false, borderless = false }: GlassPanelProps) {
  return (
    <div
      className={cn(
        "rounded-[20px]",
        strong ? "glass-panel" : "glass",
        borderless ? "border-transparent" : undefined,
        className,
      )}
    >
      {children}
    </div>
  );
}
