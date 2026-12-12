import { ChevronRight, Search } from "lucide-react";
import { CatalogAlbumCard, CatalogArtistCard } from "@/components/catalog/CatalogCards";
import { CatalogNotice } from "@/components/catalog/CatalogNotice";
import { CatalogTrackList } from "@/components/catalog/CatalogTrackList";
import { PlaylistCard } from "@/components/library/Cards";
import { TrackList } from "@/components/library/TrackList";
import { Button } from "@/components/ui/Button";
import { EmptyState } from "@/components/ui/EmptyState";
import { ErrorNotice } from "@/components/ui/ErrorNotice";
import { PageScroll } from "@/components/ui/Layout";
import { MusicLoading, MusicSection } from "@/components/ui/MusicPage";
import { useDebouncedValue } from "@/hooks/useDebouncedValue";
import { useLibraryQuery } from "@/hooks/useLibraryQuery";
import { matchesText } from "@/library/search";
import { libraryApi } from "@/services/libraryApi";
import { useLibraryStore } from "@/store/libraryStore";
import { useNavigationStore } from "@/store/navigationStore";
import { useScopeStore } from "@/store/scopeStore";
import type { SearchResults } from "@/types/catalog";
import { useOnlineSearch } from "./online/useOnlineSearch";

const TRACKS_SHOWN = 12;
const ALBUMS_SHOWN = 12;
const ARTISTS_SHOWN = 3;
const SEARCH_SUGGESTIONS = ["ember", "Ilse", "glass", "orbit", "Aya"];
const SEARCH_COLUMNS = { album: true };
const LOCAL_COLUMNS = { artwork: true, album: true };

function openOnlineResults(page: "songs" | "artists") {
  useScopeStore.getState().setScope("online");
  useNavigationStore.getState().navigate({ page }, { keepQuery: true });
}

function LocalMatches() {
  const typed = useNavigationStore((s) => s.query).trim();
  const query = useDebouncedValue(typed, 200);
  const { data } = useLibraryQuery(async () => ({ query, tracks: query ? await libraryApi.searchTracks(query, 8) : [] }), [query]);
  const tracks = data?.query === typed ? data.tracks : [];
  const playlists = useLibraryStore((s) => s.playlists);
  const matchingPlaylists = playlists.filter((playlist) => matchesText(typed, playlist.name));
  return (
    <>
      {tracks.length > 0 && (
        <MusicSection title="Songs in your library" count={tracks.length}>
          <TrackList tracks={tracks} columns={LOCAL_COLUMNS} rowHeight={56} presentation="music" />
        </MusicSection>
      )}
      {matchingPlaylists.length > 0 && (
        <MusicSection title="Playlists in your library" count={matchingPlaylists.length}>
          <div className="music-release-grid">
            {matchingPlaylists.map((playlist) => <PlaylistCard key={playlist.id} playlist={playlist} />)}
          </div>
        </MusicSection>
      )}
    </>
  );
}

function SearchInput() {
  const query = useNavigationStore((s) => s.query);
  const setQuery = useNavigationStore.getState().setQuery;
  return (
    <header className="music-search-header">
      <h1 id="music-search-title">Search</h1>
      <div className="music-search-field">
        <Search size={19} aria-hidden="true" />
        <input
          type="search"
          aria-label="Search music"
          value={query}
          onChange={(event) => setQuery(event.target.value)}
          placeholder="Songs, artists, albums, and playlists"
          autoComplete="off"
          spellCheck={false}
        />
      </div>
    </header>
  );
}

function SearchChips() {
  const setQuery = useNavigationStore.getState().setQuery;
  return (
    <MusicSection title="Try a search">
      <div className="music-search-suggestions">
        {SEARCH_SUGGESTIONS.map((suggestion) => (
          <Button key={suggestion} onClick={() => setQuery(suggestion)}>{suggestion}</Button>
        ))}
      </div>
    </MusicSection>
  );
}

function OnlineMatches({ data }: { data: SearchResults }) {
  const { tracks, artists, albums } = data;
  return (
    <div className="music-search-results" data-split={tracks.length > 0 && (artists.length > 0 || albums.length > 0) ? "true" : undefined}>
      {tracks.length > 0 && (
        <MusicSection title="Songs" count={tracks.length} action={tracks.length > TRACKS_SHOWN && (
          <Button variant="ghost" onClick={() => openOnlineResults("songs")}>
            All songs <ChevronRight size={15} aria-hidden="true" />
          </Button>
        )}>
          <CatalogTrackList tracks={tracks.slice(0, TRACKS_SHOWN)} columns={SEARCH_COLUMNS} presentation="music" />
        </MusicSection>
      )}
      {(artists.length > 0 || albums.length > 0) && (
        <div className="music-search-discovery">
          {artists.length > 0 && (
            <MusicSection title="Artists" count={artists.length} className="music-artist-rail" action={artists.length > ARTISTS_SHOWN && (
              <Button variant="ghost" onClick={() => openOnlineResults("artists")}>
                All artists <ChevronRight size={15} aria-hidden="true" />
              </Button>
            )}>
              <div className="music-artist-matches">
                {artists.slice(0, ARTISTS_SHOWN).map((artist) => <CatalogArtistCard key={artist.key} artist={artist} />)}
              </div>
            </MusicSection>
          )}
          {albums.length > 0 && (
            <MusicSection title="Albums" count={albums.length}>
              <div className="music-release-grid">
                {albums.slice(0, ALBUMS_SHOWN).map((album) => <CatalogAlbumCard key={album.key} album={album} />)}
              </div>
            </MusicSection>
          )}
        </div>
      )}
    </div>
  );
}

export function SearchView() {
  const query = useNavigationStore((s) => s.query).trim();
  const search = useOnlineSearch();
  const data = search.data?.query === query ? search.data : null;
  const error = search.query === query ? search.error : null;

  return (
    <div className="music-search" aria-labelledby="music-search-title">
      <SearchInput />
      <PageScroll className="music-page music-search-body">
        {query ? (
          <>
            {data ? (
              <>
                <CatalogNotice stale={search.stale} providers={data.providers} onRetry={search.reload} />
                {data.tracks.length + data.artists.length + data.albums.length === 0 ? (
                  <div className="music-inline-state">
                    <EmptyState icon={Search} title="No online results" description={`Nothing matched “${query}” in connected music sources.`} />
                  </div>
                ) : <OnlineMatches data={data} />}
              </>
            ) : error ? <ErrorNotice title="Search failed" message={error} onRetry={search.reload} />
              : <MusicLoading label="Searching…" />}
            <LocalMatches />
          </>
        ) : <SearchChips />}
      </PageScroll>
    </div>
  );
}
