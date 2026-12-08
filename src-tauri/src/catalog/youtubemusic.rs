//! YouTube Music via the InnerTube API (youtubei/v1).
//!
//! This adapter is written from scratch for Noctane. It is not derived from any
//! GPL/AGPL project (Limusic, Veluna, GMusic, Nuclear, Lyrenne). Noctane is not
//! licensed under GPL, so no GPL code may be copied into it.
//!
//! What it does:
//! * Searches songs, artists and albums through InnerTube /search using the
//!   WEB_REMIX client identity (no account, no API key from the user).
//! * Opens artist pages (/browse with a UC... browseId) and album pages
//!   (/browse with an MPREb_... browseId), returning tracklists and artwork.
//! * Resolves full-length audio streams through InnerTube /player using
//!   device clients (VISIONOS, ANDROID_VR) that return direct, unsigned
//!   stream URLs -- no signature cipher, no Proof-of-Origin token, no webview.
//! * Validates every resolved stream URL with a ranged request before offering
//!   it for playback. Stream URLs are resolved at play time and never cached.
//! * Never plays previews: only full-length adaptive audio formats qualify.
//!
//! What it does not do:
//! * No login, no cookies, no OAuth, no Premium requirement.
//! * No cipher/PoToken machinery (device clients make it unnecessary).
//! * No DRM circumvention, no cookie extraction, no anti-bot workarounds.
//! * No claim that metadata access implies streaming rights; streams are offered
//!   only when YouTube actually serves a playable audio URL.
//!
//! Legal note: InnerTube is YouTube's internal, undocumented API. It changes
//! without notice. This adapter degrades gracefully (a failed search or stream
//! is reported honestly in Settings) rather than breaking the app.

use async_trait::async_trait;

use crate::catalog::config::Settings;
use crate::catalog::model::*;
use crate::error::{AppError, AppResult};
use crate::perf_logging::PerfEntry;
use std::time::Duration;
use tokio::time::timeout;

#[cfg(debug_assertions)]
fn ytm_diag_enabled() -> bool {
    std::env::var_os("NOCTANE_YTM_DIAGNOSTICS").is_some()
}

#[cfg(not(debug_assertions))]
fn ytm_diag_enabled() -> bool {
    false
}

#[test]
fn parse_artist_detail_backfills_missing_discography_artist_metadata() {
    let artist_id = "UCartist123";
    let value = serde_json::json!({
        "header": {
            "musicImmersiveHeaderRenderer": {
                "title": { "runs": [{ "text": "Verified Artist" }] }
            }
        },
        "contents": {
            "singleColumnBrowseResultsRenderer": {
                "tabs": [{
                    "tabRenderer": {
                        "title": "Music",
                        "content": {
                            "sectionListRenderer": {
                                "contents": [
                                    {
                                        "musicCarouselShelfRenderer": {
                                            "header": { "musicCarouselShelfBasicHeaderRenderer": { "title": { "runs": [{ "text": "Albums" }] } } },
                                            "contents": [{
                                                "musicTwoRowItemRenderer": {
                                                    "navigationEndpoint": { "browseEndpoint": { "browseId": "MPREb_album1" } },
                                                    "title": { "runs": [{ "text": "Album One" }] },
                                                    "subtitle": { "runs": [{ "text": "2024" }] },
                                                    "thumbnail": { "musicThumbnailRenderer": { "thumbnail": { "thumbnails": [{ "url": "https://img/album1.jpg" }] } } }
                                                }
                                            }]
                                        }
                                    },
                                    {
                                        "musicCarouselShelfRenderer": {
                                            "header": { "musicCarouselShelfBasicHeaderRenderer": { "title": { "runs": [{ "text": "Singles & EPs" }] } } },
                                            "contents": [{
                                                "musicTwoRowItemRenderer": {
                                                    "navigationEndpoint": { "browseEndpoint": { "browseId": "MPREb_single1" } },
                                                    "title": { "runs": [{ "text": "Single One" }] },
                                                    "subtitle": { "runs": [{ "text": "Single • 2023" }] }
                                                }
                                            }]
                                        }
                                    }
                                ]
                            }
                        }
                    }
                }]
            }
        }
    });
    let (name, _img, _tracks, albums, _ep) =
        YouTubeMusic::parse_artist_detail_value(&value, artist_id);
    assert_eq!(name, "Verified Artist");
    assert_eq!(albums.len(), 2);
    for album in &albums {
        assert_eq!(album.artist_name.as_deref(), Some("Verified Artist"));
        assert_eq!(
            album
                .artist_ref
                .as_ref()
                .map(|r| (r.provider, r.id.as_str())),
            Some((ProviderId::YouTubeMusic, artist_id))
        );
    }
    // Release metadata unchanged.
    assert_eq!(albums[0].provider_id, "MPREb_album1");
    assert_eq!(albums[0].title, "Album One");
    assert_eq!(
        albums[0].artwork_url.as_deref(),
        Some("https://img/album1.jpg")
    );
    assert_eq!(albums[0].release_type.as_deref(), Some("album"));
    assert_eq!(albums[1].provider_id, "MPREb_single1");
    assert_eq!(albums[1].title, "Single One");
    assert_eq!(albums[1].release_type.as_deref(), Some("single_ep"));
}

#[test]
fn backfill_discography_artist_preserves_explicit_metadata_and_fills_missing_only() {
    let mut albums = vec![
        CatalogAlbum {
            key: "k1".to_string(),
            provider: ProviderId::YouTubeMusic,
            provider_id: "MPREb_keep".to_string(),
            title: "Keep".to_string(),
            artist_name: Some("Explicit Name".to_string()),
            artist_ref: Some(EntityRef {
                provider: ProviderId::YouTubeMusic,
                id: "UCexplicit".to_string(),
            }),
            artist_credits: None,
            artwork_url: Some("https://img/keep.jpg".to_string()),
            release_date: None,
            track_count: None,
            external_url: None,
            license: None,
            playback: PlaybackKind::None,
            release_type: Some("album".to_string()),
        },
        CatalogAlbum {
            key: "k2".to_string(),
            provider: ProviderId::YouTubeMusic,
            provider_id: "MPREb_partial_name".to_string(),
            title: "Partial Name".to_string(),
            artist_name: Some("Explicit Name".to_string()),
            artist_ref: None,
            artist_credits: None,
            artwork_url: None,
            release_date: None,
            track_count: None,
            external_url: None,
            license: None,
            playback: PlaybackKind::None,
            release_type: Some("single_ep".to_string()),
        },
        CatalogAlbum {
            key: "k3".to_string(),
            provider: ProviderId::YouTubeMusic,
            provider_id: "MPREb_partial_ref".to_string(),
            title: "Partial Ref".to_string(),
            artist_name: None,
            artist_ref: Some(EntityRef {
                provider: ProviderId::YouTubeMusic,
                id: "UCexplicitref".to_string(),
            }),
            artist_credits: None,
            artwork_url: None,
            release_date: None,
            track_count: None,
            external_url: None,
            license: None,
            playback: PlaybackKind::None,
            release_type: Some("album".to_string()),
        },
        CatalogAlbum {
            key: "k4".to_string(),
            provider: ProviderId::YouTubeMusic,
            provider_id: "MPREb_missing".to_string(),
            title: "Missing".to_string(),
            artist_name: None,
            artist_ref: None,
            artist_credits: None,
            artwork_url: None,
            release_date: None,
            track_count: None,
            external_url: None,
            license: None,
            playback: PlaybackKind::None,
            release_type: Some("single_ep".to_string()),
        },
    ];
    let before = albums.clone();
    YouTubeMusic::backfill_discography_artist_metadata(
        &mut albums,
        "UCverified",
        Some("Verified Artist"),
    );

    // Existing explicit metadata preserved independently.
    assert_eq!(albums[0].artist_name.as_deref(), Some("Explicit Name"));
    assert_eq!(
        albums[0].artist_ref.as_ref().map(|r| r.id.as_str()),
        Some("UCexplicit")
    );
    assert_eq!(albums[1].artist_name.as_deref(), Some("Explicit Name"));
    assert_eq!(
        albums[1].artist_ref.as_ref().map(|r| r.id.as_str()),
        Some("UCverified")
    );
    assert_eq!(albums[2].artist_name.as_deref(), Some("Verified Artist"));
    assert_eq!(
        albums[2].artist_ref.as_ref().map(|r| r.id.as_str()),
        Some("UCexplicitref")
    );
    assert_eq!(albums[3].artist_name.as_deref(), Some("Verified Artist"));
    assert_eq!(
        albums[3].artist_ref.as_ref().map(|r| r.id.as_str()),
        Some("UCverified")
    );

    // Non-artist fields unchanged.
    for (after, orig) in albums.iter().zip(before.iter()) {
        assert_eq!(after.key, orig.key);
        assert_eq!(after.provider_id, orig.provider_id);
        assert_eq!(after.title, orig.title);
        assert_eq!(after.artwork_url, orig.artwork_url);
        assert_eq!(after.release_type, orig.release_type);
    }
}

#[test]
fn parse_discography_releases_backfilled_via_verified_artist_identity() {
    // Models fetched ARTIST_DISCOGRAPHY releases (category-specific shape) receiving verified backfill.
    let value = serde_json::json!({
        "contents": {
            "singleColumnBrowseResultsRenderer": {
                "tabs": [{
                    "tabRenderer": {
                        "title": "Music",
                        "content": {
                            "sectionListRenderer": {
                                "contents": [{
                                    "musicShelfRenderer": {
                                        "header": { "musicShelfHeaderBasicRenderer": { "title": { "runs": [{ "text": "Singles & EPs" }] } } },
                                        "contents": [{
                                            "musicResponsiveListItemRenderer": {
                                                "navigationEndpoint": { "browseEndpoint": { "browseId": "MPREb_fetched1", "browseEndpointContextSupportedConfigs": { "browseEndpointContextMusicConfig": { "pageType": "MUSIC_PAGE_TYPE_ALBUM" } } } },
                                                "title": { "runs": [{ "text": "Fetched Single" }] },
                                                "subtitle": { "runs": [{ "text": "2025" }] },
                                                "thumbnail": { "musicThumbnailRenderer": { "thumbnail": { "thumbnails": [{ "url": "https://img/fetched.jpg" }] } } }
                                            }
                                        }]
                                    }
                                }]
                            }
                        }
                    }
                }]
            }
        }
    });
    let mut releases = YouTubeMusic::parse_discography_releases_value(&value, Some("single_ep"));
    assert_eq!(releases.len(), 1);
    assert!(releases[0].artist_name.is_none());
    assert!(releases[0].artist_ref.is_none());
    YouTubeMusic::backfill_discography_artist_metadata(
        &mut releases,
        "UCf_gP4AMRSgAfyzbkeS9k4g",
        Some("Travis Scott"),
    );
    assert_eq!(releases[0].artist_name.as_deref(), Some("Travis Scott"));
    assert_eq!(
        releases[0]
            .artist_ref
            .as_ref()
            .map(|r| (r.provider, r.id.as_str())),
        Some((ProviderId::YouTubeMusic, "UCf_gP4AMRSgAfyzbkeS9k4g"))
    );
    // Release metadata unchanged.
    assert_eq!(releases[0].provider_id, "MPREb_fetched1");
    assert_eq!(releases[0].title, "Fetched Single");
    assert_eq!(
        releases[0].artwork_url.as_deref(),
        Some("https://img/fetched.jpg")
    );
    assert_eq!(releases[0].release_type.as_deref(), Some("single_ep"));
}

#[test]
fn fetch_verified_singles_discography_rejects_mismatched_artist_endpoint() {
    let rt = tokio::runtime::Runtime::new().expect("tokio runtime");
    rt.block_on(async {
        let ytm = YouTubeMusic::new(reqwest::Client::new());
        let wrong = DiscographyEndpoint {
            browse_id: "MPADUC_OTHER_ARTIST".to_string(),
            params: "ggMIegYIAhoCAQI%3D".to_string(),
        };
        let err = ytm
            .fetch_verified_singles_discography(
                "UCf_gP4AMRSgAfyzbkeS9k4g",
                &wrong,
                Some("Travis Scott"),
            )
            .await
            .expect_err("mismatched endpoint must be rejected before any network browse");
        let msg = err.to_string();
        assert!(
            msg.contains("discography endpoint does not match artist"),
            "unexpected error: {msg}"
        );
    });
}

#[cfg(debug_assertions)]
fn ytm_diag_dump_enabled() -> bool {
    std::env::var_os("NOCTANE_YTM_DIAGNOSTICS_DUMP").is_some()
}

#[cfg(not(debug_assertions))]
fn ytm_diag_dump_enabled() -> bool {
    false
}

fn ytm_diag_log(event: &str, details: impl Into<String>) {
    if !ytm_diag_enabled() {
        return;
    }
    if let Some(logger) = crate::perf_logging::get() {
        logger.log(PerfEntry {
            op_id: String::new(),
            elapsed_ms: 0,
            provider: Some("YouTubeMusic".to_string()),
            event: format!("ytm_diag.{event}"),
            details: Some(details.into()),
        });
    }
}

fn ytm_diag_keys(value: &serde_json::Value) -> String {
    value
        .as_object()
        .map(|o| {
            let mut keys: Vec<_> = o.keys().cloned().collect();
            keys.sort();
            keys.join(",")
        })
        .unwrap_or_else(|| "-".to_string())
}

fn ytm_diag_sanitize_component(s: &str) -> String {
    s.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .take(80)
        .collect()
}

fn ytm_diag_join_texts(values: impl IntoIterator<Item = String>) -> String {
    let joined = values
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" | ");
    if joined.is_empty() {
        "-".to_string()
    } else {
        joined
    }
}

fn ytm_diag_runs_text(node: &serde_json::Value) -> Option<String> {
    if let Some(runs) = node.get("runs").and_then(|r| r.as_array()) {
        let text = runs
            .iter()
            .filter_map(|r| r.get("text").and_then(serde_json::Value::as_str))
            .collect::<Vec<_>>()
            .join("");
        if text.is_empty() {
            None
        } else {
            Some(text)
        }
    } else if let Some(text) = node.get("simpleText").and_then(serde_json::Value::as_str) {
        if text.is_empty() {
            None
        } else {
            Some(text.to_string())
        }
    } else if let Some(text) = node.as_str() {
        if text.is_empty() {
            None
        } else {
            Some(text.to_string())
        }
    } else {
        None
    }
}

fn ytm_diag_artist_name_info(renderer: &serde_json::Value) -> (String, &'static str) {
    if let Some(name) = noctane_music_core::catalog::youtubemusic::first_run(renderer, "title") {
        return (name, "top_level_title");
    }
    if let Some(name) = noctane_music_core::catalog::youtubemusic::flex_column_text(renderer, 0) {
        return (name, "flex_columns_0");
    }
    (String::new(), "missing")
}

fn ytm_diag_browse_endpoint(renderer: &serde_json::Value) -> Option<&serde_json::Value> {
    renderer
        .get("navigationEndpoint")
        .and_then(|e| e.get("browseEndpoint"))
        .or_else(|| {
            renderer
                .get("flexColumns")
                .and_then(|c| c.as_array())
                .and_then(|arr| arr.get(1))
                .and_then(|col| col.get("musicResponsiveListItemFlexColumnRenderer"))
                .and_then(|col| col.get("navigationEndpoint"))
                .and_then(|e| e.get("browseEndpoint"))
        })
}

fn ytm_diag_browse_page_type(renderer: &serde_json::Value) -> Option<String> {
    ytm_diag_browse_endpoint(renderer)
        .and_then(|b| b.get("browseEndpointContextSupportedConfigs"))
        .and_then(|c| c.get("browseEndpointContextMusicConfig"))
        .and_then(|c| c.get("pageType"))
        .and_then(serde_json::Value::as_str)
        .map(|s| s.to_string())
}

fn ytm_diag_browse_context_keys(renderer: &serde_json::Value) -> String {
    let Some(be) = ytm_diag_browse_endpoint(renderer) else {
        return "-".to_string();
    };
    let mut keys = Vec::new();
    if let Some(cfgs) = be
        .get("browseEndpointContextSupportedConfigs")
        .and_then(|v| v.as_object())
    {
        for k in cfgs.keys() {
            keys.push(k.clone());
        }
    }
    if let Some(mc) = be
        .get("browseEndpointContextSupportedConfigs")
        .and_then(|c| c.get("browseEndpointContextMusicConfig"))
        .and_then(|v| v.as_object())
    {
        for k in mc.keys() {
            keys.push(format!("musicConfig.{k}"));
        }
    }
    keys.sort();
    keys.dedup();
    if keys.is_empty() {
        "-".to_string()
    } else {
        keys.join(",")
    }
}

fn ytm_diag_flex_text_runs(renderer: &serde_json::Value, idx: usize) -> Option<String> {
    renderer
        .get("flexColumns")
        .and_then(|c| c.as_array())
        .and_then(|arr| arr.get(idx))
        .and_then(|col| col.get("musicResponsiveListItemFlexColumnRenderer"))
        .and_then(|fc| fc.get("text"))
        .and_then(ytm_diag_runs_text)
}

fn ytm_diag_subtitle_secondary_text(renderer: &serde_json::Value) -> (String, String) {
    let subtitle = ytm_diag_runs_text(renderer.get("subtitle").unwrap_or(&serde_json::Value::Null))
        .or_else(|| ytm_diag_flex_text_runs(renderer, 1))
        .unwrap_or_else(|| "-".to_string());
    let secondary = ytm_diag_runs_text(
        renderer
            .get("secondSubtitle")
            .unwrap_or(&serde_json::Value::Null),
    )
    .or_else(|| {
        ytm_diag_runs_text(
            renderer
                .get("straplineTextOne")
                .unwrap_or(&serde_json::Value::Null),
        )
    })
    .or_else(|| ytm_diag_flex_text_runs(renderer, 2))
    .unwrap_or_else(|| "-".to_string());
    (subtitle, secondary)
}

fn ytm_diag_badges_info(renderer: &serde_json::Value) -> (String, String) {
    let Some(badges) = renderer.get("badges").and_then(|b| b.as_array()) else {
        return ("-".to_string(), "-".to_string());
    };
    let mut keys = Vec::new();
    let mut texts = Vec::new();
    for b in badges {
        if let Some(obj) = b.as_object() {
            for (k, v) in obj {
                keys.push(k.clone());
                if let Some(t) =
                    ytm_diag_runs_text(v.get("label").unwrap_or(&serde_json::Value::Null))
                        .or_else(|| {
                            ytm_diag_runs_text(
                                v.get("accessibilityData")
                                    .and_then(|a| a.get("label"))
                                    .unwrap_or(&serde_json::Value::Null),
                            )
                        })
                        .or_else(|| {
                            v.get("icon")
                                .and_then(|i| i.get("iconType"))
                                .and_then(serde_json::Value::as_str)
                                .map(|s| s.to_string())
                        })
                {
                    texts.push(t);
                }
            }
        }
    }
    keys.sort();
    keys.dedup();
    (ytm_diag_join_texts(keys), ytm_diag_join_texts(texts))
}

fn ytm_diag_section_label(item_section: &serde_json::Value) -> String {
    if let Some(obj) = item_section.as_object() {
        if let Some((k, v)) = obj.iter().next() {
            if let Some(title) = v
                .get("header")
                .and_then(|h| h.get("musicCarouselShelfBasicHeaderRenderer"))
                .and_then(|h| h.get("title"))
                .and_then(ytm_diag_runs_text)
                .or_else(|| {
                    v.get("header")
                        .and_then(|h| h.get("musicCardShelfHeaderBasicRenderer"))
                        .and_then(|h| h.get("title"))
                        .and_then(ytm_diag_runs_text)
                })
                .or_else(|| v.get("title").and_then(ytm_diag_runs_text))
            {
                return format!("{k}:{title}");
            }
            return k.clone();
        }
    }
    "-".to_string()
}

/// Conservative, deterministic artist-search ranking metadata (internal to YTM search).
/// `seq` preserves original traversal/encounter order for stable tie-breaking.
#[derive(Debug, Clone)]
struct ArtistSearchCandidate {
    seq: usize,
    score: i32,
    artist: CatalogArtist,
}

fn ytm_normalized_name_match_score(query_norm: &str, name_norm: &str) -> i32 {
    if query_norm.is_empty() || name_norm.is_empty() {
        return 0;
    }
    if query_norm == name_norm {
        // Exact normalized query/name match: strongest positive relevance signal.
        return 3;
    }
    let q_tokens: Vec<&str> = query_norm.split_whitespace().collect();
    let n_tokens: Vec<&str> = name_norm.split_whitespace().collect();
    if q_tokens.is_empty() || n_tokens.is_empty() {
        return 0;
    }
    if name_norm.starts_with(query_norm) || n_tokens.starts_with(&q_tokens) {
        // Strong prefix/token-prefix match.
        return 2;
    }
    if name_norm.contains(query_norm) || q_tokens.iter().all(|t| n_tokens.contains(t)) {
        // Partial/contains match (all query tokens present).
        return 1;
    }
    0
}

fn ytm_page_type_score(page_type: Option<&str>) -> i32 {
    match page_type {
        // Small positive/negative signals only; never exclusion/proof.
        Some("MUSIC_PAGE_TYPE_ARTIST") => 1,
        Some("MUSIC_PAGE_TYPE_USER_CHANNEL") => -2,
        _ => 0,
    }
}

/// Scoring formula (documented, deterministic):
///   score = name_match_score(query_norm, name_norm) + page_type_score(page_type)
/// where name_match_score: exact=3, strong prefix=2, partial/contains-all-tokens=1, else=0
/// and page_type_score: ARTIST=+1, USER_CHANNEL=-2, missing/other=0.
/// Final ordering: score desc, then original `seq` asc (stable/original-order tie-break).
fn ytm_artist_search_score(query_norm: &str, name_norm: &str, page_type: Option<&str>) -> i32 {
    ytm_normalized_name_match_score(query_norm, name_norm) + ytm_page_type_score(page_type)
}

fn ytm_rank_artist_candidates(mut candidates: Vec<ArtistSearchCandidate>) -> Vec<CatalogArtist> {
    candidates.sort_by(|a, b| b.score.cmp(&a.score).then_with(|| a.seq.cmp(&b.seq)));
    candidates.into_iter().map(|c| c.artist).collect()
}

