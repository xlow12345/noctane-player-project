import { useMemo } from "react";
import { Pause, Play } from "lucide-react";
import { AlbumCard, ArtistCard } from "@/components/library/Cards";
import { CatalogAlbumCard, CatalogArtistCard, CatalogTrackCard } from "@/components/catalog/CatalogCards";
import { Shelf } from "@/components/catalog/Shelf";
import { artworkLogWrite, perfLogEvent } from "@/services/perfApi";
import { PageScroll, SectionTitle } from "@/components/ui/Layout";
import { GlassPanel } from "@/components/ui/GlassPanel";
import { Artwork } from "@/components/ui/Artwork";
import { EntityLink } from "@/components/library/EntityLink";
import { currentTrack, usePlayerStore } from "@/store/playerStore";
import { useLibraryStore } from "@/store/libraryStore";
import { useAuthStore } from "@/store/authStore";
import { navigate, type Route } from "@/store/navigationStore";
import { useScopeStore } from "@/store/scopeStore";
import { OnlineGate } from "./online/OnlineGate";
import { UNKNOWN_ARTIST } from "@/library/search";
import type { Album } from "@/types/music";
import type { HomeItem } from "@/types/catalog";

const SHELF_ITEMS = 24;
const homeOpId = crypto.randomUUID();

function seeAll(route: Route) {
  return () => {
    useScopeStore.getState().setScope("online");
    navigate(route);
  };
}

function CatalogItems({ items }: { items: HomeItem[] }) {
  artworkLogWrite("home.shelf_items", JSON.stringify(items.map((item) => {
    if (item.kind === "track") return { kind: "track", key: item.data.key, title: item.data.title, artworkUrl: item.data.artworkUrl };
    if (item.kind === "artist") return { kind: "artist", key: item.data.key, title: item.data.name, artworkUrl: item.data.imageUrl };
    return { kind: "album", key: item.data.key, title: item.data.title, artworkUrl: item.data.artworkUrl };
  })));
  return items.map((item) => <div key={item.data.key} className="home-catalog-card">
    {item.kind === "track" ? <CatalogTrackCard track={item.data} /> : item.kind === "artist" ? <CatalogArtistCard artist={item.data} /> : <CatalogAlbumCard album={item.data} />}
  </div>);
}

function Greeting() {
  const name = useAuthStore((state) => state.user?.name);
  const hour = new Date().getHours();
  const salutation = hour < 5 ? "Good night" : hour < 12 ? "Good morning" : hour < 18 ? "Good afternoon" : "Good evening";
  return <h1 className="page-title">{salutation}{name ? `, ${name}` : ""}</h1>;
}

function ContinueListening() {
  const track = usePlayerStore(currentTrack);
  const status = usePlayerStore((state) => state.status);
  const toggle = usePlayerStore((state) => state.toggle);
  const playOrBrowse = () => track ? toggle() : navigate({ page: "songs" });
  return <GlassPanel strong className="continue-listening flex items-center gap-6">
    <Artwork src={track?.artworkSrc} kind="track" className="h-[150px] w-[150px] rounded-xl" />
    <div className="min-w-0 flex-1">
      <div className="eyebrow">Continue listening</div>
      <h2 className="continue-title">{track?.title ?? "Your next favorite is waiting"}</h2>
      <div className="secondary-text">{track ? <EntityLink route={track.artistRoute}>{track.artistName ?? UNKNOWN_ARTIST}</EntityLink> : "Play a track from your library or the catalog."}</div>
      <button type="button" onClick={playOrBrowse} className="music-button mt-4 inline-flex h-11 items-center gap-2 rounded-full px-7 font-semibold">
        {track && status === "playing" ? <Pause size={17} fill="currentColor" /> : <Play size={17} fill="currentColor" />}
        {track ? status === "playing" ? "Pause" : "Play" : "Browse music"}
      </button>
    </div>
  </GlassPanel>;
}

function LibraryAlbums() {
  const tracks = useLibraryStore((state) => state.tracks);
  const albums = useLibraryStore((state) => state.albums);
  const recent = useMemo(() => {
    const byId = new Map(albums.map((album) => [album.id, album]));
    const seen = new Set<number>();
    const result: Album[] = [];
    [...tracks].sort((a, b) => b.addedAt - a.addedAt || b.id - a.id).forEach((track) => {
      const album = track.albumId == null ? undefined : byId.get(track.albumId);
      if (album && !seen.has(album.id)) { seen.add(album.id); result.push(album); }
    });
    return result.slice(0, 12);
  }, [tracks, albums]);
  if (!recent.length) return null;
  return <Shelf title="Recently added" onSeeAll={() => { useScopeStore.getState().setScope("local"); navigate({ page: "albums" }); }}>
    {recent.map((album) => <AlbumCard key={album.id} album={album} />)}
  </Shelf>;
}

function YourArtists() {
  const artists = useLibraryStore((state) => state.artists);
  if (!artists.length) return null;
  return <><SectionTitle>Your artists</SectionTitle><div className="artist-strip">{artists.slice(0, 12).map((artist) => <ArtistCard key={artist.id} artist={artist} />)}</div></>;
}

export function HomeView() {
  perfLogEvent(homeOpId, null, "home.rendered", null);
  return <OnlineGate>{(home) => <PageScroll className="lovable-home-view">
    <Greeting />
    <ContinueListening />
    {home.sections.map((section, index) => <Shelf key={`${section.title}-${index}`} title={section.title} onSeeAll={seeAll({ page: "songs" })}>
      <CatalogItems items={section.items.slice(0, SHELF_ITEMS)} />
    </Shelf>)}
    <LibraryAlbums />
    <YourArtists />
    {!home.sections.length && <div className="social-unavailable">Catalog discovery is unavailable right now. Your local library remains available from the sidebar.</div>}
  </PageScroll>}</OnlineGate>;
}
