import { useEffect, useId, useMemo, type ReactNode } from "react";
import { ChevronRight, CloudOff, Compass, Pause, Play } from "lucide-react";
import { AlbumCard, ArtistCard } from "@/components/library/Cards";
import { CatalogAlbumCard, CatalogArtistCard, CatalogTrackCard } from "@/components/catalog/CatalogCards";
import { Artwork } from "@/components/ui/Artwork";
import { Button } from "@/components/ui/Button";
import { EntityLink } from "@/components/library/EntityLink";
import { currentTrack, usePlayerStore } from "@/store/playerStore";
import { useCatalogStore } from "@/store/catalogStore";
import { useLibraryStore } from "@/store/libraryStore";
import { navigate, type Route } from "@/store/navigationStore";
import { useScopeStore, type Scope } from "@/store/scopeStore";
import { UNKNOWN_ARTIST } from "@/library/search";
import type { Album, Artist } from "@/types/music";
import { PROVIDER_NAMES, type CatalogTrack, type HomeItem, type HomeSection } from "@/types/catalog";
import { playLocalTracks, playSingleTrack } from "@/playback/sources";
import type { PlayerTrack } from "@/playback/types";
import { useYtDlpPrefetch } from "@/hooks/useYtDlpPrefetch";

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
type CatalogShelf = { title: string; action?: ShelfAction; items: Map<string, HomeItem> };

function HomeShelf({ title, action, children, recommended }: { title: string; action?: ShelfAction; children: ReactNode; recommended?: boolean }) {
  const headingId = useId();
  return (
    <section className="home-music-shelf" data-recommended={recommended || undefined} aria-labelledby={headingId}>
      <div className="home-shelf-heading">
        <h2 id={headingId}>{title}</h2>
        {action && (
          <Button variant="ghost" className="home-shelf-link" aria-label={action.label} title={action.label} onClick={() => {
            useScopeStore.getState().setScope(action.scope);
            navigate({ page: action.page });
          }}>
            <ChevronRight size={18} aria-hidden="true" />
          </Button>
        )}
      </div>
      <ul className="home-shelf-items">{children}</ul>
    </section>
  );
}