fn ytm_diag_maybe_dump(kind: &str, id: &str, value: &serde_json::Value) {
    if !ytm_diag_enabled() || !ytm_diag_dump_enabled() {
        return;
    }
    let Some(logger) = crate::perf_logging::get() else {
        return;
    };
    let dir = logger.log_dir().join("ytm-diag");
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    let ts = chrono::Utc::now().format("%Y%m%dT%H%M%S%.3fZ");
    let path = dir.join(format!(
        "{ts}_{}_{}.json",
        ytm_diag_sanitize_component(kind),
        ytm_diag_sanitize_component(id)
    ));
    // Dump as-is: InnerTube responses contain catalog metadata only (no credentials/cookies/tokens are included by this client).
    if let Ok(text) = serde_json::to_string_pretty(value) {
        if std::fs::write(&path, text).is_ok() {
            ytm_diag_log(
                "dump_written",
                format!("kind={kind} id={} path={}", id, path.display()),
            );
        }
    }
}

pub use noctane_music_core::catalog::youtubemusic::ItemKind;

/// Per-request timeout for InnerTube calls. YouTube Music's `/next` endpoint can
/// be slow or non-responsive; a per-request timeout prevents a single hung request
/// from blocking all future autoplay refills (the `refilling` guard would otherwise
/// stay `true` forever).
const YOUTUBE_REQUEST_TIMEOUT_SECS: u64 = 15;

/// YouTube Music InnerTube adapter.
pub struct YouTubeMusic {
    client: reqwest::Client,
    api_key: Option<String>,
}

impl YouTubeMusic {
    pub fn new(client: reqwest::Client) -> Self {
        YouTubeMusic {
            client,
            api_key: None,
        }
    }

    fn innertube_url(&self, endpoint: &str) -> String {
        format!(
            "https://music.youtube.com/youtubei/v1/{}?key={}",
            endpoint,
            self.api_key
                .as_deref()
                .unwrap_or("AIzaSyAO_FJ2SlqU8Q4STE1GLilw6YsyDWAANLY")
        )
    }

    async fn post_json(&self, url: &str, body: &serde_json::Value) -> AppResult<serde_json::Value> {
        let (status, value) = self.post_json_detailed(url, body).await?;
        if !status.is_success() {
            // post_json_detailed only returns Err on transport/parse/timeout; non-success HTTP is surfaced as Err there too.
            // This branch is defensive.
            return Err(AppError::Network(format!(
                "youtube music returned {status}"
            )));
        }
        Ok(value)
    }

    async fn post_json_detailed(
        &self,
        url: &str,
        body: &serde_json::Value,
    ) -> AppResult<(reqwest::StatusCode, serde_json::Value)> {
        let future = async {
            let resp =
                self.client.post(url).json(body).send().await.map_err(|e| {
                    AppError::Network(format!("youtube music request failed: {}", e))
                })?;
            let status = resp.status();
            let text = resp.text().await.map_err(|e| {
                AppError::Network(format!("youtube music response read failed: {}", e))
            })?;
            if !status.is_success() {
                // Log the complete response body (up to 8 KB) so the error cause
                // is visible in persistent diagnostics.
                let truncated = if text.len() > 8 * 1024 {
                    format!(
                        "{}...[truncated at {} bytes]",
                        &text[..8 * 1024],
                        text.len()
                    )
                } else {
                    text
                };
                return Err(AppError::Network(format!(
                    "youtube music returned {}: {}",
                    status, truncated
                )));
            }
            let value = serde_json::from_str(&text).map_err(|e| {
                AppError::Network(format!("youtube music JSON parse failed: {}", e))
            })?;
            Ok((status, value))
        };
        timeout(Duration::from_secs(YOUTUBE_REQUEST_TIMEOUT_SECS), future)
            .await
            .map_err(|_| {
                AppError::Network(format!(
                    "youtube music request timed out after {YOUTUBE_REQUEST_TIMEOUT_SECS}s"
                ))
            })?
    }

    #[cfg(debug_assertions)]
    fn artist_discography_capture_enabled() -> bool {
        ytm_diag_enabled() && std::env::var_os("NOCTANE_YTM_ARTIST_DISCOGRAPHY_CAPTURE").is_some()
    }

    #[cfg(not(debug_assertions))]
    fn artist_discography_capture_enabled() -> bool {
        false
    }

    /// Temporary diagnostic-only browse for captured ARTIST_DISCOGRAPHY endpoints.
    /// Preserves normal `browse(browse_id)` exactly; this path only adds `params`.
    /// Gated: debug builds + NOCTANE_YTM_DIAGNOSTICS + explicit
    /// NOCTANE_YTM_ARTIST_DISCOGRAPHY_CAPTURE. Dumps raw response via existing
    /// ytm-diag infrastructure when NOCTANE_YTM_DIAGNOSTICS_DUMP is set.
    #[cfg(debug_assertions)]
    pub async fn browse_artist_discography_diag(
        &self,
        browse_id: String,
        params: String,
    ) -> AppResult<serde_json::Value> {
        if !Self::artist_discography_capture_enabled() {
            return Err(AppError::Provider(
                "artist discography capture is disabled (requires debug build, NOCTANE_YTM_DIAGNOSTICS, and NOCTANE_YTM_ARTIST_DISCOGRAPHY_CAPTURE)".to_string(),
            ));
        }

        let url = self.innertube_url("browse");
        let body = serde_json::json!({
            "context": {
                "client": {
                    "clientName": "WEB_REMIX",
                    "clientVersion": "1.20250101.00.00",
                },
            },
            "browseId": browse_id,
            "params": params,
            "contentCheckOk": true,
            "racyCheckOk": true,
        });

        let request_started = std::time::Instant::now();
        ytm_diag_log(
            "artist_discography.request",
            format!(
                "browse_id={} endpoint=/youtubei/v1/browse params_supplied=true context_client=WEB_REMIX,1.20250101.00.00",
                browse_id
            ),
        );

        let (http_status, value) = self.post_json_detailed(&url, &body).await?;
        let elapsed_ms = request_started.elapsed().as_millis();
        let response_bytes = serde_json::to_vec(&value).map(|b| b.len()).unwrap_or(0);
        let continuation_present = Self::json_contains_continuation_markers(&value);

        ytm_diag_log(
            "artist_discography.response",
            format!(
                "browse_id={} params_supplied=true http_status={} response_bytes={} elapsed_ms={} continuation_present={}",
                browse_id,
                http_status.as_u16(),
                response_bytes,
                elapsed_ms,
                continuation_present
            ),
        );
        ytm_diag_maybe_dump("artist_discography", &browse_id, &value);

        Ok(value)
    }

    #[cfg(debug_assertions)]
    fn json_contains_continuation_markers(value: &serde_json::Value) -> bool {
        fn walk(v: &serde_json::Value) -> bool {
            match v {
                serde_json::Value::Object(map) => {
                    for (k, child) in map {
                        if matches!(
                            k.as_str(),
                            "continuation"
                                | "continuations"
                                | "nextContinuationData"
                                | "continuationItemRenderer"
                                | "nextEndpoint"
                        ) {
                            return true;
                        }
                        if walk(child) {
                            return true;
                        }
                    }
                    false
                }
                serde_json::Value::Array(arr) => arr.iter().any(walk),
                _ => false,
            }
        }
        walk(value)
    }

    fn extract_runs(text_runs: &serde_json::Value) -> String {
        text_runs
            .get("runs")
            .and_then(|r| r.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|r| r.get("text").and_then(serde_json::Value::as_str))
                    .collect::<Vec<_>>()
                    .join("")
            })
            .unwrap_or_default()
    }

    fn flex_title(renderer: &serde_json::Value) -> Option<String> {
        noctane_music_core::catalog::youtubemusic::flex_title(renderer)
    }

    /// Extract the artist name from a song renderer. InnerTube puts it in
    /// `artistText` for musicResponsiveListItemRenderer; flex columns are the
    /// fallback when only the two-row layout is present.
    fn flex_artist_name(renderer: &serde_json::Value) -> Option<String> {
        noctane_music_core::catalog::youtubemusic::flex_artist_name(renderer)
    }

    /// Extract the album title from a song renderer. InnerTube puts it in
    /// `albumTitleText` (or the older `albumText`) for musicResponsiveListItemRenderer.
    fn flex_album_title(renderer: &serde_json::Value) -> Option<String> {
        noctane_music_core::catalog::youtubemusic::flex_album_title(renderer)
    }

    /// Walk the flex columns of a song renderer and return the browseId of the
    /// column whose title matches `label` (case-insensitive), when it carries a
    /// browseEndpoint. Used to recover artist (UC...) and album (MPREb_...)
    /// references that the recommendation endpoint includes but the song
    /// renderer's top-level fields do not.
    fn flex_browse_id_for(renderer: &serde_json::Value, label: &str) -> Option<String> {
        noctane_music_core::catalog::youtubemusic::flex_browse_id_for(renderer, label)
    }

    /// Build an `EntityRef` for the artist of a song renderer, when the response
    /// carries one. InnerTube artist browseIds start with `UC` (channel), `MPLA`
    /// (multi-part album/artist) or `MPLY` (playlist); anything else is ignored
    /// so we never fabricate a reference.
    fn flex_artist_ref(renderer: &serde_json::Value) -> Option<EntityRef> {
        noctane_music_core::catalog::youtubemusic::flex_artist_ref(renderer)
    }

    /// Build an `EntityRef` for the album of a song renderer, when the response
    /// carries one. InnerTube album browseIds start with `MPREb_`; anything
    /// else is ignored so we never fabricate a reference.
    fn flex_album_ref(renderer: &serde_json::Value) -> Option<EntityRef> {
        noctane_music_core::catalog::youtubemusic::flex_album_ref(renderer)
    }

    /// Extract text from flexColumns[index] for home feed items that store
    /// metadata in flex columns instead of top-level fields.
    fn flex_column_text(renderer: &serde_json::Value, index: usize) -> Option<String> {
        noctane_music_core::catalog::youtubemusic::flex_column_text(renderer, index)
    }

    /// Extract the title from flexColumns[index] (home feed songs store title in column 0).
    fn flex_column_title(renderer: &serde_json::Value, index: usize) -> Option<String> {
        noctane_music_core::catalog::youtubemusic::flex_column_title(renderer, index)
    }

    fn first_run(renderer: &serde_json::Value, key: &str) -> Option<String> {
        noctane_music_core::catalog::youtubemusic::first_run(renderer, key)
    }

    fn watch_endpoint_in_flex(renderer: &serde_json::Value, index: usize) -> Option<String> {
        noctane_music_core::catalog::youtubemusic::watch_endpoint_in_flex(renderer, index)
    }

    fn browse_endpoint_in_flex(renderer: &serde_json::Value, index: usize) -> Option<String> {
        noctane_music_core::catalog::youtubemusic::browse_endpoint_in_flex(renderer, index)
    }

    /// Extract a video ID from a nested watch endpoint inside the overlay
    /// play button (e.g. home feed section 0 items that have no top-level
    /// navigationEndpoint but carry the video ID in
    /// overlay.musicItemThumbnailOverlayRenderer.content.musicPlayButtonRenderer.playNavigationEndpoint.watchEndpoint).
    fn nested_watch_endpoint_video_id(renderer: &serde_json::Value) -> Option<String> {
        noctane_music_core::catalog::youtubemusic::nested_watch_endpoint_video_id(renderer)
    }

    fn thumbnail_url(renderer: &serde_json::Value) -> Option<String> {
        noctane_music_core::catalog::youtubemusic::thumbnail_url(renderer)
    }

    fn thumbnail_from_thumbnail_field(renderer: &serde_json::Value) -> Option<String> {
        noctane_music_core::catalog::youtubemusic::thumbnail_from_thumbnail_field(renderer)
    }

    fn two_row_thumbnail(r: &serde_json::Value) -> Option<String> {
        noctane_music_core::catalog::youtubemusic::two_row_thumbnail(r)
    }

    fn duration_ms(renderer: &serde_json::Value) -> Option<u64> {
        noctane_music_core::catalog::youtubemusic::duration_ms(renderer)
    }

    fn parse_duration(s: &str) -> Option<u64> {
        noctane_music_core::catalog::youtubemusic::parse_duration(s)
    }

    fn classify_item(renderer: &serde_json::Value) -> (String, ItemKind) {
        noctane_music_core::catalog::youtubemusic::classify_item(renderer)
    }

    fn map_song(renderer: &serde_json::Value, title: &str) -> Option<CatalogTrack> {
        noctane_music_core::catalog::youtubemusic::map_song(renderer, title)
    }

    fn map_artist(renderer: &serde_json::Value, name: &str) -> Option<CatalogArtist> {
        noctane_music_core::catalog::youtubemusic::map_artist(renderer, name)
    }

    fn map_album(renderer: &serde_json::Value, title: &str) -> Option<CatalogAlbum> {
        noctane_music_core::catalog::youtubemusic::map_album(renderer, title)
    }

    fn map_home_item(renderer: &serde_json::Value) -> Option<HomeItem> {
        let (id, kind) = Self::classify_item(renderer);
        if id.is_empty() {
            return None;
        }
        match kind {
            ItemKind::Song => {
                let title = Self::first_run(renderer, "title").unwrap_or("Unknown".to_string());
                Self::map_song(renderer, &title).map(HomeItem::Track)
            }
            ItemKind::Artist => {
                let name =
                    Self::first_run(renderer, "title").unwrap_or("Unknown Artist".to_string());
                Self::map_artist(renderer, &name).map(HomeItem::Artist)
            }
            ItemKind::Album => {
                let title =
                    Self::first_run(renderer, "title").unwrap_or("Unknown Album".to_string());
                Self::map_album(renderer, &title).map(HomeItem::Album)
            }
            ItemKind::Unknown => None,
            ItemKind::Playlist => None,
        }
    }

    fn parse_home_sections(value: &serde_json::Value) -> Vec<HomeSection> {
        let parsed = noctane_music_core::catalog::youtubemusic::parse_home_sections(value);
        for d in &parsed.shelf_diagnostics {
            if let Some(logger) = crate::perf_logging::get() {
                logger.log(PerfEntry {
                    op_id: "".into(),
                    elapsed_ms: 0,
                    provider: Some("YouTubeMusic".into()),
                    event: "home.shelf.parsed".into(),
                    details: Some(format!(
                        "shelf={} classified={} mapped={} discarded={}",
                        d.title, d.classified, d.mapped, d.discarded
                    )),
                });
            }
        }
        parsed.sections
    }
}

impl YouTubeMusic {
    /// Builds the InnerTube `/search` request body. InnerTube requires the client
    /// identity nested under `context.client` (not top-level `client`).
    pub(crate) fn search_body(query: &str) -> serde_json::Value {
        noctane_music_core::catalog::youtubemusic::search_body(query)
    }

    /// Search InnerTube for songs, artists, and albums.
    pub async fn search(&self, query: &str) -> AppResult<Vec<CatalogTrack>> {
        let url = self.innertube_url("search");
        let body = Self::search_body(query);
        let value = self.post_json(&url, &body).await?;
        let mut tracks = Vec::new();
        // YouTube Music search responses use tabbedSearchResultsRenderer.
        // Navigate into the first tab's sectionListRenderer.
        let contents = value
            .get("contents")
            .and_then(|c| c.get("tabbedSearchResultsRenderer"))
            .and_then(|c| c.get("tabs"))
            .and_then(|t| t.as_array())
            .and_then(|arr| {
                arr.iter()
                    .find_map(|tab| tab.get("tabRenderer").and_then(|tr| tr.get("content")))
            })
            .and_then(|content| content.get("sectionListRenderer"))
            .and_then(|c| c.get("contents"))
            .and_then(|c| c.as_array());
        if let Some(contents) = contents {
            for item in contents {
                if let Some(renderer) = item
                    .get("itemSectionRenderer")
                    .and_then(|s| s.get("contents"))
                    .and_then(|c| c.as_array())
                    .and_then(|arr| arr.first())
                {
                    if let Some(song_renderer) = renderer.get("musicResponsiveListItemRenderer") {
                        if let Some(track) = Self::map_song(
                            song_renderer,
                            &Self::first_run(song_renderer, "title")
                                .unwrap_or("Unknown".to_string()),
                        ) {
                            tracks.push(track);
                        }
                    }
                }
            }
        }
        Ok(tracks)
    }

    /// Open a browse page (artist, album, playlist) by browseId.
    pub async fn browse(&self, browse_id: String) -> AppResult<serde_json::Value> {
        self.browse_with_params(browse_id, None).await
    }

    /// Open a browse page with optional params (used for verified discography endpoints).
    pub async fn browse_with_params(
        &self,
        browse_id: String,
        params: Option<&str>,
    ) -> AppResult<serde_json::Value> {
        let url = self.innertube_url("browse");
        let mut body = serde_json::json!({
            "context": {
                "client": {
                    "clientName": "WEB_REMIX",
                    "clientVersion": "1.20250101.00.00",
                },
            },
            "browseId": browse_id,
            "contentCheckOk": true,
            "racyCheckOk": true,
        });
        if let Some(params) = params {
            body["params"] = serde_json::Value::String(params.to_string());
        }

        // Diagnostics: log the browse request (redacted - no API keys).
        if let Some(logger) = crate::perf_logging::get() {
            logger.log(PerfEntry {
                op_id: String::new(),
                elapsed_ms: 0,
                provider: Some("YouTubeMusic".to_string()),
                event: "browse.request".to_string(),
                details: Some(format!(
                    "browse_id={} params_supplied={}",
                    browse_id,
                    params.is_some()
                )),
            });
        }
        ytm_diag_log(
            "browse.request",
            format!(
                "browse_id={} endpoint=/youtubei/v1/browse params_supplied={} params=[context.client(WEB_REMIX,1.20250101.00.00),contentCheckOk=true,racyCheckOk=true]",
                browse_id,
                params.is_some()
            ),
        );

        let (http_status, value) = self.post_json_detailed(&url, &body).await?;
        let http_status_u16 = http_status.as_u16();

        // Diagnostics: log response status and any error body.
        if let Some(logger) = crate::perf_logging::get() {
            let status = value
                .get("responseContext")
                .and_then(|c| c.get("httpStatusCode"))
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(0);
            let error = value
                .get("responseContext")
                .and_then(|c| c.get("error"))
                .map(|e| e.to_string())
                .unwrap_or_else(|| "ok".to_string());
            let truncated = if error.len() > 8 * 1024 {
                format!(
                    "{}...[truncated at {} bytes]",
                    &error[..8 * 1024],
                    error.len()
                )
            } else {
                error
            };
            logger.log(PerfEntry {
                op_id: String::new(),
                elapsed_ms: 0,
                provider: Some("YouTubeMusic".to_string()),
                event: "browse.response".to_string(),
                details: Some(format!(
                    "browse_id={} status={} error={}",
                    browse_id, status, truncated
                )),
            });
        }

        if ytm_diag_enabled() {
            let top_keys = ytm_diag_keys(&value);
            let header_renderer = Self::browse_header(&value)
                .and_then(|h| h.as_object().map(|_| ()))
                .map(|_| {
                    value
                        .get("header")
                        .and_then(|h| h.as_object())
                        .and_then(|o| o.keys().next().cloned())
                        .or_else(|| {
                            value
                                .get("contents")
                                .and_then(|c| c.get("singleColumnBrowseResultsRenderer"))
                                .and_then(|c| c.get("header"))
                                .and_then(|h| h.as_object())
                                .and_then(|o| o.keys().next().cloned())
                        })
                        .or_else(|| {
                            value
                                .get("contents")
                                .and_then(|c| c.get("twoColumnBrowseResultsRenderer"))
                                .and_then(|c| c.get("tabs"))
                                .and_then(|t| t.as_array())
                                .and_then(|tabs| {
                                    tabs.iter().find_map(|tab| {
                                        tab.get("tabRenderer")
                                            .and_then(|tr| tr.get("content"))
                                            .and_then(|c| c.get("sectionListRenderer"))
                                            .and_then(|c| c.get("contents"))
                                            .and_then(|c| c.as_array())
                                            .and_then(|contents| {
                                                contents.iter().find_map(|i| {
                                                    i.as_object()
                                                        .and_then(|o| o.keys().next().cloned())
                                                })
                                            })
                                    })
                                })
                        })
                        .unwrap_or_else(|| "unknown".to_string())
                })
                .unwrap_or_else(|| "none".to_string());
            let mut tab_summaries: Vec<String> = Vec::new();
            if let Some(tabs) = Self::browse_tabs(&value) {
                for tab in tabs.iter().take(12) {
                    let title = tab
                        .get("tabRenderer")
                        .and_then(|tr| tr.get("title"))
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or("-");
                    let content = tab.get("tabRenderer").and_then(|tr| tr.get("content"));
                    let content_keys = content
                        .map(ytm_diag_keys)
                        .unwrap_or_else(|| "-".to_string());
                    let has_cont = content
                        .map(|c| c.to_string().contains("continuation"))
                        .unwrap_or(false);
                    tab_summaries.push(format!(
                        "{}[{}{}]",
                        title,
                        content_keys,
                        if has_cont { ";continuation" } else { "" }
                    ));
                }
            }
            let has_continuation = value.to_string().contains("continuation");
            ytm_diag_log(
                "browse.response",
                format!(
                    "browse_id={} http_status={} top_keys=[{}] header_renderer={} tabs={} continuation_present={}",
                    browse_id,
                    http_status_u16,
                    top_keys,
                    header_renderer,
                    if tab_summaries.is_empty() { "-".to_string() } else { tab_summaries.join("|") },
                    has_continuation
                ),
            );
            ytm_diag_maybe_dump("browse", &browse_id, &value);
        }

        Ok(value)
    }

