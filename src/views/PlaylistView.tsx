import { useState } from "react";
import { ListMusic, Play, Shuffle, Users, Plus } from "lucide-react";
import { Artwork } from "@/components/ui/Artwork";
import { PLAYLIST_COLUMNS } from "@/components/library/trackColumns";
import { TrackList } from "@/components/library/TrackList";
import { EmptyState } from "@/components/ui/EmptyState";
import { ErrorNotice } from "@/components/ui/ErrorNotice";
import { PageScroll } from "@/components/ui/Layout";
import { useLibraryQuery } from "@/hooks/useLibraryQuery";
import { libraryApi } from "@/services/libraryApi";
import { formatTotalDuration, pluralize } from "@/utils/format";
import { LibraryGate } from "./LibraryGate";
import { localQueue } from "@/playback/sources";
import { GlassPanel } from "@/components/ui/GlassPanel";
import { cn } from "@/utils/cn";
import { ShareButton } from "@/components/ui/ShareButton";
import { CollaborativePlaylistModal } from "@/components/ui/CollaborativePlaylistModal";
import { useCollaborativePlaylistStore } from "@/store/collaborativePlaylistStore";
import { usePlayerStore } from "@/store/playerStore";
import { navigate } from "@/store/navigationStore";
import type { PlaylistDetail } from "@/types/music";

export function PlaylistView({ id }: { id: number }) {
  return (
    <LibraryGate>
      <PlaylistContent id={id} />
    </LibraryGate>
  );
}

