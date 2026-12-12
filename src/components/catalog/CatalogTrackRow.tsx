import { memo } from "react";
import { AudioLines, Play } from "lucide-react";
import { Artwork } from "@/components/ui/Artwork";
import { musicTrackGrid } from "@/components/ui/musicTrackGrid";
import { EntityLink } from "@/components/library/EntityLink";
import { UNKNOWN_ARTIST } from "@/library/search";
import { fromCatalog, playSingleTrack } from "@/playback/sources";
import { currentTrack, usePlayerStore } from "@/store/playerStore";
import { useYtDlpPrefetch } from "@/hooks/useYtDlpPrefetch";
import type { Route } from "@/store/navigationStore";
import type { CatalogTrack } from "@/types/catalog";
import { cn } from "@/utils/cn";
import { formatDuration } from "@/utils/format";
import { artworkLogWrite } from "@/services/perfApi";
import { AvailabilityBadge } from "./badges";
import { perfLogEvent } from "@/services/perfApi";
import { RatingStars } from "@/components/ui/RatingStars";
import { ShareButton } from "@/components/ui/ShareButton";
import { useRatingStore } from "@/store/ratingStore";

export interface CatalogColumns {
  index?: boolean;
  artist?: boolean;
  album?: boolean;
}

export function catalogGrid(c: CatalogColumns): string {
  return [
    c.index && "2.5rem",
    "minmax(0,3fr)",
    c.artist && "minmax(0,2fr)",
    c.album && "minmax(0,2fr)",
    "3.5rem",
  ]
    .filter(Boolean)
    .join(" ");
}

export function artistRoute(track: CatalogTrack): Route | null {
  return track.artistRef
    ? { page: "catalogArtist", provider: track.artistRef.provider, id: track.artistRef.id }
    : null;
}

export function albumRoute(track: CatalogTrack): Route | null {
  return track.albumRef
    ? { page: "catalogAlbum", provider: track.albumRef.provider, id: track.albumRef.id }
    : null;
}

function ArtistCredit({ track, className }: { track: CatalogTrack; className?: string }) {
  const credits = track.artistCredits?.filter((c) => c.text.length > 0) ?? [];
  const hasRefSegments = credits.some((c) => c.artistRef);
  if (credits.length > 0 && hasRefSegments) {
    return (
      <span className={cn("truncate", className)}>
        {credits.map((credit, i) => {
          const route = credit.artistRef
            ? { page: "catalogArtist" as const, provider: credit.artistRef.provider, id: credit.artistRef.id }
            : null;
          if (route) {
            return (
              <EntityLink key={i} route={route} className="inline">
                {credit.text}
              </EntityLink>
            );
          }
          return (
            <span key={i} className={credit.text.trim().length === 0 ? undefined : "text-fg-faint"}>
              {credit.text}
            </span>
          );
        })}
      </span>
    );
  }
  return (
    <EntityLink route={artistRoute(track)} className={className}>
      {track.artistName ?? UNKNOWN_ARTIST}
    </EntityLink>
  );
}

interface Props {
  track: CatalogTrack;
  columns: CatalogColumns;
  indexLabel?: string;
  presentation?: "music";
  showDuration?: boolean;
}