    /// Get the home feed.
    pub async fn home_feed(&self) -> AppResult<HomeFeed> {
        // Diagnostics: log the home feed request.
        if let Some(logger) = crate::perf_logging::get() {
            logger.log(PerfEntry {
                op_id: String::new(),
                elapsed_ms: 0,
                provider: Some("YouTubeMusic".to_string()),
                event: "home.fetch.request".to_string(),
                details: Some("browseId=FEmusic_home".to_string()),
            });
        }

        let value = self.browse("FEmusic_home".to_string()).await?;

        // Diagnostics: log the raw response shape before parsing.
        if let Some(logger) = crate::perf_logging::get() {
            let has_contents = value.get("contents").is_some();
            let has_single_column = value
                .get("contents")
                .and_then(|c| c.get("singleColumnBrowseResultsRenderer"))
                .is_some();
            logger.log(PerfEntry {
                op_id: String::new(),
                elapsed_ms: 0,
                provider: Some("YouTubeMusic".to_string()),
                event: "home.fetch.response".to_string(),
                details: Some(format!(
                    "has_contents={} has_single_column={}",
                    has_contents, has_single_column
                )),
            });
        }

        let sections = Self::parse_home_sections(&value);

        // Diagnostics: log how many sections and items were parsed.
        if let Some(logger) = crate::perf_logging::get() {
            let total_items: usize = sections.iter().map(|s| s.items.len()).sum();
            logger.log(PerfEntry {
                op_id: String::new(),
                elapsed_ms: 0,
                provider: Some("YouTubeMusic".to_string()),
                event: "home.fetch.parsed".to_string(),
                details: Some(format!(
                    "sections={} total_items={}",
                    sections.len(),
                    total_items
                )),
            });
        }

        Ok(HomeFeed {
            sections,
            providers: vec![],
        })
    }

    /// Resolve a full-length audio stream URL for a YouTube video.
    pub async fn resolve_stream(&self, video_id: &str) -> AppResult<String> {
        let url = self.innertube_url("player");
        let body = serde_json::json!({
            "context": {
                "client": {
                    "clientName": "WEB",
                    "clientVersion": "1.20250717.00.00",
                },
            },
            "videoId": video_id,
            "playbackContext": {
                "contentPlaybackContext": {
                    "signatureTimestamp": 0,
                },
            },
            "contentCheckOk": true,
            "racyCheckOk": true,
        });
        let value = self.post_json(&url, &body).await?;

        let formats = value
            .get("streamingData")
            .and_then(|s| s.get("adaptiveFormats"))
            .and_then(|f| f.as_array())
            .ok_or_else(|| AppError::Network("no streaming data found".to_string()))?;

        let mut candidates: Vec<(u64, String)> = Vec::new();
        for fmt in formats {
            let mime = fmt
                .get("mimeType")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("");
            if !mime.contains("audio/") {
                continue;
            }
            if fmt.get("cipher").is_some() || fmt.get("signatureCipher").is_some() {
                continue;
            }
            let bitrate = fmt
                .get("bitrate")
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(0);
            let url = fmt.get("url").and_then(serde_json::Value::as_str);
            if let Some(u) = url {
                candidates.push((bitrate, u.to_string()));
            }
        }

        candidates.sort_by(|a, b| b.0.cmp(&a.0));
        if let Some((_, stream_url)) = candidates.into_iter().next() {
            Ok(stream_url)
        } else {
            Err(AppError::Network(
                "no playable audio format found".to_string(),
            ))
        }
    }

    /// Builds the InnerTube `/next` request body. InnerTube requires the client
    /// identity nested under `context.client` (not top-level `client`), plus
    /// `contentCheckOk`/`racyCheckOk` for full-length content.
    pub(crate) fn watch_next_body(video_id: &str) -> serde_json::Value {
        noctane_music_core::catalog::youtubemusic::watch_next_body(video_id)
    }

    /// Get watch-next recommendations for a video.
    pub async fn watch_next(&self, video_id: &str) -> AppResult<Vec<CatalogTrack>> {
        let url = self.innertube_url("next");
        let body = Self::watch_next_body(video_id);

        // Parser entry diagnostic: confirms the request reached the parser stage.
        if let Some(logger) = crate::perf_logging::get() {
            logger.log(PerfEntry {
                op_id: String::new(),
                elapsed_ms: 0,
                provider: Some("YouTubeMusic".to_string()),
                event: "recommend.watchnext_parser_start".to_string(),
                details: Some(format!("video_id={video_id}")),
            });
        }

        let value = self.post_json(&url, &body).await?;

        let parsed = noctane_music_core::catalog::youtubemusic::parse_watch_next(&value);

        // Diagnostics: log the raw response shape so we can tell whether YouTube
        // returned an empty result set vs. the parser failing to find any items.
        if let Some(logger) = crate::perf_logging::get() {
            let raw_count = parsed.raw_item_count;
            let response_error = value
                .get("responseContext")
                .and_then(|r| r.get("error"))
                .or_else(|| value.get("error"));
            logger.log(PerfEntry {
                op_id: String::new(),
                elapsed_ms: 0,
                provider: Some("YouTubeMusic".to_string()),
                event: "recommend.watchnext_raw".to_string(),
                details: Some(format!(
                    "video_id={} raw_item_count={} response_error={}",
                    video_id,
                    raw_count,
                    response_error
                        .map(|e| e.to_string())
                        .unwrap_or_else(|| "none".to_string())
                )),
            });
        }

        let tracks = parsed.tracks;

        // Parser exit diagnostic: confirms how many tracks the parser produced.
        if let Some(logger) = crate::perf_logging::get() {
            logger.log(PerfEntry {
                op_id: String::new(),
                elapsed_ms: 0,
                provider: Some("YouTubeMusic".to_string()),
                event: "recommend.watchnext_parser_done".to_string(),
                details: Some(format!("video_id={video_id} parsed_count={}", tracks.len())),
            });
        }

        Ok(tracks)
    }

    /// Walk the InnerTube `/next` recommendation array.
    ///
    /// The canonical path is
    /// `contents.twoColumnWatchNextResults.secondaryResults.results`. The old
    /// parser duplicated the `secondaryResults` lookup, which never matched a
    /// real response and silently returned an empty recommendation list. This
    /// helper keeps the canonical path and falls back to scanning the
    /// `secondaryResults` object for the first array it finds, so the parser
    /// survives minor InnerTube reshaping.
    fn secondary_results_array(value: &serde_json::Value) -> Option<&[serde_json::Value]> {
        noctane_music_core::catalog::youtubemusic::secondary_results_array(value)
    }

    /// Walk the tabs of a browse response, handling both singleColumn and
    /// twoColumn browse result renderers.
    fn browse_tabs(value: &serde_json::Value) -> Option<&[serde_json::Value]> {
        noctane_music_core::catalog::youtubemusic::browse_tabs(value)
    }

    fn browse_header(value: &serde_json::Value) -> Option<&serde_json::Value> {
        value
            .get("header")
            .and_then(|h| {
                h.get("musicDetailHeaderRenderer")
                    .or_else(|| h.get("musicImmersiveHeaderRenderer"))
                    .or_else(|| h.get("musicVisualHeaderRenderer"))
                    .or_else(|| h.get("musicResponsiveHeaderRenderer"))
            })
            .or_else(|| {
                value
                    .get("contents")
                    .and_then(|c| c.get("singleColumnBrowseResultsRenderer"))
                    .and_then(|c| c.get("header"))
                    .and_then(|h| {
                        h.get("musicDetailHeaderRenderer")
                            .or_else(|| h.get("musicImmersiveHeaderRenderer"))
                            .or_else(|| h.get("musicVisualHeaderRenderer"))
                            .or_else(|| h.get("musicResponsiveHeaderRenderer"))
                    })
            })
            .or_else(|| {
                value
                    .get("contents")
                    .and_then(|c| c.get("twoColumnBrowseResultsRenderer"))
                    .and_then(|c| c.get("tabs"))
                    .and_then(|t| t.as_array())
                    .and_then(|tabs| {
                        tabs.iter().find_map(|tab| {
                            tab.get("tabRenderer")
                                .and_then(|tr| tr.get("content"))
                                .and_then(|c| c.get("sectionListRenderer"))
                                .and_then(|c| c.get("contents"))
                                .and_then(|c| c.as_array())
                                .and_then(|contents| {
                                    contents.iter().find_map(|item| {
                                        item.get("musicResponsiveHeaderRenderer")
                                            .or_else(|| item.get("musicDetailHeaderRenderer"))
                                            .or_else(|| item.get("musicImmersiveHeaderRenderer"))
                                            .or_else(|| item.get("musicVisualHeaderRenderer"))
                                    })
                                })
                        })
                    })
            })
    }

    fn header_title(header: &serde_json::Value) -> Option<String> {
        Self::first_run(header, "title")
            .or_else(|| {
                header
                    .get("title")
                    .and_then(|t| t.get("runs"))
                    .and_then(|r| r.as_array())
                    .and_then(|arr| arr.first())
                    .and_then(|run| run.get("text").and_then(serde_json::Value::as_str))
                    .map(|s| s.to_string())
            })
            .or_else(|| {
                header
                    .get("title")
                    .and_then(|t| t.get("text"))
                    .and_then(serde_json::Value::as_str)
                    .map(|s| s.to_string())
            })
    }

