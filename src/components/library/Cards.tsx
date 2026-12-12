import { cn } from "@/utils/cn";
import { navigate, type Route } from "@/store/navigationStore";
import { pluralize } from "@/utils/format";
import type { Album, Artist, Playlist } from "@/types/music";
import { Artwork } from "@/components/ui/Artwork";
import { EntityLink } from "./EntityLink";
import type { ReactNode } from "react";
import type { ArtworkKind } from "@/components/ui/Artwork";

interface CardProps {
  route: Route;
  /** A local file path (library artwork). */
  artworkPath?: string | null;
  /** A ready-to-load image URL (online artwork). */
  artworkSrc?: string | null;
  kind: ArtworkKind;
  title: string;
  subtitle: ReactNode;
  className?: string;
  inlineMetadata?: boolean;
}

export function Card({ route, artworkPath, artworkSrc, kind, title, subtitle, className, inlineMetadata }: CardProps) {
  const round = kind === "artist";
  return (
    <div className="media-card group min-w-0 [content-visibility:auto] [contain-intrinsic-size:auto_220px]">
        <button
        type="button"
        onClick={() => navigate(route)}
        className={cn(
          "media-card-action block w-full rounded-media p-2 text-left hover:bg-hover",
          className,
        )}
      >
        <Artwork path={artworkPath} src={artworkSrc} kind={kind} className="media-card-cover aspect-square w-full" />
        {inlineMetadata ? (
          <span className="collection-card-copy">
            <span className="media-card-title">{title}</span>
            <span className="media-card-meta">{subtitle}</span>
          </span>
        ) : <div className={`media-card-title mt-3 truncate font-medium ${round ? "text-center" : ""}`}>{title}</div>}
      </button>
      {!inlineMetadata && (
        <div className={`media-card-meta truncate px-2 text-xs text-fg-dim ${round ? "text-center" : ""}`}>
          {subtitle}
        </div>
      )}
    </div>
  );
}

export function AlbumCard({ album }: { album: Album }) {
  return (
    <Card
      route={{ page: "album", id: album.id }}
      artworkPath={album.artworkPath}
      kind="album"
      title={album.title}
      subtitle={
        <>
          <EntityLink
            route={album.artistId !== null ? { page: "artist", id: album.artistId } : null}
          >
            {album.artistName ?? "Unknown Artist"}
          </EntityLink>
          {album.year ? <span className="text-fg-faint"> · {album.year}</span> : null}
        </>
      }
    />
  );
}

export function ArtistCard({ artist }: { artist: Artist }) {
  // An artist can own albums without having songs of their own (e.g. "Various Artists").
  const parts = [
    artist.albumCount > 0 && pluralize(artist.albumCount, "album"),
    (artist.trackCount > 0 || artist.albumCount === 0) && pluralize(artist.trackCount, "song"),
  ].filter(Boolean);
  return (
    <Card
      route={{ page: "artist", id: artist.id }}
      artworkPath={artist.imagePath}
      kind="artist"
      title={artist.name}
      subtitle={parts.join(" · ")}
    />
  );
}

export function PlaylistCard({ playlist, artworkPath, inlineMetadata }: { playlist: Playlist; artworkPath?: string | null; inlineMetadata?: boolean }) {
  return (
    <Card
      route={{ page: "playlist", id: playlist.id }}
      artworkPath={artworkPath ?? playlist.artworkPath ?? null}
      kind="playlist"
      inlineMetadata={inlineMetadata}
      title={playlist.name}
      subtitle={pluralize(playlist.trackCount, "song")}
    />
  );
}
