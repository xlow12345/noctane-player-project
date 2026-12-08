import { Loader2, Music, Search } from "lucide-react";
import { CatalogAlbumCard } from "@/components/catalog/CatalogCards";
import { CatalogTrackList } from "@/components/catalog/CatalogTrackList";
import { Shelf } from "@/components/catalog/Shelf";
import { TrackList } from "@/components/library/TrackList";
import { LIBRARY_COLUMNS } from "@/components/library/trackColumns";
import { EmptyState } from "@/components/ui/EmptyState";
import { ErrorNotice } from "@/components/ui/ErrorNotice";
import { SectionTitle } from "@/components/ui/Layout";
import { CatalogNotice } from "@/components/catalog/CatalogNotice";
import { useDebouncedValue } from "@/hooks/useDebouncedValue";
import { useLibraryQuery } from "@/hooks/useLibraryQuery";
import { libraryApi } from "@/services/libraryApi";
import { useNavigationStore } from "@/store/navigationStore";
import { useScopeStore } from "@/store/scopeStore";
import { useOnlineSearch } from "./online/useOnlineSearch";
import type { CatalogAlbum, CatalogArtist, CatalogTrack } from "@/types/catalog";

const TRACKS_SHOWN = 12;
const CARDS_SHOWN = 12;
const SEARCH_SUGGESTIONS = ["ember", "Ilse", "glass", "orbit", "Aya"];

/** Matches from the user's imported library, shown next to the online results. */
function LocalMatches() {
  const query = useDebouncedValue(useNavigationStore((s) => s.query), 200).trim();
  const { data } = useLibraryQuery(() => query ? libraryApi.searchTracks(query, 8) : Promise.resolve([]), [query]);
  if (!data || data.length === 0) return null;
  return (
    <section className="mb-10">
      <SectionTitle count={data.length}>In your library</SectionTitle>
      <TrackList tracks={data} columns={LIBRARY_COLUMNS} showHeader={false} rowHeight={56} />
    </section>
  );
}

/** Large prominent search input box matching the HTML reference .inp.sbx. */
function SearchInput() {
  const query = useNavigationStore((s) => s.query);
  const setQuery = useNavigationStore.getState().setQuery;
  return (
    <div className="px-8 pb-6">
      <div className="flex items-center gap-2 h-11 px-3 rounded-2xl border border-line bg-white/5 text-fg-faint focus-within:border-accent focus-within:text-fg transition-all duration-200">
        <Search className="h-5 w-5 shrink-0" />
        <input
          type="text"
          value={query}
          onChange={(e) => setQuery(e.target.value)}
          placeholder="Search artists, albums, tracks, people"
          className="flex-1 bg-transparent text-sm text-fg outline-none min-w-[200px]"
          autoComplete="off"
          spellCheck={false}
        />
      </div>
    </div>
  );
}

/** Suggestion chips shown when the search field is empty. */
function SearchChips() {
  const setQuery = useNavigationStore.getState().setQuery;
  return (
    <div className="px-8 pb-8">
      <div className="mb-4 text-sm text-fg-faint uppercase tracking-wide">Try searching for</div>
      <div className="flex gap-2 flex-wrap">
        {SEARCH_SUGGESTIONS.map((suggestion) => (
          <button
            key={suggestion}
            type="button"
            onClick={() => setQuery(suggestion)}
            className="h-8 px-3 rounded-full border border-line bg-white/5 text-sm text-fg-dim hover:bg-white/10 hover:text-fg transition-all"
          >
            {suggestion}
          </button>
        ))}
      </div>
    </div>
  );
}

/** Featured top-result artist card matching the HTML reference .top1. */
function TopResultCard({ artist }: { artist: CatalogArtist }) {
  return (
    <button
      type="button"
      onClick={() => useNavigationStore.getState().navigate({ page: "catalogArtist", provider: artist.provider, id: artist.providerId })}
      className="group w-72 flex-none shrink-0 rounded-xl p-5 text-left transition-colors hover:bg-white/5"
      aria-label={`Open artist ${artist.name}`}
    >
      <div className="aspect-[1] rounded-full mb-4 overflow-hidden shadow-lg group-hover:scale-105 transition-transform duration-250">
        {artist.imageUrl ? (
          <img src={artist.imageUrl} alt="" className="h-full w-full object-cover" />
        ) : (
          <div className="h-full w-full bg-elevated flex items-center justify-center text-fg-faint">
            <Music className="h-12 w-12" />
          </div>
        )}
      </div>
      <h3 className="text-xl font-bold text-fg truncate">{artist.name}</h3>
      <p className="text-sm text-fg-dim">Artist</p>
    </button>
  );
}

/** Tracks section matching the HTML reference track table. */
function TracksSection({ tracks }: { tracks: CatalogTrack[] }) {
  const navigateToSongs = () => {
    useScopeStore.getState().setScope("online");
    useNavigationStore.getState().navigate({ page: "songs" }, { keepQuery: true });
  };

  return (
    <section className="mb-10">
      <div className="mb-2 flex items-baseline justify-between">
        <h2 className="text-base font-semibold text-fg">Tracks</h2>
        {tracks.length > TRACKS_SHOWN && (
          <button
            type="button"
            onClick={navigateToSongs}
            className="flex items-center gap-2 rounded-xl px-3 py-1.5 text-sm text-fg-dim hover:bg-white/5 hover:text-fg transition-all"
          >
            Show all {tracks.length} songs
          </button>
        )}
      </div>
      <CatalogTrackList tracks={tracks.slice(0, TRACKS_SHOWN)} columns={{ artist: true, album: true }} />
    </section>
  );
}

/** Albums section matching the HTML reference album grid. */
function AlbumsSection({ albums }: { albums: CatalogAlbum[] }) {
  return (
    <Shelf title="Albums">
      {albums.slice(0, CARDS_SHOWN).map((a) => (
        <CatalogAlbumCard key={a.key} album={a} />
      ))}
    </Shelf>
  );
}

/** Unified search page: top nav, prominent input, results in HTML reference layout. */
export function SearchView() {
  const query = useNavigationStore((s) => s.query).trim();
  const search = useOnlineSearch();

  return (
    <div className="flex min-h-0 flex-1 flex-col">
      <SearchInput />
      <div className="min-h-0 flex-1 overflow-y-auto px-8 pb-8">
        {!query ? <SearchChips /> : <>
          <LocalMatches />
          {search.query !== query && <div className="flex items-center gap-2 py-6 text-sm text-fg-dim"><Loader2 className="h-4 w-4 animate-spin" />Searching…</div>}
          {search.error && !search.data && <ErrorNotice title="Search failed" message={search.error} onRetry={search.reload} />}
          {!search.data && !search.error && search.query === query && <div className="flex items-center gap-2 py-6 text-sm text-fg-dim"><Loader2 className="h-4 w-4 animate-spin" />Searching…</div>}
          {search.data?.query === query && <>
            <CatalogNotice stale={search.stale} providers={search.data.providers} onRetry={search.reload} />
            {search.data.tracks.length + search.data.artists.length + search.data.albums.length === 0 ? (
              <EmptyState icon={Search} title="No online results" description={`Nothing matched “${query}” in connected music sources.`} />
            ) : <>
              <div className="flex items-start gap-6">
                {search.data.artists[0] && <TopResultCard artist={search.data.artists[0]} />}
                <div className="min-w-0 flex-1">{search.data.tracks.length > 0 && <TracksSection tracks={search.data.tracks} />}</div>
              </div>
              {search.data.albums.length > 0 && <AlbumsSection albums={search.data.albums} />}
            </>}
          </>}
        </>}
      </div>
    </div>
  );
}
