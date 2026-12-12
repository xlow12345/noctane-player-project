import { Disc3 } from "lucide-react";
import { EntityLink } from "@/components/library/EntityLink";
import { ALBUM_COLUMNS } from "@/components/library/trackColumns";
import { TrackList } from "@/components/library/TrackList";
import { EmptyState } from "@/components/ui/EmptyState";
import { ErrorNotice } from "@/components/ui/ErrorNotice";
import { PageScroll } from "@/components/ui/Layout";
import { MusicDetailHeader, MusicLoading, MusicSection } from "@/components/ui/MusicPage";
import { useLibraryQuery } from "@/hooks/useLibraryQuery";
import { UNKNOWN_ARTIST } from "@/library/search";
import { libraryApi } from "@/services/libraryApi";
import { useLibraryStore } from "@/store/libraryStore";
import { formatTotalDuration, pluralize } from "@/utils/format";
import { LibraryGate } from "./LibraryGate";
import { PlaybackActions } from "./PlaybackActions";
import { localQueue } from "@/playback/sources";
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
  const allAlbums = useLibraryStore((s) => s.albums);
  const rating = useRatingStore((s) => s.ratings[`album:${id}`] ?? null);
  const setRating = useRatingStore((s) => s.setRating);

  if (!album) return <EmptyState icon={Disc3} title="Album not found" />;
  const tracks = tracksQuery.data ?? [];

  const columns = { ...ALBUM_COLUMNS, artwork: true, artist: false };

  const playerTracks = localQueue(tracks);

  // Other albums by the same artist (discography "See more").
  const otherAlbums = allAlbums.filter((a) => a.artistId === album.artistId && a.id !== album.id);

  return (
    <PageScroll className="music-page">
      <MusicDetailHeader
        kind="album"
        path={album.artworkPath}
        title={album.title}
        metadata={(
          <>
            <EntityLink route={album.artistId !== null ? { page: "artist", id: album.artistId } : null} className="music-detail-credit">
              {album.artistName ?? UNKNOWN_ARTIST}
            </EntityLink>
            {album.year ? <span>{album.year}</span> : null}
            <span>{pluralize(album.trackCount, "song")}</span>
            {album.durationMs > 0 && <span>{formatTotalDuration(album.durationMs)}</span>}
          </>
        )}
        actions={(
          <>
            <PlaybackActions tracks={playerTracks} emptyReason="No playable tracks for this album" />
            <ShareButton kind="album" id={`album:${album.id}`} title={album.title} sub={album.artistName ?? UNKNOWN_ARTIST} artworkUrl={album.artworkPath} />
            <RatingStars trackId={`album:${id}`} entityLabel="album" currentRating={rating} onRate={(value) => setRating("album", String(id), value)} size="sm" />
          </>
        )}
      />
      <MusicSection title="Tracklist">
        {tracksQuery.error ? (
          <ErrorNotice title="Could not load tracklist" message={tracksQuery.error} />
        ) : !tracksQuery.data && tracksQuery.loading ? (
          <MusicLoading label="Loading tracks…" />
        ) : tracks.length > 0 ? (
          <TrackList tracks={tracks} columns={columns} numbering="trackNumber" rowHeight={56} presentation="music" />
        ) : <EmptyState icon={Disc3} title="No tracks yet" />}
      </MusicSection>
      {otherAlbums.length > 0 && (
        <MusicSection title={album.artistName ? `More from ${album.artistName}` : "Related albums"}>
          <div className="music-release-grid">{otherAlbums.map((release) => <AlbumCard key={release.id} album={release} />)}</div>
        </MusicSection>
      )}
    </PageScroll>
  );
}