export const CatalogTrackRow = memo(function CatalogTrackRow({ track, columns, indexLabel, presentation, showDuration = true }: Props) {
  // DIAGNOSTICS: log the complete track object received from Tauri
  artworkLogWrite(`frontend.track`, JSON.stringify({
    key: track.key,
    provider: track.provider,
    providerId: track.providerId,
    title: track.title,
    artworkUrl: track.artworkUrl,
    artistName: track.artistName,
    albumTitle: track.albumTitle,
  }));

  const playing = usePlayerStore((s) => currentTrack(s)?.id === track.key);
  const playable = fromCatalog(track) !== null;
  const prefetch = useYtDlpPrefetch(playable && track.provider === "youtubemusic" ? track.providerId : null);
  const play = () => {
    if (!playable) return;
    prefetch.cancel();
    perfLogEvent(track.key, track.provider, "playback.track_clicked", track.title);
    playSingleTrack(track);
  };

  const rating = useRatingStore((s) => s.getRating("track", track.key));
  const setRating = useRatingStore((s) => s.setRating);

  const availability = <AvailabilityBadge kind={track.playback.kind} reason={track.playback.reason} />;

  return (
    <div
      role="row"
      aria-current={presentation && playing ? "true" : undefined}
      onDoubleClick={play}
      onPointerEnter={(event) => prefetch.hover(event.pointerType)}
      onPointerLeave={prefetch.leave}
      style={{ gridTemplateColumns: presentation ? musicTrackGrid(columns, false, showDuration) : catalogGrid(columns) }}
      className={cn(
        "group grid h-14 items-center gap-4 rounded-md px-3 text-fg-dim transition-colors hover:bg-white/5",
        playing && "bg-elevated",
        presentation && "music-track-row",
      )}
    >
      {columns.index && <span className="text-right text-sm tabular-nums text-fg-faint">{indexLabel}</span>}

      <div className={cn("flex min-w-0 items-center gap-3", !playable && !presentation && "opacity-60")}>
        <button
          type="button"
          onClick={play}
          onDoubleClick={presentation ? (event) => event.stopPropagation() : undefined}
          onFocus={(event) => prefetch.focus(event.currentTarget)}
          onBlur={prefetch.blur}
          disabled={!playable}
          aria-label={playable ? `Play ${track.title}` : `${track.title} can't be played`}
          className={cn("relative h-10 w-10 shrink-0 overflow-hidden rounded-md", presentation && "music-track-play")}
          title={presentation ? playable ? `Play ${track.title}` : (track.playback.reason ?? "Unavailable") : undefined}
        >
          <Artwork src={track.artworkUrl} kind="track" className="h-10 w-10" />
          {playable && (
            <span className="music-track-overlay absolute inset-0 flex items-center justify-center bg-black/55 opacity-0 transition-opacity group-hover:opacity-100" aria-hidden="true">
              {presentation && playing ? <AudioLines size={17} /> : <Play className="h-4 w-4 fill-white text-white" />}
            </span>
          )}
        </button>
        <div className="min-w-0">
          <div title={presentation ? track.title : undefined} className={cn("truncate font-medium", playing ? "text-accent" : "text-fg", presentation && "music-track-title")}>
            <span>{track.title}</span>
            {track.explicit && (
              <span className="ml-2 rounded bg-white/10 px-1 text-[10px] font-semibold text-fg-dim" title="Explicit">
                E
              </span>
            )}
          </div>
          {(!columns.artist || presentation && !playable) && (
            <div className={cn("max-w-full text-xs", presentation && "music-track-meta")}>
              {!columns.artist && <ArtistCredit track={track} className="max-w-full" />}
              {presentation && availability}
            </div>
          )}
        </div>
      </div>

      {columns.artist && (
        <div className="flex min-w-0">
          <ArtistCredit track={track} />
        </div>
      )}
      {columns.album && (track.albumTitle || presentation) && (
        <div className="flex min-w-0">
          {track.albumTitle && <EntityLink route={albumRoute(track)}>{track.albumTitle}</EntityLink>}
        </div>
      )}

      {showDuration && (
        <div className={cn("flex items-center gap-2", presentation && "music-track-time")}>
          {!presentation && availability}
          {track.durationMs > 0 && <span className="text-xs tabular-nums text-fg-faint">{formatDuration(track.durationMs)}</span>}
        </div>
      )}

      {/* Rating stars */}
      <div className="flex items-center gap-1">
        <RatingStars
          trackId={`track:${track.key}`}
          currentRating={rating}
          onRate={(rating) => setRating("track", track.key, rating)}
          size="sm"
        />
      </div>

      {/* Share button */}
      <ShareButton
        kind="track"
        id={track.key}
        title={track.title}
        sub={track.artistName ?? UNKNOWN_ARTIST}
        artworkUrl={track.artworkUrl}
        className={presentation ? "music-track-share" : "ml-2"}
      />
    </div>
  );
});
