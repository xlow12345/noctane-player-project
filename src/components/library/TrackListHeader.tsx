import { ArrowDown, ArrowUp, Clock } from "lucide-react";
import type { SortKey, SortState } from "@/library/trackSort";
import { cn } from "@/utils/cn";
import { musicTrackGrid } from "@/components/ui/musicTrackGrid";
import { gridTemplate, type TrackColumns } from "./trackColumns";

interface Props {
  columns: TrackColumns;
  presentation?: "music";
  /** When provided, column titles become sort buttons. */
  sort?: SortState;
  onSort?: (key: SortKey) => void;
}

function HeaderCell({
  label,
  sortKey,
  sort,
  onSort,
  className,
}: {
  label: React.ReactNode;
  sortKey: SortKey;
  sort?: SortState;
  onSort?: (key: SortKey) => void;
  className?: string;
}) {
  const active = sort?.key === sortKey;
  const Arrow = sort?.dir === "desc" ? ArrowDown : ArrowUp;
  if (!onSort) return <span role="columnheader" className={className}>{label}</span>;
  return (
    <div role="columnheader" aria-sort={active ? (sort.dir === "desc" ? "descending" : "ascending") : undefined}>
    <button
      type="button"
      onClick={() => onSort(sortKey)}
      className={cn(
        "flex min-h-8 max-w-full items-center gap-1 rounded-tag text-left hover:text-fg",
        active && "text-fg",
        className,
      )}
    >
      {label}
      {active && <Arrow className="h-3 w-3 shrink-0" aria-hidden="true" />}
    </button>
    </div>
  );
}

export function TrackListHeader({ columns, sort, onSort, presentation }: Props) {
  const cell = { sort, onSort };
  return (
    <div
      role="row"
      style={{ gridTemplateColumns: presentation ? musicTrackGrid(columns, true) : gridTemplate(columns) }}
      className={cn("sticky top-0 z-10 grid h-9 items-center gap-4 border-b border-line bg-app px-3 text-xs font-medium uppercase tracking-wide text-fg-faint", presentation && "music-track-header")}
    >
      {columns.index && <span className="text-right">#</span>}
      <HeaderCell label="Title" sortKey="title" {...cell} />
      {columns.artist && <HeaderCell label="Artist" sortKey="artist" {...cell} />}
      {columns.album && <HeaderCell label="Album" sortKey="album" {...cell} />}
      {presentation && <span aria-hidden="true" />}
      <HeaderCell
        label={<Clock className="h-3.5 w-3.5" role="img" aria-label="Duration" />}
        sortKey="duration"
        className={presentation ? "flex w-full justify-end" : "justify-end"}
        {...cell}
      />
    </div>
  );
}
