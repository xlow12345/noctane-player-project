import type { ReactNode } from "react";
import { navigate, type Route } from "@/store/navigationStore";
import { cn } from "@/utils/cn";

interface Props {
  /** Where the link goes; `null` renders muted text (the entity is unknown). */
  route: Route | null;
  children: ReactNode;
  className?: string;
}

/** Clickable artist/album name. Safe to place inside clickable rows. */
export function EntityLink({ route, children, className }: Props) {
  if (!route) {
    return <span className={cn("truncate italic text-fg-faint", className)}>{children}</span>;
  }
  return (
    <button
      type="button"
      onClick={(e) => {
        e.stopPropagation();
        navigate(route);
      }}
      onDoubleClick={(e) => e.stopPropagation()}
      className={cn("truncate text-left hover:text-fg hover:underline", className)}
    >
      {children}
    </button>
  );
}