function catalogShelves(sections: HomeSection[]) {
  const shelves = new Map<string, CatalogShelf>();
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

function CatalogShelfView({ shelf, recommended }: { shelf: CatalogShelf; recommended?: boolean }) {
  const items = Array.from(shelf.items);
  return (
    <HomeShelf title={recommended ? "Recommended for You" : shelf.title} action={shelf.action} recommended={recommended}>
      {items.map(([key, item]) => (
        <li key={key}>
          {item.kind === "track" ? <CatalogTrackCard track={item.data} presentation={recommended ? "home-recommendation" : undefined} />
           : item.kind === "album" ? <CatalogAlbumCard album={item.data} />
             : <CatalogArtistCard artist={item.data} />}
        </li>
      ))}
    </HomeShelf>
  );
}

function HomeHero({ featuredSong, fallback }: { featuredSong?: CatalogTrack; fallback?: Route }) {
  const track = usePlayerStore(currentTrack);
  const playing = usePlayerStore((s) => s.status === "playing" || s.status === "loading");
  const tracks = useLibraryStore((s) => s.tracks);
  const prefetch = useYtDlpPrefetch(!track && featuredSong?.provider === "youtubemusic" ? featuredSong.providerId : null);

  const localIndex = tracks.findIndex((item) => item.filePath);

  function listen() {
    if (track) {
      usePlayerStore.getState().toggle();
    } else if (featuredSong) {
      prefetch.cancel();
      playSingleTrack(featuredSong);
    } else if (localIndex >= 0) {
      playLocalTracks(tracks, localIndex);
    } else {
      navigate({ page: "library" });
    }
  }

  return (
    <header className="home-hero">
      <div className="home-hero-copy">
        <p className="home-hero-label">The Noctane Edit</p>
        <h1>Sound after<br /><em>sunset.</em></h1>
        <p>A different frequency for the evening.</p>
        <div className="home-hero-actions">
          <Button className="home-listen" variant="primary" onClick={listen}
            title={track?.title ?? featuredSong?.title}
            onPointerEnter={(event) => prefetch.hover(event.pointerType)} onPointerLeave={prefetch.leave}
            onFocus={(event) => prefetch.focus(event.currentTarget)} onBlur={prefetch.blur}>
            {track && playing ? <Pause size={17} fill="currentColor" aria-hidden="true" /> : <Play size={17} fill="currentColor" aria-hidden="true" />}
            {track && playing ? "Pause" : track || featuredSong || localIndex >= 0 ? "Listen Now" : "Open Library"}
          </Button>
          <Button variant="ghost" className="home-browse" onClick={() => navigate(fallback ?? { page: "search" })}><Compass size={18} aria-hidden="true" /> Browse</Button>
        </div>
      </div>
    </header>
  );
}

function RecentCard({ track, tracks, index }: { track: PlayerTrack; tracks: PlayerTrack[]; index: number }) {
  const active = usePlayerStore((s) => currentTrack(s)?.id === track.id);
  const playing = usePlayerStore((s) => active && (s.status === "playing" || s.status === "loading"));
  const label = `${playing ? "Pause" : "Play"} ${track.title}`;
  function play() {
    const player = usePlayerStore.getState();
    if (active) player.toggle();
    else player.playQueue(tracks, index);
  }

  return (
    <article className="media-card home-recent-card" data-active={active || undefined} aria-current={active || undefined}>
      <button type="button" className="media-card-action home-recent-play" onClick={play} aria-label={label} title={label}>
        <Artwork src={track.artworkSrc} kind="track" className="media-card-cover" />
        <span aria-hidden="true">{playing ? <Pause size={16} fill="currentColor" /> : <Play size={16} fill="currentColor" />}</span>
      </button>
      <p className="media-card-title" title={track.title}>{track.title}</p>
      <div className="media-card-meta"><EntityLink route={track.artistRoute}>{track.artistName ?? UNKNOWN_ARTIST}</EntityLink></div>
    </article>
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

export function HomeView({ recent = [] }: { recent?: PlayerTrack[] }) {
  const home = useCatalogStore((state) => state.home);
  const status = useCatalogStore((state) => state.status);
  const error = useCatalogStore((state) => state.error);
  const stale = useCatalogStore((state) => state.stale);
  const loadHome = useCatalogStore((state) => state.loadHome);
  const recentAlbums = useRecentAlbums();
  const artists = useLibraryStore((state) => state.artists);
  const shelves = useMemo(() => Array.from(catalogShelves(home?.sections ?? [])), [home]);
  const recommended = shelves.find(([, shelf]) => shelf.action?.page === "songs") ?? shelves[0];
  const featuredSong = shelves.flatMap(([, shelf]) => Array.from(shelf.items.values()))
    .find((item) => item.kind === "track" && item.data.playback.kind === "full");
  const catalogAlbum = shelves.flatMap(([, shelf]) => Array.from(shelf.items.values()))
    .find((item) => item.kind === "album" && item.data.artworkUrl);
  const localAlbum = recentAlbums.find((album) => album.artworkPath);
  const featuredAlbum: Route | undefined = catalogAlbum?.kind === "album"
    ? { page: "catalogAlbum", provider: catalogAlbum.data.provider, id: catalogAlbum.data.providerId }
    : localAlbum ? { page: "album", id: localAlbum.id } : undefined;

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
    <div className="home-page">
      <HomeHero featuredSong={featuredSong?.kind === "track" ? featuredSong.data : undefined}
        fallback={featuredAlbum} />
      {recent.length > 0 && (
        <HomeShelf title="Recently Played">
          {recent.map((track, index) => <li key={track.id}><RecentCard track={track} tracks={recent} index={index} /></li>)}
        </HomeShelf>
      )}
      {recommended && <CatalogShelfView shelf={recommended[1]} recommended />}
      {message && (
        <div className="home-catalog-notice">
          <CloudOff size={19} aria-hidden="true" />
          <p role="status">{message}</p>
          <Button variant="ghost" className="home-text-action" onClick={() => void loadHome(true)}>Retry</Button>
          {!hasOnline && <Button variant="ghost" className="home-text-action" onClick={() => navigate({ page: "library" })}>Open library</Button>}
        </div>
      )}
      {shelves.map(([key, shelf]) => key !== recommended?.[0] && <CatalogShelfView key={key} shelf={shelf} />)}
      <LibraryShelves albums={recentAlbums} artists={artists} />
      {loading && <CatalogLoading />}
    </div>
  );
}
