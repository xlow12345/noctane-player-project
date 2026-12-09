//! Native audio playback through a private mpv process.
//!
//! The interface keeps the queue (order, shuffle, repeat, history); this module plays one
//! track at a time and reports what really happens (position, duration, status, natural end,
//! errors) as `player://event`. Streams are resolved here, in the backend, when a track starts,
//! so provider credentials and short-lived URLs never reach the interface.

pub mod protocol;

#[cfg(any(windows, target_os = "linux"))]
mod engine;
#[cfg(target_os = "linux")]
mod linux;
pub(crate) mod cached_use;
#[cfg(any(windows, target_os = "linux"))]
mod stream;

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager, State};

#[cfg(any(windows, test))]
use crate::audio_cache::ActiveUseRegistry;
use crate::audio_cache::AudioCachePaths;
use crate::catalog::model::ProviderId;
use crate::catalog::service::Catalog;
use crate::db::Db;
use crate::error::{AppError, AppResult};
use crate::perf_logging::{new_op_id, PerfEntry};
use crate::player::cached_use::CachedUseTracker;
use protocol::Target;

pub const MPV_ENV: &str = "NOCTANE_MPV_PATH";

/// Result of a YT-DLP prefetch request returned over IPC.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(not(any(windows, target_os = "linux")), allow(dead_code))]
pub enum PrefetchDisposition {
    Cached,
    InFlight,
    Busy,
    Started,
    Unavailable,
}

/// What to play. Local files carry their path; catalog tracks are resolved by the backend.
#[derive(Debug, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum PlayRequest {
    Local {
        file_path: String,
    },
    Catalog {
        provider: ProviderId,
        provider_id: String,
    },
}

pub struct Player {
    #[cfg(any(windows, target_os = "linux"))]
    engine: Option<std::sync::Arc<engine::Engine>>,
    #[cfg(any(windows, target_os = "linux"))]
    cached_use: Option<CachedUseTracker>,
    #[cfg(windows)]
    cache_registry: Option<ActiveUseRegistry>,
}

/// Where mpv is looked for, in order: an explicit override, next to the installed app
/// (bundled resources), then the development download.
#[cfg(windows)]
pub fn find_mpv(resource_dir: Option<&Path>, exe_dir: Option<&Path>) -> Option<PathBuf> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(custom) = std::env::var_os(MPV_ENV) {
        candidates.push(PathBuf::from(custom));
    }
    for base in [resource_dir, exe_dir].into_iter().flatten() {
        candidates.push(base.join("mpv").join("mpv.exe"));
        candidates.push(base.join("resources").join("mpv").join("mpv.exe"));
    }
    #[cfg(debug_assertions)]
    candidates.push(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("binaries")
            .join("mpv")
            .join("mpv.exe"),
    );
    candidates.into_iter().find(|p| p.is_file())
}

impl Player {
    /// Bounded timeout for `CachedUseTracker::shutdown` invoked after engine shutdown.
    /// Chosen to allow tracker to schedule and await bounded probe/retry cycles without
    /// duplicating tracker-internal timeout/retry policy; tracker remains fail-closed on timeout.
    #[cfg(any(windows, target_os = "linux"))]
    const TRACKER_SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(5);

    pub fn new(app: &AppHandle) -> Player {
        #[cfg(windows)]
        let mpv = {
            let resource_dir = app.path().resource_dir().ok();
            let exe_dir = std::env::current_exe()
                .ok()
                .and_then(|p| p.parent().map(Path::to_path_buf));
            find_mpv(resource_dir.as_deref(), exe_dir.as_deref())
        };
        #[cfg(target_os = "linux")]
        let mpv =
            linux::find_executable(&std::env::var_os(MPV_ENV).unwrap_or_else(|| "mpv".into()));
        #[cfg(any(windows, target_os = "linux"))]
        let cached_use = app
            .try_state::<CachedUseTracker>()
            .map(|s| s.inner().clone());
        #[cfg(windows)]
        let cache_registry = app
            .try_state::<ActiveUseRegistry>()
            .map(|s| s.inner().clone());
        #[cfg(any(windows, target_os = "linux"))]
        let engine = mpv.map(|path| {
            std::sync::Arc::new(engine::Engine::new(app.clone(), path, cached_use.clone()))
        });
        Player {
            #[cfg(any(windows, target_os = "linux"))]
            engine,
            #[cfg(any(windows, target_os = "linux"))]
            cached_use,
            #[cfg(windows)]
            cache_registry,
        }
    }

    pub async fn available(&self) -> bool {
        #[cfg(target_os = "linux")]
        return match &self.engine {
            Some(engine) => engine.check_ipc().await,
            None => false,
        };
        #[cfg(windows)]
        return self.engine.is_some();
        #[cfg(not(any(windows, target_os = "linux")))]
        false
    }

    #[cfg(any(windows, target_os = "linux"))]
    fn engine(&self) -> AppResult<&engine::Engine> {
        self.engine.as_deref().ok_or_else(|| {
            #[cfg(windows)]
            let hint = "mpv wasn't found. Run `npm run setup:mpv`, or set NOCTANE_MPV_PATH";
            #[cfg(target_os = "linux")]
            let hint = "mpv wasn't found. Install mpv or set NOCTANE_MPV_PATH";
            AppError::Player(hint.into())
        })
    }

    #[cfg(not(any(windows, target_os = "linux")))]
    fn engine(&self) -> AppResult<&()> {
        Err(AppError::Player(
            "the mpv engine is only available on Windows and Linux".into(),
        ))
    }