function PlaylistContent({ id }: { id: number }) {
  const { data: playlist, loading, error } = useLibraryQuery(() => libraryApi.getPlaylist(id), [id]);
  const isCollaborative = useCollaborativePlaylistStore((s) => s.isCollaborative);
  const [collabOpen, setCollabOpen] = useState(false);

  if (error) return <ErrorNotice title="Could not open playlist" message={error} />;
  if (!playlist) return loading ? null : <EmptyState icon={ListMusic} title="Playlist not found" />;

  const tracks = playlist.entries.map((e) => e.track);
  const isCollab = isCollaborative(String(id));
  const playerTracks = localQueue(tracks);

  // Collage artwork: up to 4 track artworks in a 2x2 grid.
  const collageImages = tracks.slice(0, 4).map((t) => t.artworkPath).filter((p): p is string => p != null);

  const { playQueue } = usePlayerStore.getState();

  const handlePlay = () => {
    if (playerTracks.length === 0) return;
    playQueue(playerTracks, 0);
  };

  const handleShuffle = () => {
    if (playerTracks.length === 0) return;
    const shuffled = [...playerTracks];
    for (let i = shuffled.length - 1; i > 0; i--) {
      const j = Math.floor(Math.random() * (i + 1));
      [shuffled[i], shuffled[j]] = [shuffled[j], shuffled[i]];
    }
    playQueue(shuffled, 0);
  };

  return (
    <PageScroll className="lovable-detail lovable-playlist-view">
      <div className="flex flex-col lg:flex-row items-start gap-8 pb-8 pt-2">
        {/* Left: Collage artwork + actions */}
        <div className="flex flex-col items-center gap-4 shrink-0">
          <div className="relative w-[216px] h-[216px] rounded-2xl shadow-2xl overflow-hidden">
            {collageImages.length > 0 ? (
              <div className="w-full h-full grid grid-cols-2 grid-rows-2 gap-1">
                {collageImages.map((src, i) => (
                  <img key={i} src={src} alt="" className="w-full h-full object-cover" />
                ))}
                {collageImages.length < 4 && (
                  <div
                    className={`w-full h-full ${
                      collageImages.length === 1
                        ? "col-span-2 row-span-2"
                        : collageImages.length === 2
                        ? "col-span-2"
                        : ""
                    } bg-white/5 flex items-center justify-center`}
                  >
                    <ListMusic className="h-8 w-8 text-fg-faint" />
                  </div>
                )}
              </div>
            ) : (
              <div className="w-full h-full bg-white/5 flex items-center justify-center">
                <ListMusic className="h-12 w-12 text-fg-faint" />
              </div>
            )}
          </div>
          <div className="flex flex-col gap-2 w-full max-w-xs">
            <button
              type="button"
              onClick={handlePlay}
              disabled={playerTracks.length === 0}
              aria-label="Play Playlist"
              className={cn(
                "flex items-center gap-2 w-full rounded-xl px-4 py-2 text-sm font-medium transition-all duration-200",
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
              onClick={handleShuffle}
              disabled={playerTracks.length === 0}
              aria-label="Shuffle"
              className={cn(
                "flex items-center gap-2 w-full rounded-xl px-4 py-2 text-sm font-medium transition-all duration-200",
                playerTracks.length === 0
                  ? "bg-white/5 text-fg-dim cursor-not-allowed opacity-40"
                  : "bg-elevated text-fg hover:bg-white/5 hover:text-fg",
              )}
            >
              <Shuffle className="h-4 w-4" />
              Shuffle
            </button>
            <button
              type="button"
              disabled
              title="Adding tracks requires playlist mutation commands in the SQLite backend."
              aria-label="Add songs"
              className="flex items-center gap-2 w-full rounded-xl px-4 py-2 text-sm font-medium bg-elevated text-fg hover:bg-white/5 hover:text-fg transition-all duration-200 disabled:opacity-40 disabled:cursor-not-allowed"
            >
              <Plus className="h-4 w-4" />
              Add Songs
            </button>
            <p className="px-2 text-xs text-fg-faint">Adding tracks requires playlist write commands that are not available in this build.</p>
            <button
              type="button"
              disabled={!isCollab}
              title="Shared playlists require a server-side collaboration service."
              onClick={() => setCollabOpen(true)}
              className="flex items-center gap-2 w-full rounded-xl px-4 py-2 text-sm font-medium bg-white/10 text-fg-dim transition-colors disabled:cursor-not-allowed disabled:opacity-50"
            >
              <Users className="h-4 w-4" />
              {isCollab ? "Collaboration details" : "Collaboration unavailable"}
            </button>
            {!isCollab && <p className="px-2 text-xs text-fg-faint">This build has no shared-playlist service.</p>}
            <ShareButton
              kind="playlist"
              id={String(id)}
              title={playlist.name}
              sub={`${pluralize(playlist.trackCount, "song")} · playlist`}
              artworkUrl={tracks.find((t) => t.artworkPath)?.artworkPath ?? null}
              className="ml-2 w-full"
            />
          </div>
        </div>

        {/* Right: Playlist info and tracklist */}
        <div className="flex-1 min-w-0 space-y-6">
          <div className="space-y-3">
            <div className="text-xs font-medium uppercase tracking-wide text-fg-faint">
              {isCollab ? "Collaborative Playlist" : "Playlist"}
            </div>
            <h1 className="truncate text-4xl font-bold text-fg">{playlist.name}</h1>
            <div className="text-fg-dim">
              {isCollab ? "Collaborative · Made by you" : "Made by you"}
              {playlist.trackCount > 0 && ` · ${pluralize(playlist.trackCount, "song")}`}
              {playlist.durationMs > 0 && ` · ${formatTotalDuration(playlist.durationMs)}`}
            </div>
          </div>

          <GlassPanel strong className="p-4">
            {tracks.length === 0 ? (
              <EmptyState
                icon={ListMusic}
                title="Nothing here yet"
                description="Find songs and add them to this playlist."
                action={
                  <button
                    type="button"
                    onClick={() => navigate({ page: "home" })}
                    className="flex items-center gap-2 rounded-md px-3 py-2 text-sm font-medium bg-accent text-accent-strong hover:bg-accent-strong"
                  >
                    <Play className="h-4 w-4" />
                    Browse music
                  </button>
                }
              />
            ) : (
              <TrackList tracks={tracks} columns={PLAYLIST_COLUMNS} numbering="position" />
            )}
          </GlassPanel>
        </div>
      </div>

      {collabOpen && (
        <CollaborativePlaylistModal
          open={collabOpen}
          onClose={() => setCollabOpen(false)}
          playlistName={playlist.name}
        />
      )}
    </PageScroll>
  );
}
