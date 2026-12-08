//! MassiveMusic (formerly 7digital), a licensed catalog with full-length streaming.
//! https://docs.massivemusic.com
//!
//! Access needs a commercial agreement: the consumer key and secret are issued under
//! it, and endpoints are enabled per partner. Until they are configured this adapter
//! stays disabled and never produces results.
//!
//! What is implemented, all from the public API reference:
//! * `GET api.7digital.com/track/search` and `/artist/search` (consumer key only),
//! * `GET stream.svc.7digital.net/stream/catalogue` (OAuth 1.0 signed, HTTP progressive,
//!   Range supported, short-lived),
//! * `POST api.7digital.com/1.2/catalogue/log` (every stream must be reported).
//!
//! Not implemented because the reference pages were not reviewed: artist and release
//! detail pages, release search, artwork, user creation. Nothing is guessed for them.
//!
//! None of this has run against the real service: no credentials were available.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use base64::Engine;
use hmac::{Hmac, Mac};
use reqwest::{header, redirect::Policy, Client};
use serde::Deserialize;
use sha1::Sha1;

use crate::catalog::config::{MassiveCreds, MASSIVE_FULL_LENGTH_FORMATS};
use crate::catalog::http::get_json;
use crate::catalog::model::{
    entity_key, Capabilities, CatalogArtist, CatalogTrack, EntityRef, Page, PageRequest, Playback,
    PlaybackKind, ProviderId, ResolvedPlayback,
};
use crate::catalog::provider::{CatalogLogger, CatalogProvider, ProviderIdentity};
use crate::catalog::verify::check_audio_url;
use crate::error::{CatalogError, CatalogResult};

const API: &str = "https://api.7digital.com";
const STREAM: &str = "https://stream.svc.7digital.net/stream/catalogue";

type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = CatalogResult<T>> + Send + 'a>>;

#[derive(Clone)]
pub struct MassiveProvider {
    creds: MassiveCreds,
    client: Client,
    no_redirect: Client,
    report_user_agent: String,
    _logger: Arc<dyn CatalogLogger>,
}

// ------------------------------------------------------------------ OAuth 1.0