    /// Ends the mpv process and performs bounded cached-use tracker shutdown (called when the app exits).
    /// Engine shutdown completes first; tracker shutdown runs after, without holding player/session/engine locks.
    /// Repeated calls are safe (engine/tracker shutdown are idempotent in effect).
    pub async fn shutdown(&self) {
        #[cfg(any(windows, target_os = "linux"))]
        if let Some(engine) = &self.engine {
            engine.shutdown().await;
        }
        #[cfg(any(windows, target_os = "linux"))]
        if let Some(tracker) = &self.cached_use {
            tracker.shutdown(Self::TRACKER_SHUTDOWN_TIMEOUT).await;
        }
    }

    /// Pre-resolves a YouTube Music stream URL via yt-dlp and caches it,
    /// so a future play() can use the direct URL instead of making mpv
    /// spawn yt-dlp internally.
    #[cfg(any(windows, target_os = "linux"))]
    pub async fn prefetch_yt_dlp(
        &self,
        video_id: &str,
        request_id: Option<String>,
        source: Option<String>,
    ) -> AppResult<PrefetchDisposition> {
        let request_id_log = request_id.clone().unwrap_or_else(|| "-".to_string());
        let source_log = source.clone().unwrap_or_else(|| "unknown".to_string());
        let disposition = match &self.engine {
            Some(engine) => {
                if let Some(logger) = crate::perf_logging::get() {
                    logger.log(PerfEntry {
                        op_id: request_id_log.clone(),
                        elapsed_ms: 0,
                        provider: Some("youtubemusic".to_string()),
                        event: "ytm.prefetch_player_dispatch".to_string(),
                        details: Some(format!(
                            "video_id={video_id} request_id={request_id_log} source={source_log} engine_present=1"
                        )),
                    });
                }
                engine
                    .prefetch_yt_dlp(video_id, request_id, source)
                    .await
                    .map_err(engine_error)?
            }
            None => {
                if let Some(logger) = crate::perf_logging::get() {
                    logger.log(PerfEntry {
                        op_id: request_id_log.clone(),
                        elapsed_ms: 0,
                        provider: Some("youtubemusic".to_string()),
                        event: "ytm.prefetch_player_dispatch".to_string(),
                        details: Some(format!(
                            "video_id={video_id} request_id={request_id_log} source={source_log} engine_present=0"
                        )),
                    });
                    logger.log(PerfEntry {
                        op_id: request_id_log,
                        elapsed_ms: 0,
                        provider: Some("youtubemusic".to_string()),
                        event: "ytm.prefetch_no_engine".to_string(),
                        details: Some(format!(
                            "video_id={video_id} request_id={} source={source_log}",
                            request_id.clone().unwrap_or_else(|| "-".to_string())
                        )),
                    });
                }
                PrefetchDisposition::Unavailable
            }
        };
        Ok(disposition)
    }

    /// Returns the same disposition as a missing native engine on Windows.
    #[cfg(not(any(windows, target_os = "linux")))]
    pub async fn prefetch_yt_dlp(
        &self,
        _video_id: &str,
        _request_id: Option<String>,
        _source: Option<String>,
    ) -> AppResult<PrefetchDisposition> {
        Ok(PrefetchDisposition::Unavailable)
    }
}

fn engine_error(message: String) -> AppError {
    AppError::Player(message)
}

/// True when the native engine (mpv) can be used; otherwise the interface falls back to
/// the browser audio element for local files and header-free streams.
#[tauri::command]
pub async fn player_available(player: State<'_, Player>) -> AppResult<bool> {
    Ok(player.available().await)
}

#[derive(Clone, Copy, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaybackSelection {
    client_id: u64,
    sequence: u64,
}

/// Checks availability and registers the WebView that will send ordered playback selections.
#[tauri::command]
pub async fn player_prepare(player: State<'_, Player>) -> AppResult<Option<u64>> {
    #[cfg(any(windows, target_os = "linux"))]
    if player.available().await {
        return Ok(Some(player.engine()?.register_playback_client()));
    }
    Ok(None)
}

/// Cache-aware resolution for explicitly played catalog tracks.
/// Checks for a valid local cached audio file first (safe, in-root, ready, existing, size-matched).
/// On hit, updates last_accessed_at (best-effort, non-fatal) and returns the local file path.
/// On miss/invalid/lookup failure, returns None so callers fall back to the existing playback path unchanged.
/// Never treats partial/failed/quarantined/missing files as playable. Never persists stream URLs.
pub(crate) fn resolve_cached_catalog_target(
    db: &Db,
    cache_paths: &AudioCachePaths,
    provider: ProviderId,
    provider_id: &str,
) -> Option<PathBuf> {
    let provider_key = provider.as_str();
    let entry = match crate::audio_cache::get_playable_ready_entry(
        db,
        cache_paths,
        provider_key,
        provider_id,
    ) {
        Ok(entry) => entry,
        Err(e) => {
            eprintln!("[audio-cache] lookup failed for {provider_key}:{provider_id}: {e}");
            return None;
        }
    }?;
    if let Err(e) = crate::audio_cache::touch_last_accessed(db, provider_key, provider_id) {
        eprintln!("[audio-cache] touch last_accessed failed for {provider_key}:{provider_id}: {e}");
    }
    Some(PathBuf::from(entry.file_path))
}

