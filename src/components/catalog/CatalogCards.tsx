import { Play } from "lucide-react";
import { Card } from "@/components/library/Cards";
import { Artwork } from "@/components/ui/Artwork";
import { EntityLink } from "@/components/library/EntityLink";
import { playSingleTrack } from "@/playback/sources";
import { navigate } from "@/store/navigationStore";
import { useYtDlpPrefetch } from "@/hooks/useYtDlpPrefetch";
import type { CatalogAlbum, CatalogArtist, CatalogTrack, Genre } from "@/types/catalog";
import { formatDuration, pluralize, releaseYear } from "@/utils/format";
import { AvailabilityBadge } from "./badges";
import { artistRoute } from "./CatalogTrackRow";
import { UNKNOWN_ARTIST } from "@/library/search";
import { cn } from "@/utils/cn";

const isDev = Boolean((import.meta as unknown as { env?: { DEV?: boolean } }).env?.DEV);
const diag = (event: string, details: string) => {
  if (isDev) {
    try { console.log(`[F1.7-diag][${event}] ${details}`); } catch { /* ignore */ }
  }
};

export function CatalogArtistCard({ artist }: { artist: CatalogArtist }) {
  const followers = artist.followers ? `${pluralize(artist.followers, "follower")}` : null;
  const status = artist.playback === "none" ? "Metadata only" : null;
  return (
    <div onClickCapture={() => diag("card.artist.click", `provider=${artist.provider} id=${artist.providerId} name=${artist.name} image_url_present=${artist.imageUrl != null} dest=catalogArtist`)}>
      <Card
        route={{ page: "catalogArtist", provider: artist.provider, id: artist.providerId }}
        artworkSrc={artist.imageUrl}
        kind="artist"
        title={artist.name}
        subtitle={[followers, status].filter(Boolean).join(" · ") || undefined}
      />
    </div>
  );
}

export function CatalogAlbumCard({ album }: { album: CatalogAlbum }) {
  const year = releaseYear(album.releaseDate);
  return (
    <div onClickCapture={() => diag("card.album.click", `provider=${album.provider} id=${album.providerId} title=${album.title} artwork_url_present=${album.artworkUrl != null} dest=catalogAlbum`)}>
      <Card
        route={{ page: "catalogAlbum", provider: album.provider, id: album.providerId }}
        artworkSrc={album.artworkUrl}
        kind="album"
        title={album.title}
        subtitle={
          <>
            <AlbumArtistCredits album={album} />
            {year && <span className="text-fg-faint"> · {year}</span>}
            {album.playback === "none" && <span className="text-fg-faint"> · Metadata only</span>}
          </>
        }
      />
    </div>
  );
}

export function AlbumArtistCredits({
  album,
  className,
  linkClassName,
}: {
  album: CatalogAlbum;
  className?: string;
  linkClassName?: string;
}) {
  const credits = album.artistCredits?.filter((c) => c.text.length > 0) ?? [];
  if (credits.length > 0) {
    return (
      <span className={cn("min-w-0", className)}>
        {credits.map((credit, i) => {
          const route = credit.artistRef
            ? { page: "catalogArtist" as const, provider: credit.artistRef.provider, id: credit.artistRef.id }
            : null;
          if (route) {
            return (
              <EntityLink key={i} route={route} className={cn("inline", linkClassName)}>
                {credit.text}
              </EntityLink>
            );
          }
          return (
            <span key={i} className={credit.text.trim().length === 0 ? undefined : undefined}>
              {credit.text}
            </span>
          );
        })}
      </span>
    );
  }
  return (
    <EntityLink
      route={
        album.artistRef
          ? { page: "catalogArtist", provider: album.artistRef.provider, id: album.artistRef.id }
          : null
      }
      className={linkClassName}
    >
      {album.artistName ?? "Unknown Artist"}
    </EntityLink>
  );
}

function TrackArtistCredit({ track }: { track: CatalogTrack }) {
  const credits = track.artistCredits?.filter((c) => c.text.length > 0) ?? [];
  const hasRefSegments = credits.some((c) => c.artistRef);
  if (credits.length > 0 && hasRefSegments) {
    return (
      <span className="min-w-0 truncate">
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
            <span key={i} className={credit.text.trim().length === 0 ? undefined : "text-fg-dim"}>
              {credit.text}
            </span>
          );
        })}
      </span>
    );
  }
  return <EntityLink route={artistRoute(track)}>{track.artistName ?? UNKNOWN_ARTIST}</EntityLink>;
}