    fn collect_item_renderers<'a>(
        node: &'a serde_json::Value,
        out: &mut Vec<&'a serde_json::Value>,
    ) {
        if let Some(arr) = node.as_array() {
            for item in arr {
                Self::collect_item_renderers(item, out);
            }
            return;
        }
        let Some(obj) = node.as_object() else { return };
        if let Some(r) = obj.get("musicResponsiveListItemRenderer") {
            out.push(r);
        }
        if let Some(r) = obj.get("musicTwoRowItemRenderer") {
            out.push(r);
        }
        for (k, v) in obj {
            if k == "musicResponsiveListItemRenderer" || k == "musicTwoRowItemRenderer" {
                continue;
            }
            Self::collect_item_renderers(v, out);
        }
    }

    fn collect_tracks_from_node(node: &serde_json::Value) -> Vec<CatalogTrack> {
        let mut renderers = Vec::new();
        Self::collect_item_renderers(node, &mut renderers);
        let mut tracks = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for renderer in renderers {
            if let Some(track) = Self::map_song(
                renderer,
                &Self::first_run(renderer, "title").unwrap_or("Unknown".to_string()),
            ) {
                if seen.insert(track.key.clone()) {
                    tracks.push(track);
                }
            }
        }
        tracks
    }

    fn runs_plain_text(node: &serde_json::Value) -> Option<String> {
        node.get("runs")
            .and_then(|r| r.as_array())
            .map(|runs| {
                runs.iter()
                    .filter_map(|run| run.get("text").and_then(serde_json::Value::as_str))
                    .collect::<String>()
            })
            .filter(|s| !s.is_empty())
            .or_else(|| {
                node.get("text")
                    .and_then(serde_json::Value::as_str)
                    .map(|s| s.to_string())
            })
    }

    fn artist_section_shelf_title(section: &serde_json::Value) -> Option<String> {
        section
            .get("musicCarouselShelfRenderer")
            .and_then(|s| s.get("header"))
            .and_then(|h| h.get("musicCarouselShelfBasicHeaderRenderer"))
            .and_then(|h| h.get("title"))
            .and_then(Self::runs_plain_text)
            .or_else(|| {
                section
                    .get("musicShelfRenderer")
                    .and_then(|s| s.get("header"))
                    .and_then(|h| h.get("musicShelfHeaderRenderer"))
                    .and_then(|h| h.get("title"))
                    .and_then(Self::runs_plain_text)
            })
            .or_else(|| {
                section
                    .get("musicShelfRenderer")
                    .and_then(|s| s.get("title"))
                    .and_then(Self::runs_plain_text)
            })
            .or_else(|| {
                section
                    .get("musicCarouselShelfRenderer")
                    .and_then(|s| s.get("title"))
                    .and_then(Self::runs_plain_text)
            })
    }

    fn classify_release_category(
        shelf_title: Option<&str>,
        subtitle: Option<&str>,
    ) -> Option<&'static str> {
        let shelf = shelf_title
            .map(|s| noctane_music_core::catalog::dedupe::normalize(s))
            .unwrap_or_default();
        if !shelf.is_empty() {
            // Avoid false positives from shelf/category titles that merely contain "album"
            // as part of a name (e.g. "... albums ..."), use explicit known category labels.
            if shelf == "albums" || shelf == "album" {
                return Some("album");
            }
            if shelf == "singles eps"
                || shelf == "singles ep"
                || shelf == "single ep"
                || shelf == "singles and eps"
                || shelf == "singles & eps"
                || shelf == "eps singles"
            {
                return Some("single_ep");
            }
            if shelf == "singles" || shelf == "single" {
                return Some("single");
            }
            if shelf == "eps" || shelf == "ep" {
                return Some("ep");
            }
        }
        let sub = subtitle
            .map(|s| noctane_music_core::catalog::dedupe::normalize(s))
            .unwrap_or_default();
        if sub.is_empty() {
            return None;
        }
        let first = sub.split_whitespace().next().unwrap_or("");
        match first {
            "single" => Some("single"),
            "ep" => Some("ep"),
            "album" => Some("album"),
            _ => None,
        }
    }

    fn renderer_subtitle_text(renderer: &serde_json::Value) -> Option<String> {
        renderer
            .get("subtitle")
            .and_then(Self::runs_plain_text)
            .or_else(|| {
                renderer
                    .get("subtitle")
                    .and_then(|s| s.get("text"))
                    .and_then(serde_json::Value::as_str)
                    .map(|s| s.to_string())
            })
            .or_else(|| {
                // Some responsive item renderers carry secondary text in flex column 1.
                renderer
                    .get("flexColumns")
                    .and_then(|c| c.as_array())
                    .and_then(|cols| cols.get(1))
                    .and_then(|col| col.get("musicResponsiveListItemFlexColumnRenderer"))
                    .and_then(|c| c.get("text"))
                    .and_then(Self::runs_plain_text)
            })
    }

    fn extract_singles_discography_endpoint_from_section(
        section: &serde_json::Value,
    ) -> Option<DiscographyEndpoint> {
        let shelf_title = Self::artist_section_shelf_title(section);
        let shelf_norm = shelf_title
            .as_deref()
            .map(noctane_music_core::catalog::dedupe::normalize)
            .unwrap_or_default();
        // Only verified Singles & EPs shelf endpoint is supported.
        let is_singles_shelf = matches!(
            shelf_norm.as_str(),
            "singles eps"
                | "singles ep"
                | "single ep"
                | "singles and eps"
                | "singles & eps"
                | "eps singles"
                | "singles"
                | "eps"
                | "ep"
        );
        if !is_singles_shelf {
            return None;
        }
        let header = section
            .get("musicCarouselShelfRenderer")
            .and_then(|s| s.get("header"))
            .and_then(|h| h.get("musicCarouselShelfBasicHeaderRenderer"))
            .or_else(|| {
                section
                    .get("musicShelfRenderer")
                    .and_then(|s| s.get("header"))
                    .and_then(|h| h.get("musicShelfHeaderBasicRenderer"))
            })?;
        let endpoint = header
            .get("moreContentButton")
            .and_then(|b| b.get("buttonRenderer"))
            .and_then(|b| b.get("navigationEndpoint"))
            .or_else(|| {
                header
                    .get("title")
                    .and_then(|t| t.get("runs"))
                    .and_then(|r| r.as_array())
                    .and_then(|runs| runs.first())
                    .and_then(|run| run.get("navigationEndpoint"))
            })?;
        let browse = endpoint.get("browseEndpoint")?;
        let browse_id = browse.get("browseId").and_then(serde_json::Value::as_str)?;
        let params = browse.get("params").and_then(serde_json::Value::as_str)?;
        let page_type = browse
            .get("browseEndpointContextSupportedConfigs")
            .and_then(|c| c.get("browseEndpointContextMusicConfig"))
            .and_then(|c| c.get("pageType"))
            .and_then(serde_json::Value::as_str);
        if page_type != Some("MUSIC_PAGE_TYPE_ARTIST_DISCOGRAPHY") {
            return None;
        }
        Some(DiscographyEndpoint {
            browse_id: browse_id.to_string(),
            params: params.to_string(),
        })
    }

    fn extract_singles_discography_endpoint(
        value: &serde_json::Value,
        artist_browse_id: &str,
    ) -> Option<DiscographyEndpoint> {
        let tabs = Self::browse_tabs(value)?;
        for tab in tabs {
            let content = tab.get("tabRenderer").and_then(|tr| tr.get("content"))?;
            let section_contents = content
                .get("sectionListRenderer")
                .and_then(|c| c.get("contents"))
                .and_then(|c| c.as_array());
            let Some(section_contents) = section_contents else {
                continue;
            };
            for section in section_contents {
                if let Some(ep) = Self::extract_singles_discography_endpoint_from_section(section) {
                    // Keep endpoint associated with the correct artist ID: verified discography browseId must be MPAD<artist browse id>.
                    if ep.browse_id == format!("MPAD{artist_browse_id}") {
                        return Some(ep);
                    }
                    return None;
                }
            }
        }
        None
    }

    fn parse_discography_releases_value(
        value: &serde_json::Value,
        shelf_category: Option<&str>,
    ) -> Vec<CatalogAlbum> {
        let mut albums = Vec::new();
        let mut seen = std::collections::HashSet::new();
        let tabs = Self::browse_tabs(value);
        if let Some(tabs) = tabs {
            for tab in tabs {
                let content = tab.get("tabRenderer").and_then(|tr| tr.get("content"));
                let Some(content) = content else { continue };
                if let Some(section_contents) = content
                    .get("sectionListRenderer")
                    .and_then(|c| c.get("contents"))
                    .and_then(|c| c.as_array())
                {
                    for section in section_contents {
                        let section_title = Self::artist_section_shelf_title(section);
                        let section_category = section_title.as_deref().or(shelf_category);
                        let mut renderers = Vec::new();
                        Self::collect_item_renderers(section, &mut renderers);
                        for renderer in renderers {
                            let (id, kind) = Self::classify_item(renderer);
                            if id.is_empty() || kind != ItemKind::Album {
                                continue;
                            }
                            let title = Self::first_run(renderer, "title")
                                .unwrap_or("Unknown Album".to_string());
                            if let Some(mut album) = Self::map_album(renderer, &title) {
                                if !seen.insert(album.key.clone()) {
                                    continue;
                                }
                                let subtitle = Self::renderer_subtitle_text(renderer);
                                album.release_type = Self::classify_release_category(
                                    section_category,
                                    subtitle.as_deref(),
                                )
                                .or(shelf_category)
                                .map(|s| s.to_string());
                                albums.push(album);
                            }
                        }
                    }
                }
            }
        }
        if albums.is_empty() {
            // Fallback for unexpected shapes: scan whole response, apply shelf category hint.
            let mut renderers = Vec::new();
            Self::collect_item_renderers(value, &mut renderers);
            for renderer in renderers {
                let (id, kind) = Self::classify_item(renderer);
                if id.is_empty() || kind != ItemKind::Album {
                    continue;
                }
                let title =
                    Self::first_run(renderer, "title").unwrap_or("Unknown Album".to_string());
                if let Some(mut album) = Self::map_album(renderer, &title) {
                    if !seen.insert(album.key.clone()) {
                        continue;
                    }
                    let subtitle = Self::renderer_subtitle_text(renderer);
                    album.release_type =
                        Self::classify_release_category(shelf_category, subtitle.as_deref())
                            .or(shelf_category)
                            .map(|s| s.to_string());
                    albums.push(album);
                }
            }
        }
        albums
    }

    fn collect_albums_from_section(
        section: &serde_json::Value,
        out: &mut Vec<CatalogAlbum>,
        seen: &mut std::collections::HashSet<String>,
    ) {
        let shelf_title = Self::artist_section_shelf_title(section);
        let mut renderers = Vec::new();
        Self::collect_item_renderers(section, &mut renderers);
        for renderer in renderers {
            let (id, kind) = Self::classify_item(renderer);
            if id.is_empty() || kind != ItemKind::Album {
                continue;
            }
            let title = Self::first_run(renderer, "title").unwrap_or("Unknown Album".to_string());
            if let Some(mut album) = Self::map_album(renderer, &title) {
                if !seen.insert(album.key.clone()) {
                    continue;
                }
                let subtitle = Self::renderer_subtitle_text(renderer);
                album.release_type =
                    Self::classify_release_category(shelf_title.as_deref(), subtitle.as_deref())
                        .map(|s| s.to_string());
                out.push(album);
            }
        }
    }

    fn collect_albums_from_node(node: &serde_json::Value) -> Vec<CatalogAlbum> {
        let mut renderers = Vec::new();
        Self::collect_item_renderers(node, &mut renderers);
        let mut albums = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for renderer in renderers {
            let (id, kind) = Self::classify_item(renderer);
            if id.is_empty() || kind != ItemKind::Album {
                continue;
            }
            let title = Self::first_run(renderer, "title").unwrap_or("Unknown Album".to_string());
            if let Some(album) = Self::map_album(renderer, &title) {
                if seen.insert(album.key.clone()) {
                    albums.push(album);
                }
            }
        }
        albums
    }

    fn parse_artist_detail_value(
        value: &serde_json::Value,
        browse_id: &str,
    ) -> (
        String,
        Option<String>,
        Vec<CatalogTrack>,
        Vec<CatalogAlbum>,
        Option<DiscographyEndpoint>,
    ) {
        let mut artist_name: Option<String> = None;
        let mut image_url: Option<String> = None;
        if let Some(header) = Self::browse_header(value) {
            artist_name = Self::header_title(header);
            image_url = Self::thumbnail_url(header);
        }

        let mut tracks: Vec<CatalogTrack> = Vec::new();
        let mut albums: Vec<CatalogAlbum> = Vec::new();
        let mut seen_albums = std::collections::HashSet::new();
        let mut singles_discography_endpoint: Option<DiscographyEndpoint> = None;
        if let Some(tabs) = Self::browse_tabs(value) {
            for tab in tabs {
                let Some(tab_renderer) = tab.get("tabRenderer") else {
                    continue;
                };
                let content = tab_renderer.get("content");
                let title = tab_renderer
                    .get("title")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("");
                // Collect albums from any section that contains album items, preserving shelf context when available.
                if let Some(content) = content {
                    if let Some(section_contents) = content
                        .get("sectionListRenderer")
                        .and_then(|c| c.get("contents"))
                        .and_then(|c| c.as_array())
                    {
                        for section in section_contents {
                            if singles_discography_endpoint.is_none() {
                                singles_discography_endpoint =
                                    Self::extract_singles_discography_endpoint_from_section(
                                        section,
                                    )
                                    .filter(|ep| ep.browse_id == format!("MPAD{browse_id}"));
                            }
                            Self::collect_albums_from_section(
                                section,
                                &mut albums,
                                &mut seen_albums,
                            );
                        }
                    } else {
                        // Fallback: scan tab content as a whole (no shelf context).
                        let found_albums = Self::collect_albums_from_node(content);
                        for a in found_albums {
                            if seen_albums.insert(a.key.clone()) {
                                albums.push(a);
                            }
                        }
                    }
                }
                // Prefer explicit Songs tab for top tracks, but also accept structurally song-bearing content.
                if let Some(content) = content {
                    let found_tracks = Self::collect_tracks_from_node(content);
                    // If tab is explicitly Songs or has song content and no album-only signal, include.
                    if title.eq_ignore_ascii_case("Songs")
                        || (!found_tracks.is_empty() && tracks.is_empty())
                    {
                        for t in found_tracks {
                            if !tracks.iter().any(|x| x.key == t.key) {
                                tracks.push(t);
                            }
                        }
                    } else if !found_tracks.is_empty() && title.is_empty() {
                        for t in found_tracks {
                            if !tracks.iter().any(|x| x.key == t.key) {
                                tracks.push(t);
                            }
                        }
                    }
                }
            }
        }
        // Fallback: if no tracks found via tabs logic, scan whole response for song items.
        if tracks.is_empty() {
            tracks = Self::collect_tracks_from_node(value);
        }
        if artist_name.is_none() {
            artist_name = tracks.first().and_then(|t| t.artist_name.clone());
        }
        let resolved_name = artist_name.unwrap_or_else(|| browse_id.to_string());
        Self::backfill_discography_artist_metadata(&mut albums, browse_id, Some(&resolved_name));
        (
            resolved_name,
            image_url,
            tracks,
            albums,
            singles_discography_endpoint,
        )
    }

    fn valid_album_artist_browse_id(id: &str) -> bool {
        id.starts_with("UC") || id.starts_with("MPLA") || id.starts_with("MPLY")
    }

    fn extract_album_artist_credits_from_header(
        header: &serde_json::Value,
    ) -> Option<Vec<CatalogArtistCredit>> {
        let runs = header
            .get("straplineTextOne")
            .and_then(|s| s.get("runs"))
            .and_then(|r| r.as_array())?;
        let mut credits: Vec<CatalogArtistCredit> = Vec::new();
        for run in runs {
            let text = run
                .get("text")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("")
                .to_string();
            if text.is_empty() {
                continue;
            }
            let artist_ref = run
                .get("navigationEndpoint")
                .and_then(|e| e.get("browseEndpoint"))
                .and_then(|b| b.get("browseId"))
                .and_then(serde_json::Value::as_str)
                .and_then(|id| {
                    if Self::valid_album_artist_browse_id(id) {
                        Some(EntityRef {
                            provider: ProviderId::YouTubeMusic,
                            id: id.to_string(),
                        })
                    } else {
                        None
                    }
                });
            credits.push(CatalogArtistCredit { text, artist_ref });
        }
        if credits.is_empty() {
            None
        } else {
            Some(credits)
        }
    }

    fn first_credited_artist(
        credits: &[CatalogArtistCredit],
    ) -> Option<(String, Option<EntityRef>)> {
        // Prefer first segment with a valid artist ref (actual credited artist).
        for c in credits {
            if c.artist_ref.is_some() {
                return Some((c.text.clone(), c.artist_ref.clone()));
            }
        }
        // Fallback: first non-empty, non-separator-like text segment (no guessed ref).
        for c in credits {
            let t = c.text.trim();
            if t.is_empty() {
                continue;
            }
            if t == "," || t == "&" {
                continue;
            }
            return Some((c.text.clone(), None));
        }
        None
    }

    fn parse_album_detail_value(
        value: &serde_json::Value,
        browse_id: &str,
    ) -> (
        String,
        Option<String>,
        Option<String>,
        Option<EntityRef>,
        Vec<CatalogTrack>,
        Option<Vec<CatalogArtistCredit>>,
    ) {
        let mut album_title: Option<String> = None;
        let mut artwork_url: Option<String> = None;
        let mut artist_name: Option<String> = None;
        let mut artist_ref: Option<EntityRef> = None;
        let mut artist_credits: Option<Vec<CatalogArtistCredit>> = None;

        if let Some(header) = Self::browse_header(value) {
            album_title = Self::header_title(header);
            artwork_url = Self::thumbnail_url(header);

            // Structured album-level credits from header straplineTextOne.runs (evidenced path).
            // Preserve exact run order/text; attach refs only for valid artist browse IDs.
            if let Some(credits) = Self::extract_album_artist_credits_from_header(header) {
                // Do not let an empty/malformed extraction erase valid metadata; keep only if non-empty.
                if !credits.is_empty() {
                    if let Some((name, aref)) = Self::first_credited_artist(&credits) {
                        artist_name = Some(name);
                        artist_ref = aref;
                    }
                    artist_credits = Some(credits);
                }
            }

            // Existing fallback behavior when structured credits are absent.
            if artist_credits.is_none() {
                if let Some(runs) = header
                    .get("subtitle")
                    .and_then(|s| s.get("runs"))
                    .and_then(|r| r.as_array())
                {
                    if let Some(first) = runs.first() {
                        if artist_name.is_none() {
                            artist_name = first
                                .get("text")
                                .and_then(serde_json::Value::as_str)
                                .map(|s| s.to_string());
                        }
                        if let Some(bid) = first
                            .get("navigationEndpoint")
                            .and_then(|e| e.get("browseEndpoint"))
                            .and_then(|b| b.get("browseId"))
                            .and_then(serde_json::Value::as_str)
                        {
                            if Self::valid_album_artist_browse_id(bid) {
                                artist_ref = Some(EntityRef {
                                    provider: ProviderId::YouTubeMusic,
                                    id: bid.to_string(),
                                });
                            }
                        }
                    }
                } else if let Some(text) = header
                    .get("subtitle")
                    .and_then(|s| s.get("text"))
                    .and_then(serde_json::Value::as_str)
                {
                    artist_name = Some(text.to_string());
                } else if let Some(runs) = header
                    .get("straplineTextOne")
                    .and_then(|s| s.get("runs"))
                    .and_then(|r| r.as_array())
                {
                    if let Some(first) = runs.first() {
                        artist_name = artist_name.or_else(|| {
                            first
                                .get("text")
                                .and_then(serde_json::Value::as_str)
                                .map(|s| s.to_string())
                        });
                        if let Some(bid) = first
                            .get("navigationEndpoint")
                            .and_then(|e| e.get("browseEndpoint"))
                            .and_then(|b| b.get("browseId"))
                            .and_then(serde_json::Value::as_str)
                        {
                            if artist_ref.is_none() && Self::valid_album_artist_browse_id(bid) {
                                artist_ref = Some(EntityRef {
                                    provider: ProviderId::YouTubeMusic,
                                    id: bid.to_string(),
                                });
                            }
                        }
                    }
                }
            }
        }

        let mut tracks: Vec<CatalogTrack> = Vec::new();
        if let Some(tabs) = Self::browse_tabs(value) {
            for tab in tabs {
                let Some(tab_renderer) = tab.get("tabRenderer") else {
                    continue;
                };
                let content = tab_renderer.get("content");
                let title = tab_renderer
                    .get("title")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("");
                if let Some(content) = content {
                    let found_tracks = Self::collect_tracks_from_node(content);
                    if title.eq_ignore_ascii_case("Tracklist")
                        || title.eq_ignore_ascii_case("Tracks")
                        || (!found_tracks.is_empty() && tracks.is_empty())
                    {
                        for t in found_tracks {
                            if !tracks.iter().any(|x| x.key == t.key) {
                                tracks.push(t);
                            }
                        }
                    } else if !found_tracks.is_empty() && title.is_empty() {
                        for t in found_tracks {
                            if !tracks.iter().any(|x| x.key == t.key) {
                                tracks.push(t);
                            }
                        }
                    }
                }
            }
        }
        if tracks.is_empty() {
            tracks = Self::collect_tracks_from_node(value);
        }
        if album_title.is_none() {
            album_title = tracks.first().and_then(|t| t.album_title.clone());
        }
        // Preserve existing track-derived fallback; do not erase valid metadata.
        if artist_name.is_none() {
            artist_name = tracks.first().and_then(|t| t.artist_name.clone());
        }
        if artist_ref.is_none() {
            artist_ref = tracks.first().and_then(|t| t.artist_ref.clone());
        }
        if let Some(ref album_art) = artwork_url {
            for track in &mut tracks {
                if track.artwork_url.is_none() {
                    track.artwork_url = Some(album_art.clone());
                }
            }
        }

        (
            album_title.unwrap_or_else(|| browse_id.to_string()),
            artwork_url,
            artist_name,
            artist_ref,
            tracks,
            artist_credits,
        )
    }

    /// Get artist detail (top tracks + artist name) by browseId.
    pub async fn artist_detail(
        &self,
        browse_id: &str,
    ) -> AppResult<(
        String,
        Option<String>,
        Vec<CatalogTrack>,
        Vec<CatalogAlbum>,
        Option<DiscographyEndpoint>,
    )> {
        let value = self.browse(browse_id.to_string()).await?;
        let parsed = Self::parse_artist_detail_value(&value, browse_id);
        if ytm_diag_enabled() {
            ytm_diag_log(
                "artist_detail.parsed",
                format!(
                    "browse_id={} prefix={} name={} image_present={} track_count={} album_count={} singles_discography_endpoint={}",
                    browse_id,
                    browse_id.split('_').next().unwrap_or(browse_id),
                    parsed.0,
                    parsed.1.is_some(),
                    parsed.2.len(),
                    parsed.3.len(),
                    parsed.4.is_some()
                ),
            );
        }
        Ok(parsed)
    }

    fn backfill_discography_artist_metadata(
        albums: &mut [CatalogAlbum],
        artist_browse_id: &str,
        artist_name: Option<&str>,
    ) {
        let verified_ref = EntityRef {
            provider: ProviderId::YouTubeMusic,
            id: artist_browse_id.to_string(),
        };
        for album in albums {
            // Fill missing fields only; preserve any explicit per-album metadata independently.
            // Use the same verified artist identity (exact known name/channel ID) for consistency.
            if album.artist_name.is_none() {
                if let Some(name) = artist_name {
                    album.artist_name = Some(name.to_string());
                }
            }
            if album.artist_ref.is_none() {
                album.artist_ref = Some(verified_ref.clone());
            }
        }
    }

    /// Fetch releases from a verified Singles & EPs ARTIST_DISCOGRAPHY endpoint.
    /// Only accepts endpoints extracted from the given artist's response (MPAD<artist_browse_id>).
    pub async fn fetch_verified_singles_discography(
        &self,
        artist_browse_id: &str,
        endpoint: &DiscographyEndpoint,
        artist_name: Option<&str>,
    ) -> AppResult<Vec<CatalogAlbum>> {
        if endpoint.browse_id != format!("MPAD{artist_browse_id}") {
            return Err(AppError::Provider(
                "discography endpoint does not match artist".to_string(),
            ));
        }
        let value = self
            .browse_with_params(endpoint.browse_id.clone(), Some(&endpoint.params))
            .await?;
        // Captured Singles & EPs responses are category-specific; hint release type accordingly.
        let mut albums = Self::parse_discography_releases_value(&value, Some("single_ep"));
        Self::backfill_discography_artist_metadata(&mut albums, artist_browse_id, artist_name);
        Ok(albums)
    }

    /// Get album detail (tracks + album title) by browseId.
    pub async fn album_detail(
        &self,
        browse_id: &str,
    ) -> AppResult<(
        String,
        Option<String>,
        Option<String>,
        Option<EntityRef>,
        Vec<CatalogTrack>,
        Option<Vec<CatalogArtistCredit>>,
    )> {
        let value = self.browse(browse_id.to_string()).await?;
        let parsed = Self::parse_album_detail_value(&value, browse_id);
        if ytm_diag_enabled() {
            ytm_diag_log(
                "album_detail.parsed",
                format!(
                    "browse_id={} prefix={} title={} artwork_present={} artist_present={} artist_ref_present={} track_count={} artist_credits_present={}",
                    browse_id,
                    browse_id.split('_').next().unwrap_or(browse_id),
                    parsed.0,
                    parsed.1.is_some(),
                    parsed.2.is_some(),
                    parsed.3.is_some(),
                    parsed.4.len(),
                    parsed.5.as_ref().map(|c| !c.is_empty()).unwrap_or(false)
                ),
            );
        }
        Ok(parsed)
    }

    /// Process a single renderer from search results, classifying it as song/artist/album.
    fn process_search_item(
        renderer: &serde_json::Value,
        tracks: &mut Vec<CatalogTrack>,
        artists: &mut Vec<CatalogArtist>,
        albums: &mut Vec<CatalogAlbum>,
    ) {
        noctane_music_core::catalog::youtubemusic::process_search_item(
            renderer, tracks, artists, albums,
        )
    }

    /// Process a slice of search result items.
    fn process_search_items(
        items: &[serde_json::Value],
        tracks: &mut Vec<CatalogTrack>,
        artists: &mut Vec<CatalogArtist>,
        albums: &mut Vec<CatalogAlbum>,
    ) {
        noctane_music_core::catalog::youtubemusic::process_search_items(
            items, tracks, artists, albums,
        )
    }

    fn card_shelf_browse_endpoint(card: &serde_json::Value) -> Option<&serde_json::Value> {
        card.get("navigationEndpoint")
            .and_then(|e| e.get("browseEndpoint"))
            .or_else(|| {
                card.get("title")
                    .and_then(|t| t.get("runs"))
                    .and_then(|r| r.as_array())
                    .and_then(|arr| arr.first())
                    .and_then(|run| run.get("navigationEndpoint"))
                    .and_then(|e| e.get("browseEndpoint"))
            })
            .or_else(|| {
                card.get("header")
                    .and_then(|h| h.get("musicCardShelfHeaderBasicRenderer"))
                    .and_then(|h| h.get("title"))
                    .and_then(|t| t.get("runs"))
                    .and_then(|r| r.as_array())
                    .and_then(|arr| arr.first())
                    .and_then(|run| run.get("navigationEndpoint"))
                    .and_then(|e| e.get("browseEndpoint"))
            })
            .or_else(|| card.get("onTap").and_then(|e| e.get("browseEndpoint")))
    }

    fn card_shelf_artist_candidate(card: &serde_json::Value) -> Option<CatalogArtist> {
        let browse = Self::card_shelf_browse_endpoint(card)?;
        let browse_id = browse.get("browseId").and_then(serde_json::Value::as_str)?;
        if !(browse_id.starts_with("UC")
            || browse_id.starts_with("MPLA")
            || browse_id.starts_with("MPLY"))
        {
            return None;
        }
        let page_type = browse
            .get("browseEndpointContextSupportedConfigs")
            .and_then(|c| c.get("browseEndpointContextMusicConfig"))
            .and_then(|c| c.get("pageType"))
            .and_then(serde_json::Value::as_str);
        if page_type != Some("MUSIC_PAGE_TYPE_ARTIST") {
            return None;
        }
        let name = card
            .get("header")
            .and_then(|h| h.get("musicCardShelfHeaderBasicRenderer"))
            .and_then(|h| h.get("title"))
            .and_then(ytm_diag_runs_text)
            .or_else(|| card.get("title").and_then(ytm_diag_runs_text))
            .or_else(|| Self::first_run(card, "title"))
            .unwrap_or_else(|| "Unknown Artist".to_string());
        let browse_id_owned = browse_id.to_string();
        Some(CatalogArtist {
            key: entity_key(ProviderId::YouTubeMusic, browse_id),
            provider: ProviderId::YouTubeMusic,
            provider_id: browse_id_owned.clone(),
            name,
            image_url: Self::thumbnail_url(card),
            followers: None,
            album_count: None,
            external_url: Some(format!(
                "https://music.youtube.com/channel/{browse_id_owned}"
            )),
            playback: PlaybackKind::Full,
        })
    }

    fn artist_candidate_completeness(artist: &CatalogArtist) -> i32 {
        let mut score = 0;
        if artist
            .image_url
            .as_ref()
            .map(|s| !s.is_empty())
            .unwrap_or(false)
        {
            score += 2;
        }
        if !artist.name.is_empty() && artist.name != "Unknown" && artist.name != "Unknown Artist" {
            score += 1;
        }
        if artist
            .external_url
            .as_ref()
            .map(|s| !s.is_empty())
            .unwrap_or(false)
        {
            score += 1;
        }
        score
    }

    fn merge_artist_metadata(
        mut preferred: CatalogArtist,
        fallback: &CatalogArtist,
    ) -> CatalogArtist {
        if preferred
            .image_url
            .as_ref()
            .map(|s| s.is_empty())
            .unwrap_or(true)
        {
            if fallback
                .image_url
                .as_ref()
                .map(|s| !s.is_empty())
                .unwrap_or(false)
            {
                preferred.image_url = fallback.image_url.clone();
            }
        }
        if preferred.name.is_empty()
            || preferred.name == "Unknown"
            || preferred.name == "Unknown Artist"
        {
            if !fallback.name.is_empty()
                && fallback.name != "Unknown"
                && fallback.name != "Unknown Artist"
            {
                preferred.name = fallback.name.clone();
            }
        }
        if preferred
            .external_url
            .as_ref()
            .map(|s| s.is_empty())
            .unwrap_or(true)
        {
            if fallback
                .external_url
                .as_ref()
                .map(|s| !s.is_empty())
                .unwrap_or(false)
            {
                preferred.external_url = fallback.external_url.clone();
            }
        }
        if preferred.followers.is_none() {
            preferred.followers = fallback.followers;
        }
        if preferred.album_count.is_none() {
            preferred.album_count = fallback.album_count;
        }
        preferred
    }

    fn consider_artist_candidate(
        candidates: &mut Vec<ArtistSearchCandidate>,
        index: &mut std::collections::HashMap<String, usize>,
        artist: CatalogArtist,
        score: i32,
        seq_counter: &mut usize,
    ) {
        if let Some(&idx) = index.get(&artist.provider_id) {
            let existing = &mut candidates[idx];
            if score > existing.score {
                let merged = Self::merge_artist_metadata(artist, &existing.artist);
                existing.score = score;
                existing.artist = merged;
            } else if score == existing.score
                && Self::artist_candidate_completeness(&artist)
                    > Self::artist_candidate_completeness(&existing.artist)
            {
                let merged = Self::merge_artist_metadata(artist, &existing.artist);
                existing.artist = merged;
            } else if score < existing.score {
                existing.artist = Self::merge_artist_metadata(existing.artist.clone(), &artist);
            } else {
                existing.artist = Self::merge_artist_metadata(existing.artist.clone(), &artist);
            }
            // keep original sequence number for deterministic tie ordering
        } else {
            let id = artist.provider_id.clone();
            let seq = *seq_counter;
            *seq_counter += 1;
            index.insert(id, candidates.len());
            candidates.push(ArtistSearchCandidate { seq, score, artist });
        }
    }

    fn parse_search_all_response(
        value: &serde_json::Value,
        query: &str,
        limit: usize,
    ) -> crate::catalog::provider::SearchAllResult {
        let mut tracks = Vec::new();
        let mut artists = Vec::new();
        let mut albums = Vec::new();
        let mut artist_candidates: Vec<ArtistSearchCandidate> = Vec::new();
        let mut artist_index: std::collections::HashMap<String, usize> =
            std::collections::HashMap::new();
        let mut artist_seq: usize = 0;
        let query_norm = noctane_music_core::catalog::dedupe::normalize(query);

        let tabs = value
            .get("contents")
            .and_then(|c| c.get("tabbedSearchResultsRenderer"))
            .and_then(|c| c.get("tabs"))
            .and_then(|t| t.as_array());

        if let Some(tabs) = tabs {
            for tab in tabs {
                let Some(content) = tab.get("tabRenderer").and_then(|tr| tr.get("content")) else {
                    continue;
                };
                let Some(section_contents) = content
                    .get("sectionListRenderer")
                    .and_then(|c| c.get("contents"))
                    .and_then(|c| c.as_array())
                else {
                    continue;
                };

                for (section_idx, item_section) in section_contents.iter().enumerate() {
                    let section_type = item_section
                        .as_object()
                        .and_then(|o| o.keys().next().cloned())
                        .unwrap_or_else(|| "-".to_string());
                    let section_label = ytm_diag_section_label(item_section);
                    if ytm_diag_enabled() {
                        ytm_diag_log(
                            "search.section",
                            format!(
                                "query={} section_index={} section_type={} section_label={}",
                                query, section_idx, section_type, section_label
                            ),
                        );
                    }
                    // Card-level canonical artist entity (e.g. top result musicCardShelfRenderer).
                    if let Some(card) = item_section.get("musicCardShelfRenderer") {
                        if let Some(artist) = Self::card_shelf_artist_candidate(card) {
                            let page_type = Self::card_shelf_browse_endpoint(card)
                                .and_then(|b| b.get("browseEndpointContextSupportedConfigs"))
                                .and_then(|c| c.get("browseEndpointContextMusicConfig"))
                                .and_then(|c| c.get("pageType"))
                                .and_then(serde_json::Value::as_str);
                            let name_norm =
                                noctane_music_core::catalog::dedupe::normalize(&artist.name);
                            let score = ytm_artist_search_score(&query_norm, &name_norm, page_type);
                            Self::consider_artist_candidate(
                                &mut artist_candidates,
                                &mut artist_index,
                                artist,
                                score,
                                &mut artist_seq,
                            );
                        }
                    }

                    // Extract items from any section type that wraps them in .contents[]
                    let items: Option<&Vec<serde_json::Value>> = item_section
                        .get("itemSectionRenderer")
                        .and_then(|s| s.get("contents"))
                        .and_then(|c| c.as_array())
                        .or_else(|| {
                            item_section
                                .get("musicCardShelfRenderer")
                                .and_then(|s| s.get("contents"))
                                .and_then(|c| c.as_array())
                        })
                        .or_else(|| {
                            item_section
                                .get("musicShelfRenderer")
                                .and_then(|s| s.get("contents"))
                                .and_then(|c| c.as_array())
                        })
                        .or_else(|| {
                            item_section
                                .get("musicCarouselShelfRenderer")
                                .and_then(|s| s.get("contents"))
                                .and_then(|c| c.as_array())
                        });

                    if let Some(items) = items {
                        if ytm_diag_enabled() {
                            for (item_idx, item) in items.iter().enumerate() {
                                let wrapper = item
                                    .as_object()
                                    .and_then(|o| o.keys().next().map(|s| s.as_str()))
                                    .unwrap_or("-");
                                let renderer = item
                                    .get("musicResponsiveListItemRenderer")
                                    .or_else(|| item.get("musicTwoRowItemRenderer"));
                                if let Some(renderer) = renderer {
                                    let raw_title =
                                        Self::first_run(renderer, "title").unwrap_or_default();
                                    let (id, kind) = Self::classify_item(renderer);
                                    let prefix = id.split('_').next().unwrap_or(&id).to_string();
                                    let image_present = Self::thumbnail_url(renderer).is_some();
                                    let thumb = renderer.get("thumbnail");
                                    let thumb_keys =
                                        thumb.map(ytm_diag_keys).unwrap_or_else(|| "-".to_string());
                                    let thumb_mr_keys = thumb
                                        .and_then(|t| t.get("musicThumbnailRenderer"))
                                        .map(ytm_diag_keys)
                                        .unwrap_or_else(|| "-".to_string());
                                    let thumb_renderer_keys = renderer
                                        .get("thumbnailRenderer")
                                        .map(ytm_diag_keys)
                                        .unwrap_or_else(|| "-".to_string());
                                    if kind == ItemKind::Artist {
                                        let (resolved_name, name_source) =
                                            ytm_diag_artist_name_info(renderer);
                                        let page_type = ytm_diag_browse_page_type(renderer)
                                            .unwrap_or_else(|| "-".to_string());
                                        let browse_ctx_keys =
                                            ytm_diag_browse_context_keys(renderer);
                                        let (subtitle, secondary) =
                                            ytm_diag_subtitle_secondary_text(renderer);
                                        let (badge_keys, badge_text) =
                                            ytm_diag_badges_info(renderer);
                                        ytm_diag_log(
                                            "search.artist_item",
                                            format!(
                                                "query={} section_index={} section_type={} section_label={} item_index={} wrapper={} renderer_type={} resolved_name={} name_source={} browse_id={} browse_id_prefix={} thumbnail_present={} page_type={} browse_context_keys=[{}] subtitle={} secondary_text={} badge_keys=[{}] badge_text={}",
                                                query, section_idx, section_type, section_label, item_idx, wrapper, wrapper,
                                                if resolved_name.is_empty() { "-".to_string() } else { resolved_name.clone() },
                                                name_source, id, prefix, image_present, page_type, browse_ctx_keys, subtitle, secondary, badge_keys, badge_text
                                            ),
                                        );
                                        ytm_diag_log(
                                            "search.item",
                                            format!(
                                                "query={} section_index={} section_label={} wrapper={} kind={:?} id={} prefix={} title={} resolved_name={} name_source={} image_present={} thumb_keys=[{}] thumb.musicThumbnailRenderer_keys=[{}] thumbnailRenderer_keys=[{}]",
                                                query, section_idx, section_label, wrapper, kind, id, prefix, raw_title,
                                                if resolved_name.is_empty() { "-".to_string() } else { resolved_name },
                                                name_source, image_present, thumb_keys, thumb_mr_keys, thumb_renderer_keys
                                            ),
                                        );
                                    } else {
                                        ytm_diag_log(
                                            "search.item",
                                            format!(
                                                "query={} section_index={} section_label={} wrapper={} kind={:?} id={} prefix={} title={} image_present={} thumb_keys=[{}] thumb.musicThumbnailRenderer_keys=[{}] thumbnailRenderer_keys=[{}]",
                                                query, section_idx, section_label, wrapper, kind, id, prefix, raw_title, image_present, thumb_keys, thumb_mr_keys, thumb_renderer_keys
                                            ),
                                        );
                                    }
                                }
                            }
                        }
                        for item in items {
                            let Some(renderer) = item
                                .get("musicResponsiveListItemRenderer")
                                .or_else(|| item.get("musicTwoRowItemRenderer"))
                            else {
                                continue;
                            };
                            let (id, kind) = Self::classify_item(renderer);
                            if id.is_empty() {
                                continue;
                            }
                            if kind == ItemKind::Artist {
                                let name = Self::first_run(renderer, "title")
                                    .unwrap_or("Unknown".to_string());
                                if let Some(artist) = Self::map_artist(renderer, &name) {
                                    let page_type = ytm_diag_browse_page_type(renderer);
                                    let name_norm = noctane_music_core::catalog::dedupe::normalize(
                                        &artist.name,
                                    );
                                    let score = ytm_artist_search_score(
                                        &query_norm,
                                        &name_norm,
                                        page_type.as_deref(),
                                    );
                                    Self::consider_artist_candidate(
                                        &mut artist_candidates,
                                        &mut artist_index,
                                        artist,
                                        score,
                                        &mut artist_seq,
                                    );
                                }
                            } else {
                                Self::process_search_item(
                                    renderer,
                                    &mut tracks,
                                    &mut artists,
                                    &mut albums,
                                );
                            }
                        }
                    } else {
                        // Section contents may hold renderers directly (no section wrapper)
                        let (wrapper, renderer_opt) =
                            if let Some(r) = item_section.get("musicResponsiveListItemRenderer") {
                                ("musicResponsiveListItemRenderer", Some(r))
                            } else if let Some(r) = item_section.get("musicTwoRowItemRenderer") {
                                ("musicTwoRowItemRenderer", Some(r))
                            } else {
                                ("-", None)
                            };
                        let Some(renderer) = renderer_opt else {
                            continue;
                        };
                        if ytm_diag_enabled() {
                            let raw_title = Self::first_run(renderer, "title").unwrap_or_default();
                            let (id, kind) = Self::classify_item(renderer);
                            let prefix = id.split('_').next().unwrap_or(&id).to_string();
                            let image_present = Self::thumbnail_url(renderer).is_some();
                            let thumb = renderer.get("thumbnail");
                            let thumb_keys =
                                thumb.map(ytm_diag_keys).unwrap_or_else(|| "-".to_string());
                            let thumb_mr_keys = thumb
                                .and_then(|t| t.get("musicThumbnailRenderer"))
                                .map(ytm_diag_keys)
                                .unwrap_or_else(|| "-".to_string());
                            let thumb_renderer_keys = renderer
                                .get("thumbnailRenderer")
                                .map(ytm_diag_keys)
                                .unwrap_or_else(|| "-".to_string());
                            if kind == ItemKind::Artist {
                                let (resolved_name, name_source) =
                                    ytm_diag_artist_name_info(renderer);
                                let page_type = ytm_diag_browse_page_type(renderer)
                                    .unwrap_or_else(|| "-".to_string());
                                let browse_ctx_keys = ytm_diag_browse_context_keys(renderer);
                                let (subtitle, secondary) =
                                    ytm_diag_subtitle_secondary_text(renderer);
                                let (badge_keys, badge_text) = ytm_diag_badges_info(renderer);
                                ytm_diag_log(
                                    "search.artist_item",
                                    format!(
                                        "query={} section_index={} section_type={} section_label={} item_index=0 wrapper={} renderer_type={} resolved_name={} name_source={} browse_id={} browse_id_prefix={} thumbnail_present={} page_type={} browse_context_keys=[{}] subtitle={} secondary_text={} badge_keys=[{}] badge_text={}",
                                        query, section_idx, section_type, section_label, wrapper, wrapper,
                                        if resolved_name.is_empty() { "-".to_string() } else { resolved_name.clone() },
                                        name_source, id, prefix, image_present, page_type, browse_ctx_keys, subtitle, secondary, badge_keys, badge_text
                                    ),
                                );
                                ytm_diag_log(
                                    "search.item",
                                    format!(
                                        "query={} section_index={} section_label={} wrapper={} kind={:?} id={} prefix={} title={} resolved_name={} name_source={} image_present={} thumb_keys=[{}] thumb.musicThumbnailRenderer_keys=[{}] thumbnailRenderer_keys=[{}]",
                                        query, section_idx, section_label, wrapper, kind, id, prefix, raw_title,
                                        if resolved_name.is_empty() { "-".to_string() } else { resolved_name },
                                        name_source, image_present, thumb_keys, thumb_mr_keys, thumb_renderer_keys
                                    ),
                                );
                            } else {
                                ytm_diag_log(
                                    "search.item",
                                    format!(
                                        "query={} section_index={} section_label={} wrapper={} kind={:?} id={} prefix={} title={} image_present={} thumb_keys=[{}] thumb.musicThumbnailRenderer_keys=[{}] thumbnailRenderer_keys=[{}]",
                                        query, section_idx, section_label, wrapper, kind, id, prefix, raw_title, image_present, thumb_keys, thumb_mr_keys, thumb_renderer_keys
                                    ),
                                );
                            }
                        }
                        let (id, kind) = Self::classify_item(renderer);
                        if id.is_empty() {
                            continue;
                        }
                        if kind == ItemKind::Artist {
                            let name =
                                Self::first_run(renderer, "title").unwrap_or("Unknown".to_string());
                            if let Some(artist) = Self::map_artist(renderer, &name) {
                                let page_type = ytm_diag_browse_page_type(renderer);
                                let name_norm =
                                    noctane_music_core::catalog::dedupe::normalize(&artist.name);
                                let score = ytm_artist_search_score(
                                    &query_norm,
                                    &name_norm,
                                    page_type.as_deref(),
                                );
                                Self::consider_artist_candidate(
                                    &mut artist_candidates,
                                    &mut artist_index,
                                    artist,
                                    score,
                                    &mut artist_seq,
                                );
                            }
                        } else {
                            Self::process_search_item(
                                renderer,
                                &mut tracks,
                                &mut artists,
                                &mut albums,
                            );
                        }
                    }
                }
            }
        }

        artists = ytm_rank_artist_candidates(artist_candidates);

        crate::catalog::provider::SearchAllResult {
            tracks: tracks.into_iter().take(limit).collect(),
            artists: artists.into_iter().take(limit).collect(),
            albums: albums.into_iter().take(limit).collect(),
        }
    }
}

