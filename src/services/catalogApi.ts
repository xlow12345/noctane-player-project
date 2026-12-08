import { invoke } from "@tauri-apps/api/core";
import type {
  AlbumDetail,
  ArtistDetail,
  CatalogAlbum,
  CatalogTrack,
  Cached,
  HomeFeed,
  Page,
  ProviderId,
  ProviderInfo,
  ResolvedPlayback,
  SearchResults,
  TrackPage,
} from "@/types/catalog";

const isDev = Boolean((import.meta as unknown as { env?: { DEV?: boolean } }).env?.DEV);

function logDiag(event: string, details: string) {
  if (!isDev) return;
  try {
    console.log(`[F1.7-diag][${event}] ${details}`);
  } catch {
    // ignore
  }
}

/** Online catalog commands. Every response carries `stale` for offline fallbacks. */
export const catalogApi = {
  providers: () => invoke<ProviderInfo[]>("catalog_providers"),
  home: (force = false) => invoke<Cached<HomeFeed>>("catalog_home", { force }),
  search: (query: string) => invoke<Cached<SearchResults>>("catalog_search", { query }),
  /** The next page of track results, using the cursors of the previous page. */
  searchMore: (query: string, cursors: Record<string, string>) =>
    invoke<TrackPage>("catalog_search_more", { query, cursors }),
  artist: (provider: ProviderId, id: string) => {
    if (isDev) {
      logDiag("artist.api.call", `provider=${provider} id=${id}`);
    }
    return invoke<Cached<ArtistDetail>>("catalog_artist", { provider, id }).then(
      (res) => {
        if (isDev) {
          logDiag(
            "artist.api.result",
            `provider=${provider} id=${id} stale=${res.stale} fetched_at=${res.fetchedAt} artist_name=${res.data.artist.name} image_url_present=${res.data.artist.imageUrl != null} top_tracks.len=${res.data.topTracks.length} albums.len=${res.data.albums.length}`,
          );
        }
        return res;
      },
      (err) => {
        if (isDev) {
          logDiag("artist.api.error", `provider=${provider} id=${id} err=${String(err)}`);
        }
        throw err;
      },
    );
  },
  /** More of an artist's discography, continuing from a cursor. */
  artistAlbums: (provider: ProviderId, id: string, cursor: string | null) =>
    invoke<Page<CatalogAlbum>>("catalog_artist_albums", { provider, id, cursor }),
  /** Releases from a verified Singles & EPs ARTIST_DISCOGRAPHY endpoint extracted from the artist response. */
  artistSinglesDiscography: (
    provider: ProviderId,
    id: string,
    artistName: string | null | undefined,
    browseId: string,
    params: string,
  ) =>
    invoke<CatalogAlbum[]>("catalog_artist_singles_discography", {
      provider,
      id,
      artistName: artistName ?? null,
      browseId,
      params,
    }),
  album: (provider: ProviderId, id: string) => {
    if (isDev) {
      logDiag("album.api.call", `provider=${provider} id=${id}`);
    }
    return invoke<Cached<AlbumDetail>>("catalog_album", { provider, id }).then(
      (res) => {
        if (isDev) {
          logDiag(
            "album.api.result",
            `provider=${provider} id=${id} stale=${res.stale} fetched_at=${res.fetchedAt} album_title=${res.data.album.title} artwork_url_present=${res.data.album.artworkUrl != null} tracks.len=${res.data.tracks.length}`,
          );
        }
        return res;
      },
      (err) => {
        if (isDev) {
          logDiag("album.api.error", `provider=${provider} id=${id} err=${String(err)}`);
        }
        throw err;
      },
    );
  },
  /** Fetches a fresh playable URL for the browser fallback engine (rejects with the reason). */
  playback: (provider: ProviderId, id: string) =>
    invoke<ResolvedPlayback>("catalog_playback", { provider, id }),
  /** Prefetches a track's stream into the backend cache without returning it.
   *  Call when the current track starts playing so the next track's stream
   *  is already resolved when the user skips to it. */
  prefetch: (provider: ProviderId, id: string) =>
    invoke<void>("catalog_prefetch", { provider, id }),
  /** Prefetches a YouTube Music stream URL via yt-dlp and caches it,
   *  so a future play() can use the direct URL instead of making mpv
   *  spawn yt-dlp internally. */
  prefetchYtDlp: (videoId: string, requestId?: string, source?: string) =>
    invoke<"cached" | "inFlight" | "busy" | "started" | "unavailable">("catalog_prefetch_yt_dlp", {
      videoId,
      requestId: requestId ?? null,
      source: source ?? null,
    }),
  /** Saves credentials after the provider accepts them; rejected ones are rolled back. */
  configureProvider: (provider: ProviderId, values: Record<string, string>) =>
    invoke<void>("catalog_configure_provider", { provider, values }),
  /** Saves a key-value application setting in provider_settings. */
  setProviderSetting: (key: string, value: string) =>
    invoke<void>("catalog_set_provider_setting", { key, value }),
  /** Reads a key-value application setting from provider_settings. */
  getProviderSetting: (key: string) =>
    invoke<string | null>("catalog_get_provider_setting", { key }),
  /** Gets related/watch-next tracks from YouTube Music for a given video ID. */
  watchNext: (provider: ProviderId, id: string) =>
    invoke<CatalogTrack[]>("catalog_watch_next", { provider, id }),
  clearCredentials: (provider: ProviderId) => invoke<void>("catalog_clear_credentials", { provider }),
  setEnabled: (provider: ProviderId, enabled: boolean) =>
    invoke<void>("catalog_set_enabled", { provider, enabled }),
  /** Confirms the provider's terms are satisfied (e.g. SoundCloud's written approval). */
  setApproved: (provider: ProviderId, approved: boolean) =>
    invoke<void>("catalog_set_approved", { provider, approved }),
  /** Makes a real request to the provider and records the result. */
  checkProvider: (provider: ProviderId) => invoke<void>("catalog_check_provider", { provider }),
  /** Reports a finished play to providers that require it (MassiveMusic). */
  reportPlay: (
    provider: ProviderId,
    trackId: string,
    releaseId: string | null,
    secondsPlayed: number,
    endReason: "naturalEnd" | "userSkipped" | "other",
  ) => invoke<void>("catalog_report_play", { provider, trackId, releaseId, secondsPlayed, endReason }),
};
