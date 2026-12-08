import type { ReactNode } from "react";
import { ChevronRight } from "lucide-react";

interface Props {
  title: string;
  /** Optional link to the full list. */
  onSeeAll?: () => void;
  children: ReactNode;
}

/** A titled, horizontally scrolling row of cards. */
export function Shelf({ title, onSeeAll, children }: Props) {
  return (
    <section className="mb-9">
      <div className="mb-3 flex items-baseline justify-between">
        <h2 className="text-base font-semibold">{title}</h2>
        {onSeeAll && (
          <button
            type="button"
            onClick={onSeeAll}
            className="flex items-center gap-0.5 text-sm text-fg-dim hover:text-fg"
          >
            See all <ChevronRight className="h-4 w-4" />
          </button>
        )}
      </div>
      <div className="-mx-2 flex gap-3 overflow-x-auto px-2 pb-2">
        {Array.isArray(children)
          ? children.map((child, i) => (
              <div key={i} className="w-40 shrink-0">
                {child}
              </div>
            ))
          : children}
      </div>
    </section>
  );
}

/** Placeholder blocks shown while the catalog is loading (static, no animation). */
export function ShelfSkeleton({ title }: { title: string }) {
  return (
    <section className="mb-9" aria-busy="true" aria-label={`Loading ${title}`}>
      <h2 className="mb-3 text-base font-semibold text-fg-faint">{title}</h2>
      <div className="flex gap-3 overflow-hidden">
        {Array.from({ length: 8 }, (_, i) => (
          <div key={i} className="w-40 shrink-0 p-2">
            <div className="aspect-square rounded-md bg-elevated" />
            <div className="mt-3 h-3 w-3/4 rounded bg-elevated" />
            <div className="mt-2 h-3 w-1/2 rounded bg-elevated/70" />
          </div>
        ))}
      </div>
    </section>
  );
}
