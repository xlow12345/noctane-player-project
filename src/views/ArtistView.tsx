import { useMemo, useState } from "react";
import { Users } from "lucide-react";
import { AlbumCard } from "@/components/library/Cards";
import { LIBRARY_COLUMNS } from "@/components/library/trackColumns";
import { TrackList } from "@/components/library/TrackList";
import { EmptyState } from "@/components/ui/EmptyState";
import { ErrorNotice } from "@/components/ui/ErrorNotice";
import { Button } from "@/components/ui/Button";
import { PageScroll } from "@/components/ui/Layout";
import { MusicDetailHeader, MusicLoading, MusicSection } from "@/components/ui/MusicPage";
import { useLibraryQuery } from "@/hooks/useLibraryQuery";
import { libraryApi } from "@/services/libraryApi";
import { useLibraryStore } from "@/store/libraryStore";
import { pluralize } from "@/utils/format";
import { LibraryGate } from "./LibraryGate";
import { PlaybackActions } from "./PlaybackActions";
import { localQueue } from "@/playback/sources";
import { ShareButton } from "@/components/ui/ShareButton";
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
    <PageScroll className="music-page">
      <MusicDetailHeader
        kind="artist"
        path={artist.imagePath}
        title={artist.name}
        metadata={<><span>{pluralize(artist.albumCount, "album")}</span><span>{pluralize(artist.trackCount, "song")}</span></>}
        actions={(
          <>
            <PlaybackActions tracks={playerTracks} emptyReason="No playable tracks for this artist" />
            <ShareButton kind="artist" id={`artist:${artist.id}`} title={artist.name} sub={pluralize(artist.trackCount, "song")} artworkUrl={artist.imagePath} />
            <RatingStars trackId={`artist:${id}`} entityLabel="artist" currentRating={rating} onRate={(value) => setRating("artist", String(id), value)} size="sm" />
          </>
        )}
      />
      <MusicSection title="Popular tracks" count={tracksQuery.data ? tracks.length : undefined} action={hasMore && (
        <Button variant="ghost" onClick={() => setShowAllTracks((show) => !show)}>
          {showAllTracks ? "See less" : "See more"}
        </Button>
      )}>
        {tracksQuery.error ? (
          <ErrorNotice title="Could not load tracks" message={tracksQuery.error} />
        ) : !tracksQuery.data && tracksQuery.loading ? (
          <MusicLoading label="Loading tracks…" />
        ) : visibleTracks.length === 0 ? (
          <EmptyState icon={Users} title="No tracks yet" description="Tracks for this artist will appear here." />
        ) : (
          <TrackList tracks={visibleTracks} columns={{ ...LIBRARY_COLUMNS, artist: false, artistSubtitle: false }} rowHeight={56} presentation="music" />
        )}
      </MusicSection>
      {albums.length > 0 && (
        <MusicSection title="Albums" count={albums.length}>
          <div className="music-release-grid">{albums.map((album) => <AlbumCard key={album.id} album={album} />)}</div>
        </MusicSection>
      )}
      {singles.length > 0 && (
        <MusicSection title="Singles" count={singles.length}>
          <div className="music-release-grid">{singles.map((album) => <AlbumCard key={album.id} album={album} />)}</div>
        </MusicSection>
      )}
    </PageScroll>
  );
}
