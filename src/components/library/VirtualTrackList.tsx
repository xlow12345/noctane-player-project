import { useEffect, useRef, useState } from "react";
import type { SortKey, SortState } from "@/library/trackSort";
import type { Track } from "@/types/music";
import { playLocalTracks } from "@/playback/sources";
import { TrackListHeader } from "./TrackListHeader";
import { TrackRow } from "./TrackRow";
import { cn } from "@/utils/cn";
import { LIBRARY_COLUMNS } from "./trackColumns";

const ROW_HEIGHT = 56;
const OVERSCAN = 8;

interface Props {
  tracks: Track[];
  presentation?: "music";
  label?: string;
  sort?: SortState;
  onSort?: (key: SortKey) => void;
}

/** Scrolling list that only renders the rows in view, so large libraries stay fast. */
export function VirtualTrackList({ tracks, sort, onSort, presentation, label }: Props) {
  const ref = useRef<HTMLDivElement>(null);
  const [scrollTop, setScrollTop] = useState(0);
  const [viewport, setViewport] = useState(600);

  useEffect(() => {
    const el = ref.current;
    if (!el) return;
    const update = () => setViewport(el.clientHeight);
    update();
    const observer = new ResizeObserver(update);
    observer.observe(el);
    return () => observer.disconnect();
  }, []);

  // A new ordering or result set starts from the top.
  useEffect(() => {
    ref.current?.scrollTo({ top: 0 });
    setScrollTop(0);
  }, [sort?.key, sort?.dir, tracks.length]);

  const start = Math.max(0, Math.floor(scrollTop / ROW_HEIGHT) - OVERSCAN);
  const end = Math.min(tracks.length, Math.ceil((scrollTop + viewport) / ROW_HEIGHT) + OVERSCAN);

  return (
    <div
      ref={ref}
      role="table"
      aria-label={label}
      onScroll={(e) => setScrollTop(e.currentTarget.scrollTop)}
      className={cn("min-h-0 flex-1 overflow-y-auto px-8 pb-4", presentation && "music-track-list collection-virtual-list")}
    >
      <TrackListHeader columns={LIBRARY_COLUMNS} sort={sort} onSort={onSort} presentation={presentation} />
      <div style={{ height: tracks.length * ROW_HEIGHT, position: "relative" }}>
        <div style={{ transform: `translateY(${start * ROW_HEIGHT}px)` }}>
          {tracks.slice(start, end).map((track, i) => (
            <TrackRow
              key={track.id}
              track={track}
              columns={LIBRARY_COLUMNS}
              height={ROW_HEIGHT}
              presentation={presentation}
              onPlay={() => playLocalTracks(tracks, start + i)}
            />
          ))}
        </div>
      </div>
    </div>
  );
}