/// RFC 3986 percent-encoding as OAuth 1.0 requires.
fn pct(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// HMAC-SHA1 signature of an OAuth 1.0 request (RFC 5849 section 3.4). `params` holds
/// every query parameter, oauth_* parameter and form-body parameter.
pub fn signature(
    method: &str,
    url: &str,
    params: &[(String, String)],
    consumer_secret: &str,
    token_secret: &str,
) -> String {
    let mut encoded: Vec<(String, String)> = params.iter().map(|(k, v)| (pct(k), pct(v))).collect();
    encoded.sort();
    let normalized = encoded
        .iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join("&");
    let base = format!(
        "{}&{}&{}",
        method.to_uppercase(),
        pct(url),
        pct(&normalized)
    );
    let key = format!("{}&{}", pct(consumer_secret), pct(token_secret));
    let mut mac =
        Hmac::<Sha1>::new_from_slice(key.as_bytes()).expect("HMAC accepts any key length");
    mac.update(base.as_bytes());
    base64::engine::general_purpose::STANDARD.encode(mac.finalize().into_bytes())
}

fn oauth_params(creds: &MassiveCreds, nonce: &str, timestamp: i64) -> Vec<(String, String)> {
    vec![
        ("oauth_consumer_key".into(), creds.consumer_key.clone()),
        ("oauth_nonce".into(), nonce.to_string()),
        ("oauth_signature_method".into(), "HMAC-SHA1".into()),
        ("oauth_timestamp".into(), timestamp.to_string()),
        ("oauth_version".into(), "1.0".into()),
    ]
}

/// Returns the request's parameters plus the oauth_* ones and the signature.
fn sign(
    creds: &MassiveCreds,
    method: &str,
    url: &str,
    params: Vec<(String, String)>,
) -> Vec<(String, String)> {
    let nonce = uuid::Uuid::new_v4().simple().to_string();
    let mut all = params;
    all.extend(oauth_params(creds, &nonce, chrono::Utc::now().timestamp()));
    let sig = signature(method, url, &all, &creds.consumer_secret, "");
    all.push(("oauth_signature".into(), sig));
    all
}

fn query_string(params: &[(String, String)]) -> String {
    params
        .iter()
        .map(|(k, v)| format!("{}={}", pct(k), pct(v)))
        .collect::<Vec<_>>()
        .join("&")
}

fn stream_params(creds: &MassiveCreds, track_id: &str) -> Vec<(String, String)> {
    vec![
        ("country".into(), creds.country.clone()),
        ("trackid".into(), track_id.to_string()),
        ("formatid".into(), creds.format_id.to_string()),
    ]
}

/// A signed catalogue-stream URL. Every call signs with a fresh nonce.
fn signed_stream_url(creds: &MassiveCreds, track_id: &str) -> String {
    let signed = sign(creds, "GET", STREAM, stream_params(creds, track_id));
    format!("{STREAM}?{}", query_string(&signed))
}

// ---------------------------------------------------------------- wire types

#[derive(Deserialize)]
struct Results<T> {
    #[serde(default = "Vec::new")]
    results: Vec<T>,
}

#[derive(Deserialize)]
struct Named {
    id: u64,
    name: Option<String>,
}

#[derive(Deserialize)]
struct ReleaseRef {
    id: u64,
    title: Option<String>,
}

#[derive(Deserialize)]
struct Track {
    id: u64,
    release: Option<ReleaseRef>,
    artist: Option<Named>,
    isrc: Option<String>,
    title: Option<String>,
    subtitle: Option<String>,
    #[serde(rename = "explicitContent")]
    explicit_content: Option<bool>,
    duration: Option<u64>,
    #[serde(rename = "availableFor", default)]
    available_for: Vec<String>,
}

#[derive(Deserialize)]
struct ArtistHit {
    id: u64,
    name: Option<String>,
}

// ------------------------------------------------------------------- mapping

/// True when the catalogue lists the track for ad-supported streaming, the usage the
/// catalogue stream endpoint serves. The value "adSupportedStreaming" is inferred from
/// the documented `usageTypes=adsupportedstreaming` filter and the documented
/// "subscriptionStreaming" value, so the comparison ignores case.
fn streamable(t: &Track) -> bool {
    t.available_for
        .iter()
        .any(|u| u.eq_ignore_ascii_case("adSupportedStreaming"))
}

fn map_track(t: &Track, country: &str) -> Option<CatalogTrack> {
    let base = t
        .title
        .clone()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())?;
    let title = match t
        .subtitle
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(sub) => format!("{base} ({sub})"),
        None => base,
    };
    let id = t.id.to_string();
    let artist = t.artist.as_ref();
    let playback = if streamable(t) {
        Playback::full()
    } else {
        Playback::none(format!("Not licensed for streaming in {country}"))
    };
    Some(CatalogTrack {
        key: entity_key(ProviderId::Massive, &id),
        provider: ProviderId::Massive,
        provider_id: id,
        title,
        artist_name: artist.and_then(|a| a.name.clone()),
        artist_ref: artist.map(|a| EntityRef {
            provider: ProviderId::Massive,
            id: a.id.to_string(),
        }),
        artist_credits: None,
        album_title: t.release.as_ref().and_then(|r| r.title.clone()),
        // Kept for play reporting, which needs the release id.
        album_ref: t.release.as_ref().map(|r| EntityRef {
            provider: ProviderId::Massive,
            id: r.id.to_string(),
        }),
        duration_ms: t.duration.unwrap_or(0) * 1000,
        artwork_url: None,
        release_date: None,
        explicit: t.explicit_content.unwrap_or(false),
        external_url: None,
        license: None,
        license_url: None,
        isrc: t.isrc.clone().filter(|s| !s.trim().is_empty()),
        musicbrainz_id: None,
        playback,
    })
}

