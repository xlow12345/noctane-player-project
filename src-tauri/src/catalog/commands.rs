//! Tauri commands for the online catalog.

use std::collections::HashMap;
use std::time::Instant;

use tauri::State;

use super::model::*;
use super::service::Catalog;
use crate::artwork_log;
use crate::error::{AppError, AppResult};
use crate::perf_logging::{new_op_id, PerfEntry};
use crate::player::Player;

#[tauri::command]
pub fn catalog_providers(catalog: State<'_, Catalog>) -> Vec<ProviderInfo> {
    catalog.providers()
}

/// `force` skips the cache's freshness check (used by "Try again").
#[tauri::command]
pub async fn catalog_home(
    catalog: State<'_, Catalog>,
    force: Option<bool>,
) -> AppResult<Cached<HomeFeed>> {
    let op_id = new_op_id();
    let start = Instant::now();
    if let Some(logger) = crate::perf_logging::get() {
        logger.log(PerfEntry {
            op_id: op_id.clone(),
            elapsed_ms: 0,
            provider: None,
            event: "home.request_started".to_string(),
            details: Some(format!("force={}", force.unwrap_or(false))),
        });
    }
    let result = catalog.home(force.unwrap_or(false)).await;
    if let Some(logger) = crate::perf_logging::get() {
        logger.log(PerfEntry {
            op_id,
            elapsed_ms: start.elapsed().as_millis(),
            provider: None,
            event: "home.request_completed".to_string(),
            details: Some(if result.is_ok() { "ok" } else { "error" }).map(|s| s.to_string()),
        });
    }
    result
}

#[tauri::command]
pub async fn catalog_search(
    catalog: State<'_, Catalog>,
    query: String,
) -> AppResult<Cached<SearchResults>> {
    let op_id = new_op_id();
    let start = Instant::now();
    if let Some(logger) = crate::perf_logging::get() {
        logger.log(PerfEntry {
            op_id: op_id.clone(),
            elapsed_ms: 0,
            provider: None,
            event: "search.request_started".to_string(),
            details: Some(format!("query={}", query)),
        });
    }
    let result = catalog.search(&query).await;
    if let Some(logger) = crate::perf_logging::get() {
        logger.log(PerfEntry {
            op_id,
            elapsed_ms: start.elapsed().as_millis(),
            provider: None,
            event: "search.request_completed".to_string(),
            details: Some(if result.is_ok() { "ok" } else { "error" }).map(|s| s.to_string()),
        });
    }
    result
}

/// The next page of track results; `cursors` come from the previous page.
#[tauri::command]
pub async fn catalog_search_more(
    catalog: State<'_, Catalog>,
    query: String,
    cursors: HashMap<String, String>,
) -> AppResult<TrackPage> {
    catalog.more_tracks(&query, cursors).await
}

#[tauri::command]
pub async fn catalog_artist(
    catalog: State<'_, Catalog>,
    provider: ProviderId,
    id: String,
) -> AppResult<Cached<ArtistDetail>> {
    #[cfg(debug_assertions)]
    {
        println!(
            "[F1.7-diag][catalog_artist.request] provider={:?} id={}",
            provider, id
        );
    }
    let result = catalog.artist(provider, &id).await;
    #[cfg(debug_assertions)]
    match &result {
        Ok(cached) => {
            println!(
                "[F1.7-diag][catalog_artist.result] provider={:?} id={} stale={} fetched_at={} artist_name={} image_url_present={} top_tracks_len={} albums_len={}",
                provider,
                id,
                cached.stale,
                cached.fetched_at,
                cached.data.artist.name,
                cached.data.artist.image_url.is_some(),
                cached.data.top_tracks.len(),
                cached.data.albums.len()
            );
        }
        Err(e) => {
            println!(
                "[F1.7-diag][catalog_artist.error] provider={:?} id={} err={}",
                provider,
                id,
                e.message()
            );
        }
    }
    result
}

/// More of an artist's discography, continuing from `cursor`.
#[tauri::command]
pub async fn catalog_artist_albums(
    catalog: State<'_, Catalog>,
    provider: ProviderId,
    id: String,
    cursor: Option<String>,
) -> AppResult<Page<CatalogAlbum>> {
    catalog.artist_albums(provider, &id, cursor).await
}

/// Fetches releases from a verified Singles & EPs ARTIST_DISCOGRAPHY endpoint extracted from the artist response.
/// `browse_id` and `params` must be the exact values provided by that response for `id`.
#[tauri::command]
pub async fn catalog_artist_singles_discography(
    catalog: State<'_, Catalog>,
    provider: ProviderId,
    id: String,
    artist_name: Option<String>,
    browse_id: String,
    params: String,
) -> AppResult<Vec<CatalogAlbum>> {
    catalog
        .artist_singles_discography(provider, &id, artist_name, browse_id, params)
        .await
}

