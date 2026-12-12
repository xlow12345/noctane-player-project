import { useMemo, useState } from "react";
import { Disc3, Grid, Heart, List, ListMusic, Music, Users } from "lucide-react";
import { AlbumCard, ArtistCard, Card } from "@/components/library/Cards";
import { CollectionFilter, CollectionHeader, PlaylistCollection } from "@/components/library/CollectionBrowse";
import { VirtualTrackList } from "@/components/library/VirtualTrackList";
import { EmptyState } from "@/components/ui/EmptyState";
import { PageScroll } from "@/components/ui/Layout";
import { MusicSection } from "@/components/ui/MusicPage";
import { matchesText, matchesTrack, UNKNOWN_ARTIST } from "@/library/search";
import { useLibraryStore } from "@/store/libraryStore";
import { useNavigationStore } from "@/store/navigationStore";
import type { Track } from "@/types/music";
import { ImportMusicButton, LibraryGate } from "./LibraryGate";

const COLLECTIONS = [
  { id: "albums", label: "Albums", icon: Disc3 },
  { id: "artists", label: "Artists", icon: Users },
  { id: "tracks", label: "Songs", icon: Music },
  { id: "playlists", label: "Playlists", icon: ListMusic },
  { id: "likedTracks", label: "Liked Songs", icon: Heart },
] as const;

type Collection = (typeof COLLECTIONS)[number]["id"];

export function LibraryView() {
  return (
    <LibraryGate collection>
      <LibraryContent />
    </LibraryGate>
  );
}

function LibraryContent() {
  const [collection, setCollection] = useState<Collection>("albums");
  const [layout, setLayout] = useState<"grid" | "list">("grid");
  const query = useNavigationStore((state) => state.query).trim();
  const albums = useLibraryStore((state) => state.albums);
  const artists = useLibraryStore((state) => state.artists);
  const tracks = useLibraryStore((state) => state.tracks);
  const playlists = useLibraryStore((state) => state.playlists);
  const likedTracks = useLibraryStore((state) => state.likedTracks);
  const counts = { albums: albums.length, artists: artists.length, tracks: tracks.length, playlists: playlists.length, likedTracks: likedTracks.length };
  const visibleAlbums = useMemo(() => query ? albums.filter((album) => matchesText(query, album.title, album.artistName)) : albums, [albums, query]);
  const visibleArtists = useMemo(() => query ? artists.filter((artist) => matchesText(query, artist.name)) : artists, [artists, query]);
  const selected = COLLECTIONS.find((item) => item.id === collection)!;
  const isTrackCollection = collection === "tracks" || collection === "likedTracks";

  return (
    <div className="collection-page">
      <div className="collection-chrome">
        <CollectionHeader title="Your Library"><ImportMusicButton /></CollectionHeader>
        <div className="collection-switcher" role="group" aria-label="Library collections">
          {COLLECTIONS.map(({ id, label, icon: Icon }) => (
            <button type="button" key={id} onClick={() => setCollection(id)} aria-pressed={collection === id}>
              <Icon size={16} aria-hidden="true" /> {label}<span>{counts[id]}</span>
            </button>
          ))}
        </div>
        <div className="collection-toolbar">
          <CollectionFilter label="Filter library" />
          {collection === "albums" && (
            <div className="collection-layout" role="group" aria-label="Album layout">
              <button type="button" aria-pressed={layout === "grid"} aria-label="Grid view" title="Grid view" onClick={() => setLayout("grid")}><Grid size={17} aria-hidden="true" /></button>
              <button type="button" aria-pressed={layout === "list"} aria-label="List view" title="List view" onClick={() => setLayout("list")}><List size={17} aria-hidden="true" /></button>
            </div>
          )}
        </div>
      </div>
      {isTrackCollection ? (
        <LibraryTracks key={collection} tracks={collection === "tracks" ? tracks : likedTracks} query={query} liked={collection === "likedTracks"} />
      ) : (
        <PageScroll className="music-page collection-page-scroll">
          <MusicSection title={selected.label} className="collection-section">
            {collection === "playlists" ? <PlaylistCollection playlists={playlists} query={query} /> : collection === "albums" ? (
              !visibleAlbums.length ? <EmptyState icon={Disc3} title={albums.length ? "No matching albums" : "No albums yet"} description={albums.length ? `Nothing matches “${query}”.` : "Albums appear when you import music with album tags."} /> : (
                <div className={layout === "grid" ? "music-release-grid collection-grid" : "collection-album-list"}>
                  {visibleAlbums.map((album) => layout === "grid" ? <AlbumCard key={album.id} album={album} /> : (
                    <Card key={album.id} inlineMetadata route={{ page: "album", id: album.id }} title={album.title} kind="album" artworkPath={album.artworkPath} subtitle={album.year ? `${album.artistName ?? UNKNOWN_ARTIST} · ${album.year}` : (album.artistName ?? UNKNOWN_ARTIST)} />
                  ))}
                </div>
              )
            ) : !visibleArtists.length ? (
              <EmptyState icon={Users} title={artists.length ? "No matching artists" : "No artists yet"} description={artists.length ? `Nothing matches “${query}”.` : "Artists appear when you import music with artist tags."} />
            ) : (
              <div className="music-release-grid collection-grid collection-artist-grid">
                {visibleArtists.map((artist) => <ArtistCard key={artist.id} artist={artist} />)}
              </div>
            )}
          </MusicSection>
        </PageScroll>
      )}
    </div>
  );
}

function LibraryTracks({ tracks, query, liked }: { tracks: Track[]; query: string; liked: boolean }) {
  const visible = useMemo(() => query ? tracks.filter((track) => matchesTrack(track, query)) : tracks, [tracks, query]);
  const title = liked ? "Liked Songs" : "Songs";
  return (
    <MusicSection title={title} count={visible.length} className="collection-track-section">
      {visible.length > 0 ? (
        <VirtualTrackList tracks={visible} presentation="music" label={title} />
      ) : (
        <EmptyState icon={liked ? Heart : Music} title={tracks.length ? "No matching songs" : liked ? "No liked songs yet" : "No songs yet"} description={tracks.length ? `Nothing matches “${query}”.` : liked ? "Saved likes appear here." : "Import music to fill your song collection."} />
      )}
    </MusicSection>
  );
}
