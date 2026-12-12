import { useMemo, useState } from "react";
import { ListMusic, Users } from "lucide-react";
import { TrackList } from "@/components/library/TrackList";
import { PLAYLIST_COLUMNS } from "@/components/library/trackColumns";
import { Artwork } from "@/components/ui/Artwork";
import { Button } from "@/components/ui/Button";
import { CollaborativePlaylistModal } from "@/components/ui/CollaborativePlaylistModal";
import { EmptyState } from "@/components/ui/EmptyState";
import { ErrorNotice } from "@/components/ui/ErrorNotice";
import { PageScroll } from "@/components/ui/Layout";
import { MusicDetailHeader, MusicLoading, MusicSection } from "@/components/ui/MusicPage";
import { ShareButton } from "@/components/ui/ShareButton";
import { useLibraryQuery } from "@/hooks/useLibraryQuery";
import { localQueue } from "@/playback/sources";
import { libraryApi } from "@/services/libraryApi";
import { useCollaborativePlaylistStore } from "@/store/collaborativePlaylistStore";
import { navigate } from "@/store/navigationStore";
import { usePlayerStore } from "@/store/playerStore";
import type { PlaylistDetail } from "@/types/music";
import { formatTotalDuration, pluralize } from "@/utils/format";
import { LibraryGate } from "./LibraryGate";
import { PlaybackActions } from "./PlaybackActions";

export function PlaylistView({ id }: { id: number }) {
  return (
    <LibraryGate collection>
      <PlaylistContent id={id} />
    </LibraryGate>
  );
}

function PlaylistContent({ id }: { id: number }) {
  const [attempt, setAttempt] = useState(0);
  const { data: playlist, loading, error } = useLibraryQuery(() => libraryApi.getPlaylist(id), [id, attempt]);
  if (error) return <ErrorNotice title="Could not open playlist" message={error} onRetry={() => setAttempt((value) => value + 1)} />;
  if (!playlist) return loading ? (
    <PageScroll className="music-page"><MusicLoading label="Loading playlist…" detail="playlist" /></PageScroll>
  ) : <EmptyState icon={ListMusic} title="Playlist not found" />;
  return <PlaylistDetailPage playlist={playlist} />;
}

function PlaylistDetailPage({ playlist }: { playlist: PlaylistDetail }) {
  const playlistId = String(playlist.id);
  const isCollaborative = useCollaborativePlaylistStore((state) => state.isCollaborative(playlistId));
  const [collabOpen, setCollabOpen] = useState(false);
  const tracks = useMemo(() => playlist.entries.map((entry) => entry.track), [playlist.entries]);
  const playable = useMemo(() => localQueue(tracks), [tracks]);
  const covers = [...new Set(tracks.slice(0, 4).flatMap((track) => track.artworkPath ? [track.artworkPath] : []))];

  function shufflePlaylist() {
    const shuffled = [...playable];
    for (let i = shuffled.length - 1; i > 0; i--) {
      const j = Math.floor(Math.random() * (i + 1));
      [shuffled[i], shuffled[j]] = [shuffled[j], shuffled[i]];
    }
    usePlayerStore.getState().playQueue(shuffled, 0);
  }

  return (
    <PageScroll className="music-page collection-standalone">
      <MusicDetailHeader
        kind="playlist"
        title={playlist.name}
        path={playlist.artworkPath ?? covers[0]}
        cover={!playlist.artworkPath && covers.length > 1 ? (
          <div className="music-detail-cover playlist-collage" data-covers={covers.length}>
            {covers.map((path) => <Artwork key={path} kind="track" path={path} className="playlist-collage-tile" />)}
          </div>
        ) : undefined}
        metadata={(
          <>
            <span>{pluralize(playlist.trackCount, "song")}</span>
            {playlist.durationMs > 0 && <span>{formatTotalDuration(playlist.durationMs)}</span>}
            {isCollaborative && <span>Collaborative</span>}
          </>
        )}
        actions={(
          <>
            <PlaybackActions tracks={playable} onShuffle={shufflePlaylist} emptyReason="No playable tracks in this playlist" />
            <ShareButton kind="playlist" id={playlistId} title={playlist.name} sub={pluralize(playlist.trackCount, "song")} artworkUrl={playlist.artworkPath ?? covers[0]} />
            {isCollaborative && (
              <Button onClick={() => setCollabOpen(true)}><Users size={16} aria-hidden="true" /> Collaboration details</Button>
            )}
          </>
        )}
      />
      <MusicSection title="Tracklist" className="collection-section">
        {tracks.length > 0 ? (
          <TrackList tracks={tracks} columns={PLAYLIST_COLUMNS} numbering="position" rowHeight={56} presentation="music" />
        ) : (
          <EmptyState icon={ListMusic} title="This playlist is empty" description="Playlist editing is unavailable in this build." action={<Button onClick={() => navigate({ page: "home" })}>Browse music</Button>} />
        )}
      </MusicSection>
      {collabOpen && <CollaborativePlaylistModal open onClose={() => setCollabOpen(false)} playlistName={playlist.name} />}
    </PageScroll>
  );
}