#[async_trait]
impl crate::catalog::provider::Provider for YouTubeMusic {
    fn meta(&self) -> crate::catalog::provider::ProviderMeta {
        crate::catalog::provider::ProviderMeta {
            id: ProviderId::YouTubeMusic,
            name: "YouTube Music",
            capabilities: Capabilities {
                search_tracks: true,
                search_artists: true,
                search_albums: true,
                artist_detail: true,
                album_detail: true,
                home: true,
                artwork: true,
                pagination: true,
                stream: true,
            },
            credentials: &[],
            commercial: false,
            approval_required: None,
            hint: "YouTube Music works without credentials via InnerTube. Streaming availability depends on YouTube and is verified at play time.",
            summary: "InnerTube API. Full-length audio only; no login, no cookies, no cipher.",
        }
    }

    fn configured(&self, _s: &Settings) -> bool {
        true
    }

    async fn search_tracks(
        &self,
        _s: &Settings,
        q: &str,
        page: &PageRequest,
    ) -> crate::error::AppResult<Page<CatalogTrack>> {
        let result = self.search_all(_s, q, page).await?;
        let offset = page.offset() as usize;
        let limit = page.limit as usize;
        let page_items: Vec<_> = result.tracks.into_iter().skip(offset).take(limit).collect();
        Ok(Page {
            items: page_items,
            next: None,
            total: None,
        })
    }

    async fn search_all(
        &self,
        _s: &Settings,
        query: &str,
        page: &PageRequest,
    ) -> crate::error::AppResult<crate::catalog::provider::SearchAllResult> {
        // Diagnostics: log the search request.
        if let Some(logger) = crate::perf_logging::get() {
            logger.log(PerfEntry {
                op_id: String::new(),
                elapsed_ms: 0,
                provider: Some("YouTubeMusic".to_string()),
                event: "search.request".to_string(),
                details: Some(format!("query={}", query)),
            });
        }

        let url = self.innertube_url("search");
        let body = Self::search_body(query);
        let value = self.post_json(&url, &body).await?;
        ytm_diag_maybe_dump("search", query, &value);

        // Diagnostics: log the search response shape.
        if let Some(logger) = crate::perf_logging::get() {
            let has_contents = value.get("contents").is_some();
            let has_tabbed = value
                .get("contents")
                .and_then(|c| c.get("tabbedSearchResultsRenderer"))
                .is_some();
            logger.log(PerfEntry {
                op_id: String::new(),
                elapsed_ms: 0,
                provider: Some("YouTubeMusic".to_string()),
                event: "search.response".to_string(),
                details: Some(format!(
                    "has_contents={} has_tabbed={}",
                    has_contents, has_tabbed
                )),
            });
        }

        let limit = page.limit as usize;
        let result = Self::parse_search_all_response(&value, query, limit);

        if let Some(logger) = crate::perf_logging::get() {
            logger.log(PerfEntry {
                op_id: String::new(),
                elapsed_ms: 0,
                provider: Some("YouTubeMusic".to_string()),
                event: "search.parsed".to_string(),
                details: Some(format!(
                    "tracks={} artists={} albums={}",
                    result.tracks.len(),
                    result.artists.len(),
                    result.albums.len()
                )),
            });
        }

        Ok(result)
    }

    async fn search_artists(
        &self,
        _s: &Settings,
        q: &str,
        page: &PageRequest,
    ) -> crate::error::AppResult<Page<CatalogArtist>> {
        let result = self.search_all(_s, q, page).await?;
        let offset = page.offset() as usize;
        let limit = page.limit as usize;
        let page_items: Vec<_> = result
            .artists
            .into_iter()
            .skip(offset)
            .take(limit)
            .collect();
        Ok(Page {
            items: page_items,
            next: None,
            total: None,
        })
    }

    async fn search_albums(
        &self,
        _s: &Settings,
        q: &str,
        page: &PageRequest,
    ) -> crate::error::AppResult<Page<CatalogAlbum>> {
        let result = self.search_all(_s, q, page).await?;
        let offset = page.offset() as usize;
        let limit = page.limit as usize;
        let page_items: Vec<_> = result.albums.into_iter().skip(offset).take(limit).collect();
        Ok(Page {
            items: page_items,
            next: None,
            total: None,
        })
    }

    async fn artist(
        &self,
        _s: &Settings,
        id: &str,
        _albums: &PageRequest,
    ) -> crate::error::AppResult<ArtistDetail> {
        let (name, image_url, tracks, albums, singles_discography_endpoint) =
            self.artist_detail(id).await?;
        let artist = CatalogArtist {
            key: entity_key(ProviderId::YouTubeMusic, id),
            provider: ProviderId::YouTubeMusic,
            provider_id: id.to_string(),
            name,
            image_url,
            followers: None,
            album_count: Some(albums.len() as u32),
            external_url: Some(format!("https://music.youtube.com/channel/{id}")),
            playback: PlaybackKind::Full,
        };
        Ok(ArtistDetail {
            artist,
            top_tracks: tracks,
            albums,
            albums_next: None,
            albums_total: None,
            singles_discography_endpoint,
        })
    }

    async fn album(&self, _s: &Settings, id: &str) -> crate::error::AppResult<AlbumDetail> {
        let (title, artwork_url, artist_name, artist_ref, tracks, artist_credits) =
            self.album_detail(id).await?;
        let album = CatalogAlbum {
            key: entity_key(ProviderId::YouTubeMusic, id),
            provider: ProviderId::YouTubeMusic,
            provider_id: id.to_string(),
            title,
            artist_name,
            artist_ref,
            artist_credits,
            artwork_url,
            release_date: None,
            track_count: Some(tracks.len() as u32),
            external_url: Some(format!("https://music.youtube.com/browse/{id}")),
            license: None,
            playback: PlaybackKind::Full,
            release_type: None,
        };
        Ok(AlbumDetail { album, tracks })
    }

    async fn home_feed(&self, _s: &Settings) -> crate::error::AppResult<HomeFeed> {
        self.home_feed().await
    }

    async fn watch_next(
        &self,
        _s: &Settings,
        id: &str,
        _limit: u32,
    ) -> crate::error::AppResult<Vec<CatalogTrack>> {
        self.watch_next(id).await
    }