fn map_artist(a: &ArtistHit) -> Option<CatalogArtist> {
    let name = a
        .name
        .clone()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())?;
    let id = a.id.to_string();
    Some(CatalogArtist {
        key: entity_key(ProviderId::Massive, &id),
        provider: ProviderId::Massive,
        provider_id: id,
        name,
        image_url: None,
        followers: None,
        album_count: None,
        external_url: None,
        // Artist-level availability is not part of the search response.
        playback: PlaybackKind::None,
    })
}

impl MassiveProvider {
    pub fn new(
        client: Client,
        creds: MassiveCreds,
        no_redirect_user_agent: impl Into<String>,
        report_user_agent: impl Into<String>,
        logger: Arc<dyn CatalogLogger>,
    ) -> Self {
        let no_redirect = Client::builder()
            .user_agent(no_redirect_user_agent.into())
            .connect_timeout(std::time::Duration::from_secs(8))
            .timeout(std::time::Duration::from_secs(20))
            .redirect(Policy::none())
            .build()
            .expect("HTTP client configuration is valid");
        MassiveProvider {
            creds,
            client,
            no_redirect,
            report_user_agent: report_user_agent.into(),
            _logger: logger,
        }
    }

    async fn search_tracks_raw(
        &self,
        query: &str,
        limit: u32,
        page: u32,
    ) -> CatalogResult<Vec<CatalogTrack>> {
        let q = vec![
            ("q", query.to_string()),
            ("oauth_consumer_key", self.creds.consumer_key.clone()),
            ("country", self.creds.country.clone()),
            ("pagesize", limit.min(50).to_string()),
            ("page", (page + 1).to_string()),
            ("usageTypes", "adsupportedstreaming".into()),
        ];
        let result: Results<Track> =
            get_json(&self.client, &format!("{API}/track/search"), &q).await?;
        let mut tracks: Vec<CatalogTrack> = result
            .results
            .iter()
            .filter_map(|t| map_track(t, &self.creds.country))
            .collect();
        // Without a partner user a stream can't be reported, so it must not be offered.
        if self.creds.user_id.is_none() {
            for t in &mut tracks {
                t.playback = Playback::none("MassiveMusic streams must be reported for a partner user; set NOCTANE_MASSIVEMUSIC_USER_ID");
            }
        }
        Ok(tracks)
    }

    async fn search_artists_raw(
        &self,
        query: &str,
        limit: u32,
        page: u32,
    ) -> CatalogResult<Vec<CatalogArtist>> {
        let q = vec![
            ("q", query.to_string()),
            ("oauth_consumer_key", self.creds.consumer_key.clone()),
            ("country", self.creds.country.clone()),
            ("pagesize", limit.min(50).to_string()),
            ("page", (page + 1).to_string()),
        ];
        let result: Results<ArtistHit> =
            get_json(&self.client, &format!("{API}/artist/search"), &q).await?;
        Ok(result.results.iter().filter_map(map_artist).collect())
    }

    async fn playback_impl(&self, track_id: &str) -> CatalogResult<ResolvedPlayback> {
        if self.creds.user_id.is_none() {
            return Err(CatalogError::provider(
                "MassiveMusic requires every stream to be reported for a partner user; set NOCTANE_MASSIVEMUSIC_USER_ID",
            ));
        }
        if !MASSIVE_FULL_LENGTH_FORMATS.contains(&self.creds.format_id) {
            return Err(CatalogError::provider(
                "The configured MassiveMusic format is not a full-length format",
            ));
        }

        let probe = signed_stream_url(&self.creds, track_id);
        let response = self
            .no_redirect
            .get(&probe)
            .header(header::RANGE, "bytes=0-1")
            .send()
            .await
            .map_err(|e| CatalogError::network(e.to_string()))?;
        let status = response.status();

        if status.is_redirection() {
            let location = response
                .headers()
                .get(header::LOCATION)
                .and_then(|v| v.to_str().ok())
                .map(str::to_owned)
                .ok_or_else(|| {
                    CatalogError::provider("MassiveMusic redirected without a location")
                })?;
            if !check_audio_url(&self.client, &location, &[]).await {
                return Err(CatalogError::provider(
                    "This track's audio stream isn't available right now",
                ));
            }
            return Ok(ResolvedPlayback::full(location));
        }

        let is_audio = response
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .map(|ct| ct.starts_with("audio/"))
            .unwrap_or(false);
        if status.is_success() && is_audio {
            // The probe's nonce is spent; the player gets a freshly signed URL.
            return Ok(ResolvedPlayback::full(signed_stream_url(
                &self.creds,
                track_id,
            )));
        }

        let body = response.text().await.unwrap_or_default();
        let detail = body.chars().take(160).collect::<String>();
        Err(CatalogError::provider(
            format!("MassiveMusic did not return a stream (HTTP {status}) {detail}")
                .trim()
                .to_string(),
        ))
    }

