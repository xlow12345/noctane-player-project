//! SoundCloud official API (https://developers.soundcloud.com/docs/api/guide).
//!
//! Written against the published OpenAPI specification. It has NOT been run against the
//! live service: SoundCloud only issues API credentials to Artist Pro accounts, and its
//! API Terms prohibit playback experiences that aggregate SoundCloud with other services
//! unless SoundCloud has licensed it. The provider therefore stays off until the user has
//! credentials *and* confirms SoundCloud's written approval (see desktop provider metadata).
//!
//! What it does:
//! * Authenticates with the documented client-credentials grant (HTTP Basic), reuses the
//!   token until shortly before it expires, renews it with the single-use refresh token
//!   when SoundCloud returned one, and falls back to a new grant otherwise. The authorization
//!   code + PKCE flow is only for user-account resources and isn't needed for public search
//!   and playback, so it isn't implemented.
//! * Searches tracks and users with `linked_partitioning` paging (`next_href`).
//! * Plays a track only when its `access` is `playable`. `preview` and `blocked` are never
//!   offered, and `preview_mp3_128_url` is never used.
//! * Resolves stream URLs through `GET /tracks/{urn}/streams` when playback starts.
//!   The OAuth header the engine needs travels in `ResolvedPlayback::headers`, in the backend.
//! * Honors `429`/`Retry-After` and the `X-Ratelimit-*` headers instead of hammering the API.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::{Duration, Instant};

use base64::Engine;
use reqwest::{header, Client, Response, StatusCode};
use serde::Deserialize;
use tokio::sync::Mutex;

use crate::catalog::config::SoundcloudCreds;
use crate::catalog::model::{
    entity_key, ArtistDetail, Capabilities, CatalogArtist, CatalogTrack, EntityRef, Page,
    PageRequest, Playback, PlaybackKind, ProviderId, ResolvedPlayback,
};
use crate::catalog::provider::{CatalogLogger, CatalogProvider, ProviderIdentity};
use crate::error::{CatalogError, CatalogResult};

const API: &str = "https://api.soundcloud.com";
const TOKEN_URL: &str = "https://secure.soundcloud.com/oauth/token";
/// Renew a token this long before it expires.
const EXPIRY_MARGIN: Duration = Duration::from_secs(120);
const ACCEPT: &str = "application/json; charset=utf-8";

type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = CatalogResult<T>> + Send + 'a>>;

#[derive(Clone)]
pub struct SoundcloudProvider {
    client: Client,
    creds: SoundcloudCreds,
    state: Arc<Mutex<State>>,
    _logger: Arc<dyn CatalogLogger>,
}

#[derive(Default)]
struct State {
    token: Option<Token>,
    /// No requests until then (after a 429 or an exhausted quota).
    blocked_until: Option<Instant>,
}

#[derive(Clone, Debug)]
struct Token {
    access: String,
    refresh: Option<String>,
    expires_at: Instant,
}

impl Token {
    fn needs_renewal(&self, now: Instant) -> bool {
        now + EXPIRY_MARGIN >= self.expires_at
    }
}

// ---------------------------------------------------------------- wire types

#[derive(Deserialize)]
struct TokenResponse {
    access_token: String,
    refresh_token: Option<String>,
    expires_in: Option<u64>,
}

#[derive(Deserialize, Clone, Debug)]
struct User {
    urn: Option<String>,
    username: Option<String>,
    avatar_url: Option<String>,
    permalink_url: Option<String>,
    followers_count: Option<u64>,
}

#[derive(Deserialize, Clone, Debug)]
struct Track {
    urn: Option<String>,
    title: Option<String>,
    /// Milliseconds.
    duration: Option<u64>,
    artwork_url: Option<String>,
    permalink_url: Option<String>,
    access: Option<String>,
    isrc: Option<String>,
    license: Option<String>,
    release_year: Option<u32>,
    release_month: Option<u32>,
    release_day: Option<u32>,
    created_at: Option<String>,
    user: Option<User>,
}

#[derive(Deserialize)]
struct Collection<T> {
    #[serde(default = "Vec::new")]
    collection: Vec<T>,
    next_href: Option<String>,
}

#[derive(Deserialize, Default)]
struct Streams {
    hls_aac_160_url: Option<String>,
    hls_mp3_128_url: Option<String>,
    // `preview_mp3_128_url` is deliberately not read: previews are never played.
}

// ------------------------------------------------------------------- mapping

