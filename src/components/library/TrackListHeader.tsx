import { ArrowDown, ArrowUp, Clock } from "lucide-react";
import type { SortKey, SortState } from "@/library/trackSort";
import { cn } from "@/utils/cn";
import { gridTemplate, type TrackColumns } from "./trackColumns";

interface Props {
  columns: TrackColumns;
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
  if (!onSort) return <span className={className}>{label}</span>;
  return (
    <button
      type="button"
      onClick={() => onSort(sortKey)}
      className={cn(
        "flex items-center gap-1 uppercase tracking-wide hover:text-fg",
        active && "text-fg",
        className,
      )}
    >
      {label}
      {active && <Arrow className="h-3 w-3" />}
    </button>
  );
}

export function TrackListHeader({ columns, sort, onSort }: Props) {
  const cell = { sort, onSort };
  return (
    <div
      role="row"
      style={{ gridTemplateColumns: gridTemplate(columns) }}
      className="sticky top-0 z-10 grid h-9 items-center gap-4 border-b border-line bg-app px-3 text-xs font-medium uppercase tracking-wide text-fg-faint"
    >
      {columns.index && <span className="text-right">#</span>}
      <HeaderCell label="Title" sortKey="title" {...cell} />
      {columns.artist && <HeaderCell label="Artist" sortKey="artist" {...cell} />}
      {columns.album && <HeaderCell label="Album" sortKey="album" {...cell} />}
      <HeaderCell
        label={<Clock className="h-3.5 w-3.5" aria-label="Duration" />}
        sortKey="duration"
        className="justify-end"
        {...cell}
      />
    </div>
  );
}
