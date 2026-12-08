import type { ReactNode } from "react";
import { cn } from "@/utils/cn";

/** Standard scrolling page body with consistent horizontal padding. */
export function PageScroll({ children, className }: { children: ReactNode; className?: string }) {
  return (
    <div className={cn("min-h-0 flex-1 overflow-y-auto px-8 pb-8", className)}>{children}</div>
  );
}

export function SectionTitle({ children, count }: { children: ReactNode; count?: number }) {
  return (
    <h2 className="mb-4 flex items-baseline gap-2 text-base font-semibold">
      {children}
      {count !== undefined && <span className="text-sm font-normal text-fg-faint">{count}</span>}
    </h2>
  );
}

export function CardGrid({ children }: { children: ReactNode }) {
  return (
    <div className="grid grid-cols-[repeat(auto-fill,minmax(160px,1fr))] gap-x-5 gap-y-7">
      {children}
    </div>
  );
}