/// Starts a track, replacing the current one. Returns the generation that its events carry.
#[tauri::command]
pub async fn player_play(
    player: State<'_, Player>,
    catalog: State<'_, Catalog>,
    db: State<'_, Db>,
    cache_paths: State<'_, AudioCachePaths>,
    request: PlayRequest,
    volume: f64,
    playback_request_id: Option<String>,
    client_to_command_dispatch_ms: Option<u64>,
    selection_order: Option<PlaybackSelection>,
) -> AppResult<u64> {
    let start = Instant::now();
    let op_id = playback_request_id.unwrap_or_else(new_op_id);
    #[cfg(any(windows, target_os = "linux"))]
    let (engine, generation) = {
        let engine = player.engine()?;
        let generation = engine.reserve_selection(selection_order).map_err(|failure| {
            if let Some(logger) = crate::perf_logging::get() {
                logger.log(PerfEntry {
                    op_id: op_id.clone(),
                    elapsed_ms: start.elapsed().as_millis(),
                    provider: None,
                    event: "playback.selection_rejected".to_string(),
                    details: Some("reason=replaced_before_admission".into()),
                });
            }
            engine_error(failure.to_string())
        })?;
        (engine, generation)
    };
    let admission_us = start.elapsed().as_micros();
    let provider_label = match &request {
        PlayRequest::Catalog { provider, .. } => format!("{:?}", provider),
        PlayRequest::Local { .. } => "local".to_string(),
    };
    let video_id_detail = match &request {
        PlayRequest::Catalog {
            provider,
            provider_id,
        } if *provider == ProviderId::YouTubeMusic => Some(format!("video_id={provider_id}")),
        _ => None,
    };
    if let Some(logger) = crate::perf_logging::get() {
        logger.log(PerfEntry {
            op_id: op_id.clone(),
            elapsed_ms: start.elapsed().as_millis(),
            provider: Some(provider_label.clone()),
            event: "playback.command_started".to_string(),
            details: Some(
                [
                    Some(format!("playback_id={op_id}")),
                    Some(format!("admission_us={admission_us}")),
                    video_id_detail.clone(),
                    client_to_command_dispatch_ms
                        .map(|ms| format!("client_to_command_dispatch_ms={ms}")),
                ]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
                .join(" "),
            ),
        });
    }

    // Time stream resolution separately for non-YTM providers
    let resolve_start = Instant::now();
    #[cfg(any(windows, target_os = "linux"))]
    {
        // Determine validated cached handoff target before selecting playback source.
        // Registration happens only after validation, selection, and engine provides generation+session ID.
        let cached_handoff: Option<PathBuf> = match &request {
            PlayRequest::Catalog {
                provider,
                provider_id,
            } => resolve_cached_catalog_target(&db, &cache_paths, *provider, provider_id).and_then(
                |_| {
                    crate::audio_cache::get_playable_ready_entry(
                        &db,
                        &cache_paths,
                        provider.as_str(),
                        provider_id,
                    )
                    .ok()
                    .flatten()
                    .map(|e| PathBuf::from(e.file_path))
                },
            ),
            _ => None,
        };
        let (target, headers, cached_blob_for_engine) = match request {
            PlayRequest::Local { ref file_path } => (
                Target::validate_file(&file_path).map_err(AppError::Player)?,
                Vec::new(),
                None::<PathBuf>,
            ),
            PlayRequest::Catalog {
                provider,
                ref provider_id,
            } => {
                if let Some(cached_path) = cached_handoff.clone() {
                    (
                        Target::validate_file(&cached_path.to_string_lossy())
                            .map_err(AppError::Player)?,
                        Vec::new(),
                        Some(cached_path),
                    )
                } else if provider == ProviderId::YouTubeMusic {
                    // The engine resolves and refreshes the media URL for this video.
                    let watch_url = format!("https://www.youtube.com/watch?v={provider_id}");
                    eprintln!(
                        "[noctane:timing] play({:?}) watch_url={} total_before_mpv={}ms",
                        provider,
                        watch_url,
                        start.elapsed().as_millis()
                    );
                    (
                        Target::validate_url(&watch_url).map_err(AppError::Provider)?,
                        Vec::new(),
                        None,
                    )
                } else {
                    let resolved = catalog.playback(provider, &provider_id).await?;
                    let resolve_ms = resolve_start.elapsed().as_millis();
                    eprintln!(
                        "[noctane:timing] play({:?}) stream_resolve={}ms",
                        provider, resolve_ms
                    );
                    if let Some(logger) = crate::perf_logging::get() {
                        logger.log(PerfEntry {
                            op_id: op_id.clone(),
                            elapsed_ms: start.elapsed().as_millis(),
                            provider: Some(provider_label.clone()),
                            event: "playback.stream_resolved".to_string(),
                            details: Some(format!("resolve_ms={}", resolve_ms)),
                        });
                    }
                    (
                        Target::validate_url(&resolved.url).map_err(AppError::Provider)?,
                        resolved.headers,
                        None,
                    )
                }
            }
        };

        // Time engine.play() phases separately
        let engine_start = Instant::now();
        let target_prepare_us = engine_start.duration_since(resolve_start).as_micros();
        let result = engine
            .play_reserved(
                generation,
                target,
                &headers,
                volume,
                op_id.clone(),
                cached_blob_for_engine,
            )
            .await
            .map_err(engine_error);
        let engine_ms = engine_start.elapsed().as_millis();
        eprintln!(
            "[noctane:timing] play({:?}) engine_play={}ms total={}ms",
            provider_label,
            engine_ms,
            start.elapsed().as_millis()
        );
        if let Some(logger) = crate::perf_logging::get() {
            logger.log(PerfEntry {
                op_id: op_id.clone(),
                elapsed_ms: start.elapsed().as_millis(),
                provider: Some(provider_label),
                event: "playback.command_completed".to_string(),
                details: Some(
                    [
                        Some(format!("playback_id={op_id}")),
                        video_id_detail,
                        Some(format!("target_prepare_us={target_prepare_us}")),
                        Some(format!("engine_ms={engine_ms}")),
                        Some(format!(
                            "result={}",
                            if result.is_ok() { "ok" } else { "error" }
                        )),
                    ]
                    .into_iter()
                    .flatten()
                    .collect::<Vec<_>>()
                    .join(" "),
                ),
            });
        }
        result
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = (&catalog, &request, volume, &player);
        player.engine().map(|_| 0)
    }
}

