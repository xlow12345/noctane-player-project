import { memo } from "react";
import { AudioLines, Play } from "lucide-react";
import { UNKNOWN_ARTIST } from "@/library/search";
import { useSelectionStore } from "@/store/selectionStore";
import { currentTrack, usePlayerStore } from "@/store/playerStore";
import { cn } from "@/utils/cn";
import { formatDuration } from "@/utils/format";
import type { Track } from "@/types/music";
import { Artwork } from "@/components/ui/Artwork";
import { musicTrackGrid } from "@/components/ui/musicTrackGrid";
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
  presentation?: "music";
  /** Double-click handler: start playing from this row. */
  onPlay?: () => void;
}

export const TrackRow = memo(function TrackRow({ track, columns, indexLabel, height, onPlay, presentation }: Props) {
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
      aria-current={presentation && playing ? "true" : undefined}
      onClick={() => select(track)}
      onDoubleClick={onPlay}
      style={{ height, gridTemplateColumns: presentation ? musicTrackGrid(columns, true) : gridTemplate(columns) }}
      className={cn(
        "grid items-center gap-4 rounded-md px-3 text-fg-dim transition-colors",
        selected ? "bg-elevated text-fg" : "hover:bg-white/5",
        presentation && "group music-track-row",
      )}
    >
      {columns.index && (
        <span className="text-right text-sm tabular-nums text-fg-faint">{indexLabel}</span>
      )}

      <div className="flex min-w-0 items-center gap-3">
        {columns.artwork && (presentation && onPlay ? (
          <button
            type="button"
            aria-label={`Play ${track.title}`}
            title={`Play ${track.title}`}
            className="music-track-play relative size-10 shrink-0 rounded-control"
            onClick={(event) => { event.stopPropagation(); onPlay(); }}
            onDoubleClick={(event) => event.stopPropagation()}
          >
            <Artwork path={track.artworkPath} kind="track" className="size-10" />
            <span className="music-track-overlay" aria-hidden="true">
              {playing ? <AudioLines size={17} /> : <Play size={16} fill="currentColor" />}
            </span>
          </button>
        ) : <Artwork path={track.artworkPath} kind="track" className="h-10 w-10" />)}
        <div className="min-w-0">
          <div title={presentation ? track.title : undefined} className={cn("truncate font-medium", selected || playing ? "text-accent" : "text-fg", presentation && "music-track-title")}>
            <span>{track.title}</span>
          </div>
          {/* Without an artist column the artist moves under the title. */}
          {!columns.artist && columns.artistSubtitle !== false && (
            <EntityLink route={artistLink} className={cn("block max-w-full text-xs", presentation && "music-track-meta")}>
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

      {columns.album && (track.albumTitle || presentation) && (
        <div className="flex min-w-0">
          {track.albumTitle && <EntityLink route={albumLink}>{track.albumTitle}</EntityLink>}
        </div>
      )}

      <LikeIndicator liked={track.liked} />

      <span className={cn("text-right text-sm tabular-nums", presentation && "music-track-time")}>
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
        className={presentation ? "music-track-share" : "ml-2"}
      />
    </div>
  );
});