/** A track as a card (used in shelves). Clicking the artwork plays it in a fresh queue. */
export function CatalogTrackCard({ track, presentation }: { track: CatalogTrack; presentation?: "home-sequence" | "home-feature" | "home-recommendation" }) {
  const playable = track.playback.kind === "full";
  const recommendation = presentation === "home-recommendation";
  const prefetch = useYtDlpPrefetch(playable && track.provider === "youtubemusic" ? track.providerId : null);
  const playLabel = `Play ${track.title}`;
  const playProps = {
    disabled: !playable,
    onClick: () => {
      prefetch.cancel();
      playSingleTrack(track);
    },
    onFocus: (event: React.FocusEvent<HTMLButtonElement>) => prefetch.focus(event.currentTarget),
    onBlur: prefetch.blur,
    "aria-label": playable ? playLabel : undefined,
    title: playable ? playLabel : (track.playback.reason ?? "Unavailable"),
  };
  const pointerProps = {
    onPointerEnter: (event: React.PointerEvent) => prefetch.hover(event.pointerType),
    onPointerLeave: prefetch.leave,
  };

  if (presentation === "home-feature") {
    return (
      <section className="home-feature" aria-label="Featured song" {...pointerProps}>
        <div className="home-feature-field">
          <div className="home-feature-art">
            <Artwork src={track.artworkUrl} kind="track" className="home-feature-cover" />
          </div>
        </div>
        <div className="home-feature-copy">
          <p className="home-feature-kind">From your recommendations</p>
          <h2 title={track.title}>{track.title}</h2>
          <div className="home-feature-credit"><TrackArtistCredit track={track} /></div>
          {track.durationMs > 0 && <p className="home-feature-source">{formatDuration(track.durationMs)}</p>}
          <button type="button" className="home-feature-action home-feature-play app-button-motion" {...playProps}>
            <Play size={16} fill="currentColor" aria-hidden="true" /> Play song
          </button>
        </div>
      </section>
    );
  }

  if (presentation === "home-sequence") {
    return (
      <div className="home-sequence-track" {...pointerProps}>
        <button type="button" className="home-sequence-play" {...playProps}>
          <Artwork src={track.artworkUrl} kind="track" className="home-sequence-cover" />
          {playable && <span aria-hidden="true"><Play size={14} fill="currentColor" /></span>}
        </button>
        <div className="home-sequence-copy">
          <p title={track.title}>{track.title}</p>
          <span className="home-sequence-artist"><TrackArtistCredit track={track} /></span>
          {!playable && <AvailabilityBadge kind={track.playback.kind} reason={track.playback.reason} />}
        </div>
        {track.durationMs > 0 && <span className="home-sequence-duration">{formatDuration(track.durationMs)}</span>}
      </div>
    );
  }

  return (
    <div className="catalog-track-card group min-w-0" {...pointerProps}>
      <button
        type="button"
        {...playProps}
        className="media-card-action relative block w-full rounded-media px-3 pt-3 text-left hover:bg-hover disabled:cursor-not-allowed"
      >
        <div className="relative aspect-square">
          <Artwork src={track.artworkUrl} kind="track" className="media-card-cover h-full w-full rounded-lg shadow-lg" />
          {playable && (
            <span aria-hidden="true" className="catalog-track-overlay absolute inset-0 flex items-center justify-center rounded-xl bg-black/50 opacity-0 transition-opacity group-hover:opacity-100">
              <span className="flex h-11 w-11 items-center justify-center rounded-full bg-accent text-surface shadow-lg hover:bg-accent-strong">
                <Play className="ml-0.5 h-5 w-5 fill-current" />
              </span>
            </span>
          )}
        </div>
        {!recommendation && <div className="media-card-title mt-3 truncate font-bold text-fg">{track.title}</div>}
      </button>
      <div className="catalog-track-meta px-4 pb-3">
        {recommendation && <p className="media-card-title" title={track.title}>{track.title}</p>}
        <div className="media-card-meta mt-1 flex min-w-0 items-center gap-2 text-xs text-fg-dim">
          <TrackArtistCredit track={track} />
        </div>
        <div className="catalog-track-details mt-1 flex items-center gap-2">
          <AvailabilityBadge kind={track.playback.kind} reason={track.playback.reason} />
          {track.durationMs > 0 && <span className="text-xs tabular-nums text-fg-faint">{formatDuration(track.durationMs)}</span>}
        </div>
      </div>
    </div>
  );
}

export function GenreTile({ genre }: { genre: Genre }) {
  return (
    <button
      type="button"
      onClick={() => navigate({ page: "genre", id: genre.id })}
      className="flex h-14 items-center overflow-hidden rounded-media bg-elevated px-4 text-left app-button-motion hover:bg-hover hover:text-fg"
    >
      <span className="truncate font-medium">{genre.name}</span>
    </button>
  );
}
