//! Provider-independent catalog models. Everything the frontend sees about online
//! music goes through these types; provider-specific ids never leak into the
//! local library tables.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProviderId {
    /// SoundCloud official API. Needs approved app credentials and SoundCloud's written approval.
    Soundcloud,
    /// MassiveMusic (formerly 7digital): licensed catalog. Needs a commercial agreement.
    Massive,
    /// YouTube Music via the internal InnerTube API. No account or key needed;
    /// stream availability depends on YouTube.
    YouTubeMusic,
}

impl ProviderId {
    /// Every provider, in the order Settings lists them.
    pub const ALL: [ProviderId; 3] = [
        ProviderId::Soundcloud,
        ProviderId::Massive,
        ProviderId::YouTubeMusic,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            ProviderId::Soundcloud => "soundcloud",
            ProviderId::Massive => "massive",
            ProviderId::YouTubeMusic => "youtubemusic",
        }
    }
}

/// Where a provider stands right now, shown honestly in Settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ProviderState {
    /// Credentials are configured and the provider is in use.
    Connected,
    /// Works out of the box; no account or key involved.
    AvailableWithoutAccount,
    /// Free credentials (such as a Client ID) are needed before it is used.
    RequiresApiKey,
    /// Needs a commercial agreement with the provider before it can be used.
    RequiresCommercialAccess,
    /// Turned off on purpose.
    Disabled,
    /// Credentials are set but the connection hasn't been verified (yet).
    Unverified,
    /// Configured, but the last request failed.
    TemporarilyUnavailable,
}

/// A pageable slice of results. `next` is an opaque, provider-specific cursor (an
/// offset, a page number or a `next_href`); `None` means there is nothing more.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Page<T> {
    pub items: Vec<T>,
    pub next: Option<String>,
    pub total: Option<u64>,
}

impl<T> Default for Page<T> {
    fn default() -> Self {
        Page {
            items: Vec::new(),
            next: None,
            total: None,
        }
    }
}

impl<T> Page<T> {
    pub fn of(items: Vec<T>) -> Self {
        Page {
            items,
            next: None,
            total: None,
        }
    }
}

/// Where a page of results starts and how many items are wanted.
#[derive(Debug, Clone, Default)]
pub struct PageRequest {
    pub cursor: Option<String>,
    pub limit: u32,
}

impl PageRequest {
    pub fn first(limit: u32) -> Self {
        PageRequest {
            cursor: None,
            limit,
        }
    }
    /// The cursor read as a numeric offset (providers that page by offset).
    pub fn offset(&self) -> u32 {
        self.cursor
            .as_deref()
            .and_then(|c| c.parse().ok())
            .unwrap_or(0)
    }
}

/// Next cursor for offset-based paging: `None` once everything has been seen.
pub fn next_offset(offset: u32, got: usize, limit: u32, total: Option<u64>) -> Option<String> {
    let next = offset as u64 + got as u64;
    let more = match total {
        Some(total) => next < total,
        None => got as u32 >= limit && got > 0,
    };
    more.then(|| next.to_string())
}

/// What a catalog entry can do when the user presses play. There is deliberately no
/// "preview" variant: Noctane only plays complete tracks, so a clip can't be modelled,
/// stored in the cache, or queued.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PlaybackKind {
    /// A complete, full-length track can be streamed.
    Full,
    /// Unavailable or unsupported: nothing to play.
    None,
}

