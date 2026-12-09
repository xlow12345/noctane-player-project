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

/** Shared surface with compatibility classes for existing route layouts. */
export function GlassPanel({ children, className, strong = false, borderless = false }: GlassPanelProps) {
  return (
    <div
      className={cn(
        strong ? "rounded-panel" : "rounded-media",
        strong ? "glass-panel" : "glass",
        borderless ? "border-transparent" : undefined,
        className,
      )}
    >
      {children}
    </div>
  );
}
