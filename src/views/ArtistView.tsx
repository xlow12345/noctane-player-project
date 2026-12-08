import { useMemo, useState } from "react";
import { Users } from "lucide-react";
import { AlbumCard } from "@/components/library/Cards";
import { LIBRARY_COLUMNS } from "@/components/library/trackColumns";
import { TrackList } from "@/components/library/TrackList";
import { Artwork } from "@/components/ui/Artwork";
import { EmptyState } from "@/components/ui/EmptyState";
import { ErrorNotice } from "@/components/ui/ErrorNotice";
import { CardGrid, PageScroll, SectionTitle } from "@/components/ui/Layout";
import { useLibraryQuery } from "@/hooks/useLibraryQuery";
import { libraryApi } from "@/services/libraryApi";
import { useLibraryStore } from "@/store/libraryStore";
import { pluralize } from "@/utils/format";
import { LibraryGate } from "./LibraryGate";
import { PlaybackActions } from "./PlaybackActions";
import { localQueue } from "@/playback/sources";
import { GlassPanel } from "@/components/ui/GlassPanel";
import { ShareButton } from "@/components/ui/ShareButton";
import { UNKNOWN_ARTIST } from "@/library/search";
import { RatingStars } from "@/components/ui/RatingStars";
import { useRatingStore } from "@/store/ratingStore";

const POPULAR_DEFAULT = 10;

export function ArtistView({ id }: { id: number }) {
  return (
    <LibraryGate>
      <ArtistContent id={id} />
    </LibraryGate>
  );
}

function ArtistContent({ id }: { id: number }) {
  const artist = useLibraryStore((s) => s.artists.find((a) => a.id === id));
  const allAlbums = useLibraryStore((s) => s.albums);
  const rating = useRatingStore((s) => s.ratings[`artist:${id}`] ?? null);
  const setRating = useRatingStore((s) => s.setRating);
  const tracksQuery = useLibraryQuery(() => libraryApi.getTracksByArtist(id), [id]);
  const [showAllTracks, setShowAllTracks] = useState(false);

  // Albums with a single track are presented as singles.
  const { albums, singles } = useMemo(() => {
    const mine = allAlbums.filter((a) => a.artistId === id);
    return {
      albums: mine.filter((a) => a.trackCount !== 1),
      singles: mine.filter((a) => a.trackCount === 1),
    };
  }, [allAlbums, id]);

  if (!artist) return <EmptyState icon={Users} title="Artist not found" />;
  const tracks = tracksQuery.data ?? [];

  const playerTracks = localQueue(tracks);

  const visibleTracks = showAllTracks ? tracks : tracks.slice(0, POPULAR_DEFAULT);
  const hasMore = tracks.length > POPULAR_DEFAULT;

  return (
    <PageScroll className="lovable-detail lovable-artist-view">
      <div className="flex flex-col lg:flex-row items-start gap-8 pb-8 pt-2">
        {/* Left: Circular artist artwork + actions */}
        <div className="flex flex-col items-center gap-4 shrink-0">
          <div className="relative">
            <Artwork
              path={artist.imagePath}
              kind="artist"
              className="lovable-detail-artwork h-[216px] w-[216px] rounded-full shadow-2xl"
            />
          </div>
          <div className="flex flex-col gap-2 w-full max-w-xs">
            <PlaybackActions tracks={playerTracks} emptyReason="No playable tracks for this artist" />
            <ShareButton
              kind="artist"
              id={`artist:${artist.id}`}
              title={artist.name}
              sub={pluralize(artist.trackCount, "song")}
              artworkUrl={artist.imagePath}
              className="ml-2"
            />
          </div>
        </div>

        {/* Right: Artist info and sections */}
        <div className="flex-1 min-w-0 space-y-6">
          <div className="space-y-3">
            <div className="text-xs font-medium uppercase tracking-wide text-fg-faint">Artist</div>
            <h1 className="truncate text-4xl font-bold text-fg">{artist.name}</h1>
            <div className="text-fg-dim">
              {pluralize(artist.albumCount, "album")} · {pluralize(artist.trackCount, "song")}
            </div>
            <RatingStars
              trackId={`artist:${id}`}
              entityLabel="artist"
              currentRating={rating}
              onRate={(value) => setRating("artist", String(id), value)}
              size="sm"
            />
          </div>

          {/* Popular tracks */}
          <section className="mb-6">
            <div className="flex items-baseline justify-between mb-3">
              <SectionTitle count={tracks.length}>Popular tracks</SectionTitle>
              {hasMore && (
                <button
                  type="button"
                  onClick={() => setShowAllTracks((s) => !s)}
                  className="flex items-center gap-1 text-sm text-fg-dim hover:text-fg transition-colors"
                >
                  {showAllTracks ? "See less" : "See more"}
                </button>
              )}
            </div>
            {tracksQuery.error ? (
              <ErrorNotice title="Could not load tracks" message={tracksQuery.error} />
            ) : visibleTracks.length === 0 ? (
              <EmptyState
                icon={Users}
                title="No tracks yet"
                description="Tracks for this artist will appear here."
              />
            ) : (
              <GlassPanel strong className="p-4">
                <TrackList
                  tracks={visibleTracks}
                  columns={{ ...LIBRARY_COLUMNS, artist: false, artistSubtitle: false }}
                  showHeader={false}
                />
              </GlassPanel>
            )}
          </section>

          {/* Albums */}
          {albums.length > 0 && (
            <section className="mb-6">
              <SectionTitle count={albums.length}>Albums</SectionTitle>
              <GlassPanel strong className="p-4">
                <CardGrid>
                  {albums.map((album) => (
                    <AlbumCard key={album.id} album={album} />
                  ))}
                </CardGrid>
              </GlassPanel>
            </section>
          )}

          {/* Singles */}
          {singles.length > 0 && (
            <section className="mb-6">
              <SectionTitle count={singles.length}>Singles</SectionTitle>
              <GlassPanel strong className="p-4">
                <CardGrid>
                  {singles.map((album) => (
                    <AlbumCard key={album.id} album={album} />
                  ))}
                </CardGrid>
              </GlassPanel>
            </section>
          )}
        </div>
      </div>
    </PageScroll>
  );
}
