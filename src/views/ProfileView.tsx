import { useState, useMemo } from "react";
import { Music, Disc3, ListMusic, Heart, LogOut } from "lucide-react";
import { GlassPanel } from "@/components/ui/GlassPanel";
import { Artwork } from "@/components/ui/Artwork";
import { EntityLink } from "@/components/library/EntityLink";
import { PlaylistCard } from "@/components/library/Cards";
import { TrackList } from "@/components/library/TrackList";
import { LIBRARY_COLUMNS } from "@/components/library/trackColumns";
import { EmptyState } from "@/components/ui/EmptyState";
import { useLibraryStore } from "@/store/libraryStore";
import { useRatingStore } from "@/store/ratingStore";
import { useAuthStore } from "@/store/authStore";
import { navigate } from "@/store/navigationStore";
import { cn } from "@/utils/cn";
import { pluralize } from "@/utils/format";
import { UNKNOWN_ARTIST } from "@/library/search";
import type { Track } from "@/types/music";
import { isAuthenticatedOnline } from "@/types/auth";
import { useShallow } from "zustand/react/shallow";

type ProfileTab = "overview" | "playlists" | "activity" | "ratings";

const TABS: ProfileTab[] = ["overview", "playlists", "activity", "ratings"];

const TAB_LABELS: Record<ProfileTab, string> = {
  overview: "Overview",
  playlists: "Playlists",
  activity: "Activity",
  ratings: "Ratings",
};

const TAB_ICONS: Record<ProfileTab, typeof Music> = {
  overview: Music,
  playlists: ListMusic,
  activity: Heart,
  ratings: Disc3,
};

