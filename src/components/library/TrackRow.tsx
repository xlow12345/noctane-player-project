import { memo } from "react";
import { UNKNOWN_ARTIST } from "@/library/search";
import { useSelectionStore } from "@/store/selectionStore";
import { currentTrack, usePlayerStore } from "@/store/playerStore";
import { cn } from "@/utils/cn";
import { formatDuration } from "@/utils/format";
import type { Track } from "@/types/music";
import { Artwork } from "@/components/ui/Artwork";
import { EntityLink } from "./EntityLink";
import { LikeIndicator } from "./LikeIndicator";
import { gridTemplate, type TrackColumns } from "./trackColumns";
import { RatingStars } from "@/components/ui/RatingStars";
import { ShareButton } from "@/components/ui/ShareButton";
import { useRatingStore } from "@/store/ratingStore";

interface Props {
  track: Track;
  columns: TrackColumns;
  /** Text for the leading number column when `columns.index` is set. */
  indexLabel?: string;
  height: number;
  /** Double-click handler: start playing from this row. */
  onPlay?: () => void;
}

export const TrackRow = memo(function TrackRow({ track, columns, indexLabel, height, onPlay }: Props) {
  const selected = useSelectionStore((s) => s.selected?.id === track.id);
  const playing = usePlayerStore((s) => currentTrack(s)?.id === `local:${track.id}`);
  const select = useSelectionStore.getState().select;

  const artistLink = track.artistId !== null ? ({ page: "artist", id: track.artistId } as const) : null;
  const albumLink = track.albumId !== null ? ({ page: "album", id: track.albumId } as const) : null;

  const rating = useRatingStore((s) => s.getRating("track", `local:${track.id}`));
  const setRating = useRatingStore((s) => s.setRating);

  return (
    <div
      role="row"
      aria-selected={selected}
      onClick={() => select(track)}
      onDoubleClick={onPlay}
      style={{ height, gridTemplateColumns: gridTemplate(columns) }}
      className={cn(
        "grid items-center gap-4 rounded-md px-3 text-fg-dim transition-colors",
        selected ? "bg-elevated text-fg" : "hover:bg-white/5",
      )}
    >
      {columns.index && (
        <span className="text-right text-sm tabular-nums text-fg-faint">{indexLabel}</span>
      )}

      <div className="flex min-w-0 items-center gap-3">
        {columns.artwork && <Artwork path={track.artworkPath} kind="track" className="h-10 w-10" />}
        <div className="min-w-0">
          <div className={cn("truncate font-medium", selected || playing ? "text-accent" : "text-fg")}>
            {track.title}
          </div>
          {/* Without an artist column the artist moves under the title. */}
          {!columns.artist && columns.artistSubtitle !== false && (
            <EntityLink route={artistLink} className="block max-w-full text-xs">
              {track.artistName ?? UNKNOWN_ARTIST}
            </EntityLink>
          )}
        </div>
      </div>

      {columns.artist && (
        <div className="flex min-w-0">
          <EntityLink route={artistLink}>{track.artistName ?? UNKNOWN_ARTIST}</EntityLink>
        </div>
      )}

      {columns.album && track.albumTitle && (
        <div className="flex min-w-0">
          <EntityLink route={albumLink}>{track.albumTitle}</EntityLink>
        </div>
      )}

      <LikeIndicator liked={track.liked} />

      <span className="text-right text-sm tabular-nums">
        {track.durationMs > 0 && formatDuration(track.durationMs)}
      </span>

      {/* Rating stars */}
      <div className="flex items-center gap-1">
        <RatingStars
          trackId={`local:${track.id}`}
          currentRating={rating}
          onRate={(rating) => setRating("track", `local:${track.id}`, rating)}
          size="sm"
        />
      </div>

      {/* Share button */}
      <ShareButton
        kind="track"
        id={`local:${track.id}`}
        title={track.title}
        sub={track.artistName ?? UNKNOWN_ARTIST}
        artworkUrl={track.artworkPath}
        className="ml-2"
      />
    </div>
  );
});
