/** Mirrors src-tauri/src/catalog/model.rs (camelCase over IPC). */

export type ProviderId = "soundcloud" | "massive" | "youtubemusic";
/** Noctane only plays complete tracks: a track is either fully playable or it isn't. */
export type PlaybackKind = "full" | "none";

export type ProviderState =
  | "connected"
  | "availableWithoutAccount"
  | "requiresApiKey"
  | "requiresCommercialAccess"
  | "disabled"
  | "unverified"
  | "temporarilyUnavailable";

export interface Playback {
  kind: PlaybackKind;
  /** Why the track cannot be played (only when kind is "none"). */
  reason: string | null;
}

export interface EntityRef {
  provider: ProviderId;
  id: string;
}

/** One segment of an artist credit in display order (artist name or separator). */
export interface CatalogArtistCredit {
  text: string;
  artistRef?: EntityRef | null;
}

export interface CatalogTrack {
  key: string;
  provider: ProviderId;
  providerId: string;
  title: string;
  artistName: string | null;
  artistRef: EntityRef | null;
  /** Artist credit segments in display order with per-artist refs when known. */
  artistCredits?: CatalogArtistCredit[] | null;
  albumTitle: string | null;
  albumRef: EntityRef | null;
  durationMs: number;
  artworkUrl: string | null;
  releaseDate: string | null;
  explicit: boolean;
  externalUrl: string | null;
  license: string | null;
  /** Canonical license text (e.g. the Creative Commons deed), kept for attribution. */
  licenseUrl: string | null;
  isrc: string | null;
  /** MusicBrainz recording id, when known. */
  musicbrainzId: string | null;
  playback: Playback;
}

export interface CatalogArtist {
  key: string;
  provider: ProviderId;
  providerId: string;
  name: string;
  imageUrl: string | null;
  followers: number | null;
  albumCount: number | null;
  externalUrl: string | null;
  playback: PlaybackKind;
}

export interface CatalogAlbum {
  key: string;
  provider: ProviderId;
  providerId: string;
  title: string;
  artistName: string | null;
  artistRef: EntityRef | null;
  /** Album-level artist credit segments in display order with per-artist refs when known. */
  artistCredits?: CatalogArtistCredit[] | null;
  artworkUrl: string | null;
  releaseDate: string | null;
  trackCount: number | null;
  externalUrl: string | null;
  license: string | null;
  playback: PlaybackKind;
  /** Provider-specific release category hint when known (e.g. album, single, ep, single_ep). */
  releaseType?: string | null;
}

export interface Genre {
  id: string;
  name: string;
  imageUrl: string | null;
}

export interface ProviderStatus {
  provider: ProviderId;
  ok: boolean;
  error: string | null;
}

export interface HomeSection {
  title: string;
  items: HomeItem[];
}

export type HomeItem =
  | { kind: "track"; data: CatalogTrack }
  | { kind: "artist"; data: CatalogArtist }
  | { kind: "album"; data: CatalogAlbum };

export interface HomeFeed {
  sections: HomeSection[];
  providers: ProviderStatus[];
}

export interface SearchResults {
  query: string;
  tracks: CatalogTrack[];
  artists: CatalogArtist[];
  albums: CatalogAlbum[];
  providers: ProviderStatus[];
  /** Per-provider cursors for loading more tracks (only providers that have more). */
  trackCursors: Record<string, string>;
}

/** One more page of track results, merged across providers. */
export interface TrackPage {
  tracks: CatalogTrack[];
  trackCursors: Record<string, string>;
  providers: ProviderStatus[];
}

/** A pageable slice; `next` is an opaque cursor, null when nothing more. */
export interface Page<T> {
  items: T[];
  next: string | null;
  total: number | null;
}

/** A verified discography browse endpoint extracted from a real artist response. */
export interface DiscographyEndpoint {
  browseId: string;
  params: string;
}

export interface ArtistDetail {
  artist: CatalogArtist;
  topTracks: CatalogTrack[];
  albums: CatalogAlbum[];
  /** Cursor for the rest of the discography, null when it is complete. */
  albumsNext: string | null;
  albumsTotal: number | null;
  /** Verified Singles & EPs discography endpoint extracted from the artist response, if present. */
  singlesDiscographyEndpoint?: DiscographyEndpoint | null;
}

export interface AlbumDetail {
  album: CatalogAlbum;
  tracks: CatalogTrack[];
}

export interface GenreFeed {
  genre: Genre;
  tracks: CatalogTrack[];
  artists: CatalogArtist[];
  albums: CatalogAlbum[];
}

export interface ResolvedPlayback {
  url: string;
  kind: PlaybackKind;
}

/** What a provider can really do; metadata-only providers never have `stream`. */
export interface Capabilities {
  searchTracks: boolean;
  searchArtists: boolean;
  searchAlbums: boolean;
  artistDetail: boolean;
  albumDetail: boolean;
  home: boolean;
  artwork: boolean;
  pagination: boolean;
  stream: boolean;
}

export interface CredentialField {
  key: string;
  label: string;
  secret: boolean;
  /** Whether a value is set. The value itself never reaches the interface. */
  configured: boolean;
}

export interface ProviderInfo {
  id: ProviderId;
  name: string;
  capabilities: Capabilities;
  state: ProviderState;
  /** The user's on/off switch. */
  enabled: boolean;
  /** One line explaining the state, e.g. what is missing. */
  statusMessage: string;
  /** Where to obtain credentials. */
  configHint: string | null;
  credentials: CredentialField[];
  /** Set when the provider's terms require the user to confirm written approval. */
  approvalRequired: string | null;
  approved: boolean;
  /** Unix seconds of the last successful connection check. */
  lastCheckedAt: number | null;
  lastCheckError: string | null;
}

/** `stale` means the network failed and previously saved data is shown. */
export interface Cached<T> {
  data: T;
  stale: boolean;
  fetchedAt: number;
}

export const PROVIDER_NAMES: Record<ProviderId, string> = {
  soundcloud: "SoundCloud",
  massive: "MassiveMusic",
  youtubemusic: "YouTube",
};

/** Discord Rich Presence settings. Stored in provider_settings as JSON under "discord.settings".
 * clientId is intentionally absent — it is a build-time constant on the backend. */
export interface DiscordSettings {
  enabled: boolean;
  showTitle: boolean;
  showArtist: boolean;
  showAlbum: boolean;
  showArtwork: boolean;
  showNoctaneLogo: boolean;
  showTimestamps: boolean;
  showStatus: boolean;
  customDetails: string;
  customState: string;
  displayMode: "current_track" | "custom_text" | "minimal" | "disabled";
  hideLocalFiles: boolean;
  hideYoutubeMusic: boolean;
  useAlbumArtwork: boolean;
  useNoctaneBranding: boolean;
}

export const DEFAULT_DISCORD_SETTINGS: DiscordSettings = {
  enabled: false,
  showTitle: true,
  showArtist: true,
  showAlbum: true,
  showArtwork: true,
  showNoctaneLogo: false,
  showTimestamps: true,
  showStatus: true,
  customDetails: "",
  customState: "",
  displayMode: "current_track",
  hideLocalFiles: false,
  hideYoutubeMusic: false,
  useAlbumArtwork: true,
  useNoctaneBranding: false,
};