export function ProfileView({ id }: { id: string }) {
  const [activeTab, setActiveTab] = useState<ProfileTab>("overview");

  const { session_status, user, error, signOut } = useAuthStore(
    useShallow((s) => ({
      session_status: s.session_status,
      user: s.user,
      error: s.error,
      signOut: s.signOut,
    })),
  );

  const { tracks, artists, albums, playlists } = useLibraryStore(useShallow((s) => ({
    tracks: s.tracks,
    artists: s.artists,
    albums: s.albums,
    playlists: s.playlists,
  })));
  const ratings = useRatingStore((s) => s.ratings);

  const topArtists = useMemo(
    () => [...artists].sort((a, b) => b.trackCount - a.trackCount).slice(0, 5),
    [artists],
  );

  const topTracks = useMemo(
    () => [...tracks].sort((a, b) => b.addedAt - a.addedAt).slice(0, 10),
    [tracks],
  );

  const ratedTracks = useMemo(() => {
    return Object.entries(ratings)
      .filter(([key]) => key.startsWith("track:"))
      .map(([key, rating]) => {
        const localId = key.slice("track:".length).replace(/^local:/, "");
        const id = Number(localId);
        const track = tracks.find((t) => t.id === id);
        return { track, rating };
      })
      .filter((entry): entry is { track: Track; rating: number } => entry.track !== undefined)
      .sort((a, b) => b.rating - a.rating)
      .slice(0, 10);
  }, [ratings, tracks]);

  const isOwnProfile = id === "me" || id === user?.userId;
  if (!isOwnProfile) {
    return (
      <EmptyState
        icon={Music}
        title="Public profile unavailable"
        description="This build has no public profile lookup or social data service."
        action={<button type="button" onClick={() => navigate({ page: "home" })} className="rounded-lg bg-elevated px-4 py-2 text-sm">Go home</button>}
      />
    );
  }

  return (
    <div className="lovable-profile flex h-full flex-col bg-app text-fg">
      <div className="relative h-36 shrink-0 overflow-hidden bg-gradient-to-r from-accent/80 via-accent-pink/60 to-sky-500/50">
        <div className="absolute inset-0 bg-gradient-to-b from-transparent to-app/80" />
      </div>

      <div className="relative z-10 -mt-16 flex min-h-0 flex-1 flex-col">
        <div className="flex flex-wrap items-end gap-5 px-8 pb-4">
          <div className="relative z-20 shrink-0">
            <Artwork
              path={null}
              kind="artist"
              className="h-36 w-36 rounded-full border-4 border-app shadow-2xl"
            />
          </div>

          <div className="flex-1 min-w-0">
            <h1 className="text-3xl font-bold tracking-tight">{user?.name || "Local listener"}</h1>
            <p className="mt-1 text-sm text-fg-dim">{user ? `@${user.userId} · ${user.email}` : "Local profile · This device"}</p>
            <p className="mt-2 text-sm text-fg-dim">{error || "Public bio and profile editing require a profile service."}</p>
          </div>
          <button type="button" onClick={() => navigate({ page: "settings" })} className="rounded-full bg-accent px-5 py-2.5 font-semibold text-surface shadow-lg hover:bg-accent-strong">Account settings</button>
        </div>

        <div className="px-8 py-2">
          <div className="flex flex-wrap items-center gap-x-6 gap-y-2 border-b border-line pb-4 text-sm">
            <span><b className="text-fg">{playlists.length}</b> Playlists</span>
            <span><b className="text-fg">{Object.keys(ratings).length}</b> Ratings</span>
            <span className="text-fg-faint">Follower and following counts need the social backend.</span>
          </div>
        </div>

        <div className="px-8 py-2">
          <div className="grid grid-cols-1 md:grid-cols-2 lg:grid-cols-4 gap-4">
            <StatCard label="Songs" value={tracks.length} icon={<Music className="h-5 w-5 text-accent" />} />
            <StatCard label="Artists" value={artists.length} icon={<Disc3 className="h-5 w-5 text-accent" />} />
            <StatCard label="Albums" value={albums.length} icon={<ListMusic className="h-5 w-5 text-accent" />} />
            <StatCard label="Playlists" value={playlists.length} icon={<Heart className="h-5 w-5 text-accent" />} />
          </div>
        </div>

        <div className="px-8 py-2">
          <div className="flex gap-1 overflow-x-auto pb-2">
            {TABS.map((tab) => {
              const isActive = activeTab === tab;
              const Icon = TAB_ICONS[tab];
              return (
                <button
                  key={tab}
                  type="button"
                  onClick={() => setActiveTab(tab)}
                  className={cn(
                    "flex items-center gap-2 px-4 py-2 rounded-xl min-w-[120px] transition-all duration-200",
                    isActive
                      ? "bg-accent/10 border border-accent/30 text-accent"
                      : "bg-transparent text-fg-dim hover:bg-white/5 hover:text-fg",
                  )}
                >
                  <Icon className={cn("h-4 w-4 shrink-0", isActive ? "text-accent" : "text-fg-dim")} />
                  <span className="text-sm font-medium">{TAB_LABELS[tab]}</span>
                </button>
              );
            })}
          </div>
        </div>

        <div className="flex-1 overflow-y-auto px-8 py-4">
          {activeTab === "overview" && (
            <div className="space-y-6">
              {topArtists.length > 0 && (
                <GlassPanel strong className="p-6">
                  <div className="flex items-center justify-between">
                    <div>
                      <h3 className="text-lg font-bold text-fg">Top artists</h3>
                      <p className="text-sm text-fg-faint">From your library</p>
                    </div>
                  </div>
                  <div className="mt-4 flex gap-4 overflow-x-auto pb-2">
                    {topArtists.map((artist, i) => (
                      <div key={artist.id} className="flex flex-col items-center gap-2 w-48 shrink-0">
                        <Artwork
                          path={artist.imagePath}
                          kind="artist"
                          className="h-48 w-full rounded-xl shadow-lg"
                        />
                        <div className="truncate font-medium text-fg">{artist.name}</div>
                        <div className="text-xs text-fg-faint">
                          {pluralize(artist.trackCount, "song")}
                        </div>
                      </div>
                    ))}
                  </div>
                </GlassPanel>
              )}
              {topTracks.length > 0 && (
                <GlassPanel strong className="p-6">
                  <div className="flex items-center justify-between">
                    <div>
                      <h3 className="text-lg font-bold text-fg">Recently added</h3>
                      <p className="text-sm text-fg-faint">From this device’s library</p>
                    </div>
                  </div>
                  <TrackList
                    tracks={topTracks}
                    columns={{ ...LIBRARY_COLUMNS, artist: false, artistSubtitle: false }}
                    showHeader={false}
                    rowHeight={52}
                  />
                </GlassPanel>
              )}
              {topArtists.length === 0 && topTracks.length === 0 && (
                <EmptyState
                  icon={Music}
                  title="Your library is empty"
                  description="Import some music to see it here."
                />
              )}
            </div>
          )}
          {activeTab === "playlists" && (
            <div className="space-y-6">
              {playlists.length > 0 ? (
                <>
                  <div className="flex items-center justify-between">
                    <h3 className="text-lg font-bold text-fg">Your playlists</h3>
                  </div>
                  <div className="grid grid-cols-1 sm:grid-cols-2 lg:grid-cols-3 gap-4">
                    {playlists.map((playlist) => (
                      <PlaylistCard key={playlist.id} playlist={playlist} />
                    ))}
                  </div>
                </>
              ) : (
                <EmptyState
                  icon={ListMusic}
                  title="No playlists yet"
                  description="Create a playlist and it will show up here."
                />
              )}
            </div>
          )}
          {activeTab === "activity" && (
            <div className="flex flex-1 flex-col items-center justify-center py-12 text-center">
              <Heart className="h-12 w-12 text-fg-faint mb-4" />
              <h3 className="text-lg font-bold text-fg">Listening activity unavailable</h3>
              <p className="max-w-md text-sm text-fg-faint">No listening-history or social activity store is configured in this build.</p>
            </div>
          )}
          {activeTab === "ratings" && (
            <div className="space-y-6">
              {ratedTracks.length > 0 ? (
                <>
                  <div className="flex items-center justify-between">
                    <div>
                      <h3 className="text-lg font-bold text-fg">Your ratings</h3>
                      <p className="text-sm text-fg-faint">Rate your favorite tracks and albums.</p>
                    </div>
                  </div>
                  <div className="mt-4 space-y-4">
                    {ratedTracks.map(({ track, rating }) => (
                      <div key={track.id} className="flex items-center gap-4">
                        <Artwork
                          path={track.artworkPath}
                          kind="track"
                          className="h-12 w-12 rounded-md"
                        />
                        <div className="flex-1 min-w-0">
                          <div className="text-sm font-medium truncate text-fg">{track.title}</div>
                          <div className="text-xs text-fg-faint truncate">
                            {track.artistName ?? UNKNOWN_ARTIST}
                          </div>
                        </div>
                        <div className="flex items-center gap-1 text-accent">
                          {Array.from({ length: rating }, (_, star) => (
                            <span key={star} className="text-xs">★</span>
                          ))}
                          {Array.from({ length: 5 - rating }, (_, star) => (
                            <span key={star} className="text-xs text-fg-faint">★</span>
                          ))}
                        </div>
                      </div>
                    ))}
                  </div>
                </>
              ) : (
                <EmptyState
                  icon={Disc3}
                  title="No ratings yet"
                  description="Rate your favorite tracks and albums to see them here."
                />
              )}
            </div>
          )}
        </div>

        {isAuthenticatedOnline(session_status) && <div className="px-8 py-3"><button type="button" onClick={() => void signOut()} className="flex items-center gap-2 rounded-lg px-3 py-2 text-sm text-fg-dim hover:bg-white/5 hover:text-fg"><LogOut className="h-4 w-4" />Sign out</button></div>}
      </div>
    </div>
  );
}

function StatCard({ label, value, icon }: { label: string; value: number; icon: React.ReactNode }) {
  return (
    <GlassPanel className="p-4 flex items-center gap-3">
      <div className="flex h-10 w-10 items-center justify-center rounded-xl bg-accent/10 text-accent">
        {icon}
      </div>
      <div className="flex flex-col">
        <span className="text-xs text-fg-faint">{label}</span>
        <span className="text-lg font-bold text-fg">{value}</span>
      </div>
    </GlassPanel>
  );
}
