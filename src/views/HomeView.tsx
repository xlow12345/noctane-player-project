import { useEffect, useId, useMemo, type ReactNode } from "react";
import { ChevronRight, CloudOff, Pause, Play } from "lucide-react";
import { AlbumCard, ArtistCard } from "@/components/library/Cards";
import { CatalogAlbumCard, CatalogArtistCard, CatalogTrackCard } from "@/components/catalog/CatalogCards";
import { Artwork } from "@/components/ui/Artwork";
import { Button } from "@/components/ui/Button";
import { EntityLink } from "@/components/library/EntityLink";
import { currentTrack, usePlayerStore } from "@/store/playerStore";
import { useCatalogStore } from "@/store/catalogStore";
import { useLibraryStore } from "@/store/libraryStore";
import { useAuthStore } from "@/store/authStore";
import { navigate } from "@/store/navigationStore";
import { useScopeStore, type Scope } from "@/store/scopeStore";
import { UNKNOWN_ARTIST } from "@/library/search";
import type { Album, Artist } from "@/types/music";
import { PROVIDER_NAMES, type HomeItem, type HomeSection } from "@/types/catalog";

const CATALOG_SHELF_LIMIT = 24;
const LIBRARY_SHELF_LIMIT = 12;
const SKELETON_CARDS = [0, 1, 2, 3, 4, 5];
const CATALOG_DESTINATIONS = {
  track: { page: "songs", noun: "songs" },
  artist: { page: "artists", noun: "artists" },
  album: { page: "albums", noun: "albums" },
} as const;

type ShelfPage = (typeof CATALOG_DESTINATIONS)[HomeItem["kind"]]["page"];
type ShelfAction = { label: string; scope: Scope; page: ShelfPage };

function HomeShelf({ title, action, children }: { title: string; action?: ShelfAction; children: ReactNode }) {
  const headingId = useId();
  return (
    <section className="home-music-shelf" aria-labelledby={headingId}>
      <div className="home-shelf-heading">
        <h2 id={headingId}>{title}</h2>
        {action && (
          <Button variant="ghost" className="home-text-action" onClick={() => {
            useScopeStore.getState().setScope(action.scope);
            navigate({ page: action.page });
          }}>
            {action.label} <ChevronRight size={16} aria-hidden="true" />
          </Button>
        )}
      </div>
      <ul className="home-shelf-items">{children}</ul>
    </section>
  );
}

function catalogShelves(sections: HomeSection[]) {
  const shelves = new Map<string, { title: string; action?: ShelfAction; items: Map<string, HomeItem> }>();
  for (const section of sections) {
    const kinds = new Set(section.items.map((item) => item.kind));
    if (kinds.size === 0) continue;
    const kind = kinds.size === 1 ? section.items[0].kind : null;
    const destination = kind ? CATALOG_DESTINATIONS[kind] : null;
    const title = section.title.trim().toLowerCase() === "recommended"
      ? `Recommended ${destination?.noun ?? "music"}`
      : section.title;
    const key = `${title}:${kind ?? "mixed"}`;
    let shelf = shelves.get(key);
    if (!shelf) {
      shelf = {
        title,
        action: destination ? { page: destination.page, label: `Browse ${destination.noun}`, scope: "online" } : undefined,
        items: new Map(),
      };
      shelves.set(key, shelf);
    }
    for (const item of section.items.slice(0, CATALOG_SHELF_LIMIT)) {
      const itemKey = `${item.kind}:${item.data.key}`;
      if (!shelf.items.has(itemKey)) shelf.items.set(itemKey, item);
    }
  }
  return shelves;
}

function CatalogShelves({ sections }: { sections: HomeSection[] }) {
  const shelves = useMemo(() => catalogShelves(sections), [sections]);
  return Array.from(shelves, ([key, { title, action, items }]) => (
    <HomeShelf key={key} title={title} action={action}>
      {Array.from(items, ([itemKey, item]) => (
        <li key={itemKey}>
          {item.kind === "track" ? <CatalogTrackCard track={item.data} />
            : item.kind === "album" ? <CatalogAlbumCard album={item.data} />
              : <CatalogArtistCard artist={item.data} />}
        </li>
      ))}
    </HomeShelf>
  ));
}

function Greeting() {
  const name = useAuthStore((state) => state.user?.name);
  const hour = new Date().getHours();
  const salutation = hour < 5 ? "Good night" : hour < 12 ? "Good morning" : hour < 18 ? "Good afternoon" : "Good evening";
  return <h1 className="home-greeting">{salutation}{name ? `, ${name}` : ""}</h1>;
}

