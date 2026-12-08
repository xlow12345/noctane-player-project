import { Disc3, Play, Shuffle } from "lucide-react";
import { EntityLink } from "@/components/library/EntityLink";
import { ALBUM_COLUMNS } from "@/components/library/trackColumns";
import { TrackList } from "@/components/library/TrackList";
import { Artwork } from "@/components/ui/Artwork";
import { EmptyState } from "@/components/ui/EmptyState";
import { ErrorNotice } from "@/components/ui/ErrorNotice";
import { PageScroll, CardGrid } from "@/components/ui/Layout";
import { useLibraryQuery } from "@/hooks/useLibraryQuery";
import { UNKNOWN_ARTIST } from "@/library/search";
import { libraryApi } from "@/services/libraryApi";
import { useLibraryStore } from "@/store/libraryStore";
import { usePlayerStore } from "@/store/playerStore";
import { formatTotalDuration, pluralize } from "@/utils/format";
import { LibraryGate } from "./LibraryGate";
import { localQueue } from "@/playback/sources";
import { GlassPanel } from "@/components/ui/GlassPanel";
import { cn } from "@/utils/cn";
import { ShareButton } from "@/components/ui/ShareButton";
import { AlbumCard } from "@/components/library/Cards";
import { RatingStars } from "@/components/ui/RatingStars";
import { useRatingStore } from "@/store/ratingStore";

export function AlbumView({ id }: { id: number }) {
  return (
    <LibraryGate>
      <AlbumContent id={id} />
    </LibraryGate>
  );
}

function AlbumContent({ id }: { id: number }) {
  const album = useLibraryStore((s) => s.albums.find((a) => a.id === id));
  const tracksQuery = useLibraryQuery(() => libraryApi.getTracksByAlbum(id), [id]);
  const { playQueue } = usePlayerStore.getState();
  const allAlbums = useLibraryStore((s) => s.albums);
  const rating = useRatingStore((s) => s.ratings[`album:${id}`] ?? null);
  const setRating = useRatingStore((s) => s.setRating);

  if (!album) return <EmptyState icon={Disc3} title="Album not found" />;
  const tracks = tracksQuery.data ?? [];

  // The artist column only helps when the album has several artists (compilations).
  const mixedArtists = new Set(tracks.map((t) => t.artistId)).size > 1;
  const columns = { ...ALBUM_COLUMNS, artwork: true, artist: mixedArtists, artistSubtitle: false };

  const playerTracks = localQueue(tracks);

  // Other albums by the same artist (discography "See more").
  const otherAlbums = allAlbums.filter((a) => a.artistId === album.artistId && a.id !== album.id);

  return (
    <PageScroll className="lovable-detail lovable-album-view">
      <div className="flex flex-col lg:flex-row items-start gap-8 pb-8 pt-2">
        {/* Left: Large cover artwork (~216px) + playback actions */}
        <div className="flex flex-col items-center gap-4">
          <Artwork
            path={album.artworkPath}
            kind="album"
            className="lovable-detail-artwork h-[216px] w-[216px] rounded-xl shadow-2xl"
          />
          <div className="flex gap-2">
            <button
              type="button"
              onClick={() => playQueue(playerTracks, 0)}
              disabled={playerTracks.length === 0}
              aria-label="Play Album"
              className={cn(
                "flex items-center gap-2 rounded-xl px-4 py-2 text-sm font-medium transition-all duration-200",
                playerTracks.length === 0
                  ? "bg-white/5 text-fg-dim cursor-not-allowed opacity-40"
                  : "bg-accent text-accent-strong shadow-[0_0_20px_rgba(123,92,255,0.25)] hover:bg-accent-strong",
              )}
            >
              <Play className="h-4 w-4 fill-current" />
              Play
            </button>
            <button
              type="button"
              onClick={() => playQueue(playerTracks, 0, { shuffle: true })}
              disabled={playerTracks.length === 0}
              aria-label="Shuffle"
              className={cn(
                "flex items-center gap-2 rounded-xl px-4 py-2 text-sm font-medium transition-all duration-200",
                playerTracks.length === 0
                  ? "bg-white/5 text-fg-dim cursor-not-allowed opacity-40"
                  : "bg-elevated text-fg hover:bg-white/5 hover:text-fg",
              )}
            >
              <Shuffle className="h-4 w-4" />
              Shuffle
            </button>
            <ShareButton
              kind="album"
              id={`album:${album.id}`}
              title={album.title}
              sub={album.artistName ?? UNKNOWN_ARTIST}
              artworkUrl={album.artworkPath}
              className="ml-2"
            />
            <RatingStars
              trackId={`album:${id}`}
              entityLabel="album"
              currentRating={rating}
              onRate={(value) => setRating("album", String(id), value)}
              className="ml-2"
              size="sm"
            />
          </div>
        </div>

        {/* Right: Album info and tracklist */}
        <div className="flex-1 min-w-0 space-y-6">
          <div className="space-y-3">
            <div className="text-xs font-medium uppercase tracking-wide text-fg-faint">Album</div>
            <h1 className="truncate text-4xl font-bold text-fg">{album.title}</h1>
            <div className="flex flex-wrap items-center gap-x-2 text-fg-dim">
              <EntityLink
                route={album.artistId !== null ? { page: "artist", id: album.artistId } : null}
                className="font-medium text-fg"
              >
                {album.artistName ?? UNKNOWN_ARTIST}
              </EntityLink>
              {album.year ? <span>· {album.year}</span> : null}
              <span>· {pluralize(album.trackCount, "song")}</span>
              {album.durationMs > 0 && <span>· {formatTotalDuration(album.durationMs)}</span>}
            </div>
          </div>

          <GlassPanel strong className="p-4">
            {tracksQuery.error ? (
              <ErrorNotice title="Could not load tracklist" message={tracksQuery.error} />
            ) : (
              <TrackList tracks={tracks} columns={columns} numbering="trackNumber" />
            )}
          </GlassPanel>
        </div>
      </div>

      {/* Artist discography "See more" */}
      {otherAlbums.length > 0 && (
        <div className="pb-8 px-8">
          <h2 className="mb-4 text-base font-semibold text-fg">More from {album.artistName}</h2>
          <CardGrid>
            {otherAlbums.map((a) => (
              <AlbumCard key={a.id} album={a} />
            ))}
          </CardGrid>
        </div>
      )}
    </PageScroll>
  );
}
