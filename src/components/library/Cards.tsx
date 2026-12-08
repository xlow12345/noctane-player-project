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
}

// content-visibility lets the browser skip layout for off-screen cards in big libraries.
const CARD_PERF = { contentVisibility: "auto", containIntrinsicSize: "auto 220px" } as const;

export function Card({ route, artworkPath, artworkSrc, kind, title, subtitle, className }: CardProps) {
  const round = kind === "artist";
  return (
    <div style={CARD_PERF} className="group min-w-0">
        <button
        type="button"
        onClick={() => navigate(route)}
        className={cn(
          "block w-full rounded-lg p-2 text-left transition-all duration-200 hover:bg-white/5",
          className,
        )}
      >
        <Artwork path={artworkPath} src={artworkSrc} kind={kind} className="aspect-square w-full" />
        <div className={`mt-3 truncate font-medium ${round ? "text-center" : ""}`}>{title}</div>
      </button>
      <div className={`truncate px-2 text-xs text-fg-dim ${round ? "text-center" : ""}`}>
        {subtitle}
      </div>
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

export function PlaylistCard({ playlist, artworkPath }: { playlist: Playlist; artworkPath?: string | null }) {
  return (
    <Card
      route={{ page: "playlist", id: playlist.id }}
      artworkPath={artworkPath ?? playlist.artworkPath ?? null}
      kind="playlist"
      title={playlist.name}
      subtitle={pluralize(playlist.trackCount, "song")}
    />
  );
}