    async fn report_play_impl(
        &self,
        track_id: &str,
        release_id: &str,
        seconds_played: u32,
        end_reason: &str,
    ) -> CatalogResult<()> {
        let user = self
            .creds
            .user_id
            .clone()
            .ok_or_else(|| CatalogError::provider("NOCTANE_MASSIVEMUSIC_USER_ID is not set"))?;
        if !["naturalEnd", "userSkipped", "other"].contains(&end_reason) {
            return Err(CatalogError::provider(format!(
                "Unknown end reason {end_reason}"
            )));
        }
        let url = format!("{API}/1.2/catalogue/log");
        let body: Vec<(String, String)> = vec![
            ("userId".into(), user.clone()),
            ("trackId".into(), track_id.to_string()),
            ("releaseId".into(), release_id.to_string()),
            ("formatId".into(), self.creds.format_id.to_string()),
            (
                "dateTimePlayed".into(),
                chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
            ),
            ("totalTimePlayed".into(), seconds_played.to_string()),
            ("endReason".into(), end_reason.to_string()),
            ("userAgent".into(), self.report_user_agent.clone()),
        ];
        let mut signed_input = body.clone();
        signed_input.push(("country".into(), self.creds.country.clone()));
        let signed = sign(&self.creds, "POST", &url, signed_input);
        let oauth: Vec<String> = signed
            .iter()
            .filter(|(k, _)| k.starts_with("oauth_"))
            .map(|(k, v)| format!("{k}=\"{}\"", pct(v)))
            .collect();

        let response = self
            .client
            .post(&url)
            .query(&[("country", self.creds.country.as_str())])
            .header(header::AUTHORIZATION, format!("OAuth {}", oauth.join(", ")))
            .form(&body)
            .send()
            .await
            .map_err(|e| CatalogError::network(e.to_string()))?;
        if !response.status().is_success() {
            return Err(CatalogError::provider(format!(
                "MassiveMusic play report answered {}",
                response.status()
            )));
        }
        Ok(())
    }
}

