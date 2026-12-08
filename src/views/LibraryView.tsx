import { useMemo, useState } from "react";
import { Disc3, Grid, Heart, List, ListMusic, Music, Search, Users } from "lucide-react";
import { AlbumCard, ArtistCard, PlaylistCard } from "@/components/library/Cards";
import { CardGrid, PageScroll } from "@/components/ui/Layout";
import { EmptyState } from "@/components/ui/EmptyState";
import { VirtualTrackList } from "@/components/library/VirtualTrackList";
import { LIBRARY_COLUMNS } from "@/components/library/trackColumns";
import { matchesText, matchesTrack } from "@/library/search";
import { pluralize } from "@/utils/format";
import type { Album, Artist, Playlist } from "@/types/music";
import { navigate } from "@/store/navigationStore";
import { useLibraryStore } from "@/store/libraryStore";
import { useNavigationStore } from "@/store/navigationStore";
import { LibraryGate } from "./LibraryGate";
import { cn } from "@/utils/cn";
import { useShallow } from "zustand/react/shallow";

type LibraryTab = "albums" | "artists" | "songs" | "playlists" | "liked";

const LIBRARY_TABS: { id: LibraryTab; label: string; icon: React.ElementType }[] = [
  { id: "albums", label: "Albums", icon: Disc3 },
  { id: "artists", label: "Artists", icon: Users },
  { id: "songs", label: "Songs", icon: Music },
  { id: "playlists", label: "Playlists", icon: ListMusic },
  { id: "liked", label: "Liked Songs", icon: Heart },
];

/** Segmented tab row matching the HTML reference .seg. */
function LibraryTabs({ activeTab, onChange }: { activeTab: LibraryTab; onChange: (id: LibraryTab) => void }) {
  return (
    <div className="flex flex-wrap gap-1 px-8 pb-2">
      {LIBRARY_TABS.map(({ id, label, icon: Icon }) => {
        const isActive = activeTab === id;
        return (
          <button
            key={id}
            type="button"
            onClick={() => onChange(id)}
            aria-current={isActive ? "true" : undefined}
            className={cn(
              "flex items-center gap-2 rounded-xl px-3 py-1.5 text-sm transition-all duration-200",
              isActive
                ? "bg-accent/10 border border-accent/30 text-accent shadow-[0_0_20px_rgba(123,92,255,0.15)]"
                : "bg-white/5 border border-transparent text-fg-dim hover:bg-white/10 hover:text-fg",
            )}
          >
            <Icon className={cn("h-4 w-4", isActive ? "text-accent" : "text-fg-dim")} />
            <span>{label}</span>
          </button>
        );
      })}
    </div>
  );
}

/** Filter input + grid/list toggle matching the HTML reference .ctl. */
function LibraryControls({ query, setQuery, layout, setLayout }: { query: string; setQuery: (q: string) => void; layout: "grid" | "list"; setLayout: (l: "grid" | "list") => void }) {
  const isGrid = layout === "grid";
  return (
    <div className="px-8 pb-4">
      <div className="flex items-center gap-4">
        <div className="flex items-center gap-2 h-9 flex-1 max-w-md">
          <Search className="h-4 w-4 shrink-0 text-fg-faint" />
          <input
            type="text"
            value={query}
            onChange={(e) => setQuery(e.target.value)}
            placeholder="Filter library"
            className="flex-1 bg-transparent text-sm text-fg outline-none"
            autoComplete="off"
            spellCheck={false}
          />
        </div>
        <div className="flex gap-1">
          <button
            type="button"
            onClick={() => setLayout("grid")}
            aria-label="Grid view"
            className={cn(
              "flex h-9 w-9 items-center justify-center rounded-xl transition-all duration-200",
              isGrid ? "bg-accent text-accent-strong" : "bg-white/5 text-fg-dim hover:bg-white/10 hover:text-fg",
            )}
          >
            <Grid className="h-4 w-4" />
          </button>
          <button
            type="button"
            onClick={() => setLayout("list")}
            aria-label="List view"
            className={cn(
              "flex h-9 w-9 items-center justify-center rounded-xl transition-all duration-200",
              !isGrid ? "bg-accent text-accent-strong" : "bg-white/5 text-fg-dim hover:bg-white/10 hover:text-fg",
            )}
          >
            <List className="h-4 w-4" />
          </button>
        </div>
      </div>
    </div>
  );
}

/** Albums rendered as a list row (HTML reference .lr). */
function AlbumListRow({ album }: { album: Album }) {
  return (
    <button
      type="button"
      onClick={() => navigate({ page: "album", id: album.id })}
      className="flex items-center gap-3 rounded-lg px-3 py-2 bg-elevated hover:bg-white/5 transition-all duration-200"
    >
      <div className="relative aspect-square shrink-0">
        <div className="h-10 w-10 rounded-lg overflow-hidden">
          {album.artworkPath ? (
            <img src={album.artworkPath} alt="" className="h-full w-full object-cover" />
          ) : (
            <div className="h-full w-full bg-white/10 flex items-center justify-center text-fg-faint">
              <Disc3 className="h-5 w-5" />
            </div>
          )}
        </div>
      </div>
      <div className="min-w-0">
        <div className="truncate font-medium text-fg">{album.title}</div>
        <div className="text-xs text-fg-faint truncate">
          {album.artistName ?? "Unknown Artist"}
          {album.year ? ` · ${album.year}` : ""}
        </div>
      </div>
    </button>
  );
}

