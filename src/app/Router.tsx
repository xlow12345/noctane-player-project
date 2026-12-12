import type { ReactNode } from "react";
import type { PlayerTrack } from "@/playback/types";
import { AlbumView } from "@/views/AlbumView";
import { AlbumsView } from "@/views/AlbumsView";
import { ArtistView } from "@/views/ArtistView";
import { ArtistsView } from "@/views/ArtistsView";
import { AuthView } from "@/views/AuthView";
import { CatalogAlbumView } from "@/views/CatalogAlbumView";
import { CatalogArtistView } from "@/views/CatalogArtistView";
import { HomeView } from "@/views/HomeView";
import { InboxView } from "@/views/InboxView";
import { LikedView } from "@/views/LikedView";
import { LibraryView } from "@/views/LibraryView";
import { OnlineAlbumsView, OnlineArtistsView, OnlineSongsView } from "@/views/online/OnlineListViews";
import { PlaylistView } from "@/views/PlaylistView";
import { PlaylistsView } from "@/views/PlaylistsView";
import { ProfileView } from "@/views/ProfileView";
import { SearchView } from "@/views/SearchView";
import { SettingsView } from "@/views/SettingsView";
import { SongsView } from "@/views/SongsView";
import { useRoute } from "@/store/navigationStore";
import { useScopeStore } from "@/store/scopeStore";

/** Songs / Artists / Albums show the online catalog or the imported library. */
function Scoped({ online, local }: { online: ReactNode; local: ReactNode }) {
  const scope = useScopeStore((s) => s.scope);
  return <>{scope === "online" ? online : local}</>;
}

/** Maps the current route to its view. Detail views are keyed so they reset per entity. */
export function Router({ recent }: { recent: PlayerTrack[] }) {
  const route = useRoute();
  switch (route.page) {
    case "home":
      return <HomeView recent={recent} />;
    case "search":
      return <SearchView />;
    case "songs":
      return <Scoped online={<OnlineSongsView />} local={<SongsView />} />;
    case "artists":
      return <Scoped online={<OnlineArtistsView />} local={<ArtistsView />} />;
    case "albums":
      return <Scoped online={<OnlineAlbumsView />} local={<AlbumsView />} />;
    case "playlists":
      return <PlaylistsView />;
    case "liked":
      return <LikedView />;
    case "library":
      return <LibraryView />;
    case "settings":
      return <SettingsView />;
    case "artist":
      return <ArtistView key={route.id} id={route.id} />;
    case "album":
      return <AlbumView key={route.id} id={route.id} />;
    case "playlist":
      return <PlaylistView key={route.id} id={route.id} />;
    case "profile":
      return <ProfileView key={route.id} id={route.id} />;
    case "auth":
      return <AuthView />;
    case "inbox":
      return <InboxView />;
    case "catalogArtist":
      return <CatalogArtistView key={`${route.provider}:${route.id}`} provider={route.provider} id={route.id} />;
    case "catalogAlbum":
      return <CatalogAlbumView key={`${route.provider}:${route.id}`} provider={route.provider} id={route.id} />;
  }
}