/// Maps the documented `access` levels. Only `playable` is playable; `preview` and
/// `blocked` are not, and an unknown or missing value is treated as not playable.
pub fn playback_of(access: Option<&str>) -> Playback {
    match access {
        Some("playable") => Playback::full(),
        Some("preview") => Playback::none("SoundCloud only offers a preview of this track"),
        Some("blocked") => Playback::none("This track can't be streamed outside SoundCloud"),
        _ => Playback::none("SoundCloud didn't say this track is streamable"),
    }
}

fn license_label(license: &str) -> Option<String> {
    match license {
        "" | "no-rights-reserved" => None,
        "all-rights-reserved" => Some("All rights reserved".into()),
        other => other
            .strip_prefix("cc-")
            .map(|rest| format!("CC {}", rest.to_uppercase())),
    }
}

fn release_date(t: &Track) -> Option<String> {
    match (t.release_year, t.release_month, t.release_day) {
        (Some(y), Some(m), Some(d)) => Some(format!("{y:04}-{m:02}-{d:02}")),
        (Some(y), Some(m), None) => Some(format!("{y:04}-{m:02}")),
        (Some(y), None, _) => Some(format!("{y:04}")),
        _ => t
            .created_at
            .as_deref()
            .and_then(|c| c.get(..10))
            .map(str::to_string),
    }
}