#[tauri::command]
pub async fn catalog_album(
    catalog: State<'_, Catalog>,
    provider: ProviderId,
    id: String,
) -> AppResult<Cached<AlbumDetail>> {
    artwork_log::log_artwork_verbose(
        "catalog_album_cmd",
        &format!("provider={provider:?} id={id}"),
    );
    #[cfg(debug_assertions)]
    {
        println!(
            "[F1.7-diag][catalog_album.request] provider={:?} id={}",
            provider, id
        );
    }
    let result = catalog.album(provider, &id).await;
    match &result {
        Ok(cached) => {
            let album_artwork = cached.data.album.artwork_url.as_deref().unwrap_or("None");
            artwork_log::log_artwork_verbose(
                "catalog_album_cmd_done",
                &format!(
                    "id={id} album_artwork={album_artwork} track_count={}",
                    cached.data.tracks.len()
                ),
            );
            #[cfg(debug_assertions)]
            {
                println!(
                    "[F1.7-diag][catalog_album.result] provider={:?} id={} stale={} fetched_at={} album_title={} artwork_url_present={} track_count={}",
                    provider,
                    id,
                    cached.stale,
                    cached.fetched_at,
                    cached.data.album.title,
                    cached.data.album.artwork_url.is_some(),
                    cached.data.tracks.len()
                );
            }
        }
        Err(e) => {
            artwork_log::log_artwork_verbose(
                "catalog_album_cmd_error",
                &format!("id={id} error={e}"),
            );
            #[cfg(debug_assertions)]
            {
                println!(
                    "[F1.7-diag][catalog_album.error] provider={:?} id={} err={}",
                    provider,
                    id,
                    e.message()
                );
            }
        }
    }
    result
}

/// A playable URL for the browser audio engine (used only when mpv is unavailable).
/// Streams that need a credential header can't be played that way, so they are refused.
#[tauri::command]
pub async fn catalog_playback(
    catalog: State<'_, Catalog>,
    provider: ProviderId,
    id: String,
) -> AppResult<ResolvedPlayback> {
    let resolved = catalog.playback(provider, &id).await?;
    if !resolved.headers.is_empty() {
        return Err(AppError::Provider(
            "This provider's streams need the built-in audio engine (mpv), which isn't available"
                .into(),
        ));
    }
    Ok(resolved)
}

/// Prefetches a track's stream into the cache without returning it.
/// Called when the current track starts playing so the next track's stream
/// is already resolved when the user skips to it.
#[tauri::command]
pub async fn catalog_prefetch(
    catalog: State<'_, Catalog>,
    provider: ProviderId,
    id: String,
) -> AppResult<()> {
    // Resolve and cache the stream; the result is intentionally discarded
    // because the caller only wants the cache populated for a future play().
    let _ = catalog.playback(provider, &id).await?;
    Ok(())
}

/// Prefetches a YouTube Music stream URL via yt-dlp and caches it,
/// so a future play() can use the direct URL instead of making mpv
/// spawn yt-dlp internally.
#[tauri::command]
pub async fn catalog_prefetch_yt_dlp(
    player: State<'_, Player>,
    video_id: String,
    request_id: Option<String>,
    source: Option<String>,
) -> AppResult<crate::player::PrefetchDisposition> {
    let request_id_log = request_id.clone().unwrap_or_else(|| "-".to_string());
    let source_log = source.clone().unwrap_or_else(|| "unknown".to_string());
    if let Some(logger) = crate::perf_logging::get() {
        logger.log(PerfEntry {
            op_id: request_id_log.clone(),
            elapsed_ms: 0,
            provider: Some("youtubemusic".to_string()),
            event: "ytm.prefetch_command_entry".to_string(),
            details: Some(format!(
                "video_id={video_id} request_id={request_id_log} source={source_log}"
            )),
        });
    }
    let result = player.prefetch_yt_dlp(&video_id, request_id, source).await;
    if let Some(logger) = crate::perf_logging::get() {
        match &result {
            Ok(disposition) => logger.log(PerfEntry {
                op_id: request_id_log.clone(),
                elapsed_ms: 0,
                provider: Some("youtubemusic".to_string()),
                event: "ytm.prefetch_command_completed".to_string(),
                details: Some(format!(
                    "video_id={video_id} request_id={request_id_log} source={source_log} disposition={disposition:?}"
                )),
            }),
            Err(e) => logger.log(PerfEntry {
                op_id: request_id_log.clone(),
                elapsed_ms: 0,
                provider: Some("youtubemusic".to_string()),
                event: "ytm.prefetch_command_failed".to_string(),
                details: Some(format!(
                    "video_id={video_id} request_id={request_id_log} source={source_log} error={e}"
                )),
            }),
        }
    }
    result
}