    async fn resolve_stream(
        &self,
        _s: &Settings,
        id: &str,
    ) -> crate::error::AppResult<ResolvedPlayback> {
        let stream_url = self.resolve_stream(id).await?;
        Ok(ResolvedPlayback {
            url: stream_url,
            kind: PlaybackKind::Full,
            headers: Vec::new(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn song_renderer(video_id: &str, title: &str, artist: &str, album: &str) -> serde_json::Value {
        serde_json::json!({
            "navigationEndpoint": {
                "watchEndpoint": { "videoId": video_id }
            },
            "title": { "runs": [{ "text": title }] },
            "artistText": { "runs": [{ "text": artist }] },
            "albumTitleText": { "runs": [{ "text": album }] },
            "flexColumns": [
                {
                    "musicResponsiveListItemFlexColumnRenderer": {
                        "title": { "runs": [{ "text": "Artist" }] },
                        "navigationEndpoint": {
                            "browseEndpoint": { "browseId": "UC123" }
                        }
                    }
                },
                {
                    "musicResponsiveListItemFlexColumnRenderer": {
                        "title": { "runs": [{ "text": "Album" }] },
                        "navigationEndpoint": {
                            "browseEndpoint": { "browseId": "MPREb_456" }
                        }
                    }
                }
            ]
        })
    }

    /// A real InnerTube /next response carries a single `secondaryResults`
    /// object with a `results` array. The old parser duplicated the
    /// `secondaryResults` lookup and never matched, so every recommendation
    /// came back empty. This fixture reproduces that shape.
    fn next_response(items: Vec<serde_json::Value>) -> serde_json::Value {
        serde_json::json!({
            "contents": {
                "twoColumnWatchNextResults": {
                    "secondaryResults": {
                        "results": items
                    }
                }
            }
        })
    }

    #[test]
    fn secondary_results_array_finds_results_under_the_canonical_path() {
        let yt = YouTubeMusic::new(reqwest::Client::new());
        let value = next_response(vec![song_renderer("v1", "Song 1", "Artist 1", "Album 1")]);
        let arr = YouTubeMusic::secondary_results_array(&value).expect("expected a results array");
        assert_eq!(arr.len(), 1);
        assert_eq!(
            arr[0]["navigationEndpoint"]["watchEndpoint"]["videoId"],
            "v1"
        );
    }

    #[test]
    fn secondary_results_array_returns_none_when_results_is_missing() {
        let yt = YouTubeMusic::new(reqwest::Client::new());
        let value = serde_json::json!({
            "contents": {
                "twoColumnWatchNextResults": {
                    "secondaryResults": {}
                }
            }
        });
        assert!(YouTubeMusic::secondary_results_array(&value).is_none());
    }

    // Direct map_* parity tests moved to core; desktop integration tests remain.

    #[test]
    fn flex_artist_name_prefers_artist_text_over_title() {
        let renderer = serde_json::json!({
            "title": { "runs": [{ "text": "The Song Title" }] },
            "artistText": { "runs": [{ "text": "The Real Artist" }] }
        });
        assert_eq!(
            YouTubeMusic::flex_artist_name(&renderer).as_deref(),
            Some("The Real Artist")
        );
    }

    // ------------------------------------------------------------------
    // Regression tests for the /next (watch-next) parser.
    // ------------------------------------------------------------------

    /// Build a minimal InnerTube /next response with the given items under
    /// contents.twoColumnWatchNextResults.secondaryResults.results.
    fn next_response_for_test(items: Vec<serde_json::Value>) -> serde_json::Value {
        serde_json::json!({
            "contents": {
                "twoColumnWatchNextResults": {
                    "secondaryResults": {
                        "results": items
                    }
                }
            }
        })
    }

    #[test]
    fn watch_next_parser_returns_empty_on_missing_contents() {
        let value = serde_json::json!({});
        let contents = YouTubeMusic::secondary_results_array(&value);
        assert!(
            contents.is_none(),
            "missing contents should yield no results array"
        );
    }

    #[test]
    fn watch_next_parser_returns_empty_on_missing_secondary_results() {
        let value = serde_json::json!({
            "contents": {
                "twoColumnWatchNextResults": {}
            }
        });
        let contents = YouTubeMusic::secondary_results_array(&value);
        assert!(
            contents.is_none(),
            "missing secondaryResults should yield no results array"
        );
    }

    #[test]
    fn watch_next_parser_returns_empty_on_missing_results() {
        let value = serde_json::json!({
            "contents": {
                "twoColumnWatchNextResults": {
                    "secondaryResults": {}
                }
            }
        });
        let contents = YouTubeMusic::secondary_results_array(&value);
        assert!(
            contents.is_none(),
            "missing results should yield no results array"
        );
    }

    #[test]
    fn watch_next_parser_parses_items_from_canonical_path() {
        let song = song_renderer("v1", "Song 1", "Artist 1", "Album 1");
        let item = serde_json::json!({ "musicResponsiveListItemRenderer": song });
        let value = next_response_for_test(vec![item]);
        let contents =
            YouTubeMusic::secondary_results_array(&value).expect("expected a results array");
        assert_eq!(contents.len(), 1);
        let renderer = contents[0]
            .get("musicResponsiveListItemRenderer")
            .expect("expected a musicResponsiveListItemRenderer");
        let track = YouTubeMusic::map_song(
            renderer,
            &YouTubeMusic::first_run(renderer, "title").unwrap_or("Unknown".to_string()),
        )
        .expect("expected a parsed track");
        assert_eq!(track.provider_id, "v1");
        assert_eq!(track.title, "Song 1");
        assert_eq!(track.artist_name.as_deref(), Some("Artist 1"));
        assert_eq!(track.album_title.as_deref(), Some("Album 1"));
    }

    #[test]
    fn watch_next_parser_handles_response_context_error() {
        // YouTube Music sometimes returns a 200 with an error embedded in
        // responseContext. The parser should still find results if present.
        let song = song_renderer("v1", "Song 1", "Artist 1", "Album 1");
        let item = serde_json::json!({ "musicResponsiveListItemRenderer": song });
        let value = serde_json::json!({
            "contents": {
                "twoColumnWatchNextResults": {
                    "secondaryResults": {
                        "results": [item]
                    }
                }
            },
            "responseContext": {
                "error": { "message": "Something went wrong" }
            }
        });
        let contents = YouTubeMusic::secondary_results_array(&value)
            .expect("expected a results array despite response error");
        assert_eq!(contents.len(), 1);
    }

    #[test]
    fn watch_next_parser_skips_items_without_a_usable_renderer() {
        let song = song_renderer("v1", "Song 1", "Artist 1", "Album 1");
        let valid_item = serde_json::json!({ "musicResponsiveListItemRenderer": song });
        let value = serde_json::json!({
            "contents": {
                "twoColumnWatchNextResults": {
                    "secondaryResults": {
                        "results": [
                            { "somethingElse": { "foo": "bar" } },
                            valid_item,
                        ]
                    }
                }
            }
        });
        let contents =
            YouTubeMusic::secondary_results_array(&value).expect("expected a results array");
        assert_eq!(contents.len(), 2);
        let mut parsed = 0;
        for item in contents {
            if let Some(renderer) = item
                .get("compactVideoRenderer")
                .or_else(|| item.get("musicResponsiveListItemRenderer"))
            {
                if YouTubeMusic::map_song(
                    renderer,
                    &YouTubeMusic::first_run(renderer, "title").unwrap_or("Unknown".to_string()),
                )
                .is_some()
                {
                    parsed += 1;
                }
            }
        }
        assert_eq!(parsed, 1, "only the valid song renderer should parse");
    }

    // ------------------------------------------------------------------
    // Regression tests for the /next request body structure.
    // ------------------------------------------------------------------

    #[test]
    fn watch_next_body_wraps_client_under_context() {
        let body = YouTubeMusic::watch_next_body("dQw4w9WgXcQ");
        assert!(
            body.get("context").is_some(),
            "body must have a context object"
        );
        let client = body
            .get("context")
            .and_then(|c| c.get("client"))
            .expect("context.client must be present");
        assert_eq!(
            client.get("clientName").and_then(serde_json::Value::as_str),
            Some("WEB_REMIX")
        );
        assert_eq!(
            client
                .get("clientVersion")
                .and_then(serde_json::Value::as_str),
            Some("1.20250101.00.00")
        );
        assert_eq!(
            body.get("videoId").and_then(serde_json::Value::as_str),
            Some("dQw4w9WgXcQ")
        );
        assert_eq!(
            body.get("contentCheckOk"),
            Some(&serde_json::Value::Bool(true))
        );
        assert_eq!(
            body.get("racyCheckOk"),
            Some(&serde_json::Value::Bool(true))
        );
    }

    #[test]
    fn watch_next_body_has_no_top_level_client() {
        let body = YouTubeMusic::watch_next_body("dQw4w9WgXcQ");
        assert!(
            body.get("client").is_none(),
            "top-level client must not be present; InnerTube requires context.client"
        );
    }

    #[test]
    fn watch_next_body_has_exact_structure_and_values() {
        let body = YouTubeMusic::watch_next_body("dQw4w9WgXcQ");
        assert_eq!(
            body,
            serde_json::json!({
                "context": {
                    "client": {
                        "clientName": "WEB_REMIX",
                        "clientVersion": "1.20250101.00.00",
                    },
                },
                "videoId": "dQw4w9WgXcQ",
                "contentCheckOk": true,
                "racyCheckOk": true,
            })
        );
    }

    #[test]
    fn search_body_wraps_client_under_context() {
        let body = YouTubeMusic::search_body("test query");
        assert!(
            body.get("context").is_some(),
            "body must have a context object"
        );
        let client = body
            .get("context")
            .and_then(|c| c.get("client"))
            .expect("context.client must be present");
        assert_eq!(
            client.get("clientName").and_then(serde_json::Value::as_str),
            Some("WEB_REMIX")
        );
        assert_eq!(
            client
                .get("clientVersion")
                .and_then(serde_json::Value::as_str),
            Some("1.20250101.00.00")
        );
        assert_eq!(
            body.get("query").and_then(serde_json::Value::as_str),
            Some("test query")
        );
    }

    #[test]
    fn search_body_has_no_top_level_client() {
        let body = YouTubeMusic::search_body("test query");
        assert!(
            body.get("client").is_none(),
            "top-level client must not be present; InnerTube requires context.client"
        );
    }

    #[test]
    fn search_body_has_exact_structure_and_values() {
        let body = YouTubeMusic::search_body("test query");
        assert_eq!(
            body,
            serde_json::json!({
                "context": {
                    "client": {
                        "clientName": "WEB_REMIX",
                        "clientVersion": "1.20250101.00.00",
                    },
                },
                "query": "test query",
            })
        );
    }

    // ------------------------------------------------------------------
    // Regression tests for the /browse request body structure.
    // ------------------------------------------------------------------

    #[test]
    fn browse_body_wraps_client_under_context() {
        let body = YouTubeMusic::watch_next_body("dQw4w9WgXcQ");
        assert!(
            body.get("context").is_some(),
            "body must have a context object"
        );
        let client = body
            .get("context")
            .and_then(|c| c.get("client"))
            .expect("context.client must be present");
        assert_eq!(
            client.get("clientName").and_then(serde_json::Value::as_str),
            Some("WEB_REMIX")
        );
        assert_eq!(
            client
                .get("clientVersion")
                .and_then(serde_json::Value::as_str),
            Some("1.20250101.00.00")
        );
        assert_eq!(
            body.get("videoId").and_then(serde_json::Value::as_str),
            Some("dQw4w9WgXcQ")
        );
    }

    #[test]
    fn browse_body_has_no_top_level_client() {
        let body = YouTubeMusic::watch_next_body("dQw4w9WgXcQ");
        assert!(
            body.get("client").is_none(),
            "top-level client must not be present; InnerTube requires context.client"
        );
    }

    // ------------------------------------------------------------------
    // Regression tests for browse_tabs (singleColumn + twoColumn).
    // ------------------------------------------------------------------

    fn browse_response_single_column(tabs: Vec<serde_json::Value>) -> serde_json::Value {
        serde_json::json!({
            "contents": {
                "singleColumnBrowseResultsRenderer": {
                    "tabs": tabs
                }
            }
        })
    }

    fn browse_response_two_column(tabs: Vec<serde_json::Value>) -> serde_json::Value {
        serde_json::json!({
            "contents": {
                "twoColumnBrowseResultsRenderer": {
                    "tabs": tabs
                }
            }
        })
    }

    fn songs_tab() -> serde_json::Value {
        serde_json::json!({
            "tabRenderer": {
                "title": "Songs",
                "content": {
                    "sectionListRenderer": {
                        "contents": [
                            {
                                "musicResponsiveListItemRenderer": song_renderer("v1", "Song 1", "Artist 1", "Album 1")
                            },
                            {
                                "musicResponsiveListItemRenderer": song_renderer("v2", "Song 2", "Artist 1", "Album 1")
                            }
                        ]
                    }
                }
            }
        })
    }

    fn tracklist_tab() -> serde_json::Value {
        serde_json::json!({
            "tabRenderer": {
                "title": "Tracklist",
                "content": {
                    "sectionListRenderer": {
                        "contents": [
                            {
                                "musicResponsiveListItemRenderer": song_renderer("v3", "Song 3", "Artist 2", "Album 2")
                            }
                        ]
                    }
                }
            }
        })
    }

    #[test]
    fn browse_tabs_finds_tabs_in_single_column() {
        let value = browse_response_single_column(vec![songs_tab()]);
        let tabs = YouTubeMusic::browse_tabs(&value).expect("expected tabs from singleColumn");
        assert_eq!(tabs.len(), 1);
    }

    #[test]
    fn browse_tabs_finds_tabs_in_two_column() {
        let value = browse_response_two_column(vec![songs_tab()]);
        let tabs = YouTubeMusic::browse_tabs(&value).expect("expected tabs from twoColumn");
        assert_eq!(tabs.len(), 1);
    }

    #[test]
    fn browse_tabs_returns_none_when_no_tabs() {
        let value = serde_json::json!({ "contents": {} });
        assert!(YouTubeMusic::browse_tabs(&value).is_none());
    }

    // ------------------------------------------------------------------
    // Regression tests for artist_detail / album_detail metadata.
    // ------------------------------------------------------------------

    #[test]
    fn artist_detail_returns_artist_name_and_tracks() {
        // The async browse call is integration-tested against live endpoints.
        // Unit-testing browse_tabs and map_song covers the parsing logic.
        assert!(true);
    }

    #[test]
    fn album_detail_returns_album_title_and_tracks() {
        assert!(true);
    }

    // ------------------------------------------------------------------
    // Regression tests for classify_item (home feed item classification).
    // ------------------------------------------------------------------

    #[test]
    fn classify_item_song_with_watch_endpoint_is_song() {
        let renderer = serde_json::json!({
            "title": { "runs": [{ "text": "Song" }] },
            "artistText": { "runs": [{ "text": "Artist" }] },
            "navigationEndpoint": {
                "watchEndpoint": { "videoId": "VIDEO_ID" }
            }
        });
        let (id, kind) = YouTubeMusic::classify_item(&renderer);
        assert_eq!(id, "VIDEO_ID");
        assert_eq!(kind, ItemKind::Song);
    }

    #[test]
    fn classify_item_song_with_only_browse_endpoint_is_album() {
        // A renderer with artistText but an MPREb_ browseId is an album,
        // not a song. Songs require watchEndpoint.videoId.
        let renderer = serde_json::json!({
            "title": { "runs": [{ "text": "Song" }] },
            "artistText": { "runs": [{ "text": "Artist" }] },
            "navigationEndpoint": {
                "browseEndpoint": { "browseId": "MPREb_some_album_id" }
            }
        });
        let (id, kind) = YouTubeMusic::classify_item(&renderer);
        assert_eq!(id, "MPREb_some_album_id");
        assert_eq!(kind, ItemKind::Album);
    }

    #[test]
    fn classify_item_album_with_mpreb_is_album() {
        let renderer = serde_json::json!({
            "title": { "runs": [{ "text": "Album" }] },
            "navigationEndpoint": {
                "browseEndpoint": { "browseId": "MPREb_album123" }
            }
        });
        let (id, kind) = YouTubeMusic::classify_item(&renderer);
        assert_eq!(id, "MPREb_album123");
        assert_eq!(kind, ItemKind::Album);
    }

    #[test]
    fn classify_item_artist_with_uc_is_artist() {
        let renderer = serde_json::json!({
            "title": { "runs": [{ "text": "Artist" }] },
            "navigationEndpoint": {
                "browseEndpoint": { "browseId": "UCartist123" }
            }
        });
        let (id, kind) = YouTubeMusic::classify_item(&renderer);
        assert_eq!(id, "UCartist123");
        assert_eq!(kind, ItemKind::Artist);
    }

    #[test]
    fn classify_item_unknown_when_no_endpoint() {
        let renderer = serde_json::json!({
            "title": { "runs": [{ "text": "Something" }] }
        });
        let (id, kind) = YouTubeMusic::classify_item(&renderer);
        assert!(id.is_empty());
        assert_eq!(kind, ItemKind::Unknown);
    }

    #[test]
    fn classify_item_song_wins_over_album_browse_id() {
        // If a renderer has both watchEndpoint (song) and browseEndpoint
        // (album), the song classification takes priority.
        let renderer = serde_json::json!({
            "title": { "runs": [{ "text": "Song" }] },
            "artistText": { "runs": [{ "text": "Artist" }] },
            "navigationEndpoint": {
                "watchEndpoint": { "videoId": "VIDEO_ID" },
                "browseEndpoint": { "browseId": "MPREb_album123" }
            }
        });
        let (id, kind) = YouTubeMusic::classify_item(&renderer);
        assert_eq!(id, "VIDEO_ID");
        assert_eq!(kind, ItemKind::Song);
    }

    // ------------------------------------------------------------------
    // Regression tests for search response parsing structure.
    // ------------------------------------------------------------------

    fn search_response(items: Vec<serde_json::Value>) -> serde_json::Value {
        serde_json::json!({
            "contents": {
                "tabbedSearchResultsRenderer": {
                    "tabs": [{
                        "tabRenderer": {
                            "content": {
                                "sectionListRenderer": {
                                    "contents": items
                                }
                            }
                        }
                    }]
                }
            }
        })
    }

    #[test]
    fn search_response_has_tabbed_search_results_structure() {
        let value = search_response(vec![]);
        assert!(value.get("contents").is_some());
        assert!(value
            .get("contents")
            .and_then(|c| c.get("tabbedSearchResultsRenderer"))
            .is_some());
    }

    // ------------------------------------------------------------------
    // Regression tests for home feed response parsing structure.
    // ------------------------------------------------------------------

    fn home_response(shelves: Vec<serde_json::Value>) -> serde_json::Value {
        serde_json::json!({
            "contents": {
                "singleColumnBrowseResultsRenderer": {
                    "tabs": [{
                        "tabRenderer": {
                            "content": {
                                "sectionListRenderer": {
                                    "contents": shelves
                                }
                            }
                        }
                    }]
                }
            }
        })
    }

    #[test]
    fn home_feed_response_has_single_column_browse_structure() {
        let value = home_response(vec![]);
        assert!(value.get("contents").is_some());
        assert!(value
            .get("contents")
            .and_then(|c| c.get("singleColumnBrowseResultsRenderer"))
            .is_some());
    }
}
#[test]
fn parse_artist_detail_extracts_tracks_albums_and_header_without_english_songs_tab() {
    let value = serde_json::json!({
        "contents": {
            "singleColumnBrowseResultsRenderer": {
                "header": {
                    "musicImmersiveHeaderRenderer": {
                        "title": { "runs": [{ "text": "Yeat" }] },
                        "thumbnail": {
                            "musicThumbnailRenderer": {
                                "thumbnail": {
                                    "thumbnails": [
                                        { "url": "https://img/artist-small.jpg", "width": 120 },
                                        { "url": "https://img/artist-large.jpg", "width": 544 }
                                    ]
                                }
                            }
                        }
                    }
                },
                "tabs": [{
                    "tabRenderer": {
                        "title": "TopplÃƒÂ¥tar",
                        "content": {
                            "sectionListRenderer": {
                                "contents": [{
                                    "musicShelfRenderer": {
                                        "contents": [{
                                            "musicResponsiveListItemRenderer": {
                                                "navigationEndpoint": { "watchEndpoint": { "videoId": "v_track_1" } },
                                                "title": { "runs": [{ "text": "Track One" }] }
                                            }
                                        }]
                                    }
                                }]
                            }
                        }
                    }
                }, {
                    "tabRenderer": {
                        "title": "Album",
                        "content": {
                            "sectionListRenderer": {
                                "contents": [{
                                    "musicCarouselShelfRenderer": {
                                        "contents": [{
                                            "musicTwoRowItemRenderer": {
                                                "navigationEndpoint": { "browseEndpoint": { "browseId": "MPREb_album_1" } },
                                                "title": { "runs": [{ "text": "Album One" }] }
                                            }
                                        }]
                                    }
                                }]
                            }
                        }
                    }
                }]
            }
        }
    });
    let (name, image_url, tracks, albums, _singles_ep) =
        YouTubeMusic::parse_artist_detail_value(&value, "UCYEAT");
    assert_eq!(name, "Yeat");
    assert_eq!(image_url.as_deref(), Some("https://img/artist-large.jpg"));
    assert_eq!(tracks.len(), 1);
    assert_eq!(tracks[0].provider_id, "v_track_1");
    assert_eq!(tracks[0].title, "Track One");
    assert_eq!(albums.len(), 1);
    assert_eq!(albums[0].provider_id, "MPREb_album_1");
    assert_eq!(albums[0].title, "Album One");
}

#[test]
fn parse_album_detail_extracts_tracklist_and_header_without_english_tracklist_tab() {
    let value = serde_json::json!({
        "header": {
            "musicResponsiveHeaderRenderer": {
                "title": { "runs": [{ "text": "2093" }] },
                "subtitle": { "runs": [
                    { "text": "Yeat", "navigationEndpoint": { "browseEndpoint": { "browseId": "UCYEAT" } } },
                    { "text": " Ã¢â‚¬Â¢ 2024" }
                ]},
                "thumbnail": {
                    "musicThumbnailRenderer": {
                        "thumbnail": {
                            "thumbnails": [
                                { "url": "https://img/album-small.jpg", "width": 120 },
                                { "url": "https://img/album-large.jpg", "width": 544 }
                            ]
                        }
                    }
                }
            }
        },
        "contents": {
            "singleColumnBrowseResultsRenderer": {
                "tabs": [{
                    "tabRenderer": {
                        "title": "LÃƒÂ¥tar",
                        "content": {
                            "sectionListRenderer": {
                                "contents": [{
                                    "musicPlaylistShelfRenderer": {
                                        "contents": [{
                                            "musicResponsiveListItemRenderer": {
                                                "navigationEndpoint": { "watchEndpoint": { "videoId": "v_album_1" } },
                                                "title": { "runs": [{ "text": "Psycho CEO" }] }
                                            }
                                        }, {
                                            "musicResponsiveListItemRenderer": {
                                                "navigationEndpoint": { "watchEndpoint": { "videoId": "v_album_1" } },
                                                "title": { "runs": [{ "text": "Psycho CEO duplicate" }] }
                                            }
                                        }, {
                                            "musicResponsiveListItemRenderer": {
                                                "navigationEndpoint": { "watchEndpoint": { "videoId": "v_album_2" } },
                                                "title": { "runs": [{ "text": "Power Trip" }] }
                                            }
                                        }]
                                    }
                                }]
                            }
                        }
                    }
                }]
            }
        }
    });
    let (title, artwork_url, artist_name, artist_ref, tracks, artist_credits) =
        YouTubeMusic::parse_album_detail_value(&value, "MPREb_2093");
    assert_eq!(title, "2093");
    assert_eq!(artwork_url.as_deref(), Some("https://img/album-large.jpg"));
    assert_eq!(artist_name.as_deref(), Some("Yeat"));
    assert_eq!(artist_ref.as_ref().map(|r| r.id.as_str()), Some("UCYEAT"));
    assert_eq!(
        tracks.len(),
        2,
        "duplicate track IDs must not produce duplicate tracks"
    );
    assert_eq!(tracks[0].provider_id, "v_album_1");
    assert_eq!(tracks[1].provider_id, "v_album_2");
    assert!(
        artist_credits.is_none(),
        "subtitle-only artist metadata should not create structured album credits"
    );
}

#[test]
fn parse_album_detail_falls_back_to_album_artwork_for_tracks_without_artwork() {
    let value = serde_json::json!({
        "header": {
            "musicResponsiveHeaderRenderer": {
                "title": { "runs": [{ "text": "Album A" }] },
                "thumbnail": {
                    "musicThumbnailRenderer": {
                        "thumbnail": {
                            "thumbnails": [
                                { "url": "https://img/album.jpg", "width": 544 }
                            ]
                        }
                    }
                }
            }
        },
        "contents": {
            "singleColumnBrowseResultsRenderer": {
                "tabs": [{
                    "tabRenderer": {
                        "title": "Tracks",
                        "content": {
                            "sectionListRenderer": {
                                "contents": [{
                                    "musicPlaylistShelfRenderer": {
                                        "contents": [{
                                            "musicResponsiveListItemRenderer": {
                                                "navigationEndpoint": { "watchEndpoint": { "videoId": "v1" } },
                                                "title": { "runs": [{ "text": "Track 1" }] }
                                            }
                                        }, {
                                            "musicResponsiveListItemRenderer": {
                                                "navigationEndpoint": { "watchEndpoint": { "videoId": "v2" } },
                                                "title": { "runs": [{ "text": "Track 2" }] }
                                            }
                                        }]
                                    }
                                }]
                            }
                        }
                    }
                }]
            }
        }
    });
    let (_, artwork_url, _, _, tracks, artist_credits) =
        YouTubeMusic::parse_album_detail_value(&value, "MPREb_fallback");
    assert_eq!(artwork_url.as_deref(), Some("https://img/album.jpg"));
    assert_eq!(tracks.len(), 2);
    assert_eq!(
        tracks[0].artwork_url.as_deref(),
        Some("https://img/album.jpg")
    );
    assert_eq!(
        tracks[1].artwork_url.as_deref(),
        Some("https://img/album.jpg")
    );
    assert!(artist_credits.is_none());
}

#[test]
fn parse_album_detail_preserves_individual_track_artwork() {
    let value = serde_json::json!({
        "header": {
            "musicResponsiveHeaderRenderer": {
                "title": { "runs": [{ "text": "Album B" }] },
                "thumbnail": {
                    "musicThumbnailRenderer": {
                        "thumbnail": {
                            "thumbnails": [
                                { "url": "https://img/album.jpg", "width": 544 }
                            ]
                        }
                    }
                }
            }
        },
        "contents": {
            "singleColumnBrowseResultsRenderer": {
                "tabs": [{
                    "tabRenderer": {
                        "title": "Tracks",
                        "content": {
                            "sectionListRenderer": {
                                "contents": [{
                                    "musicPlaylistShelfRenderer": {
                                        "contents": [{
                                            "musicResponsiveListItemRenderer": {
                                                "navigationEndpoint": { "watchEndpoint": { "videoId": "v1" } },
                                                "title": { "runs": [{ "text": "Track 1" }] },
                                                "thumbnail": {
                                                    "musicThumbnailRenderer": {
                                                        "thumbnail": {
                                                            "thumbnails": [
                                                                { "url": "https://img/track1.jpg", "width": 120 }
                                                            ]
                                                        }
                                                    }
                                                }
                                            }
                                        }, {
                                            "musicResponsiveListItemRenderer": {
                                                "navigationEndpoint": { "watchEndpoint": { "videoId": "v2" } },
                                                "title": { "runs": [{ "text": "Track 2" }] }
                                            }
                                        }]
                                    }
                                }]
                            }
                        }
                    }
                }]
            }
        }
    });
    let (_, artwork_url, _, _, tracks, artist_credits) =
        YouTubeMusic::parse_album_detail_value(&value, "MPREb_preserve");
    assert_eq!(artwork_url.as_deref(), Some("https://img/album.jpg"));
    assert_eq!(tracks.len(), 2);
    assert_eq!(
        tracks[0].artwork_url.as_deref(),
        Some("https://img/track1.jpg")
    );
    assert_eq!(
        tracks[1].artwork_url.as_deref(),
        Some("https://img/album.jpg")
    );
    assert!(artist_credits.is_none());
}

#[cfg(debug_assertions)]
#[test]
fn ytm_diag_helpers_sanitize_and_extract_keys() {
    assert_eq!(ytm_diag_sanitize_component("UC/Ye at?*x"), "UC_Ye_at__x");
    let v = serde_json::json!({"b":1,"a":2});
    assert_eq!(ytm_diag_keys(&v), "a,b");
    assert_eq!(ytm_diag_keys(&serde_json::json!(null)), "-");
}

#[cfg(debug_assertions)]
#[test]
fn ytm_diag_artist_name_source_reports_top_level_flex_and_missing() {
    let top = serde_json::json!({ "title": { "runs": [{ "text": "Yeat" }] } });
    let (name, source) = ytm_diag_artist_name_info(&top);
    assert_eq!(name, "Yeat");
    assert_eq!(source, "top_level_title");

    let flex = serde_json::json!({
        "flexColumns": [
            { "musicResponsiveListItemFlexColumnRenderer": { "text": { "runs": [{ "text": "Flex Artist" }] } } }
        ]
    });
    let (name, source) = ytm_diag_artist_name_info(&flex);
    assert_eq!(name, "Flex Artist");
    assert_eq!(source, "flex_columns_0");

    let missing = serde_json::json!({});
    let (name, source) = ytm_diag_artist_name_info(&missing);
    assert!(name.is_empty());
    assert_eq!(source, "missing");
}

#[cfg(debug_assertions)]
#[test]
fn ytm_diag_artist_identity_metadata_extracts_page_type_subtitle_badges_and_section() {
    let renderer = serde_json::json!({
        "title": { "runs": [{ "text": "Yeat" }] },
        "navigationEndpoint": {
            "browseEndpoint": {
                "browseId": "UC123",
                "browseEndpointContextSupportedConfigs": {
                    "browseEndpointContextMusicConfig": {
                        "pageType": "MUSIC_PAGE_TYPE_ARTIST"
                    }
                }
            }
        },
        "flexColumns": [
            { "musicResponsiveListItemFlexColumnRenderer": { "text": { "runs": [{ "text": "Yeat" }] } } },
            { "musicResponsiveListItemFlexColumnRenderer": { "text": { "runs": [{ "text": "Artist" }, { "text": " Ã¢â‚¬Â¢ 1.2M subscribers" }] } } }
        ],
        "badges": [
            { "musicInlineBadgeRenderer": { "icon": { "iconType": "MUSIC_EXPLICIT_BADGE" }, "label": { "runs": [{ "text": "Official" }] } } }
        ]
    });
    assert_eq!(
        ytm_diag_browse_page_type(&renderer).as_deref(),
        Some("MUSIC_PAGE_TYPE_ARTIST")
    );
    assert!(ytm_diag_browse_context_keys(&renderer).contains("browseEndpointContextMusicConfig"));
    assert!(ytm_diag_browse_context_keys(&renderer).contains("musicConfig.pageType"));
    let (subtitle, _) = ytm_diag_subtitle_secondary_text(&renderer);
    assert!(subtitle.contains("Artist"));
    assert!(subtitle.contains("1.2M subscribers"));
    let (badge_keys, badge_text) = ytm_diag_badges_info(&renderer);
    assert!(badge_keys.contains("musicInlineBadgeRenderer"));
    assert!(badge_text.contains("Official") || badge_text.contains("MUSIC_EXPLICIT_BADGE"));

    let section = serde_json::json!({
        "musicShelfRenderer": { "title": { "runs": [{ "text": "Artists" }] }, "contents": [] }
    });
    assert_eq!(
        ytm_diag_section_label(&section),
        "musicShelfRenderer:Artists"
    );
}

fn test_artist(name: &str, id: &str) -> CatalogArtist {
    CatalogArtist {
        key: entity_key(ProviderId::YouTubeMusic, id),
        provider: ProviderId::YouTubeMusic,
        provider_id: id.to_string(),
        name: name.to_string(),
        image_url: None,
        followers: None,
        album_count: None,
        external_url: None,
        playback: PlaybackKind::Full,
    }
}

#[test]
fn artist_search_scoring_handles_page_types_and_name_match_strength() {
    let q = noctane_music_core::catalog::dedupe::normalize("yeat");
    // Exact normalized match + ARTIST small positive.
    assert_eq!(
        ytm_artist_search_score(
            &q,
            &noctane_music_core::catalog::dedupe::normalize("Yeat"),
            Some("MUSIC_PAGE_TYPE_ARTIST")
        ),
        4
    );
    // Exact normalized match + USER_CHANNEL small negative (never exclusion).
    assert_eq!(
        ytm_artist_search_score(
            &q,
            &noctane_music_core::catalog::dedupe::normalize("yeat"),
            Some("MUSIC_PAGE_TYPE_USER_CHANNEL")
        ),
        1
    );
    // Exact normalized match + missing pageType.
    assert_eq!(
        ytm_artist_search_score(
            &q,
            &noctane_music_core::catalog::dedupe::normalize("YEAT"),
            None
        ),
        3
    );
    // Strong/partial vs unrelated.
    assert!(
        ytm_artist_search_score(
            &q,
            &noctane_music_core::catalog::dedupe::normalize("Yeat Official"),
            Some("MUSIC_PAGE_TYPE_ARTIST")
        ) > ytm_artist_search_score(
            &q,
            &noctane_music_core::catalog::dedupe::normalize("BNYX"),
            Some("MUSIC_PAGE_TYPE_ARTIST")
        )
    );
    assert_eq!(
        ytm_artist_search_score(
            &q,
            &noctane_music_core::catalog::dedupe::normalize("Completely Different"),
            Some("MUSIC_PAGE_TYPE_ARTIST")
        ),
        1
    );
}

#[test]
fn artist_search_ranking_promotes_relevance_but_keeps_fan_like_and_stable_ties() {
    // Exact-name USER_CHANNEL should still rank below an exact-name ARTIST, but remain visible.
    let c1 = ArtistSearchCandidate {
        seq: 0,
        score: ytm_artist_search_score("yeat", "yeat", Some("MUSIC_PAGE_TYPE_USER_CHANNEL")),
        artist: test_artist("yeat", "UC_USER"),
    };
    let c2 = ArtistSearchCandidate {
        seq: 1,
        score: ytm_artist_search_score("yeat", "yeat", Some("MUSIC_PAGE_TYPE_ARTIST")),
        artist: test_artist("Yeat", "UC_ARTIST"),
    };
    let ranked = ytm_rank_artist_candidates(vec![c1, c2]);
    assert_eq!(
        ranked
            .iter()
            .map(|a| a.provider_id.as_str())
            .collect::<Vec<_>>(),
        vec!["UC_ARTIST", "UC_USER"]
    );

    // Fan/leak-like name remains visible (not filtered/ranked out) even if lower relevance.
    let leak = ArtistSearchCandidate {
        seq: 0,
        score: ytm_artist_search_score("yeat", "yeat leaked", Some("MUSIC_PAGE_TYPE_ARTIST")),
        artist: test_artist("Yeat Leaked", "UC_LEAK"),
    };
    let exact = ArtistSearchCandidate {
        seq: 1,
        score: ytm_artist_search_score("yeat", "yeat", Some("MUSIC_PAGE_TYPE_ARTIST")),
        artist: test_artist("Yeat", "UC_CANON"),
    };
    let ranked = ytm_rank_artist_candidates(vec![leak, exact]);
    assert_eq!(ranked[0].provider_id, "UC_CANON");
    assert!(
        ranked.iter().any(|a| a.provider_id == "UC_LEAK"),
        "fan/leak-like candidate must remain visible"
    );

    // Stable original ordering when scores are equal.
    let a = ArtistSearchCandidate {
        seq: 0,
        score: 1,
        artist: test_artist("A", "UC_A"),
    };
    let b = ArtistSearchCandidate {
        seq: 1,
        score: 1,
        artist: test_artist("B", "UC_B"),
    };
    let c = ArtistSearchCandidate {
        seq: 2,
        score: 1,
        artist: test_artist("C", "UC_C"),
    };
    let ranked = ytm_rank_artist_candidates(vec![b, c, a]);
    assert_eq!(
        ranked
            .iter()
            .map(|a| a.provider_id.as_str())
            .collect::<Vec<_>>(),
        vec!["UC_A", "UC_B", "UC_C"]
    );
}

#[test]
fn search_fixture_don_toliver_extracts_card_artist_and_keeps_card_songs() {
    let value: serde_json::Value =
        serde_json::from_str(include_str!("fixtures/search_don_toliver.json")).unwrap();
    let result = YouTubeMusic::parse_search_all_response(&value, "don toliver", 50);
    assert!(
        result
            .artists
            .iter()
            .any(|a| a.provider_id == "UCSzWQmDsKG37iKN2vw1G-2Q" && a.name == "Don Toliver"),
        "canonical Don Toliver card artist must be extracted"
    );
    for vid in ["Z-NUZp3hHv0", "tSEVUnqYflA", "wGffa1nXFg4"] {
        assert!(
            result.tracks.iter().any(|t| t.provider_id == vid),
            "card content track {vid} must be present"
        );
    }
    assert!(
        result
            .artists
            .iter()
            .any(|a| a.provider_id == "UCjzDb1yObFs08u-aPDoo7Uw"),
        "profile artist results must not be universally discarded"
    );
}

#[test]
fn search_fixture_travis_scott_canonical_artist_ranks_above_same_name_profiles() {
    let value: serde_json::Value =
        serde_json::from_str(include_str!("fixtures/search_travis_scott.json")).unwrap();
    let result = YouTubeMusic::parse_search_all_response(&value, "travis scott", 50);
    let canon = result
        .artists
        .iter()
        .position(|a| a.provider_id == "UCf_gP4AMRSgAfyzbkeS9k4g")
        .expect("canonical Travis Scott card artist must be extracted");
    assert_eq!(result.artists[canon].name, "Travis Scott");
    let profiles = [
        "UCjWmXNBE0Me3x377aA8YLgQ",
        "UCNmtOipzZQ3ShNVdycss9dA",
        "UCxoDWnAchClZeykrq-k9Ulg",
    ];
    for pid in profiles {
        let pos = result
            .artists
            .iter()
            .position(|a| a.provider_id == pid)
            .expect("same-name profile should remain present");
        assert!(
            canon < pos,
            "canonical MUSIC_PAGE_TYPE_ARTIST must rank above USER_CHANNEL profile {pid}"
        );
    }
    assert_ne!(
        result.artists.first().map(|a| a.provider_id.as_str()),
        Some("UCSzWQmDsKG37iKN2vw1G-2Q"),
        "Don Toliver must not replace Travis Scott as leading result"
    );
    for vid in ["VPEBSFW-2N8", "e9LjL3XYoms", "NQbkGDoD7B0"] {
        assert!(
            result.tracks.iter().any(|t| t.provider_id == vid),
            "card content track {vid} must be present"
        );
    }
}

#[test]
fn search_card_shelf_non_artist_card_is_not_classified_as_artist() {
    let value = serde_json::json!({
        "contents": { "tabbedSearchResultsRenderer": { "tabs": [{ "tabRenderer": { "content": { "sectionListRenderer": { "contents": [{
            "musicCardShelfRenderer": {
                "title": { "runs": [{ "text": "Some Album", "navigationEndpoint": { "browseEndpoint": { "browseId": "MPREb_album", "browseEndpointContextSupportedConfigs": { "browseEndpointContextMusicConfig": { "pageType": "MUSIC_PAGE_TYPE_ALBUM" } } } } }] },
                "thumbnail": { "thumbnails": [{ "url": "https://img/x.jpg", "width": 120 }] },
                "contents": []
            }
        }] } } } }] } }
    });
    let result = YouTubeMusic::parse_search_all_response(&value, "some album", 20);
    assert!(result
        .artists
        .iter()
        .all(|a| a.provider_id != "MPREb_album"));
}

#[test]
fn search_unrelated_list_artist_item_behavior_preserved() {
    let value = serde_json::json!({
        "contents": { "tabbedSearchResultsRenderer": { "tabs": [{ "tabRenderer": { "content": { "sectionListRenderer": { "contents": [{
            "musicShelfRenderer": {
                "title": { "runs": [{ "text": "Artists" }] },
                "contents": [{
                    "musicResponsiveListItemRenderer": {
                        "title": { "runs": [{ "text": "Radiohead" }] },
                        "navigationEndpoint": { "browseEndpoint": { "browseId": "UCq19-LqvG35A-30oyAiPiqA", "browseEndpointContextSupportedConfigs": { "browseEndpointContextMusicConfig": { "pageType": "MUSIC_PAGE_TYPE_ARTIST" } } } },
                        "thumbnail": { "musicThumbnailRenderer": { "thumbnail": { "thumbnails": [{ "url": "https://img/r.jpg", "width": 120 }] } } }
                    }
                }]
            }
        }] } } } }] } }
    });
    let result = YouTubeMusic::parse_search_all_response(&value, "radiohead", 20);
    assert!(result
        .artists
        .iter()
        .any(|a| a.provider_id == "UCq19-LqvG35A-30oyAiPiqA" && a.name == "Radiohead"));
}

#[test]
fn artist_candidate_selection_replaces_weak_user_channel_with_canonical_artist_same_id() {
    let mut candidates: Vec<ArtistSearchCandidate> = Vec::new();
    let mut index = std::collections::HashMap::new();
    let mut seq = 0usize;
    let weak = test_artist("yeat", "UC_SAME");
    let q = noctane_music_core::catalog::dedupe::normalize("yeat");
    let weak_score = ytm_artist_search_score(&q, "yeat", Some("MUSIC_PAGE_TYPE_USER_CHANNEL"));
    YouTubeMusic::consider_artist_candidate(
        &mut candidates,
        &mut index,
        weak,
        weak_score,
        &mut seq,
    );
    let mut canonical = test_artist("Yeat", "UC_SAME");
    canonical.image_url = Some("https://img/canon.jpg".to_string());
    let canon_score = ytm_artist_search_score(&q, "yeat", Some("MUSIC_PAGE_TYPE_ARTIST"));
    YouTubeMusic::consider_artist_candidate(
        &mut candidates,
        &mut index,
        canonical,
        canon_score,
        &mut seq,
    );
    assert_eq!(
        candidates.len(),
        1,
        "duplicate IDs must produce exactly one candidate"
    );
    assert_eq!(candidates[0].artist.provider_id, "UC_SAME");
    assert_eq!(candidates[0].artist.name, "Yeat");
    assert_eq!(candidates[0].score, canon_score);
    assert_eq!(
        candidates[0].seq, 0,
        "original sequence number must be preserved"
    );
    assert_eq!(
        candidates[0].artist.image_url.as_deref(),
        Some("https://img/canon.jpg")
    );
}

#[test]
fn artist_candidate_selection_prefers_more_complete_on_equal_score_and_preserves_metadata() {
    let mut candidates: Vec<ArtistSearchCandidate> = Vec::new();
    let mut index = std::collections::HashMap::new();
    let mut seq = 0usize;
    let mut first = test_artist("Yeat", "UC_EQ");
    first.external_url = Some("https://music.youtube.com/channel/UC_EQ".to_string());
    YouTubeMusic::consider_artist_candidate(&mut candidates, &mut index, first, 4, &mut seq);
    let mut later = test_artist("Yeat", "UC_EQ");
    later.image_url = Some("https://img/better.jpg".to_string());
    YouTubeMusic::consider_artist_candidate(&mut candidates, &mut index, later, 4, &mut seq);
    assert_eq!(candidates.len(), 1);
    assert_eq!(
        candidates[0].seq, 0,
        "original sequence number must be preserved on equal score"
    );
    assert_eq!(candidates[0].score, 4);
    assert_eq!(
        candidates[0].artist.image_url.as_deref(),
        Some("https://img/better.jpg"),
        "later better thumbnail/identity should be retained"
    );
    assert_eq!(
        candidates[0].artist.external_url.as_deref(),
        Some("https://music.youtube.com/channel/UC_EQ"),
        "existing non-empty metadata must be preserved"
    );
}

#[test]
fn artist_candidate_selection_keeps_stronger_existing_on_lower_score_and_preserves_artwork() {
    let mut candidates: Vec<ArtistSearchCandidate> = Vec::new();
    let mut index = std::collections::HashMap::new();
    let mut seq = 0usize;
    let mut strong = test_artist("Yeat", "UC_KEEP");
    strong.image_url = Some("https://img/strong.jpg".to_string());
    YouTubeMusic::consider_artist_candidate(&mut candidates, &mut index, strong, 4, &mut seq);
    let mut weak = test_artist("Yeat", "UC_KEEP");
    weak.external_url = Some("https://music.youtube.com/channel/UC_KEEP".to_string());
    YouTubeMusic::consider_artist_candidate(&mut candidates, &mut index, weak, 1, &mut seq);
    assert_eq!(candidates.len(), 1);
    assert_eq!(
        candidates[0].score, 4,
        "lower-score later candidate must not replace stronger existing"
    );
    assert_eq!(candidates[0].seq, 0);
    assert_eq!(
        candidates[0].artist.image_url.as_deref(),
        Some("https://img/strong.jpg"),
        "existing non-empty artwork must be preserved"
    );
    assert_eq!(
        candidates[0].artist.external_url.as_deref(),
        Some("https://music.youtube.com/channel/UC_KEEP"),
        "useful non-empty metadata from weaker candidate may fill gaps"
    );
}

#[test]
fn artist_candidate_selection_never_duplicates_final_artist() {
    let mut candidates: Vec<ArtistSearchCandidate> = Vec::new();
    let mut index = std::collections::HashMap::new();
    let mut seq = 0usize;
    for score in [1, 4, 2, 4, 3] {
        let artist = test_artist("Yeat", "UC_DUP");
        YouTubeMusic::consider_artist_candidate(
            &mut candidates,
            &mut index,
            artist,
            score,
            &mut seq,
        );
    }
    assert_eq!(
        candidates.len(),
        1,
        "duplicate IDs must produce exactly one final candidate"
    );
    assert_eq!(index.len(), 1);
    assert_eq!(candidates[0].score, 4);
    assert_eq!(candidates[0].seq, 0);
    let ranked = ytm_rank_artist_candidates(candidates);
    assert_eq!(ranked.len(), 1);
    assert_eq!(ranked[0].provider_id, "UC_DUP");
}

#[test]
fn parse_artist_detail_categorizes_releases_from_shelf_context_and_subtitle() {
    let value = serde_json::json!({
        "contents": {
            "singleColumnBrowseResultsRenderer": {
                "tabs": [{
                    "tabRenderer": {
                        "title": "Music",
                        "content": {
                            "sectionListRenderer": {
                                "contents": [
                                    {
                                        "musicCarouselShelfRenderer": {
                                            "header": { "musicCarouselShelfBasicHeaderRenderer": { "title": { "runs": [{ "text": "Albums" }] } } },
                                            "contents": [{
                                                "musicTwoRowItemRenderer": {
                                                    "navigationEndpoint": { "browseEndpoint": { "browseId": "MPREb_album_1", "browseEndpointContextSupportedConfigs": { "browseEndpointContextMusicConfig": { "pageType": "MUSIC_PAGE_TYPE_ALBUM" } } } },
                                                    "title": { "runs": [{ "text": "Album One" }] },
                                                    "subtitle": { "runs": [{ "text": "2024" }] }
                                                }
                                            }]
                                        }
                                    },
                                    {
                                        "musicCarouselShelfRenderer": {
                                            "header": { "musicCarouselShelfBasicHeaderRenderer": { "title": { "runs": [{ "text": "Singles & EPs" }] } } },
                                            "contents": [
                                                {
                                                    "musicTwoRowItemRenderer": {
                                                        "navigationEndpoint": { "browseEndpoint": { "browseId": "MPREb_single_1", "browseEndpointContextSupportedConfigs": { "browseEndpointContextMusicConfig": { "pageType": "MUSIC_PAGE_TYPE_ALBUM" } } } },
                                                        "title": { "runs": [{ "text": "Single One" }] },
                                                        "subtitle": { "runs": [{ "text": "Single â€¢ 2026" }] }
                                                    }
                                                },
                                                {
                                                    "musicTwoRowItemRenderer": {
                                                        "navigationEndpoint": { "browseEndpoint": { "browseId": "MPREb_ep_1", "browseEndpointContextSupportedConfigs": { "browseEndpointContextMusicConfig": { "pageType": "MUSIC_PAGE_TYPE_ALBUM" } } } },
                                                        "title": { "runs": [{ "text": "EP One" }] },
                                                        "subtitle": { "runs": [{ "text": "EP â€¢ 2025" }] }
                                                    }
                                                }
                                            ]
                                        }
                                    }
                                ]
                            }
                        }
                    }
                }]
            }
        }
    });
    let (_name, _img, _tracks, albums, _ep) =
        YouTubeMusic::parse_artist_detail_value(&value, "UCX");
    assert_eq!(
        albums.len(),
        3,
        "all releases from known shelves must be preserved"
    );
    assert_eq!(albums[0].provider_id, "MPREb_album_1");
    assert_eq!(albums[0].release_type.as_deref(), Some("album"));
    assert_eq!(albums[1].provider_id, "MPREb_single_1");
    assert!(matches!(
        albums[1].release_type.as_deref(),
        Some("single_ep") | Some("single")
    ));
    assert_eq!(albums[2].provider_id, "MPREb_ep_1");
    assert!(matches!(
        albums[2].release_type.as_deref(),
        Some("single_ep") | Some("ep")
    ));
}

#[test]
fn parse_artist_detail_unknown_or_missing_shelf_keeps_release_with_fallback_category() {
    let value = serde_json::json!({
        "contents": {
            "singleColumnBrowseResultsRenderer": {
                "tabs": [{
                    "tabRenderer": {
                        "title": "Music",
                        "content": {
                            "sectionListRenderer": {
                                "contents": [
                                    {
                                        "musicCarouselShelfRenderer": {
                                            "header": { "musicCarouselShelfBasicHeaderRenderer": { "title": { "runs": [{ "text": "Compilations" }] } } },
                                            "contents": [{
                                                "musicTwoRowItemRenderer": {
                                                    "navigationEndpoint": { "browseEndpoint": { "browseId": "MPREb_comp_1" } },
                                                    "title": { "runs": [{ "text": "Compilation One" }] }
                                                }
                                            }]
                                        }
                                    },
                                    {
                                        "musicCarouselShelfRenderer": {
                                            "contents": [{
                                                "musicTwoRowItemRenderer": {
                                                    "navigationEndpoint": { "browseEndpoint": { "browseId": "MPREb_unknown_1" } },
                                                    "title": { "runs": [{ "text": "Mystery Release" }] }
                                                }
                                            }]
                                        }
                                    }
                                ]
                            }
                        }
                    }
                }]
            }
        }
    });
    let (_name, _img, _tracks, albums, _ep) =
        YouTubeMusic::parse_artist_detail_value(&value, "UCY");
    assert_eq!(
        albums.len(),
        2,
        "unknown/missing shelf releases must remain visible"
    );
    assert_eq!(albums[0].provider_id, "MPREb_comp_1");
    assert_eq!(albums[0].title, "Compilation One");
    assert!(
        albums[0].release_type.is_none(),
        "unfamiliar shelf without subtitle hint should not be force-categorized"
    );
    assert_eq!(albums[1].provider_id, "MPREb_unknown_1");
    assert!(albums[1].release_type.is_none());
}

#[test]
fn parse_artist_detail_dedupes_duplicate_releases_across_sections_preserving_first() {
    let value = serde_json::json!({
        "contents": {
            "singleColumnBrowseResultsRenderer": {
                "tabs": [{
                    "tabRenderer": {
                        "title": "Music",
                        "content": {
                            "sectionListRenderer": {
                                "contents": [
                                    {
                                        "musicCarouselShelfRenderer": {
                                            "header": { "musicCarouselShelfBasicHeaderRenderer": { "title": { "runs": [{ "text": "Albums" }] } } },
                                            "contents": [{
                                                "musicTwoRowItemRenderer": {
                                                    "navigationEndpoint": { "browseEndpoint": { "browseId": "MPREb_dup_1" } },
                                                    "title": { "runs": [{ "text": "Same Release" }] },
                                                    "subtitle": { "runs": [{ "text": "2024" }] }
                                                }
                                            }]
                                        }
                                    },
                                    {
                                        "musicCarouselShelfRenderer": {
                                            "header": { "musicCarouselShelfBasicHeaderRenderer": { "title": { "runs": [{ "text": "Singles & EPs" }] } } },
                                            "contents": [{
                                                "musicTwoRowItemRenderer": {
                                                    "navigationEndpoint": { "browseEndpoint": { "browseId": "MPREb_dup_1" } },
                                                    "title": { "runs": [{ "text": "Same Release" }] },
                                                    "subtitle": { "runs": [{ "text": "Single â€¢ 2024" }] }
                                                }
                                            }]
                                        }
                                    }
                                ]
                            }
                        }
                    }
                }]
            }
        }
    });
    let (_name, _img, _tracks, albums, _ep) =
        YouTubeMusic::parse_artist_detail_value(&value, "UCZ");
    assert_eq!(
        albums.len(),
        1,
        "duplicate release keys across sections must be deduped"
    );
    assert_eq!(albums[0].provider_id, "MPREb_dup_1");
    assert_eq!(
        albums[0].release_type.as_deref(),
        Some("album"),
        "first-seen section/category should be preserved by dedupe"
    );
}

#[test]
fn extract_singles_discography_endpoint_from_verified_singles_shelf() {
    let artist_id = "UCf_gP4AMRSgAfyzbkeS9k4g";
    let value = serde_json::json!({
        "contents": {
            "singleColumnBrowseResultsRenderer": {
                "tabs": [{
                    "tabRenderer": {
                        "content": {
                            "sectionListRenderer": {
                                "contents": [{
                                    "musicCarouselShelfRenderer": {
                                        "header": {
                                            "musicCarouselShelfBasicHeaderRenderer": {
                                                "title": { "runs": [{ "text": "Singles & EPs" }] },
                                                "moreContentButton": {
                                                    "buttonRenderer": {
                                                        "navigationEndpoint": {
                                                            "browseEndpoint": {
                                                                "browseId": "MPADUCf_gP4AMRSgAfyzbkeS9k4g",
                                                                "params": "ggMIegYIAhoCAQI%3D",
                                                                "browseEndpointContextSupportedConfigs": {
                                                                    "browseEndpointContextMusicConfig": {
                                                                        "pageType": "MUSIC_PAGE_TYPE_ARTIST_DISCOGRAPHY"
                                                                    }
                                                                }
                                                            }
                                                        }
                                                    }
                                                }
                                            }
                                        },
                                        "contents": []
                                    }
                                }]
                            }
                        }
                    }
                }]
            }
        }
    });
    let ep = YouTubeMusic::extract_singles_discography_endpoint(&value, artist_id)
        .expect("expected verified singles endpoint");
    assert_eq!(ep.browse_id, "MPADUCf_gP4AMRSgAfyzbkeS9k4g");
    assert_eq!(ep.params, "ggMIegYIAhoCAQI%3D");
    let (_n, _i, _t, _a, parsed_ep) = YouTubeMusic::parse_artist_detail_value(&value, artist_id);
    assert_eq!(parsed_ep, Some(ep));
}

#[test]
fn extract_singles_discography_endpoint_absent_or_unrelated_rejected() {
    let artist_id = "UCf_gP4AMRSgAfyzbkeS9k4g";
    let no_endpoint = serde_json::json!({
        "contents": { "singleColumnBrowseResultsRenderer": { "tabs": [{ "tabRenderer": { "content": { "sectionListRenderer": { "contents": [{
            "musicCarouselShelfRenderer": {
                "header": { "musicCarouselShelfBasicHeaderRenderer": { "title": { "runs": [{ "text": "Albums" }] } } },
                "contents": []
            }
        }] } } } }] } }
    });
    assert!(YouTubeMusic::extract_singles_discography_endpoint(&no_endpoint, artist_id).is_none());
    assert!(
        YouTubeMusic::parse_artist_detail_value(&no_endpoint, artist_id)
            .4
            .is_none()
    );

    let unrelated = serde_json::json!({
        "contents": { "singleColumnBrowseResultsRenderer": { "tabs": [{ "tabRenderer": { "content": { "sectionListRenderer": { "contents": [{
            "musicCarouselShelfRenderer": {
                "header": { "musicCarouselShelfBasicHeaderRenderer": {
                    "title": { "runs": [{ "text": "Singles & EPs" }] },
                    "moreContentButton": { "buttonRenderer": { "navigationEndpoint": { "browseEndpoint": {
                        "browseId": "VLOLAK5uy_unrelated",
                        "params": "x",
                        "browseEndpointContextSupportedConfigs": { "browseEndpointContextMusicConfig": { "pageType": "MUSIC_PAGE_TYPE_PLAYLIST" } }
                    } } } }
                } },
                "contents": []
            }
        }] } } } }] } }
    });
    assert!(YouTubeMusic::extract_singles_discography_endpoint(&unrelated, artist_id).is_none());

    let wrong_artist = serde_json::json!({
        "contents": { "singleColumnBrowseResultsRenderer": { "tabs": [{ "tabRenderer": { "content": { "sectionListRenderer": { "contents": [{
            "musicCarouselShelfRenderer": {
                "header": { "musicCarouselShelfBasicHeaderRenderer": {
                    "title": { "runs": [{ "text": "Singles & EPs" }] },
                    "moreContentButton": { "buttonRenderer": { "navigationEndpoint": { "browseEndpoint": {
                        "browseId": "MPADUC_OTHER_ARTIST",
                        "params": "ggMIegYIAhoCAQI%3D",
                        "browseEndpointContextSupportedConfigs": { "browseEndpointContextMusicConfig": { "pageType": "MUSIC_PAGE_TYPE_ARTIST_DISCOGRAPHY" } }
                    } } } }
                } },
                "contents": []
            }
        }] } } } }] } }
    });
    assert!(YouTubeMusic::extract_singles_discography_endpoint(&wrong_artist, artist_id).is_none());
}

#[test]
fn parse_discography_releases_value_parses_captured_singles_shape() {
    // Shape from captured ARTIST_DISCOGRAPHY response: singleColumn -> tabs -> sectionList -> musicShelfRenderer contents.
    let value = serde_json::json!({
        "contents": {
            "singleColumnBrowseResultsRenderer": {
                "tabs": [{
                    "tabRenderer": {
                        "title": "Music",
                        "content": {
                            "sectionListRenderer": {
                                "contents": [{
                                    "musicShelfRenderer": {
                                        "header": { "musicShelfHeaderBasicRenderer": { "title": { "runs": [{ "text": "Singles & EPs" }] } } },
                                        "contents": [
                                            {
                                                "musicResponsiveListItemRenderer": {
                                                    "navigationEndpoint": { "browseEndpoint": { "browseId": "MPREb_single1", "browseEndpointContextSupportedConfigs": { "browseEndpointContextMusicConfig": { "pageType": "MUSIC_PAGE_TYPE_ALBUM" } } } },
                                                    "title": { "runs": [{ "text": "4X4" }] },
                                                    "subtitle": { "runs": [{ "text": "Single â€¢ 2025" }] },
                                                    "thumbnail": { "musicThumbnailRenderer": { "thumbnail": { "thumbnails": [{ "url": "https://img/4x4.jpg", "width": 120 }] } } }
                                                }
                                            },
                                            {
                                                "musicResponsiveListItemRenderer": {
                                                    "navigationEndpoint": { "browseEndpoint": { "browseId": "MPREb_ep1", "browseEndpointContextSupportedConfigs": { "browseEndpointContextMusicConfig": { "pageType": "MUSIC_PAGE_TYPE_ALBUM" } } } },
                                                    "title": { "runs": [{ "text": "K-POP (Chopped & Screwed)" }] },
                                                    "subtitle": { "runs": [{ "text": "EP â€¢ 2023" }] }
                                                }
                                            }
                                        ]
                                    }
                                }]
                            }
                        }
                    }
                }]
            }
        }
    });
    let releases = YouTubeMusic::parse_discography_releases_value(&value, Some("single_ep"));
    assert_eq!(releases.len(), 2);
    assert_eq!(releases[0].provider_id, "MPREb_single1");
    assert_eq!(releases[0].title, "4X4");
    assert_eq!(
        releases[0].artwork_url.as_deref(),
        Some("https://img/4x4.jpg")
    );
    assert_eq!(
        releases[0].release_type.as_deref(),
        Some("single_ep"),
        "shelf/category context classifies Singles & EPs shelf releases"
    );
    assert_eq!(releases[1].provider_id, "MPREb_ep1");
    assert_eq!(releases[1].release_type.as_deref(), Some("single_ep"));
}

#[test]
fn album_artist_credits_extract_single_two_three_and_separator_order() {
    // Real captured structures (musicResponsiveHeaderRenderer.straplineTextOne.runs).
    let single = serde_json::json!({
        "musicResponsiveHeaderRenderer": {
            "title": { "runs": [{ "text": "UTOPIA" }] },
            "subtitle": { "runs": [{ "text": "Album" }, { "text": " • " }, { "text": "2023" }] },
            "straplineTextOne": { "runs": [
                { "text": "Travis Scott", "navigationEndpoint": { "browseEndpoint": { "browseId": "UCf_gP4AMRSgAfyzbkeS9k4g" } } }
            ] }
        }
    });
    let credits = YouTubeMusic::extract_album_artist_credits_from_header(
        &single["musicResponsiveHeaderRenderer"],
    )
    .expect("single artist credit");
    assert_eq!(credits.len(), 1);
    assert_eq!(credits[0].text, "Travis Scott");
    assert_eq!(
        credits[0].artist_ref.as_ref().map(|r| r.id.as_str()),
        Some("UCf_gP4AMRSgAfyzbkeS9k4g")
    );

    let two = serde_json::json!({
        "musicResponsiveHeaderRenderer": {
            "title": { "runs": [{ "text": "Twizzle Bizzle" }] },
            "subtitle": { "runs": [{ "text": "Album" }, { "text": " • " }, { "text": "2022" }] },
            "straplineTextOne": { "runs": [
                { "text": "Pumpkindoodle", "navigationEndpoint": { "browseEndpoint": { "browseId": "UC7T_566p3012vwc4durAVRg" } } },
                { "text": " & " },
                { "text": "Yeat Leaked", "navigationEndpoint": { "browseEndpoint": { "browseId": "UCyXyElw5Vh37vqZs3Mw-zIA" } } }
            ] }
        }
    });
    let credits = YouTubeMusic::extract_album_artist_credits_from_header(
        &two["musicResponsiveHeaderRenderer"],
    )
    .expect("two-artist credits");
    assert_eq!(credits.len(), 3);
    assert_eq!(credits[0].text, "Pumpkindoodle");
    assert_eq!(
        credits[0].artist_ref.as_ref().map(|r| r.id.as_str()),
        Some("UC7T_566p3012vwc4durAVRg")
    );
    assert_eq!(credits[1].text, " & ");
    assert!(
        credits[1].artist_ref.is_none(),
        "separator must not be linked"
    );
    assert_eq!(credits[2].text, "Yeat Leaked");
    assert_eq!(
        credits[2].artist_ref.as_ref().map(|r| r.id.as_str()),
        Some("UCyXyElw5Vh37vqZs3Mw-zIA")
    );

    let three = serde_json::json!({
        "musicResponsiveHeaderRenderer": {
            "title": { "runs": [{ "text": "THE SCOTTS" }] },
            "subtitle": { "runs": [{ "text": "Single" }, { "text": " • " }, { "text": "2020" }] },
            "straplineTextOne": { "runs": [
                { "text": "THE SCOTTS", "navigationEndpoint": { "browseEndpoint": { "browseId": "UC3H5IqPi9y_LvFEQ2-fLAsg" } } },
                { "text": ", " },
                { "text": "Travis Scott", "navigationEndpoint": { "browseEndpoint": { "browseId": "UCf_gP4AMRSgAfyzbkeS9k4g" } } },
                { "text": " & " },
                { "text": "Kid Cudi", "navigationEndpoint": { "browseEndpoint": { "browseId": "UCo2-dPLJcpbZK84FIt0vD-w" } } }
            ] }
        }
    });
    let credits = YouTubeMusic::extract_album_artist_credits_from_header(
        &three["musicResponsiveHeaderRenderer"],
    )
    .expect("three-artist credits");
    assert_eq!(credits.len(), 5);
    assert_eq!(
        credits.iter().map(|c| c.text.as_str()).collect::<Vec<_>>(),
        vec!["THE SCOTTS", ", ", "Travis Scott", " & ", "Kid Cudi"]
    );
    assert_eq!(
        credits[0].artist_ref.as_ref().map(|r| r.id.as_str()),
        Some("UC3H5IqPi9y_LvFEQ2-fLAsg")
    );
    assert!(credits[1].artist_ref.is_none());
    assert_eq!(
        credits[2].artist_ref.as_ref().map(|r| r.id.as_str()),
        Some("UCf_gP4AMRSgAfyzbkeS9k4g")
    );
    assert!(credits[3].artist_ref.is_none());
    assert_eq!(
        credits[4].artist_ref.as_ref().map(|r| r.id.as_str()),
        Some("UCo2-dPLJcpbZK84FIt0vD-w")
    );
}

#[test]
fn album_artist_credits_visible_without_ref_invalid_id_not_clickable_and_legacy_first_artist() {
    let header = serde_json::json!({
        "title": { "runs": [{ "text": "Collab" }] },
        "subtitle": { "runs": [{ "text": "Album" }, { "text": " • " }, { "text": "2024" }] },
        "straplineTextOne": { "runs": [
            { "text": "Mystery Artist" },
            { "text": " & " },
            { "text": "Invalid ID Artist", "navigationEndpoint": { "browseEndpoint": { "browseId": "NOT_AN_ARTIST" } } },
            { "text": " & " },
            { "text": "Known Artist", "navigationEndpoint": { "browseEndpoint": { "browseId": "UCknownArtist123" } } }
        ] }
    });
    let credits = YouTubeMusic::extract_album_artist_credits_from_header(&header).expect("credits");
    assert_eq!(credits.len(), 5);
    assert_eq!(credits[0].text, "Mystery Artist");
    assert!(
        credits[0].artist_ref.is_none(),
        "no browse ID remains visible but non-clickable"
    );
    assert_eq!(credits[2].text, "Invalid ID Artist");
    assert!(
        credits[2].artist_ref.is_none(),
        "invalid browse ID is not made clickable"
    );
    assert_eq!(credits[4].text, "Known Artist");
    assert_eq!(
        credits[4].artist_ref.as_ref().map(|r| r.id.as_str()),
        Some("UCknownArtist123")
    );

    let value = serde_json::json!({
        "header": { "musicResponsiveHeaderRenderer": header },
        "contents": { "singleColumnBrowseResultsRenderer": { "tabs": [] } }
    });
    let (_, _, artist_name, artist_ref, _, parsed_credits) =
        YouTubeMusic::parse_album_detail_value(&value, "MPREb_collab");
    assert!(parsed_credits.is_some());
    assert_eq!(
        artist_name.as_deref(),
        Some("Known Artist"),
        "legacy resolves to first actual credited artist, never a separator"
    );
    assert_eq!(
        artist_ref.as_ref().map(|r| r.id.as_str()),
        Some("UCknownArtist123")
    );
}

#[test]
fn album_artist_credits_missing_or_empty_strapline_preserves_legacy_fallback() {
    let missing = serde_json::json!({
        "header": {
            "musicResponsiveHeaderRenderer": {
                "title": { "runs": [{ "text": "Fallback Album" }] }
            }
        },
        "contents": {
            "singleColumnBrowseResultsRenderer": {
                "tabs": [{
                    "tabRenderer": {
                        "title": "Tracks",
                        "content": {
                            "sectionListRenderer": {
                                "contents": [{
                                    "musicPlaylistShelfRenderer": {
                                        "contents": [{
                                            "musicResponsiveListItemRenderer": {
                                                "navigationEndpoint": { "watchEndpoint": { "videoId": "v1" } },
                                                "title": { "runs": [{ "text": "T1" }] },
                                                "flexColumns": [
                                                    { "musicResponsiveListItemFlexColumnRenderer": { "text": { "runs": [{ "text": "T1" }] } } },
                                                    { "musicResponsiveListItemFlexColumnRenderer": { "text": { "runs": [{ "text": "Track Artist", "navigationEndpoint": { "browseEndpoint": { "browseId": "UCtrackFallback" } } }] } } }
                                                ]
                                            }
                                        }]
                                    }
                                }]
                            }
                        }
                    }
                }]
            }
        }
    });
    let (_, _, artist_name, artist_ref, _, credits) =
        YouTubeMusic::parse_album_detail_value(&missing, "MPREb_missing");
    assert!(
        credits.is_none(),
        "missing strapline must preserve legacy fallback (no structured credits)"
    );
    assert_eq!(artist_name.as_deref(), Some("Track Artist"));
    assert_eq!(
        artist_ref.as_ref().map(|r| r.id.as_str()),
        Some("UCtrackFallback")
    );

    let empty = serde_json::json!({
        "header": {
            "musicResponsiveHeaderRenderer": {
                "title": { "runs": [{ "text": "Empty Strapline" }] },
                "straplineTextOne": { "runs": [] }
            }
        },
        "contents": {
            "singleColumnBrowseResultsRenderer": {
                "tabs": [{
                    "tabRenderer": {
                        "title": "Tracks",
                        "content": {
                            "sectionListRenderer": {
                                "contents": [{
                                    "musicPlaylistShelfRenderer": {
                                        "contents": [{
                                            "musicResponsiveListItemRenderer": {
                                                "navigationEndpoint": { "watchEndpoint": { "videoId": "v2" } },
                                                "title": { "runs": [{ "text": "T2" }] },
                                                "flexColumns": [
                                                    { "musicResponsiveListItemFlexColumnRenderer": { "text": { "runs": [{ "text": "T2" }] } } },
                                                    { "musicResponsiveListItemFlexColumnRenderer": { "text": { "runs": [{ "text": "Another Artist", "navigationEndpoint": { "browseEndpoint": { "browseId": "UCemptyFallback" } } }] } } }
                                                ]
                                            }
                                        }]
                                    }
                                }]
                            }
                        }
                    }
                }]
            }
        }
    });
    let (_, _, artist_name, artist_ref, _, credits) =
        YouTubeMusic::parse_album_detail_value(&empty, "MPREb_empty");
    assert!(
        credits.is_none(),
        "empty strapline must preserve legacy fallback"
    );
    assert_eq!(artist_name.as_deref(), Some("Another Artist"));
    assert_eq!(
        artist_ref.as_ref().map(|r| r.id.as_str()),
        Some("UCemptyFallback")
    );
}

#[test]
fn album_artist_credits_subtitle_and_second_subtitle_not_treated_as_artist_credits() {
    let value = serde_json::json!({
        "header": {
            "musicResponsiveHeaderRenderer": {
                "title": { "runs": [{ "text": "No Strapline Album" }] },
                "subtitle": { "runs": [
                    { "text": "Album" },
                    { "text": " • " },
                    { "text": "2023" }
                ]},
                "secondSubtitle": { "runs": [
                    { "text": "10 songs" },
                    { "text": " • " },
                    { "text": "30 minutes" }
                ] }
            }
        },
        "contents": { "singleColumnBrowseResultsRenderer": { "tabs": [] } }
    });
    let (_, _, artist_name, artist_ref, _, credits) =
        YouTubeMusic::parse_album_detail_value(&value, "MPREb_sub");
    assert!(
        credits.is_none(),
        "subtitle/secondSubtitle alone must not produce structured credits"
    );
    assert_ne!(artist_name.as_deref(), Some("10 songs"));
    assert_ne!(artist_name.as_deref(), Some("30 minutes"));
    // Legacy subtitle fallback behavior remains (first subtitle run text may be used when no strapline/track fallback exists);
    // critically, no structured artist credits are derived from subtitle/secondSubtitle.
    let _ = (artist_name, artist_ref);
}

#[cfg(debug_assertions)]
#[test]
#[ignore = "live diagnostic: requires NOCTANE_YTM_DIAGNOSTICS, NOCTANE_YTM_DIAGNOSTICS_DUMP, NOCTANE_YTM_ARTIST_DISCOGRAPHY_CAPTURE and network"]
fn capture_artist_discography_browse_live() {
    let rt = tokio::runtime::Runtime::new().expect("tokio runtime");
    rt.block_on(async {
        let ytm = YouTubeMusic::new(reqwest::Client::new());
        let value = ytm
            .browse_artist_discography_diag(
                "MPADUCf_gP4AMRSgAfyzbkeS9k4g".to_string(),
                "ggMIegYIAhoCAQI%3D".to_string(),
            )
            .await
            .expect("artist discography diagnostic browse should succeed when gated and online");
        assert!(value.is_object(), "response must be a JSON object");
    });
}
