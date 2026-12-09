import { useEffect, useRef, useState } from "react";
import { Clock } from "lucide-react";
import { prefetchVisibleYtDlpTracks } from "@/store/playerStore";
import type { CatalogTrack } from "@/types/catalog";
import { CatalogTrackRow, catalogGrid, type CatalogColumns } from "./CatalogTrackRow";

const ROW_HEIGHT = 56;
const ROW_OFFSET = 40; // h-9 header plus pt-1 above the rows
const OVERSCAN = 8;

interface Props {
  tracks: CatalogTrack[];
  columns?: CatalogColumns;
  /** Numbers rows by their position in the list. */
  numbered?: boolean;
}

/** Virtualized track listing for online music. Only renders rows in the viewport,
 *  so large result lists (50+ tracks) stay fast to load and scroll. */
export function CatalogTrackList({ tracks, columns = { artist: true, album: true }, numbered }: Props) {
  const cols = { ...columns, index: numbered };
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

  // A new result set starts from the top.
  useEffect(() => {
    ref.current?.scrollTo?.({ top: 0 });
    setScrollTop(0);
  }, [tracks.length]);

  const start = Math.max(0, Math.floor(scrollTop / ROW_HEIGHT) - OVERSCAN);
  const end = Math.min(tracks.length, Math.ceil((scrollTop + viewport) / ROW_HEIGHT) + OVERSCAN);
  const visible = tracks.slice(start, end);
  // Overscan mounts rows to keep scrolling smooth. Only predict from the actual viewport.
  const firstInView = Math.max(0, Math.ceil((scrollTop - ROW_OFFSET - ROW_HEIGHT / 2) / ROW_HEIGHT));
  const lastInView = Math.floor((scrollTop + viewport - ROW_OFFSET - ROW_HEIGHT / 2) / ROW_HEIGHT);
  const visiblePrefetchKey = viewport >= ROW_HEIGHT / 2
    ? tracks.slice(firstInView, lastInView + 1).find((track) =>
        track.provider === "youtubemusic" && track.playback.kind === "full",
      )?.providerId
    : undefined;

  // Proactively warm a bounded set of visible YTM tracks (no hover). Short settle debounce, not hover dwell.
  useEffect(() => {
    return prefetchVisibleYtDlpTracks(visiblePrefetchKey ? [visiblePrefetchKey] : []);
  }, [visiblePrefetchKey]);

  return (
    <div
      ref={ref}
      role="table"
      onScroll={(e) => setScrollTop(e.currentTarget.scrollTop)}
      className="min-h-0 flex-1 overflow-y-auto px-8 pb-4"
    >
      <div
        role="row"
        style={{ gridTemplateColumns: catalogGrid(cols) }}
        className="grid h-9 items-center gap-4 border-b border-line px-3 text-xs font-medium uppercase tracking-wide text-fg-faint"
      >
        {numbered && <span className="text-right">#</span>}
        <span>Title</span>
        {cols.artist && <span>Artist</span>}
        {cols.album && <span>Album</span>}
        <span className="flex justify-end">
          <Clock className="h-3.5 w-3.5" aria-label="Duration" />
        </span>
      </div>
      <div className="pt-1">
        <div style={{ height: tracks.length * ROW_HEIGHT, position: "relative" }}>
          <div style={{ transform: `translateY(${start * ROW_HEIGHT}px)` }}>
            {visible.map((track, i) => (
              <CatalogTrackRow
                key={track.key}
                track={track}
                columns={cols}
                indexLabel={numbered ? String(start + i + 1) : undefined}
              />
            ))}
          </div>
        </div>
      </div>
    </div>
  );
}