/// Gets related/watch-next tracks from YouTube Music for a given video ID.
#[tauri::command]
pub async fn catalog_watch_next(
    catalog: State<'_, Catalog>,
    provider: ProviderId,
    id: String,
) -> AppResult<Vec<CatalogTrack>> {
    let op_id = new_op_id();
    let start = Instant::now();
    if let Some(logger) = crate::perf_logging::get() {
        logger.log(PerfEntry {
            op_id: op_id.clone(),
            elapsed_ms: 0,
            provider: Some(format!("{:?}", provider)),
            event: "recommend.watchnext_request".to_string(),
            details: Some(format!("video_id={}", id)),
        });
    }
    let result = catalog.watch_next(provider, &id).await;
    match &result {
        Ok(tracks) => {
            if let Some(logger) = crate::perf_logging::get() {
                logger.log(PerfEntry {
                    op_id: op_id.clone(),
                    elapsed_ms: start.elapsed().as_millis(),
                    provider: Some(format!("{:?}", provider)),
                    event: "recommend.watchnext_response".to_string(),
                    details: Some(format!(
                        "video_id={} status=ok http_status=200 raw_count={} parsed_count={} titles={}",
                        id,
                        tracks.len(),
                        tracks.len(),
                        tracks.iter().take(10).map(|t| t.title.as_str()).collect::<Vec<_>>().join(", ")
                    )),
                });
            }
        }
        Err(e) => {
            if let Some(logger) = crate::perf_logging::get() {
                logger.log(PerfEntry {
                    op_id: op_id.clone(),
                    elapsed_ms: start.elapsed().as_millis(),
                    provider: Some(format!("{:?}", provider)),
                    event: "recommend.watchnext_response".to_string(),
                    details: Some(format!(
                        "video_id={} status=error error={}",
                        id,
                        e.message()
                    )),
                });
            }
        }
    }
    result
}

/// Saves credentials, verifies them against the provider and rolls back if rejected.
#[tauri::command]
pub async fn catalog_configure_provider(
    catalog: State<'_, Catalog>,
    provider: ProviderId,
    values: HashMap<String, String>,
) -> AppResult<()> {
    catalog.configure_provider(provider, values).await
}

#[tauri::command]
pub fn catalog_clear_credentials(
    catalog: State<'_, Catalog>,
    provider: ProviderId,
) -> AppResult<()> {
    catalog.clear_credentials(provider)
}

#[tauri::command]
pub fn catalog_set_enabled(
    catalog: State<'_, Catalog>,
    provider: ProviderId,
    enabled: bool,
) -> AppResult<()> {
    catalog.set_enabled(provider, enabled)
}

/// The user's confirmation that a provider's terms are satisfied (e.g. SoundCloud's written approval).
#[tauri::command]
pub fn catalog_set_approved(
    catalog: State<'_, Catalog>,
    provider: ProviderId,
    approved: bool,
) -> AppResult<()> {
    catalog.set_approved(provider, approved)
}

/// Makes a real request to the provider and records the result ("Test connection").
#[tauri::command]
pub async fn catalog_check_provider(
    catalog: State<'_, Catalog>,
    provider: ProviderId,
) -> AppResult<()> {
    catalog.check_provider(provider).await
}

/// Reports a finished play to providers that require it (MassiveMusic). A no-op elsewhere.
#[tauri::command]
pub async fn catalog_report_play(
    catalog: State<'_, Catalog>,
    provider: ProviderId,
    track_id: String,
    release_id: Option<String>,
    seconds_played: u32,
    end_reason: String,
) -> AppResult<()> {
    catalog
        .report_play(
            provider,
            &track_id,
            release_id.as_deref().unwrap_or(""),
            seconds_played,
            &end_reason,
        )
        .await
}

/// Sets a key-value application setting in provider_settings.
#[tauri::command]
pub fn catalog_set_provider_setting(
    catalog: State<'_, Catalog>,
    key: String,
    value: String,
) -> AppResult<()> {
    catalog.set_provider_setting(&key, &value)
}

/// Reads a key-value application setting from provider_settings.
#[tauri::command]
pub fn catalog_get_provider_setting(
    catalog: State<'_, Catalog>,
    key: String,
) -> AppResult<Option<String>> {
    catalog.get_provider_setting(&key)
}

/// Temporary debug-only diagnostic: capture raw YTM ARTIST_DISCOGRAPHY browse response.
/// Unavailable unless debug build + NOCTANE_YTM_DIAGNOSTICS +
/// NOCTANE_YTM_ARTIST_DISCOGRAPHY_CAPTURE are active. No secrets logged.
#[cfg(debug_assertions)]
#[tauri::command]
pub async fn catalog_diag_ytm_artist_discography(
    browse_id: String,
    params: String,
) -> AppResult<serde_json::Value> {
    let client = crate::catalog::http::build_client();
    let ytm = super::youtubemusic::YouTubeMusic::new(client);
    ytm.browse_artist_discography_diag(browse_id, params).await
}