fn non_empty(s: &Option<String>) -> Option<String> {
    s.clone()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

fn map_track(t: &Track) -> Option<CatalogTrack> {
    let id = non_empty(&t.urn)?;
    let title = non_empty(&t.title)?;
    let user = t.user.as_ref();
    Some(CatalogTrack {
        key: entity_key(ProviderId::Soundcloud, &id),
        provider: ProviderId::Soundcloud,
        provider_id: id,
        title,
        // The uploader is credited as the creator, as the API terms require.
        artist_name: user.and_then(|u| non_empty(&u.username)),
        artist_ref: user.and_then(|u| non_empty(&u.urn)).map(|id| EntityRef {
            provider: ProviderId::Soundcloud,
            id,
        }),
        artist_credits: None,
        album_title: None,
        album_ref: None,
        duration_ms: t.duration.unwrap_or(0),
        artwork_url: non_empty(&t.artwork_url)
            .or_else(|| user.and_then(|u| non_empty(&u.avatar_url))),
        release_date: release_date(t),
        explicit: false,
        // Required: a link to the SoundCloud page of the work.
        external_url: non_empty(&t.permalink_url),
        license: non_empty(&t.license).and_then(|l| license_label(&l)),
        license_url: None,
        isrc: non_empty(&t.isrc),
        musicbrainz_id: None,
        playback: playback_of(t.access.as_deref()),
    })
}

fn map_user(u: &User) -> Option<CatalogArtist> {
    let id = non_empty(&u.urn)?;
    let name = non_empty(&u.username)?;
    Some(CatalogArtist {
        key: entity_key(ProviderId::Soundcloud, &id),
        provider: ProviderId::Soundcloud,
        provider_id: id,
        name,
        image_url: non_empty(&u.avatar_url),
        followers: u.followers_count,
        album_count: None,
        external_url: non_empty(&u.permalink_url),
        playback: PlaybackKind::Full,
    })
}

/// A `next_href` is followed only when it points back at the SoundCloud API.
fn trusted_next(href: Option<String>) -> Option<String> {
    href.filter(|h| h.starts_with("https://api.soundcloud.com/"))
}

/// Picks the best full-length stream. Previews are never considered.
fn pick_stream(s: &Streams) -> Option<String> {
    s.hls_aac_160_url
        .clone()
        .filter(|u| !u.is_empty())
        .or_else(|| s.hls_mp3_128_url.clone().filter(|u| !u.is_empty()))
}

fn encode_path(segment: &str) -> String {
    let mut out = String::new();
    for b in segment.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

impl SoundcloudProvider {
    pub fn new(client: Client, creds: SoundcloudCreds, logger: Arc<dyn CatalogLogger>) -> Self {
        SoundcloudProvider {
            client,
            creds,
            state: Arc::new(Mutex::new(State::default())),
            _logger: logger,
        }
    }

    // ------------------------------------------------------------------ auth

    async fn request_token(
        &self,
        creds: &SoundcloudCreds,
        refresh: Option<&str>,
    ) -> CatalogResult<Token> {
        let builder = self.client.post(TOKEN_URL).header(header::ACCEPT, ACCEPT);
        let response = match refresh {
            Some(refresh_token) => builder
                .form(&[
                    ("grant_type", "refresh_token"),
                    ("client_id", creds.client_id.as_str()),
                    ("client_secret", creds.client_secret.as_str()),
                    ("refresh_token", refresh_token),
                ])
                .send(),
            None => {
                let basic = base64::engine::general_purpose::STANDARD
                    .encode(format!("{}:{}", creds.client_id, creds.client_secret));
                builder
                    .header(header::AUTHORIZATION, format!("Basic {basic}"))
                    .form(&[("grant_type", "client_credentials")])
                    .send()
            }
        }
        .await
        .map_err(|e| CatalogError::network(e.to_string()))?;

        let status = response.status();
        if status == StatusCode::TOO_MANY_REQUESTS {
            return Err(CatalogError::provider(
                "SoundCloud is limiting token requests; try again later",
            ));
        }
        if !status.is_success() {
            let what = if status == StatusCode::UNAUTHORIZED || status == StatusCode::BAD_REQUEST {
                "rejected the Client ID or secret"
            } else {
                "could not issue a token"
            };
            return Err(CatalogError::provider(format!(
                "SoundCloud {what} (HTTP {status})"
            )));
        }
        let body: TokenResponse = response.json().await.map_err(|e| {
            CatalogError::provider(format!("SoundCloud returned an unreadable token: {e}"))
        })?;
        Ok(Token {
            access: body.access_token,
            refresh: body.refresh_token,
            // The docs say tokens last about an hour; assume that when none is given.
            expires_at: Instant::now() + Duration::from_secs(body.expires_in.unwrap_or(3600)),
        })
    }

    /// A valid access token: reused until close to expiry, then renewed (refresh tokens
    /// are single-use, so a used one is never kept), else a fresh grant.
    async fn access_token(&self, creds: &SoundcloudCreds) -> CatalogResult<String> {
        let mut state = self.state.lock().await;
        if let Some(token) = &state.token {
            if !token.needs_renewal(Instant::now()) {
                return Ok(token.access.clone());
            }
        }
        let refresh = state.token.take().and_then(|t| t.refresh);
        let token = match refresh {
            Some(r) => match self.request_token(creds, Some(&r)).await {
                Ok(t) => t,
                // The refresh token may be spent or revoked: start over.
                Err(_) => self.request_token(creds, None).await?,
            },
            None => self.request_token(creds, None).await?,
        };
        let access = token.access.clone();
        state.token = Some(token);
        Ok(access)
    }

    async fn invalidate_token(&self) {
        self.state.lock().await.token = None;
    }

    // -------------------------------------------------------------- requests

    async fn note_limits(&self, response: &Response) {
        let number = |name: &str| {
            response
                .headers()
                .get(name)
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.trim().parse::<u64>().ok())
        };
        let mut wait: Option<u64> = None;
        if response.status() == StatusCode::TOO_MANY_REQUESTS {
            wait = Some(number("retry-after").unwrap_or(30));
        } else if number("x-ratelimit-remaining") == Some(0) {
            let reset = number("x-ratelimit-reset").unwrap_or(0);
            let now = chrono::Utc::now().timestamp().max(0) as u64;
            wait = Some(reset.saturating_sub(now).clamp(1, 3600));
        }
        if let Some(secs) = wait {
            self.state.lock().await.blocked_until =
                Some(Instant::now() + Duration::from_secs(secs.min(3600)));
        }
    }

    /// GET with the OAuth header. Retries once with a new token after a 401, and refuses
    /// to send anything while a rate limit is in force.
    async fn get(
        &self,
        creds: &SoundcloudCreds,
        url: &str,
        query: &[(&str, String)],
    ) -> CatalogResult<Response> {
        for attempt in 0..2 {
            if let Some(until) = self.state.lock().await.blocked_until {
                let now = Instant::now();
                if until > now {
                    let secs = (until - now).as_secs() + 1;
                    return Err(CatalogError::provider(format!(
                        "SoundCloud's rate limit was reached; retry in about {secs} s"
                    )));
                }
            }
            let token = self.access_token(creds).await?;
            let response = self
                .client
                .get(url)
                .query(query)
                .header(header::ACCEPT, ACCEPT)
                .header(header::AUTHORIZATION, format!("OAuth {token}"))
                .send()
                .await
                .map_err(|e| CatalogError::network(e.to_string()))?;
            self.note_limits(&response).await;
            match response.status() {
                StatusCode::UNAUTHORIZED if attempt == 0 => self.invalidate_token().await,
                StatusCode::TOO_MANY_REQUESTS => {
                    return Err(CatalogError::provider(
                        "SoundCloud's rate limit was reached; try again shortly",
                    ))
                }
                StatusCode::NOT_FOUND => {
                    return Err(CatalogError::not_found(format!("SoundCloud {url}")))
                }
                s if s.is_success() => return Ok(response),
                s => return Err(CatalogError::provider(format!("SoundCloud answered {s}"))),
            }
        }
        Err(CatalogError::provider(
            "SoundCloud rejected the access token",
        ))
    }

    async fn collection<T: for<'de> Deserialize<'de>>(
        &self,
        creds: &SoundcloudCreds,
        url: &str,
        query: &[(&str, String)],
    ) -> CatalogResult<Collection<T>> {
        self.get(creds, url, query)
            .await?
            .json()
            .await
            .map_err(|e| {
                CatalogError::provider(format!("SoundCloud returned unexpected data: {e}"))
            })
    }

    // ------------------------------------------------------------ operations

    /// Confirms the credentials really work by obtaining a token and making one call.
    async fn check_impl(&self) -> CatalogResult<()> {
        self.invalidate_token().await;
        let query = [
            ("q", "a".to_string()),
            ("limit", "1".into()),
            ("linked_partitioning", "true".into()),
        ];
        self.collection::<Track>(&self.creds, &format!("{API}/tracks"), &query)
            .await
            .map(|_| ())
    }

    async fn search_tracks_impl(
        &self,
        q: &str,
        page: &PageRequest,
    ) -> CatalogResult<Page<CatalogTrack>> {
        let list: Collection<Track> = match trusted_next(page.cursor.clone()) {
            Some(next) => self.collection(&self.creds, &next, &[]).await?,
            None => {
                let query = [
                    ("q", q.to_string()),
                    ("limit", page.limit.min(200).to_string()),
                    ("linked_partitioning", "true".into()),
                ];
                self.collection(&self.creds, &format!("{API}/tracks"), &query)
                    .await?
            }
        };
        Ok(Page {
            items: list.collection.iter().filter_map(map_track).collect(),
            next: trusted_next(list.next_href),
            total: None,
        })
    }

    async fn search_artists_impl(
        &self,
        q: &str,
        page: &PageRequest,
    ) -> CatalogResult<Page<CatalogArtist>> {
        let list: Collection<User> = match trusted_next(page.cursor.clone()) {
            Some(next) => self.collection(&self.creds, &next, &[]).await?,
            None => {
                let query = [
                    ("q", q.to_string()),
                    ("limit", page.limit.min(200).to_string()),
                    ("linked_partitioning", "true".into()),
                ];
                self.collection(&self.creds, &format!("{API}/users"), &query)
                    .await?
            }
        };
        Ok(Page {
            items: list.collection.iter().filter_map(map_user).collect(),
            next: trusted_next(list.next_href),
            total: None,
        })
    }

    async fn artist_impl(&self, urn: &str) -> CatalogResult<ArtistDetail> {
        let user_url = format!("{API}/users/{}", encode_path(urn));
        let tracks_url = format!("{API}/users/{}/tracks", encode_path(urn));
        let tracks_query = [
            ("access", "playable".to_string()),
            ("limit", "30".to_string()),
            ("linked_partitioning", "true".to_string()),
        ];
        let (user, tracks) = tokio::join!(
            self.get(&self.creds, &user_url, &[]),
            self.collection::<Track>(&self.creds, &tracks_url, &tracks_query),
        );
        let user: User = user?.json().await.map_err(|e| {
            CatalogError::provider(format!("SoundCloud returned unexpected data: {e}"))
        })?;
        let artist = map_user(&user)
            .ok_or_else(|| CatalogError::not_found(format!("SoundCloud user {urn}")))?;
        // Tracks are an optional extra: an empty list beats a failed page.
        let top_tracks = tracks
            .map(|c| c.collection.iter().filter_map(map_track).collect())
            .unwrap_or_default();
        Ok(ArtistDetail {
            artist,
            top_tracks,
            albums: Vec::new(),
            albums_next: None,
            albums_total: None,
            singles_discography_endpoint: None,
        })
    }

    /// Resolves the documented streams of a track that is `playable`. Never returns a preview.
    async fn resolve_stream_impl(&self, urn: &str) -> CatalogResult<ResolvedPlayback> {
        let track: Track = self
            .get(
                &self.creds,
                &format!("{API}/tracks/{}", encode_path(urn)),
                &[],
            )
            .await?
            .json()
            .await
            .map_err(|e| {
                CatalogError::provider(format!("SoundCloud returned unexpected data: {e}"))
            })?;
        let playback = playback_of(track.access.as_deref());
        if !playback.is_full() {
            return Err(CatalogError::provider(
                playback
                    .reason
                    .unwrap_or_else(|| "Track is not playable".into()),
            ));
        }
        let streams: Streams = self
            .get(
                &self.creds,
                &format!("{API}/tracks/{}/streams", encode_path(urn)),
                &[],
            )
            .await?
            .json()
            .await
            .map_err(|e| {
                CatalogError::provider(format!("SoundCloud returned unexpected data: {e}"))
            })?;
        let url = pick_stream(&streams).ok_or_else(|| {
            CatalogError::provider("SoundCloud offered no full-length stream for this track")
        })?;
        let token = self.access_token(&self.creds).await?;
        Ok(ResolvedPlayback {
            url,
            kind: PlaybackKind::Full,
            headers: vec![("Authorization".into(), format!("OAuth {token}"))],
        })
    }
}

impl CatalogProvider for SoundcloudProvider {
    fn identity(&self) -> ProviderIdentity {
        ProviderIdentity {
            id: ProviderId::Soundcloud,
            name: "SoundCloud",
        }
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            search_tracks: true,
            search_artists: true,
            search_albums: false,
            artist_detail: true,
            album_detail: false,
            home: false,
            artwork: true,
            pagination: true,
            stream: true,
        }
    }

    fn check(&self) -> BoxFuture<'_, ()> {
        Box::pin(async move { self.check_impl().await })
    }

    fn search_tracks(&self, query: &str, page: &PageRequest) -> BoxFuture<'_, Page<CatalogTrack>> {
        let q = query.to_string();
        let page = page.clone();
        Box::pin(async move { self.search_tracks_impl(&q, &page).await })
    }

    fn search_artists(
        &self,
        query: &str,
        page: &PageRequest,
    ) -> BoxFuture<'_, Page<CatalogArtist>> {
        let q = query.to_string();
        let page = page.clone();
        Box::pin(async move { self.search_artists_impl(&q, &page).await })
    }

    fn artist(&self, id: &str, _albums: &PageRequest) -> BoxFuture<'_, ArtistDetail> {
        let id = id.to_string();
        Box::pin(async move { self.artist_impl(&id).await })
    }

    fn resolve_stream(&self, id: &str) -> BoxFuture<'_, ResolvedPlayback> {
        let id = id.to_string();
        Box::pin(async move { self.resolve_stream_impl(&id).await })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::provider::NoopLogger;

    // The JSON below follows the shapes in SoundCloud's published OpenAPI specification.
    // These tests check this adapter's logic; they are not evidence of live behaviour.

    fn track(json: &str) -> Track {
        serde_json::from_str(json).unwrap()
    }

    #[test]
    fn only_playable_access_is_playable() {
        assert!(playback_of(Some("playable")).is_full());
        let preview = playback_of(Some("preview"));
        assert!(!preview.is_full() && preview.reason.unwrap().contains("preview"));
        assert!(!playback_of(Some("blocked")).is_full());
        assert!(!playback_of(Some("something-new")).is_full());
        assert!(!playback_of(None).is_full());
    }

    #[test]
    fn maps_a_track_with_creator_attribution_and_source_link() {
        let t = track(
            r#"{"urn":"soundcloud:tracks:42","title":"Night Drive","duration":183000,"access":"playable",
                "artwork_url":"https://i1.sndcdn.com/a-large.jpg","permalink_url":"https://soundcloud.com/some-artist/night-drive",
                "isrc":"USRC17607839","license":"cc-by-nc-sa","release_year":2021,"release_month":5,"release_day":4,
                "user":{"urn":"soundcloud:users:7","username":"Some Artist","avatar_url":"https://i1.sndcdn.com/u.jpg",
                        "permalink_url":"https://soundcloud.com/some-artist"}}"#,
        );
        let m = map_track(&t).unwrap();
        assert_eq!(m.key, "soundcloud:soundcloud:tracks:42");
        assert_eq!(m.artist_name.as_deref(), Some("Some Artist"));
        assert_eq!(m.artist_ref.unwrap().id, "soundcloud:users:7");
        assert_eq!(m.duration_ms, 183_000);
        assert_eq!(
            m.external_url.as_deref(),
            Some("https://soundcloud.com/some-artist/night-drive")
        );
        assert_eq!(m.isrc.as_deref(), Some("USRC17607839"));
        assert_eq!(m.license.as_deref(), Some("CC BY-NC-SA"));
        assert_eq!(m.release_date.as_deref(), Some("2021-05-04"));
        assert!(m.playback.is_full());
    }

    #[test]
    fn preview_and_blocked_tracks_are_listed_but_never_playable() {
        for access in ["preview", "blocked"] {
            let t = track(&format!(
                r#"{{"urn":"soundcloud:tracks:1","title":"T","access":"{access}"}}"#
            ));
            let m = map_track(&t).unwrap();
            assert!(!m.playback.is_full(), "{access} must not be playable");
            assert!(m.playback.reason.is_some());
        }
    }

    #[test]
    fn entries_without_urn_or_title_are_dropped() {
        assert!(map_track(&track(r#"{"title":"No urn","access":"playable"}"#)).is_none());
        assert!(map_track(&track(r#"{"urn":"soundcloud:tracks:1","title":" "}"#)).is_none());
    }

    #[test]
    fn previews_are_never_chosen_as_a_stream() {
        let s: Streams = serde_json::from_str(
            r#"{"hls_aac_160_url":"","hls_mp3_128_url":"https://cf/hls.m3u8","preview_mp3_128_url":"https://cf/preview.mp3"}"#,
        )
        .unwrap();
        assert_eq!(pick_stream(&s).as_deref(), Some("https://cf/hls.m3u8"));
        let only_preview: Streams =
            serde_json::from_str(r#"{"preview_mp3_128_url":"https://cf/preview.mp3"}"#).unwrap();
        assert_eq!(pick_stream(&only_preview), None);
        let aac: Streams = serde_json::from_str(
            r#"{"hls_aac_160_url":"https://cf/aac.m3u8","hls_mp3_128_url":"https://cf/mp3.m3u8"}"#,
        )
        .unwrap();
        assert_eq!(pick_stream(&aac).as_deref(), Some("https://cf/aac.m3u8"));
    }

    #[test]
    fn collections_expose_paging_and_only_follow_soundcloud_links() {
        let c: Collection<Track> = serde_json::from_str(
            r#"{"collection":[{"urn":"soundcloud:tracks:1","title":"A","access":"playable"}],
                "next_href":"https://api.soundcloud.com/tracks?cursor=abc"}"#,
        )
        .unwrap();
        assert_eq!(c.collection.len(), 1);
        assert_eq!(
            trusted_next(c.next_href).as_deref(),
            Some("https://api.soundcloud.com/tracks?cursor=abc")
        );
        assert_eq!(
            trusted_next(Some("https://evil.example/steal?token=1".into())),
            None
        );
        assert_eq!(trusted_next(None), None);
    }

    #[test]
    fn tokens_are_renewed_shortly_before_they_expire() {
        let now = Instant::now();
        let fresh = Token {
            access: "a".into(),
            refresh: None,
            expires_at: now + Duration::from_secs(3000),
        };
        let nearly = Token {
            access: "a".into(),
            refresh: None,
            expires_at: now + Duration::from_secs(60),
        };
        let expired = Token {
            access: "a".into(),
            refresh: None,
            expires_at: now,
        };
        assert!(!fresh.needs_renewal(now));
        assert!(nearly.needs_renewal(now));
        assert!(expired.needs_renewal(now));
    }

    #[test]
    fn urns_are_path_encoded() {
        assert_eq!(
            encode_path("soundcloud:tracks:42"),
            "soundcloud%3Atracks%3A42"
        );
        assert_eq!(encode_path("a/b"), "a%2Fb");
    }

    #[tokio::test]
    async fn an_active_rate_limit_stops_requests_without_hitting_the_network() {
        let sc = SoundcloudProvider::new(
            Client::new(),
            SoundcloudCreds {
                client_id: "id".into(),
                client_secret: "secret".into(),
            },
            Arc::new(NoopLogger),
        );
        sc.state.lock().await.blocked_until = Some(Instant::now() + Duration::from_secs(30));
        sc.state.lock().await.token = Some(Token {
            access: "t".into(),
            refresh: None,
            expires_at: Instant::now() + Duration::from_secs(3000),
        });
        let creds = SoundcloudCreds {
            client_id: "id".into(),
            client_secret: "secret".into(),
        };
        let err = sc
            .get(&creds, "http://127.0.0.1:9/unreachable", &[])
            .await
            .unwrap_err();
        assert!(err.message().contains("rate limit"), "{err:?}");
    }
}