impl CatalogProvider for MassiveProvider {
    fn identity(&self) -> ProviderIdentity {
        ProviderIdentity {
            id: ProviderId::Massive,
            name: "MassiveMusic",
        }
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            search_tracks: true,
            search_artists: true,
            search_albums: false,
            artist_detail: false,
            album_detail: false,
            home: false,
            artwork: false,
            pagination: true,
            stream: true,
        }
    }

    fn check(&self) -> BoxFuture<'_, ()> {
        Box::pin(async move { self.search_tracks_raw("a", 1, 0).await.map(|_| ()) })
    }

    fn search_tracks(&self, query: &str, page: &PageRequest) -> BoxFuture<'_, Page<CatalogTrack>> {
        let q = query.to_string();
        let page = page.clone();
        Box::pin(async move {
            let index = page.offset();
            let items = self.search_tracks_raw(&q, page.limit, index).await?;
            let more = items.len() as u32 >= page.limit.min(50) && index < 20;
            Ok(Page {
                items,
                next: more.then(|| (index + 1).to_string()),
                total: None,
            })
        })
    }

    fn search_artists(
        &self,
        query: &str,
        page: &PageRequest,
    ) -> BoxFuture<'_, Page<CatalogArtist>> {
        let q = query.to_string();
        let page = page.clone();
        Box::pin(async move {
            let items = self
                .search_artists_raw(&q, page.limit, page.offset())
                .await?;
            Ok(Page::of(items))
        })
    }

    fn resolve_stream(&self, id: &str) -> BoxFuture<'_, ResolvedPlayback> {
        let id = id.to_string();
        Box::pin(async move { self.playback_impl(&id).await })
    }

    fn report_play(
        &self,
        track: &str,
        release: &str,
        seconds: u32,
        reason: &str,
    ) -> BoxFuture<'_, ()> {
        let track = track.to_string();
        let release = release.to_string();
        let reason = reason.to_string();
        Box::pin(async move {
            self.report_play_impl(&track, &release, seconds, &reason)
                .await
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::provider::NoopLogger;

    fn creds() -> MassiveCreds {
        MassiveCreds {
            consumer_key: "key".into(),
            consumer_secret: "secret".into(),
            country: "GB".into(),
            format_id: 56,
            user_id: Some("141732543".into()),
        }
    }

    fn provider_with(creds: MassiveCreds) -> MassiveProvider {
        MassiveProvider::new(
            Client::new(),
            creds,
            "Noctane/0.1.0 (desktop music player)",
            "Noctane/0.1.0",
            Arc::new(NoopLogger),
        )
    }

    #[test]
    fn percent_encoding_follows_rfc3986() {
        assert_eq!(pct("Ladies + Gentlemen!"), "Ladies%20%2B%20Gentlemen%21");
        assert_eq!(pct("a-b_c.d~e"), "a-b_c.d~e");
        assert_eq!(pct("é"), "%C3%A9");
    }

    /// The worked example from Twitter's OAuth 1.0 signing documentation.
    #[test]
    fn oauth_signature_matches_a_published_vector() {
        let p = |k: &str, v: &str| (k.to_string(), v.to_string());
        let params = vec![
            p(
                "status",
                "Hello Ladies + Gentlemen, a signed OAuth request!",
            ),
            p("include_entities", "true"),
            p("oauth_consumer_key", "xvz1evFS4wEEPTGEFPHBog"),
            p("oauth_nonce", "kYjzVBB8Y0ZFabxSWbWovY3uYSQ2pTgmZeNu2VS4cg"),
            p("oauth_signature_method", "HMAC-SHA1"),
            p("oauth_timestamp", "1318622958"),
            p(
                "oauth_token",
                "370773112-GmHxMAgYyLbNEtIKZeRNFsMKPR9EyMZeS9weJAEb",
            ),
            p("oauth_version", "1.0"),
        ];
        let sig = signature(
            "POST",
            "https://api.twitter.com/1.1/statuses/update.json",
            &params,
            "kAcSOqF21Fu85e7zjz7ZN2U4ZRhfV3WpwPAoE3Z7kBw",
            "LswwdoUaIvS8ltyTt5jkRh4J50vUPVVHtR2YPi5kE",
        );
        assert_eq!(sig, "hCtSmYh+iHYCEqBWrE7C7hYmtUk=");
    }

    #[test]
    fn stream_url_is_signed_and_carries_the_full_length_format() {
        let url = signed_stream_url(&creds(), "123456");
        assert!(url.starts_with("https://stream.svc.7digital.net/stream/catalogue?"));
        for needle in [
            "trackid=123456",
            "formatid=56",
            "country=GB",
            "oauth_signature=",
            "oauth_consumer_key=key",
        ] {
            assert!(url.contains(needle), "missing {needle} in {url}");
        }
        // The consumer secret must never appear in a URL the player sees.
        assert!(!url.contains("secret"));
        // Two signings never share a nonce.
        assert_ne!(url, signed_stream_url(&creds(), "123456"));
    }

    #[test]
    fn only_streamable_tracks_are_playable() {
        let json = r#"{"results":[
          {"id":1,"release":{"id":10,"title":"R"},"artist":{"id":5,"name":"A"},"isrc":"USX","title":"Song",
           "subtitle":"","explicitContent":true,"duration":200,"availableFor":["download","adSupportedStreaming"]},
          {"id":2,"release":{"id":11,"title":"R2"},"artist":{"id":5,"name":"A"},"title":"Song","subtitle":"Live",
           "duration":210,"availableFor":["download"]}]}"#;
        let page: Results<Track> = serde_json::from_str(json).unwrap();
        let tracks: Vec<CatalogTrack> = page
            .results
            .iter()
            .filter_map(|t| map_track(t, "GB"))
            .collect();
        assert!(tracks[0].playback.is_full());
        assert_eq!(tracks[0].isrc.as_deref(), Some("USX"));
        assert_eq!(tracks[0].album_ref.as_ref().unwrap().id, "10");
        assert!(!tracks[1].playback.is_full());
        assert_eq!(tracks[1].title, "Song (Live)");
        assert!(tracks[1].playback.reason.as_deref().unwrap().contains("GB"));
    }

    #[test]
    fn artist_hits_are_metadata_until_proven_otherwise() {
        let a = map_artist(&ArtistHit {
            id: 574207,
            name: Some("Name".into()),
        })
        .unwrap();
        assert_eq!(a.playback, PlaybackKind::None);
    }

    #[tokio::test]
    async fn playback_requires_partner_user_id() {
        let mut c = creds();
        c.user_id = None;
        let p = provider_with(c);
        let err = p.playback_impl("123").await.unwrap_err();
        assert_eq!(err.kind, crate::error::CatalogErrorKind::Provider);
        assert!(
            err.message().contains("NOCTANE_MASSIVEMUSIC_USER_ID"),
            "{}",
            err.message()
        );
    }

    #[tokio::test]
    async fn playback_rejects_non_full_length_format() {
        let mut c = creds();
        c.format_id = 7;
        let p = provider_with(c);
        let err = p.playback_impl("123").await.unwrap_err();
        assert_eq!(err.kind, crate::error::CatalogErrorKind::Provider);
        assert_eq!(
            err.message(),
            "The configured MassiveMusic format is not a full-length format"
        );
    }

    #[tokio::test]
    async fn report_play_requires_partner_user_id() {
        let mut c = creds();
        c.user_id = None;
        let p = provider_with(c);
        let err = p
            .report_play_impl("1", "2", 30, "naturalEnd")
            .await
            .unwrap_err();
        assert_eq!(err.kind, crate::error::CatalogErrorKind::Provider);
        assert_eq!(err.message(), "NOCTANE_MASSIVEMUSIC_USER_ID is not set");
    }

    #[tokio::test]
    async fn report_play_rejects_unknown_end_reason() {
        let p = provider_with(creds());
        let err = p.report_play_impl("1", "2", 30, "bogus").await.unwrap_err();
        assert_eq!(err.kind, crate::error::CatalogErrorKind::Provider);
        assert_eq!(err.message(), "Unknown end reason bogus");
    }

    #[test]
    fn signed_report_includes_country_and_oauth_header_format() {
        let c = creds();
        let url = format!("{API}/1.2/catalogue/log");
        let body: Vec<(String, String)> = vec![
            ("userId".into(), "141732543".into()),
            ("trackId".into(), "1".into()),
            ("releaseId".into(), "2".into()),
            ("formatId".into(), "56".into()),
            ("dateTimePlayed".into(), "2026-01-01T00:00:00Z".into()),
            ("totalTimePlayed".into(), "30".into()),
            ("endReason".into(), "naturalEnd".into()),
            ("userAgent".into(), "Noctane/0.1.0".into()),
        ];
        let mut signed_input = body.clone();
        signed_input.push(("country".into(), c.country.clone()));
        let signed = sign(&c, "POST", &url, signed_input);
        assert!(signed.iter().any(|(k, v)| k == "country" && v == "GB"));
        assert!(signed.iter().any(|(k, _)| k == "oauth_signature"));
        let oauth: Vec<String> = signed
            .iter()
            .filter(|(k, _)| k.starts_with("oauth_"))
            .map(|(k, v)| format!("{k}=\"{}\"", pct(v)))
            .collect();
        assert!(oauth.iter().any(|s| s.starts_with("oauth_consumer_key=\"")));
        assert!(oauth.iter().any(|s| s.starts_with("oauth_signature=\"")));
    }
}