function CurrentTrack() {
  const track = usePlayerStore(currentTrack);
  const status = usePlayerStore((state) => state.status);
  const toggle = usePlayerStore((state) => state.toggle);

  if (!track) return null;
  const playing = status === "playing";
  const loading = status === "loading";
  const canPause = playing || loading;
  return (
    <section className="home-current" aria-label="Continue listening">
      <Artwork src={track.artworkSrc} kind="track" className="home-current-cover" />
      <div className="home-current-copy">
        <h2>{loading ? "Loading track…" : playing ? "Now playing" : "Continue listening"}</h2>
        <div className="home-current-title truncate" title={track.title}>{track.title}</div>
        <EntityLink route={track.artistRoute} className="home-current-artist">{track.artistName ?? UNKNOWN_ARTIST}</EntityLink>
      </div>
      <button type="button" className="home-current-play" onClick={toggle}
        aria-label={canPause ? `Pause ${track.title}` : `Play ${track.title}`}>
        {canPause ? <Pause size={17} fill="currentColor" aria-hidden="true" /> : <Play size={17} fill="currentColor" aria-hidden="true" />}
      </button>
    </section>
  );
}

function useRecentAlbums() {
  const tracks = useLibraryStore((state) => state.tracks);
  const albums = useLibraryStore((state) => state.albums);
  return useMemo(() => {
    const byId = new Map(albums.map((album) => [album.id, album]));
    const seen = new Set<number>();
    const result: Album[] = [];
    for (const track of [...tracks].sort((a, b) => b.addedAt - a.addedAt || b.id - a.id)) {
      const album = track.albumId == null ? undefined : byId.get(track.albumId);
      if (album && !seen.has(album.id)) {
        seen.add(album.id);
        result.push(album);
        if (result.length === LIBRARY_SHELF_LIMIT) break;
      }
    }
    return result;
  }, [tracks, albums]);
}

function LibraryShelves({ albums, artists }: { albums: Album[]; artists: Artist[] }) {
  return (
    <>
      {albums.length > 0 && (
        <HomeShelf title="Recently added albums" action={{ label: "Library albums", page: "albums", scope: "local" }}>
          {albums.map((album) => <li key={album.id}><AlbumCard album={album} /></li>)}
        </HomeShelf>
      )}
      {artists.length > 0 && (
        <HomeShelf title="Your artists" action={{ label: "Library artists", page: "artists", scope: "local" }}>
          {artists.slice(0, LIBRARY_SHELF_LIMIT).map((artist) => <li key={artist.id}><ArtistCard artist={artist} /></li>)}
        </HomeShelf>
      )}
    </>
  );
}

function CatalogLoading() {
  return (
    <section className="home-music-shelf" aria-busy="true" aria-label="Loading music catalog">
      <div className="home-shelf-heading"><h2>Loading music catalog…</h2></div>
      <ul className="home-shelf-items home-skeleton" aria-hidden="true">
        {SKELETON_CARDS.map((number) => <li key={number}><span /><span /></li>)}
      </ul>
    </section>
  );
}

function HomeShelves() {
  const home = useCatalogStore((state) => state.home);
  const status = useCatalogStore((state) => state.status);
  const error = useCatalogStore((state) => state.error);
  const stale = useCatalogStore((state) => state.stale);
  const loadHome = useCatalogStore((state) => state.loadHome);
  const recentAlbums = useRecentAlbums();
  const artists = useLibraryStore((state) => state.artists);

  useEffect(() => {
    if (useCatalogStore.getState().status === "idle") void loadHome();
  }, [status, loadHome]);

  const hasOnline = home?.sections.some((section) => section.items.length > 0) ?? false;
  const unavailable = home?.providers.filter((provider) => !provider.ok) ?? [];
  const loading = !home && (status === "idle" || status === "loading");
  const failed = status === "error" || !!error;
  const providerNames = unavailable.map(({ provider }) => PROVIDER_NAMES[provider]).join(", ");
  const message = (failed || stale) && hasOnline
    ? "Showing saved catalog results. The latest music catalog could not be loaded."
    : failed || stale
      ? "The music catalog could not be reached. Check your connection and try again."
      : unavailable.length
        ? `${providerNames} ${unavailable.length === 1 ? "is" : "are"} unavailable right now.`
        : !hasOnline && !loading
          ? "The music catalog has no recommendations right now."
          : null;

  return (
    <>
      {message && (
        <div className="home-catalog-notice">
          <CloudOff size={19} aria-hidden="true" />
          <p role="status">{message}</p>
          <Button variant="ghost" className="home-text-action" onClick={() => void loadHome(true)}>Retry</Button>
          {!hasOnline && <Button variant="ghost" className="home-text-action" onClick={() => navigate({ page: "library" })}>Open library</Button>}
        </div>
      )}
      {hasOnline && home && <CatalogShelves sections={home.sections} />}
      <LibraryShelves albums={recentAlbums} artists={artists} />
      {loading && <CatalogLoading />}
    </>
  );
}

export function HomeView() {
  return (
    <div className="home-page">
      <header className="home-page-heading">
        <Greeting />
        <CurrentTrack />
      </header>
      <HomeShelves />
    </div>
  );
}