/** Artists rendered in a wrapped row (HTML reference arc-style). */
function ArtistsGrid({ artists }: { artists: Artist[] }) {
  return (
    <div className="flex flex-wrap gap-4">
      {artists.map((artist) => (
        <div key={artist.id} className="w-48 shrink-0">
          <ArtistCard artist={artist} />
        </div>
      ))}
    </div>
  );
}

function AlbumsGrid({ albums }: { albums: Album[] }) {
  return (
    <CardGrid>
      {albums.map((album) => (
        <AlbumCard key={album.id} album={album} />
      ))}
    </CardGrid>
  );
}

function AlbumsList({ albums }: { albums: Album[] }) {
  return (
    <div className="flex flex-col gap-1">
      {albums.map((album) => (
        <AlbumListRow key={album.id} album={album} />
      ))}
    </div>
  );
}

function PlaylistsGrid({ playlists }: { playlists: Playlist[] }) {
  return (
    <CardGrid>
      {playlists.map((playlist) => (
        <PlaylistCard key={playlist.id} playlist={playlist} artworkPath={playlist.artworkPath} />
      ))}
    </CardGrid>
  );
}

/** Unified library page: all tabs in one view matching the HTML reference library(). */
export function LibraryView() {
  const [tab, setTab] = useState<LibraryTab>("albums");
  const [layout, setLayout] = useState<"grid" | "list">("grid");

  const { albums, artists, tracks, playlists, likedTracks } = useLibraryStore(useShallow((s) => ({
    albums: s.albums,
    artists: s.artists,
    tracks: s.tracks,
    playlists: s.playlists,
    likedTracks: s.likedTracks,
  })));

  const query = useNavigationStore((s) => s.query).trim();
  const setQuery = useNavigationStore.getState().setQuery;

  const visibleAlbums = useMemo(
    () => albums.filter((a) => matchesText(query, a.title, a.artistName)),
    [albums, query],
  );
  const visibleArtists = useMemo(() => artists.filter((a) => matchesText(query, a.name)), [artists, query]);
  const visiblePlaylists = useMemo(() => playlists.filter((p) => matchesText(query, p.name)), [playlists, query]);
  const visibleTracks = useMemo(() => tracks.filter((t) => matchesTrack(t, query)), [tracks, query]);
  const visibleLiked = useMemo(() => likedTracks.filter((t) => matchesTrack(t, query)), [likedTracks, query]);

  return (
    <LibraryGate>
      <div className="flex flex-1 flex-col min-h-0">
        <div className="px-8 pt-2 pb-4">
          <h1 className="text-2xl font-bold text-fg">Your Library</h1>
        </div>
        <LibraryTabs activeTab={tab} onChange={setTab} />
        <LibraryControls query={query} setQuery={setQuery} layout={layout} setLayout={setLayout} />
        <div className="flex-1 min-h-0 overflow-y-auto">
          {tab === "albums" ? (
            albums.length === 0 ? (
              <EmptyState
                icon={Disc3}
                title="No albums yet"
                description="Albums are created from the tags of the music you import."
              />
            ) : visibleAlbums.length === 0 ? (
              <EmptyState icon={Disc3} title="No matching albums" description={`Nothing matches “${query}”.`} />
            ) : layout === "grid" ? (
              <PageScroll><AlbumsGrid albums={visibleAlbums} /></PageScroll>
            ) : (
              <PageScroll><AlbumsList albums={visibleAlbums} /></PageScroll>
            )
          ) : tab === "artists" ? (
            artists.length === 0 ? (
              <EmptyState
                icon={Users}
                title="No artists yet"
                description="Artists are created from the tags of the music you import."
              />
            ) : visibleArtists.length === 0 ? (
              <EmptyState icon={Users} title="No matching artists" description={`Nothing matches “${query}”.`} />
            ) : (
              <PageScroll><ArtistsGrid artists={visibleArtists} /></PageScroll>
            )
          ) : tab === "songs" ? (
            tracks.length === 0 ? (
              <EmptyState
                icon={Music}
                title="No songs yet"
                description="Import a folder of music and your songs will appear here."
              />
            ) : visibleTracks.length === 0 ? (
              <EmptyState icon={Music} title="No matching songs" description={`Nothing matches “${query}”.`} />
            ) : (
              <PageScroll>
                <p className="px-8 pb-2 text-xs text-fg-faint">{pluralize(visibleTracks.length, "song")}</p>
                <VirtualTrackList tracks={visibleTracks} />
              </PageScroll>
            )
          ) : tab === "playlists" ? (
            playlists.length === 0 ? (
              <EmptyState
                icon={ListMusic}
                title="No playlists yet"
                description="Playlists you create will appear here."
              />
            ) : visiblePlaylists.length === 0 ? (
              <EmptyState icon={ListMusic} title="No matching playlists" description={`Nothing matches “${query}”.`} />
            ) : (
              <PageScroll><PlaylistsGrid playlists={visiblePlaylists} /></PageScroll>
            )
          ) : (
            /* liked */
            likedTracks.length === 0 ? (
              <EmptyState
                icon={Heart}
                title="No liked songs yet"
                description="Songs you like will be collected here."
              />
            ) : visibleLiked.length === 0 ? (
              <EmptyState icon={Heart} title="No matching songs" description={`Nothing matches “${query}”.`} />
            ) : (
              <PageScroll>
                <p className="px-8 pb-2 text-xs text-fg-faint">{pluralize(visibleLiked.length, "song")}</p>
                <VirtualTrackList tracks={visibleLiked} />
              </PageScroll>
            )
          )}
        </div>
      </div>
    </LibraryGate>
  );
}