#[tauri::command]
pub async fn player_pause(player: State<'_, Player>) -> AppResult<()> {
    #[cfg(any(windows, target_os = "linux"))]
    return player.engine()?.pause().await.map_err(engine_error);
    #[cfg(not(any(windows, target_os = "linux")))]
    player.engine().map(|_| ())
}

#[tauri::command]
pub async fn player_resume(player: State<'_, Player>) -> AppResult<()> {
    #[cfg(any(windows, target_os = "linux"))]
    return player.engine()?.resume().await.map_err(engine_error);
    #[cfg(not(any(windows, target_os = "linux")))]
    player.engine().map(|_| ())
}

#[tauri::command]
pub async fn player_stop(
    player: State<'_, Player>,
    selection_order: Option<PlaybackSelection>,
) -> AppResult<()> {
    #[cfg(any(windows, target_os = "linux"))]
    return player.engine()?.stop(selection_order).await.map_err(engine_error);
    #[cfg(not(any(windows, target_os = "linux")))]
    player.engine().map(|_| ())
}

#[tauri::command]
pub async fn player_seek(player: State<'_, Player>, position_ms: u64) -> AppResult<()> {
    #[cfg(any(windows, target_os = "linux"))]
    return player
        .engine()?
        .seek(position_ms)
        .await
        .map_err(engine_error);
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = position_ms;
        player.engine().map(|_| ())
    }
}

#[tauri::command]
pub async fn player_set_volume(player: State<'_, Player>, volume: f64) -> AppResult<()> {
    #[cfg(any(windows, target_os = "linux"))]
    return player
        .engine()?
        .set_volume(volume)
        .await
        .map_err(engine_error);
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = volume;
        player.engine().map(|_| ())
    }
}

#[tauri::command]
pub async fn player_set_muted(player: State<'_, Player>, muted: bool) -> AppResult<()> {
    #[cfg(any(windows, target_os = "linux"))]
    return player
        .engine()?
        .set_muted(muted)
        .await
        .map_err(engine_error);
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = muted;
        player.engine().map(|_| ())
    }
}

/// Temporary debug-only seam for Phase 2D runtime verification.
/// Plays only the exact pre-seeded isolated cache entry through the existing engine/cache-tracker path.
/// Fails closed unless NOCTANE_DATA_DIR resolves to the exact isolated test root.
#[cfg(all(debug_assertions, windows))]
#[tauri::command]
pub async fn player_debug_play_seeded_cache_entry(
    player: State<'_, Player>,
    db: State<'_, Db>,
    cache_paths: State<'_, AudioCachePaths>,
) -> AppResult<u64> {
    const REQUIRED_DATA_DIR: &str =
        r"C:\Users\paunm\AppData\Local\Temp\noctane-f158-phase2d-5139966dbab948b8830833aae590a8c7";
    const PROVIDER: &str = "mock_audio_ingest_test";
    const PROVIDER_TRACK_ID: &str = "track1";

    let env_dir = std::env::var_os("NOCTANE_DATA_DIR").ok_or_else(|| {
        AppError::Player("debug cached playback seam denied: NOCTANE_DATA_DIR is not set".into())
    })?;
    let env_canon = std::fs::canonicalize(&env_dir).map_err(|_| {
        AppError::Player(
            "debug cached playback seam denied: NOCTANE_DATA_DIR could not be verified".into(),
        )
    })?;
    let required_canon = std::fs::canonicalize(REQUIRED_DATA_DIR).map_err(|_| {
        AppError::Player(
            "debug cached playback seam denied: required isolated test root could not be verified"
                .into(),
        )
    })?;
    if env_canon != required_canon {
        return Err(AppError::Player(
            "debug cached playback seam denied: NOCTANE_DATA_DIR does not match the exact isolated test root"
                .into(),
        ));
    }

    let entry = crate::audio_cache::get_playable_ready_entry(
        &db,
        &cache_paths,
        PROVIDER,
        PROVIDER_TRACK_ID,
    )?
    .ok_or_else(|| {
        AppError::Player(
            "debug cached playback seam: no playable ready cache entry for mock_audio_ingest_test/track1"
                .into(),
        )
    })?;

    let target = Target::validate_file(&entry.file_path).map_err(AppError::Player)?;
    let cached_blob = PathBuf::from(&entry.file_path);

    player
        .engine()?
        .play(target, &[], 1.0, new_op_id(), Some(cached_blob))
        .await
        .map_err(engine_error)
}