impl PlaybackKind {
    pub fn is_better_than(self, other: PlaybackKind) -> bool {
        self == PlaybackKind::Full && other == PlaybackKind::None
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Playback {
    pub kind: PlaybackKind,
    /// Why a track cannot be played (only set when `kind` is `None`).
    pub reason: Option<String>,
}

impl Playback {
    pub fn full() -> Self {
        Playback {
            kind: PlaybackKind::Full,
            reason: None,
        }
    }
    pub fn none(reason: impl Into<String>) -> Self {
        Playback {
            kind: PlaybackKind::None,
            reason: Some(reason.into()),
        }
    }
    pub fn is_full(&self) -> bool {
        self.kind == PlaybackKind::Full
    }
}

/// Points at an entity inside one provider.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EntityRef {
    pub provider: ProviderId,
    pub id: String,
}

/// One segment of a track's artist credit in display order (artist name or separator text).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CatalogArtistCredit {
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artist_ref: Option<EntityRef>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CatalogTrack {
    /// Stable unique key: "<provider>:<provider id>".
    pub key: String,
    pub provider: ProviderId,
    pub provider_id: String,
    pub title: String,
    pub artist_name: Option<String>,
    pub artist_ref: Option<EntityRef>,
    /// Artist credit segments in display order (names/separators) with per-artist refs when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artist_credits: Option<Vec<CatalogArtistCredit>>,
    pub album_title: Option<String>,
    pub album_ref: Option<EntityRef>,
    pub duration_ms: u64,
    pub artwork_url: Option<String>,
    pub release_date: Option<String>,
    pub explicit: bool,
    pub external_url: Option<String>,
    /// Human-readable license, when the provider states one (e.g. "CC BY-NC-SA 3.0").
    pub license: Option<String>,
    /// Canonical license text URL (e.g. the Creative Commons deed), kept for attribution.
    #[serde(default)]
    pub license_url: Option<String>,
    /// Recording identifier, when the provider has one. Equal ISRCs identify the same recording.
    #[serde(default)]
    pub isrc: Option<String>,
    /// MusicBrainz recording id, when known (from MusicBrainz itself or via matching).
    #[serde(default)]
    pub musicbrainz_id: Option<String>,
    pub playback: Playback,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CatalogArtist {
    pub key: String,
    pub provider: ProviderId,
    pub provider_id: String,
    pub name: String,
    pub image_url: Option<String>,
    pub followers: Option<u64>,
    pub album_count: Option<u32>,
    pub external_url: Option<String>,
    /// Best playback this provider offers for the artist's music.
    pub playback: PlaybackKind,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CatalogAlbum {
    pub key: String,
    pub provider: ProviderId,
    pub provider_id: String,
    pub title: String,
    pub artist_name: Option<String>,
    pub artist_ref: Option<EntityRef>,
    /// Album-level artist credit segments in display order (names/separators) with per-artist refs when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artist_credits: Option<Vec<CatalogArtistCredit>>,
    pub artwork_url: Option<String>,
    pub release_date: Option<String>,
    pub track_count: Option<u32>,
    pub external_url: Option<String>,
    pub license: Option<String>,
    pub playback: PlaybackKind,
    /// Provider-specific release category hint (e.g. album, single, ep) when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub release_type: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Genre {
    pub id: String,
    pub name: String,
    pub image_url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArtistDetail {
    pub artist: CatalogArtist,
    pub top_tracks: Vec<CatalogTrack>,
    pub albums: Vec<CatalogAlbum>,
    /// Cursor for the next page of the discography (`None` when complete).
    #[serde(default)]
    pub albums_next: Option<String>,
    /// Total number of releases the provider lists, when it says.
    #[serde(default)]
    pub albums_total: Option<u64>,
    /// Verified Singles & EPs discography endpoint extracted from the artist response (browseId+params), if present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub singles_discography_endpoint: Option<DiscographyEndpoint>,
}

/// A verified discography browse endpoint extracted from a real artist response.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscographyEndpoint {
    pub browse_id: String,
    pub params: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AlbumDetail {
    pub album: CatalogAlbum,
    pub tracks: Vec<CatalogTrack>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderStatus {
    pub provider: ProviderId,
    pub ok: bool,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HomeFeed {
    /// Shelves from the provider's home feed, each with a title and items.
    pub sections: Vec<HomeSection>,
    pub providers: Vec<ProviderStatus>,
}

/// One shelf within a home feed: a titled group of items.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HomeSection {
    pub title: String,
    pub items: Vec<HomeItem>,
}

/// One item in a home feed shelf: a song, artist, or album.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(tag = "kind", content = "data")]
pub enum HomeItem {
    Track(CatalogTrack),
    Artist(CatalogArtist),
    Album(CatalogAlbum),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchResults {
    pub query: String,
    pub tracks: Vec<CatalogTrack>,
    pub artists: Vec<CatalogArtist>,
    pub albums: Vec<CatalogAlbum>,
    pub providers: Vec<ProviderStatus>,
    /// Per-provider cursors for loading more tracks (only providers with more results).
    #[serde(default)]
    pub track_cursors: std::collections::HashMap<String, String>,
}

/// One more page of track results, merged across providers.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrackPage {
    pub tracks: Vec<CatalogTrack>,
    pub track_cursors: std::collections::HashMap<String, String>,
    pub providers: Vec<ProviderStatus>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GenreFeed {
    pub genre: Genre,
    pub tracks: Vec<CatalogTrack>,
    pub artists: Vec<CatalogArtist>,
    pub albums: Vec<CatalogAlbum>,
}

/// A playable URL obtained right before playback (stream URLs are short-lived and are
/// never stored). `headers` carry provider credentials (e.g. an OAuth token) for the
/// audio engine; they stay in the backend and are never serialized to the frontend.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResolvedPlayback {
    pub url: String,
    pub kind: PlaybackKind,
    #[serde(skip)]
    pub headers: Vec<(String, String)>,
}

impl ResolvedPlayback {
    pub fn full(url: String) -> Self {
        ResolvedPlayback {
            url,
            kind: PlaybackKind::Full,
            headers: Vec::new(),
        }
    }
}

/// What a provider can really do. A provider only gets the capabilities it supports;
/// metadata-only providers never claim `stream`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Capabilities {
    pub search_tracks: bool,
    pub search_artists: bool,
    pub search_albums: bool,
    pub artist_detail: bool,
    pub album_detail: bool,
    /// Contributes tracks, artists or albums to the Home feed.
    pub home: bool,
    pub artwork: bool,
    pub pagination: bool,
    /// Resolves full-length audio streams. Previews never count.
    pub stream: bool,
}

/// One credential a provider needs, and whether it is set. Values never leave the backend.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CredentialField {
    pub key: String,
    pub label: String,
    pub secret: bool,
    pub configured: bool,
}

/// A provider as shown in Settings.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderInfo {
    pub id: ProviderId,
    pub name: String,
    pub capabilities: Capabilities,
    pub state: ProviderState,
    /// The user's on/off switch. A provider is only used when enabled *and* ready.
    pub enabled: bool,
    /// One line explaining the state, e.g. what is missing.
    pub status_message: String,
    /// Environment variables or Settings fields that configure the provider.
    pub config_hint: Option<String>,
    pub credentials: Vec<CredentialField>,
    /// Set when the provider's own terms require the user's confirmation of written
    /// approval before use; says what is being confirmed.
    pub approval_required: Option<String>,
    pub approved: bool,
    /// Unix time of the last successful connection check, if any.
    pub last_checked_at: Option<i64>,
    pub last_check_error: Option<String>,
}

/// A cached response. `stale` means the network failed and older data is shown.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Cached<T> {
    pub data: T,
    pub stale: bool,
    pub fetched_at: i64,
}

/// Lets the cache decide whether a stored response is worth reusing as-is.
pub trait Payload {
    /// `false` when a provider failed while building this response; it is then
    /// refreshed sooner instead of waiting for the full TTL.
    fn complete(&self) -> bool {
        true
    }
}

impl Payload for HomeFeed {
    fn complete(&self) -> bool {
        self.providers.iter().all(|p| p.ok)
    }
}
impl Payload for SearchResults {
    fn complete(&self) -> bool {
        self.providers.iter().all(|p| p.ok)
    }
}
impl Payload for ArtistDetail {}
impl Payload for AlbumDetail {}
impl Payload for GenreFeed {}

pub fn entity_key(provider: ProviderId, id: &str) -> String {
    format!("{}:{}", provider.as_str(), id)
}
