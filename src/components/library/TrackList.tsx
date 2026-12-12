import type { Track } from "@/types/music";
import { playLocalTracks } from "@/playback/sources";
import { TrackRow } from "./TrackRow";
import { TrackListHeader } from "./TrackListHeader";
import type { SortKey, SortState } from "@/library/trackSort";
import type { TrackColumns } from "./trackColumns";

export type Numbering = "position" | "trackNumber";

export function indexLabelFor(track: Track, position: number, numbering: Numbering, multiDisc: boolean) {
  if (numbering === "position") return String(position + 1);
  const n = track.trackNumber ?? position + 1;
  return multiDisc ? `${track.discNumber ?? 1}·${n}` : String(n);
}

interface Props {
  tracks: Track[];
  columns: TrackColumns;
  numbering?: Numbering;
  rowHeight?: number;
  presentation?: "music";
  showHeader?: boolean;
  sort?: SortState;
  onSort?: (key: SortKey) => void;
}

/** Non-virtualized list for short lists (albums, artist pages, playlists). */
export function TrackList({
  tracks,
  columns,
  numbering = "position",
  rowHeight = 48,
  presentation,
  showHeader = true,
  sort,
  onSort,
}: Props) {
  const multiDisc = tracks.some((t) => (t.discNumber ?? 1) > 1);
  return (
    <div role="table" aria-label={presentation ? "Library tracks" : undefined} className={presentation ? "music-track-list" : undefined}>
      {showHeader && <TrackListHeader columns={columns} sort={sort} onSort={onSort} presentation={presentation} />}
      <div className="pt-1">
        {tracks.map((track, i) => (
          <TrackRow
            key={`${track.id}-${i}`}
            track={track}
            columns={columns}
            height={rowHeight}
            presentation={presentation}
            indexLabel={columns.index ? indexLabelFor(track, i, numbering, multiDisc) : undefined}
            onPlay={() => playLocalTracks(tracks, i)}
          />
        ))}
      </div>
    </div>
  );
}