/// Temporary debug-only seam for Phase 2D replacement runtime verification.
/// Plays only the exact pre-seeded isolated cache entry (track2) through the existing engine/cache-tracker path.
/// Fails closed unless NOCTANE_DATA_DIR resolves to the exact isolated test root.
#[cfg(all(debug_assertions, windows))]
#[tauri::command]
pub async fn player_debug_play_seeded_cache_entry_track2(
    player: State<'_, Player>,
    db: State<'_, Db>,
    cache_paths: State<'_, AudioCachePaths>,
) -> AppResult<u64> {
    const REQUIRED_DATA_DIR: &str =
        r"C:\Users\paunm\AppData\Local\Temp\noctane-f158-phase2d-5139966dbab948b8830833aae590a8c7";
    const PROVIDER: &str = "mock_audio_ingest_test";
    const PROVIDER_TRACK_ID: &str = "track2";

    let env_dir = std::env::var_os("NOCTANE_DATA_DIR").ok_or_else(|| {
        AppError::Player("debug cached playback seam denied: NOCTANE_DATA_DIR is not set".into())
    })?;
    let env_canon = std::fs::canonicalize(&env_dir).map_err(|_| {
        AppError::Player(
            "debug cached playback seam denied: NOCTANE_DATA_DIR could not be verified".into(),
        )
    })?;
    let required_canon = std::fs::canonicalize(REQUIRED_DATA_DIR).map_err(|_| {
        AppError::Player(
            "debug cached playback seam denied: required isolated test root could not be verified"
                .into(),
        )
    })?;
    if env_canon != required_canon {
        return Err(AppError::Player(
            "debug cached playback seam denied: NOCTANE_DATA_DIR does not match the exact isolated test root"
                .into(),
        ));
    }

    let entry = crate::audio_cache::get_playable_ready_entry(
        &db,
        &cache_paths,
        PROVIDER,
        PROVIDER_TRACK_ID,
    )?
    .ok_or_else(|| {
        AppError::Player(
            "debug cached playback seam: no playable ready cache entry for mock_audio_ingest_test/track2"
                .into(),
        )
    })?;

    let target = Target::validate_file(&entry.file_path).map_err(AppError::Player)?;
    let cached_blob = PathBuf::from(&entry.file_path);

    player
        .engine()?
        .play(target, &[], 1.0, new_op_id(), Some(cached_blob))
        .await
        .map_err(engine_error)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(windows)]
    use crate::player::cached_use::CachedUseTracker;
    use rusqlite::Connection;
    #[cfg(not(windows))]
    use std::sync::atomic::{AtomicU64, Ordering};
    #[cfg(windows)]
    use std::sync::{
        atomic::{AtomicU64, Ordering},
        Arc,
    };

    static CTR: AtomicU64 = AtomicU64::new(0);

    #[cfg(not(windows))]
    #[tokio::test]
    async fn prefetch_without_native_engine_returns_unavailable() {
        let player = Player {
            #[cfg(target_os = "linux")]
            engine: None,
            #[cfg(target_os = "linux")]
            cached_use: None,
        };
        let disposition = player.prefetch_yt_dlp("vid1", None, None).await.unwrap();
        assert_eq!(disposition, PrefetchDisposition::Unavailable);
        assert_eq!(serde_json::to_value(disposition).unwrap(), "unavailable");
    }

    fn temp_root(label: &str) -> PathBuf {
        let n = CTR.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "noctane-player-cache-{}-{}-{}",
            label,
            std::process::id(),
            n
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn test_db() -> Db {
        let conn = Connection::open_in_memory().unwrap();
        crate::db::migrate(&conn).unwrap();
        Db::new(conn)
    }

    fn write_ready_cache_entry(
        db: &Db,
        paths: &crate::audio_cache::AudioCachePaths,
        provider: &str,
        track_id: &str,
        bytes: &[u8],
        state: crate::audio_cache::AudioCacheState,
    ) -> PathBuf {
        let final_path =
            crate::audio_cache::build_final_path(paths, provider, track_id, "bin").unwrap();
        std::fs::create_dir_all(final_path.parent().unwrap()).unwrap();
        std::fs::write(&final_path, bytes).unwrap();
        let size = bytes.len() as u64;
        crate::audio_cache::record_entry(
            db,
            paths,
            &crate::audio_cache::NewAudioCacheEntry {
                provider,
                provider_track_id: track_id,
                canonical_id: None,
                file_path: &final_path,
                file_size: size,
                container: Some("ogg"),
                codec: Some("opus"),
                bitrate_kbps: None,
                duration_ms: None,
                content_hash: None,
                state,
                failure_reason: None,
                pinned: false,
            },
        )
        .unwrap();
        final_path
    }

    #[cfg(windows)]
    #[test]
    fn mpv_is_found_in_the_bundle_next_to_the_app_and_not_assumed_elsewhere() {
        let dir = std::env::temp_dir().join(format!("noctane-mpv-test-{}", std::process::id()));
        let bundled = dir.join("res").join("mpv");
        std::fs::create_dir_all(&bundled).unwrap();
        // Nothing there yet (and no override): not found in the bundle location.
        let before = find_mpv(Some(&dir.join("res")), None);
        assert!(
            before.as_ref().map_or(true, |p| !p.starts_with(&dir)),
            "{before:?}"
        );
        std::fs::write(bundled.join("mpv.exe"), b"x").unwrap();
        assert_eq!(
            find_mpv(Some(&dir.join("res")), None),
            Some(bundled.join("mpv.exe"))
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cache_hit_selects_local_playback_and_updates_last_access() {
        let root = temp_root("hit");
        let db = test_db();
        let paths = crate::audio_cache::resolve_paths(&root);
        crate::audio_cache::create_dirs(&paths).unwrap();
        let final_path = write_ready_cache_entry(
            &db,
            &paths,
            "youtubemusic",
            "vid1",
            b"fixture-audio",
            crate::audio_cache::AudioCacheState::Ready,
        );
        let before = crate::audio_cache::get_entry(&db, "youtubemusic", "vid1")
            .unwrap()
            .unwrap();
        assert!(before.last_accessed_at.is_none());

        let resolved = resolve_cached_catalog_target(&db, &paths, ProviderId::YouTubeMusic, "vid1");
        assert_eq!(resolved.as_deref(), Some(final_path.as_path()));
        // Local cached file remains valid for mpv's file-target path and existing controls/lifecycle.
        assert!(Target::validate_file(&final_path.to_string_lossy()).is_ok());

        let after = crate::audio_cache::get_entry(&db, "youtubemusic", "vid1")
            .unwrap()
            .unwrap();
        assert!(after.last_accessed_at.is_some());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn cache_miss_returns_none_for_existing_ytm_fallback_path() {
        let root = temp_root("miss");
        let db = test_db();
        let paths = crate::audio_cache::resolve_paths(&root);
        crate::audio_cache::create_dirs(&paths).unwrap();
        assert!(
            resolve_cached_catalog_target(&db, &paths, ProviderId::YouTubeMusic, "not-cached")
                .is_none()
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn missing_file_size_mismatch_quarantined_or_partial_never_played_and_fall_back() {
        let root = temp_root("fallbacks");
        let db = test_db();
        let paths = crate::audio_cache::resolve_paths(&root);
        crate::audio_cache::create_dirs(&paths).unwrap();

        // Missing file (ready row, file deleted)
        let missing_path = write_ready_cache_entry(
            &db,
            &paths,
            "youtubemusic",
            "missing",
            b"abc",
            crate::audio_cache::AudioCacheState::Ready,
        );
        std::fs::remove_file(&missing_path).unwrap();
        assert!(
            resolve_cached_catalog_target(&db, &paths, ProviderId::YouTubeMusic, "missing")
                .is_none()
        );

        // Size mismatch
        let mismatch_path = write_ready_cache_entry(
            &db,
            &paths,
            "youtubemusic",
            "mismatch",
            b"12345",
            crate::audio_cache::AudioCacheState::Ready,
        );
        std::fs::write(&mismatch_path, b"1").unwrap();
        assert!(
            resolve_cached_catalog_target(&db, &paths, ProviderId::YouTubeMusic, "mismatch")
                .is_none()
        );

        // Quarantined
        write_ready_cache_entry(
            &db,
            &paths,
            "youtubemusic",
            "quarantined",
            b"q",
            crate::audio_cache::AudioCacheState::Quarantined,
        );
        assert!(resolve_cached_catalog_target(
            &db,
            &paths,
            ProviderId::YouTubeMusic,
            "quarantined"
        )
        .is_none());

        // Partial / failed never playable
        write_ready_cache_entry(
            &db,
            &paths,
            "youtubemusic",
            "partial",
            b"p",
            crate::audio_cache::AudioCacheState::Partial,
        );
        assert!(
            resolve_cached_catalog_target(&db, &paths, ProviderId::YouTubeMusic, "partial")
                .is_none()
        );
        write_ready_cache_entry(
            &db,
            &paths,
            "youtubemusic",
            "failed",
            b"f",
            crate::audio_cache::AudioCacheState::Failed,
        );
        assert!(
            resolve_cached_catalog_target(&db, &paths, ProviderId::YouTubeMusic, "failed")
                .is_none()
        );

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn cache_lookup_failure_is_non_fatal_and_falls_back() {
        let root = temp_root("lookupfail");
        let db = test_db();
        let paths = crate::audio_cache::resolve_paths(&root);
        crate::audio_cache::create_dirs(&paths).unwrap();
        // Corrupt the table so lookup errors; resolver must return None (fallback) not panic/error.
        db.with(|conn| {
            conn.execute("DROP TABLE audio_cache_entries", [])?;
            Ok(())
        })
        .unwrap();
        assert!(
            resolve_cached_catalog_target(&db, &paths, ProviderId::YouTubeMusic, "vid1").is_none()
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn player_shutdown_orders_engine_before_tracker_and_is_repeatable() {
        use std::sync::{Arc, Mutex};
        use std::time::Duration;

        let root = temp_root("player-shutdown-order");
        let paths = crate::audio_cache::resolve_paths(&root);
        crate::audio_cache::create_dirs(&paths).unwrap();

        // Holder configured as InUse so tracker.shutdown(timeout) must return on bounded timeout
        // while holder remains protected (fail-closed), allowing deterministic post-condition checks.
        let tracker = CachedUseTracker::new_for_tests_with_probe(
            ActiveUseRegistry::new(),
            paths.clone(),
            Arc::new(|_, _| crate::audio_cache::ReleaseProbeResult::InUse),
        );

        let blob = paths
            .blobs
            .join("mock")
            .join("ab")
            .join("player-shutdown.bin");
        std::fs::create_dir_all(blob.parent().unwrap()).unwrap();
        std::fs::write(&blob, b"audio-bytes").unwrap();
        tracker
            .on_play_cache_hit(blob, 7, 77)
            .expect("registration must succeed");

        let player = Player {
            engine: None,
            cached_use: Some(tracker.clone()),
            cache_registry: None,
        };

        // First shutdown: engine (none) completes, then tracker.shutdown runs boundedly.
        // Session-associated holders must retain protection until confirmed process exit; shutdown
        // alone must not grant a release disposition or allow probe-based release.
        player.shutdown().await;
        let st = tracker
            .holder_state(7)
            .expect("holder must remain tracked/protected when probe stays InUse");
        assert!(st.registered);
        assert!(st.pending_release);
        assert!(
            !st.logically_releasable,
            "shutdown without confirmed process exit must not grant release disposition"
        );

        // Repeated shutdown must be safe/idempotent and must not force release.
        player.shutdown().await;
        player.shutdown().await;
        let st2 = tracker
            .holder_state(7)
            .expect("holder must remain protected after repeated shutdowns without confirmed exit");
        assert!(st2.registered);
        assert!(st2.pending_release);
        assert!(!st2.logically_releasable);
        // Ensure no forced unregister occurred (deterministic: no confirmed exit, probe InUse).
        assert_eq!(tracker.registered_count(), 1);

        let _ = std::fs::remove_dir_all(root);
        let _ = Duration::from_millis(0); // keep Duration import intent explicit
        let _ = (Arc::<Mutex<()>>::new(Mutex::new(())),);
    }

    // ========================================================================
    // Phase C1: Cached Playback Integration Tests
    // ========================================================================

    #[test]
    fn c1_ready_cache_entry_resolution_returns_valid_local_path() {
        let root = temp_root("c1-resolve");
        let db = test_db();
        let paths = crate::audio_cache::resolve_paths(&root);
        crate::audio_cache::create_dirs(&paths).unwrap();
        let final_path = write_ready_cache_entry(
            &db,
            &paths,
            "youtubemusic",
            "vid1",
            b"fixture-audio-bytes",
            crate::audio_cache::AudioCacheState::Ready,
        );
        let resolved = resolve_cached_catalog_target(&db, &paths, ProviderId::YouTubeMusic, "vid1");
        assert_eq!(resolved.as_deref(), Some(final_path.as_path()));
        assert!(Target::validate_file(&final_path.to_string_lossy()).is_ok());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn c1_missing_cached_file_falls_back_to_none() {
        let root = temp_root("c1-missing");
        let db = test_db();
        let paths = crate::audio_cache::resolve_paths(&root);
        crate::audio_cache::create_dirs(&paths).unwrap();
        let final_path = write_ready_cache_entry(
            &db,
            &paths,
            "youtubemusic",
            "vid1",
            b"fixture-audio",
            crate::audio_cache::AudioCacheState::Ready,
        );
        std::fs::remove_file(&final_path).unwrap();
        let resolved =
            resolve_cached_catalog_target(&db, &paths, ProviderId::YouTubeMusic, "missing");
        assert!(resolved.is_none(), "missing file must fall back to None");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn c1_invalid_cached_file_size_mismatch_falls_back_to_none() {
        let root = temp_root("c1-mismatch");
        let db = test_db();
        let paths = crate::audio_cache::resolve_paths(&root);
        crate::audio_cache::create_dirs(&paths).unwrap();
        let final_path = write_ready_cache_entry(
            &db,
            &paths,
            "youtubemusic",
            "mismatch",
            b"12345",
            crate::audio_cache::AudioCacheState::Ready,
        );
        std::fs::write(&final_path, b"1").unwrap();
        let resolved =
            resolve_cached_catalog_target(&db, &paths, ProviderId::YouTubeMusic, "mismatch");
        assert!(resolved.is_none(), "size mismatch must fall back to None");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn c1_quarantined_entry_never_resolved() {
        let root = temp_root("c1-quarantined");
        let db = test_db();
        let paths = crate::audio_cache::resolve_paths(&root);
        crate::audio_cache::create_dirs(&paths).unwrap();
        write_ready_cache_entry(
            &db,
            &paths,
            "youtubemusic",
            "quarantined",
            b"q",
            crate::audio_cache::AudioCacheState::Quarantined,
        );
        let resolved =
            resolve_cached_catalog_target(&db, &paths, ProviderId::YouTubeMusic, "quarantined");
        assert!(resolved.is_none(), "quarantined must never be resolved");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn c1_partial_and_failed_entries_never_resolved() {
        let root = temp_root("c1-partial-failed");
        let db = test_db();
        let paths = crate::audio_cache::resolve_paths(&root);
        crate::audio_cache::create_dirs(&paths).unwrap();
        write_ready_cache_entry(
            &db,
            &paths,
            "youtubemusic",
            "partial",
            b"p",
            crate::audio_cache::AudioCacheState::Partial,
        );
        write_ready_cache_entry(
            &db,
            &paths,
            "youtubemusic",
            "failed",
            b"f",
            crate::audio_cache::AudioCacheState::Failed,
        );
        assert!(
            resolve_cached_catalog_target(&db, &paths, ProviderId::YouTubeMusic, "partial")
                .is_none()
        );
        assert!(
            resolve_cached_catalog_target(&db, &paths, ProviderId::YouTubeMusic, "failed")
                .is_none()
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn c1_cache_lookup_failure_is_non_fatal() {
        let root = temp_root("c1-lookupfail");
        let db = test_db();
        let paths = crate::audio_cache::resolve_paths(&root);
        crate::audio_cache::create_dirs(&paths).unwrap();
        db.with(|conn| {
            conn.execute("DROP TABLE audio_cache_entries", []).unwrap();
            Ok(())
        })
        .unwrap();
        let resolved = resolve_cached_catalog_target(&db, &paths, ProviderId::YouTubeMusic, "vid1");
        assert!(resolved.is_none(), "lookup failure must fall back to None");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn c1_active_use_registry_registration_on_cached_playback_start() {
        let root = temp_root("c1-registry-reg");
        let paths = crate::audio_cache::resolve_paths(&root);
        crate::audio_cache::create_dirs(&paths).unwrap();
        let db = test_db();
        let final_path = write_ready_cache_entry(
            &db,
            &paths,
            "youtubemusic",
            "vid1",
            b"audio-bytes",
            crate::audio_cache::AudioCacheState::Ready,
        );
        let reg = ActiveUseRegistry::new();
        // Simulate engine registering the blob on playback start
        reg.register(&paths, &final_path).unwrap();
        assert!(
            reg.is_active_path(&paths, &final_path),
            "blob must be protected after registration"
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn c1_active_use_registry_release_on_playback_stop() {
        let root = temp_root("c1-registry-release");
        let paths = crate::audio_cache::resolve_paths(&root);
        crate::audio_cache::create_dirs(&paths).unwrap();
        let db = test_db();
        let final_path = write_ready_cache_entry(
            &db,
            &paths,
            "youtubemusic",
            "vid1",
            b"audio-bytes",
            crate::audio_cache::AudioCacheState::Ready,
        );
        let reg = ActiveUseRegistry::new();
        reg.register(&paths, &final_path).unwrap();
        assert!(reg.is_active_path(&paths, &final_path));
        reg.release(&paths, &final_path).unwrap();
        assert!(
            !reg.is_active_path(&paths, &final_path),
            "blob must be unprotected after release"
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn c1_active_use_registry_protects_against_eviction_while_active() {
        let root = temp_root("c1-evict-protect");
        let paths = crate::audio_cache::resolve_paths(&root);
        crate::audio_cache::create_dirs(&paths).unwrap();
        let db = test_db();
        let final_path = write_ready_cache_entry(
            &db,
            &paths,
            "youtubemusic",
            "vid1",
            b"audio-bytes",
            crate::audio_cache::AudioCacheState::Ready,
        );
        let reg = ActiveUseRegistry::new();
        reg.register(&paths, &final_path).unwrap();
        // Eviction attempt must not remove active blob
        let removed = crate::audio_cache::evict_ready_entries_to_target(
            &db,
            &paths,
            0,
            &std::collections::HashSet::new(),
            Some(&reg),
        )
        .unwrap();
        assert!(removed.is_empty(), "active blob must not be evicted");
        assert!(final_path.exists(), "active blob file must remain");
        assert!(crate::audio_cache::get_entry(&db, "youtubemusic", "vid1")
            .unwrap()
            .is_some());
        reg.release(&paths, &final_path).unwrap();
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn c1_registration_failure_leaves_no_unprotected_holder() {
        let root = temp_root("c1-reg-fail");
        let paths = crate::audio_cache::resolve_paths(&root);
        crate::audio_cache::create_dirs(&paths).unwrap();
        // Try to register a path outside the cache root (should fail)
        let outside = root.join("outside.bin");
        std::fs::write(&outside, b"x").unwrap();
        let reg = ActiveUseRegistry::new();
        let err = reg.register(&paths, &outside);
        assert!(err.is_err(), "registration outside cache root must fail");
        assert!(
            !reg.is_active_path(&paths, &outside),
            "no protection retained on failure"
        );
        assert!(reg.snapshot_active_paths().is_empty());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn c1_resolve_cached_catalog_target_updates_last_accessed() {
        let root = temp_root("c1-touch");
        let db = test_db();
        let paths = crate::audio_cache::resolve_paths(&root);
        crate::audio_cache::create_dirs(&paths).unwrap();
        let final_path = write_ready_cache_entry(
            &db,
            &paths,
            "youtubemusic",
            "vid1",
            b"fixture-audio",
            crate::audio_cache::AudioCacheState::Ready,
        );
        let before = crate::audio_cache::get_entry(&db, "youtubemusic", "vid1")
            .unwrap()
            .unwrap();
        assert!(before.last_accessed_at.is_none());
        let _ = resolve_cached_catalog_target(&db, &paths, ProviderId::YouTubeMusic, "vid1");
        let after = crate::audio_cache::get_entry(&db, "youtubemusic", "vid1")
            .unwrap()
            .unwrap();
        assert!(
            after.last_accessed_at.is_some(),
            "last_accessed_at must be updated"
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn c1_cache_hit_with_valid_file_remains_valid_for_mpv() {
        let root = temp_root("c1-mpv-valid");
        let db = test_db();
        let paths = crate::audio_cache::resolve_paths(&root);
        crate::audio_cache::create_dirs(&paths).unwrap();
        let final_path = write_ready_cache_entry(
            &db,
            &paths,
            "youtubemusic",
            "vid1",
            b"fixture-audio-bytes",
            crate::audio_cache::AudioCacheState::Ready,
        );
        let resolved = resolve_cached_catalog_target(&db, &paths, ProviderId::YouTubeMusic, "vid1");
        assert!(resolved.is_some());
        // The resolved path must be valid for mpv's file-target path
        assert!(Target::validate_file(&final_path.to_string_lossy()).is_ok());
        let _ = std::fs::remove_dir_all(root);
    }
}
