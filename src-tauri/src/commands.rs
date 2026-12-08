//! Thin Tauri command layer: validates input, calls the repository/scanner.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager, State};

use crate::db::Db;
use crate::error::{AppError, AppResult};
use crate::models::*;
use crate::repo;
use crate::scanner::{self, ScanReport};
use uuid::Uuid;

/// Where extracted artwork is stored.
pub struct ArtworkDir(pub PathBuf);

/// Prevents two imports from running at once.
#[derive(Default)]
pub struct ImportLock(Arc<AtomicBool>);

const SCAN_PROGRESS_EVENT: &str = "library://scan-progress";
const DEFAULT_SEARCH_LIMIT: u32 = 200;

/// Trait for asset protocol scope operations, allowing mock implementations for testing.
#[cfg(test)]
pub trait AssetScope: Send + Sync {
    fn allow_file(&self, path: &str) -> AppResult<()>;
}

/// Mock asset scope for testing that records allowed paths.
#[cfg(test)]
#[derive(Default)]
pub struct MockAssetScope {
    pub allowed_paths: std::sync::Mutex<Vec<String>>,
}

#[cfg(test)]
impl AssetScope for MockAssetScope {
    fn allow_file(&self, path: &str) -> AppResult<()> {
        self.allowed_paths.lock().unwrap().push(path.to_string());
        Ok(())
    }
}

/// Internal function that grants asset protocol access using a trait object.
/// This enables testing with a mock scope.
#[cfg(test)]
fn grant_local_file_asset_access_with_scope(scope: &dyn AssetScope, db: &Db) -> AppResult<()> {
    let paths = db.with(|c| repo::get_local_track_paths(c))?;
    for path in paths {
        if std::path::Path::new(&path).exists() {
            if let Err(e) = scope.allow_file(&path) {
                eprintln!("[asset-protocol] failed to allow file {path}: {e}");
            }
        }
    }
    Ok(())
}

/// Grants asset protocol access to all local library files.
/// This enables the HTML fallback engine to play them via convertFileSrc().
fn grant_local_file_asset_access(app: &AppHandle, db: &Db) -> AppResult<()> {
    let paths = db.with(|c| repo::get_local_track_paths(c))?;
    let scope = app.asset_protocol_scope();
    for path in paths {
        if std::path::Path::new(&path).exists() {
            if let Err(e) = scope.allow_file(&path) {
                eprintln!("[asset-protocol] failed to allow file {path}: {e}");
            }
        }
    }
    Ok(())
}

/// Restores asset protocol access to all existing local library files on startup.
/// This ensures the HTML fallback engine can play them via convertFileSrc().
pub fn restore_local_file_asset_access(app: &AppHandle, db: &Db) -> AppResult<()> {
    grant_local_file_asset_access(app, db)
}

#[tauri::command(async)]
pub fn get_tracks(db: State<'_, Db>) -> AppResult<Vec<Track>> {
    db.with(|c| repo::get_all_tracks(c))
}

#[tauri::command(async)]
pub fn get_tracks_by_artist(db: State<'_, Db>, artist_id: i64) -> AppResult<Vec<Track>> {
    db.with(|c| repo::get_tracks_by_artist(c, artist_id))
}

#[tauri::command(async)]
pub fn get_tracks_by_album(db: State<'_, Db>, album_id: i64) -> AppResult<Vec<Track>> {
    db.with(|c| repo::get_tracks_by_album(c, album_id))
}

#[tauri::command(async)]
pub fn get_liked_tracks(db: State<'_, Db>) -> AppResult<Vec<Track>> {
    db.with(|c| repo::get_liked_tracks(c))
}

#[tauri::command(async)]
pub fn search_tracks(
    db: State<'_, Db>,
    query: String,
    limit: Option<u32>,
) -> AppResult<Vec<Track>> {
    let limit = limit.unwrap_or(DEFAULT_SEARCH_LIMIT).clamp(1, 1000);
    db.with(|c| repo::search_tracks(c, &query, limit))
}

#[tauri::command(async)]
pub fn get_artists(db: State<'_, Db>) -> AppResult<Vec<Artist>> {
    db.with(|c| repo::get_all_artists(c))
}

#[tauri::command(async)]
pub fn get_artist(db: State<'_, Db>, artist_id: i64) -> AppResult<Artist> {
    db.with(|c| repo::get_artist(c, artist_id))?
        .ok_or_else(|| AppError::NotFound(format!("artist {artist_id}")))
}

#[tauri::command(async)]
pub fn get_albums(db: State<'_, Db>) -> AppResult<Vec<Album>> {
    db.with(|c| repo::get_all_albums(c))
}

#[tauri::command(async)]
pub fn get_albums_by_artist(db: State<'_, Db>, artist_id: i64) -> AppResult<Vec<Album>> {
    db.with(|c| repo::get_albums_by_artist(c, artist_id))
}

#[tauri::command(async)]
pub fn get_album(db: State<'_, Db>, album_id: i64) -> AppResult<Album> {
    db.with(|c| repo::get_album(c, album_id))?
        .ok_or_else(|| AppError::NotFound(format!("album {album_id}")))
}

#[tauri::command(async)]
pub fn get_playlists(db: State<'_, Db>) -> AppResult<Vec<Playlist>> {
    db.with(|c| repo::get_playlists(c))
}

#[tauri::command(async)]
pub fn get_playlist(db: State<'_, Db>, playlist_id: i64) -> AppResult<PlaylistDetail> {
    db.with(|c| repo::get_playlist(c, playlist_id))?
        .ok_or_else(|| AppError::NotFound(format!("playlist {playlist_id}")))
}

/// Imports audio files and/or folders (recursively). Emits
/// `library://scan-progress` events while running and resolves with a report.
#[tauri::command]
pub async fn import_paths(
    app: AppHandle,
    db: State<'_, Db>,
    artwork: State<'_, ArtworkDir>,
    lock: State<'_, ImportLock>,
    paths: Vec<String>,
) -> AppResult<ScanReport> {
    if paths.is_empty() {
        return Err(AppError::Scan("No files or folders were selected".into()));
    }
    if lock.0.swap(true, Ordering::SeqCst) {
        return Err(AppError::Scan("An import is already running".into()));
    }

    let running = lock.0.clone();
    let db = db.inner().clone();
    let app_for_closure = app.clone();
    let app_for_after = app.clone();
    let db_for_after = db.clone();
    let artwork_dir = artwork.0.clone();
    let inputs: Vec<PathBuf> = paths.into_iter().map(PathBuf::from).collect();

    let result = tauri::async_runtime::spawn_blocking(move || {
        scanner::import_paths(&db, &inputs, &artwork_dir, |progress| {
            let _ = app_for_closure.emit(SCAN_PROGRESS_EVENT, progress);
        })
    })
    .await;

    running.store(false, Ordering::SeqCst);
    let report = result
        .map_err(|e| AppError::Scan(format!("Import task failed: {e}")))?
        .map_err(|e| AppError::Scan(format!("Import scan failed: {e}")))?;

    // Grant asset protocol access to all local library files after import.
    // This ensures the HTML fallback engine can play them via convertFileSrc().
    if let Err(e) = grant_local_file_asset_access(&app_for_after, &db_for_after) {
        eprintln!("[asset-protocol] failed to grant access after import: {e}");
    }

    Ok(report)
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SetCacheLimitRequest {
    /// Finite limit in bytes (> 0). Ignored when `unlimited` is true.
    pub bytes: Option<u64>,
    /// When true, enables unlimited mode (no size-based eviction).
    pub unlimited: Option<bool>,
}

/// Returns cache statistics and current configured limit.
#[tauri::command]
pub async fn cache_get_status(db: State<'_, Db>) -> AppResult<crate::audio_cache::CacheStatus> {
    let db = db.inner().clone();
    tauri::async_runtime::spawn_blocking(move || crate::audio_cache::get_cache_status(&db))
        .await
        .map_err(|e| AppError::Provider(format!("cache status task failed: {e}")))?
}

/// Sets cache limit (finite bytes or unlimited). Persists setting; does not interrupt playback.
#[tauri::command]
pub async fn cache_set_limit(
    db: State<'_, Db>,
    request: SetCacheLimitRequest,
) -> AppResult<crate::audio_cache::CacheStatus> {
    if request.unlimited.unwrap_or(false) {
        let db = db.inner().clone();
        return tauri::async_runtime::spawn_blocking(move || {
            crate::audio_cache::set_cache_limit(
                &db,
                crate::audio_cache::CacheLimitSetting::Unlimited,
            )?;
            crate::audio_cache::get_cache_status(&db)
        })
        .await
        .map_err(|e| AppError::Provider(format!("cache set-limit task failed: {e}")))?;
    }
    let Some(bytes) = request.bytes else {
        return Err(AppError::Provider(
            "cache limit requires 'bytes' (> 0) or 'unlimited: true'".into(),
        ));
    };
    if bytes == 0 {
        return Err(AppError::Provider(
            "cache limit bytes must be greater than 0 (use unlimited for no size limit)".into(),
        ));
    }
    let db = db.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        crate::audio_cache::set_cache_limit_bytes(&db, bytes)?;
        crate::audio_cache::get_cache_status(&db)
    })
    .await
    .map_err(|e| AppError::Provider(format!("cache set-limit task failed: {e}")))?
}

/// Clears eligible cached audio entries. Protected/in-use entries are skipped and reported.
#[tauri::command]
pub async fn cache_clear(
    db: State<'_, Db>,
    paths: State<'_, crate::audio_cache::AudioCachePaths>,
    registry: State<'_, crate::audio_cache::ActiveUseRegistry>,
) -> AppResult<crate::audio_cache::ClearCacheResult> {
    let db = db.inner().clone();
    let paths = paths.inner().clone();
    let registry = registry.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        crate::audio_cache::clear_eligible_cache_entries(&db, &paths, &registry)
    })
    .await
    .map_err(|e| AppError::Provider(format!("cache clear task failed: {e}")))?
}

/// Enforces the current configured cache limit. Unlimited skips size-based eviction.
#[tauri::command]
pub async fn cache_enforce_limit(
    db: State<'_, Db>,
    paths: State<'_, crate::audio_cache::AudioCachePaths>,
    registry: State<'_, crate::audio_cache::ActiveUseRegistry>,
) -> AppResult<crate::audio_cache::EnforceCacheLimitResult> {
    let db = db.inner().clone();
    let paths = paths.inner().clone();
    let registry = registry.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        crate::audio_cache::enforce_cache_limit_with_stats(&db, &paths, &registry)
    })
    .await
    .map_err(|e| AppError::Provider(format!("cache enforce task failed: {e}")))?
}

/// Returns artwork cache statistics and current configured limit.
#[tauri::command]
pub async fn artwork_cache_get_status(
    db: State<'_, Db>,
) -> AppResult<crate::artwork_cache::ArtworkCacheStatus> {
    let db = db.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        crate::artwork_cache::get_artwork_cache_status(&db)
    })
    .await
    .map_err(|e| AppError::Provider(format!("artwork cache status task failed: {e}")))?
}

/// Sets artwork cache limit (finite bytes or unlimited). Persists setting.
#[tauri::command]
pub async fn artwork_cache_set_limit(
    db: State<'_, Db>,
    request: SetCacheLimitRequest,
) -> AppResult<crate::artwork_cache::ArtworkCacheStatus> {
    let db = db.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        if request.unlimited.unwrap_or(false) {
            crate::artwork_cache::set_artwork_cache_limit(
                &db,
                crate::artwork_cache::ArtworkCacheLimitSetting::Unlimited,
            )?;
        } else {
            let Some(bytes) = request.bytes else {
                return Err(AppError::Provider(
                    "artwork cache limit requires 'bytes' (> 0) or 'unlimited: true'".into(),
                ));
            };
            if bytes == 0 {
                return Err(AppError::Provider(
                    "artwork cache limit bytes must be greater than 0 (use unlimited for no size limit)".into(),
                ));
            }
            crate::artwork_cache::set_artwork_cache_limit(
                &db,
                crate::artwork_cache::ArtworkCacheLimitSetting::Limited(bytes),
            )?;
        }
        crate::artwork_cache::get_artwork_cache_status(&db)
    })
    .await
    .map_err(|e| AppError::Provider(format!("artwork cache set-limit task failed: {e}")))?
}

/// Enforces the current configured artwork cache limit. Unlimited skips size-based eviction.
#[tauri::command]
pub async fn artwork_cache_enforce_limit(
    db: State<'_, Db>,
    paths: State<'_, crate::artwork_cache::ArtworkCachePaths>,
    registry: State<'_, crate::artwork_cache::ArtworkActiveUseRegistry>,
) -> AppResult<crate::artwork_cache::EnforceArtworkCacheLimitResult> {
    let db = db.inner().clone();
    let paths = paths.inner().clone();
    let registry = registry.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        crate::artwork_cache::enforce_artwork_cache_limit(&db, &paths, &registry)
    })
    .await
    .map_err(|e| AppError::Provider(format!("artwork cache enforce task failed: {e}")))?
}

/// Serializable DTO mirroring artwork_cache::InvalidationOutcome for Tauri IPC.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InvalidationOutcomeDto {
    pub variant: String, // "Removed", "Protected", or "Failed"
    pub bytes: u64,
}

/// Serializable DTO mirroring artwork_cache::InvalidationSummary for Tauri IPC.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InvalidationSummaryDto {
    pub entries_invalidated: u64,
    pub entries_protected: u64,
    pub entries_failed: u64,
    pub bytes_freed: u64,
}

fn invalidation_outcome_to_dto(
    outcome: crate::artwork_cache::InvalidationOutcome,
) -> InvalidationOutcomeDto {
    match outcome {
        crate::artwork_cache::InvalidationOutcome::Removed { bytes } => InvalidationOutcomeDto {
            variant: "Removed".to_string(),
            bytes,
        },
        crate::artwork_cache::InvalidationOutcome::Protected => InvalidationOutcomeDto {
            variant: "Protected".to_string(),
            bytes: 0,
        },
        crate::artwork_cache::InvalidationOutcome::Failed => InvalidationOutcomeDto {
            variant: "Failed".to_string(),
            bytes: 0,
        },
    }
}

/// Invalidates a single artwork cache entry by cache key.
#[tauri::command]
pub async fn artwork_cache_invalidate_entry(
    db: State<'_, Db>,
    paths: State<'_, crate::artwork_cache::ArtworkCachePaths>,
    registry: State<'_, crate::artwork_cache::ArtworkActiveUseRegistry>,
    cache_key: String,
) -> AppResult<InvalidationOutcomeDto> {
    let db = db.inner().clone();
    let paths = paths.inner().clone();
    let registry = registry.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        crate::artwork_cache::invalidate_entry(&db, &paths, &registry, &cache_key)
            .map(invalidation_outcome_to_dto)
    })
    .await
    .map_err(|e| AppError::Provider(format!("artwork cache invalidate entry task failed: {e}")))?
}

/// Invalidates all ready artwork entries belonging to a provider.
#[tauri::command]
pub async fn artwork_cache_invalidate_by_provider(
    db: State<'_, Db>,
    paths: State<'_, crate::artwork_cache::ArtworkCachePaths>,
    registry: State<'_, crate::artwork_cache::ArtworkActiveUseRegistry>,
    provider: String,
) -> AppResult<InvalidationSummaryDto> {
    let db = db.inner().clone();
    let paths = paths.inner().clone();
    let registry = registry.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        crate::artwork_cache::invalidate_by_provider(&db, &paths, &registry, &provider).map(|s| {
            InvalidationSummaryDto {
                entries_invalidated: s.entries_invalidated,
                entries_protected: s.entries_protected,
                entries_failed: s.entries_failed,
                bytes_freed: s.bytes_freed,
            }
        })
    })
    .await
    .map_err(|e| {
        AppError::Provider(format!(
            "artwork cache invalidate provider task failed: {e}"
        ))
    })?
}

/// Invalidates a single entity's artwork entry by provider, entity type, and entity ID.
#[tauri::command]
pub async fn artwork_cache_invalidate_by_entity(
    db: State<'_, Db>,
    paths: State<'_, crate::artwork_cache::ArtworkCachePaths>,
    registry: State<'_, crate::artwork_cache::ArtworkActiveUseRegistry>,
    provider: String,
    entity_type: String,
    entity_id: String,
) -> AppResult<InvalidationOutcomeDto> {
    let db = db.inner().clone();
    let paths = paths.inner().clone();
    let registry = registry.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        crate::artwork_cache::invalidate_by_entity(
            &db,
            &paths,
            &registry,
            &provider,
            &entity_type,
            &entity_id,
        )
        .map(invalidation_outcome_to_dto)
    })
    .await
    .map_err(|e| AppError::Provider(format!("artwork cache invalidate entity task failed: {e}")))?
}

/// Invalidates all ready artwork entries whose source_url exactly matches the supplied URL.
#[tauri::command]
pub async fn artwork_cache_invalidate_by_url(
    db: State<'_, Db>,
    paths: State<'_, crate::artwork_cache::ArtworkCachePaths>,
    registry: State<'_, crate::artwork_cache::ArtworkActiveUseRegistry>,
    source_url: String,
) -> AppResult<InvalidationSummaryDto> {
    let db = db.inner().clone();
    let paths = paths.inner().clone();
    let registry = registry.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        crate::artwork_cache::invalidate_by_url(&db, &paths, &registry, &source_url).map(|s| {
            InvalidationSummaryDto {
                entries_invalidated: s.entries_invalidated,
                entries_protected: s.entries_protected,
                entries_failed: s.entries_failed,
                bytes_freed: s.bytes_freed,
            }
        })
    })
    .await
    .map_err(|e| AppError::Provider(format!("artwork cache invalidate URL task failed: {e}")))?
}

/// Serializable DTO for artwork cache lease acquire response.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AcquireLeaseDto {
    pub artwork: crate::artwork_cache::ResolvedArtworkDto,
    pub lease_id: Option<String>,
}

/// Serializable DTO for artwork cache lease release response.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReleaseLeaseDto {
    pub released: bool,
}

/// Serializable DTO for artwork cache lease heartbeat response.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HeartbeatLeaseDto {
    pub ok: bool,
}

/// Acquire a lease for artwork identified by cache_key.
#[tauri::command]
pub async fn artwork_cache_acquire_lease(
    db: State<'_, Db>,
    paths: State<'_, crate::artwork_cache::ArtworkCachePaths>,
    registry: State<'_, crate::artwork_cache::ArtworkActiveUseRegistry>,
    lease_manager: State<'_, crate::artwork_cache::ArtworkLeaseManager>,
    cache_key: String,
    provider: String,
    source_url: Option<String>,
) -> AppResult<crate::artwork_cache::AcquireLeaseDto> {
    let db = db.inner().clone();
    let paths = paths.inner().clone();
    let registry = registry.inner().clone();
    let lease_manager = lease_manager.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        crate::artwork_cache::ArtworkLeaseManager::acquire_lease(
            &lease_manager,
            &db,
            &paths,
            &cache_key,
            &provider,
            source_url.as_deref(),
        )
    })
    .await
    .map_err(|e| AppError::Provider(format!("artwork cache acquire lease task failed: {e}")))?
}

/// Release an artwork cache lease.
#[tauri::command]
pub async fn artwork_cache_release_lease(
    registry: State<'_, crate::artwork_cache::ArtworkActiveUseRegistry>,
    lease_manager: State<'_, crate::artwork_cache::ArtworkLeaseManager>,
    lease_id: String,
) -> AppResult<crate::artwork_cache::ReleaseLeaseDto> {
    let registry = registry.inner().clone();
    let lease_manager = lease_manager.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        crate::artwork_cache::ArtworkLeaseManager::release_lease(&lease_manager, &lease_id)
    })
    .await
    .map_err(|e| AppError::Provider(format!("artwork cache release lease task failed: {e}")))?
}

/// Heartbeat an artwork cache lease.
#[tauri::command]
pub async fn artwork_cache_heartbeat_lease(
    lease_manager: State<'_, crate::artwork_cache::ArtworkLeaseManager>,
    lease_id: String,
) -> AppResult<crate::artwork_cache::HeartbeatLeaseDto> {
    let lease_manager = lease_manager.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        crate::artwork_cache::ArtworkLeaseManager::heartbeat_lease(&lease_manager, &lease_id)
    })
    .await
    .map_err(|e| AppError::Provider(format!("artwork cache heartbeat lease task failed: {e}")))?
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::Db;
    use crate::repo::insert_track;
    use std::fs;
    use std::path::PathBuf;

    fn create_temp_test_dir() -> PathBuf {
        let mut base = std::env::temp_dir();
        base.push(format!("noctane_test_{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&base).unwrap();
        base
    }

    fn create_test_db_with_tracks() -> (Db, PathBuf) {
        let temp_dir = create_temp_test_dir();
        let db_path = temp_dir.join("test.db");
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        conn.execute_batch("PRAGMA foreign_keys = ON;").unwrap();
        crate::db::migrate(&conn).unwrap();

        // Create test audio files
        let audio_dir = temp_dir.join("Music");
        fs::create_dir_all(&audio_dir).unwrap();
        let file1 = audio_dir.join("song1.mp3");
        let file2 = audio_dir.join("song2.flac");
        let file3 = audio_dir.join("song3.wav");
        fs::write(&file1, b"fake mp3").unwrap();
        fs::write(&file2, b"fake flac").unwrap();
        fs::write(&file3, b"fake wav").unwrap();

        // Insert tracks into database
        let db = Db::new(conn);
        db.with(|c| {
            insert_track(
                c,
                &crate::models::NewTrack {
                    title: "Song 1".into(),
                    artist: Some("Artist A".into()),
                    album: Some("Album A".into()),
                    track_number: Some(1),
                    duration_ms: 1000,
                    source: "local".into(),
                    source_ref: file1.to_string_lossy().to_string(),
                    ..Default::default()
                },
            )
        })
        .unwrap();
        db.with(|c| {
            insert_track(
                c,
                &crate::models::NewTrack {
                    title: "Song 2".into(),
                    artist: Some("Artist A".into()),
                    album: Some("Album A".into()),
                    track_number: Some(2),
                    duration_ms: 2000,
                    source: "local".into(),
                    source_ref: file2.to_string_lossy().to_string(),
                    ..Default::default()
                },
            )
        })
        .unwrap();
        db.with(|c| {
            insert_track(
                c,
                &crate::models::NewTrack {
                    title: "Song 3".into(),
                    artist: Some("Artist B".into()),
                    album: Some("Album B".into()),
                    track_number: Some(1),
                    duration_ms: 3000,
                    source: "local".into(),
                    source_ref: file3.to_string_lossy().to_string(),
                    ..Default::default()
                },
            )
        })
        .unwrap();

        (db, temp_dir)
    }

    #[test]
    fn grant_access_to_existing_valid_audio_file() {
        let (db, _temp_dir) = create_test_db_with_tracks();
        let scope = MockAssetScope::default();

        grant_local_file_asset_access_with_scope(&scope, &db).unwrap();

        let allowed = scope.allowed_paths.lock().unwrap();
        assert_eq!(allowed.len(), 3);
    }

    #[test]
    fn skip_missing_files_during_grant() {
        let temp_dir = create_temp_test_dir();
        let db_path = temp_dir.join("test.db");
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        conn.execute_batch("PRAGMA foreign_keys = ON;").unwrap();
        crate::db::migrate(&conn).unwrap();

        let db = Db::new(conn);
        // Insert track with non-existent file
        db.with(|c| {
            insert_track(
                c,
                &crate::models::NewTrack {
                    title: "Missing Song".into(),
                    artist: Some("Artist".into()),
                    album: Some("Album".into()),
                    track_number: Some(1),
                    duration_ms: 1000,
                    source: "local".into(),
                    source_ref: "C:/nonexistent/song.mp3".to_string(),
                    ..Default::default()
                },
            )
        })
        .unwrap();

        let scope = MockAssetScope::default();
        grant_local_file_asset_access_with_scope(&scope, &db).unwrap();

        let allowed = scope.allowed_paths.lock().unwrap();
        assert!(allowed.is_empty());
    }

    #[test]
    fn grant_access_to_multiple_imported_files() {
        let (db, _temp_dir) = create_test_db_with_tracks();
        let scope = MockAssetScope::default();

        grant_local_file_asset_access_with_scope(&scope, &db).unwrap();

        let allowed = scope.allowed_paths.lock().unwrap();
        assert_eq!(allowed.len(), 3);
        // Verify all three files are allowed
        for path in allowed.iter() {
            assert!(std::path::Path::new(path).exists());
        }
    }

    #[test]
    fn restore_permissions_from_existing_sqlite_records() {
        let (db, _temp_dir) = create_test_db_with_tracks();
        let scope = MockAssetScope::default();

        // Simulate startup restoration
        grant_local_file_asset_access_with_scope(&scope, &db).unwrap();

        let allowed = scope.allowed_paths.lock().unwrap();
        assert_eq!(allowed.len(), 3);
    }

    #[test]
    fn skip_missing_files_during_restoration() {
        let temp_dir = create_temp_test_dir();
        let db_path = temp_dir.join("test.db");
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        conn.execute_batch("PRAGMA foreign_keys = ON;").unwrap();
        crate::db::migrate(&conn).unwrap();

        let db = Db::new(conn);
        // Mix of existing and missing files
        let audio_dir = temp_dir.join("Music");
        fs::create_dir_all(&audio_dir).unwrap();
        let existing_file = audio_dir.join("exists.mp3");
        fs::write(&existing_file, b"fake").unwrap();

        db.with(|c| {
            insert_track(
                c,
                &crate::models::NewTrack {
                    title: "Exists".into(),
                    artist: Some("A".into()),
                    album: Some("Al".into()),
                    track_number: Some(1),
                    duration_ms: 1000,
                    source: "local".into(),
                    source_ref: existing_file.to_string_lossy().to_string(),
                    ..Default::default()
                },
            )
        })
        .unwrap();
        db.with(|c| {
            insert_track(
                c,
                &crate::models::NewTrack {
                    title: "Missing".into(),
                    artist: Some("B".into()),
                    album: Some("Bl".into()),
                    track_number: Some(1),
                    duration_ms: 1000,
                    source: "local".into(),
                    source_ref: "C:/nonexistent/missing.mp3".to_string(),
                    ..Default::default()
                },
            )
        })
        .unwrap();

        let scope = MockAssetScope::default();
        grant_local_file_asset_access_with_scope(&scope, &db).unwrap();

        let allowed = scope.allowed_paths.lock().unwrap();
        assert_eq!(allowed.len(), 1);
        assert!(allowed[0].contains("exists.mp3"));
    }

    #[test]
    fn continue_restoring_after_invalid_record() {
        let temp_dir = create_temp_test_dir();
        let db_path = temp_dir.join("test.db");
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        conn.execute_batch("PRAGMA foreign_keys = ON;").unwrap();
        crate::db::migrate(&conn).unwrap();

        let db = Db::new(conn);
        let audio_dir = temp_dir.join("Music");
        fs::create_dir_all(&audio_dir).unwrap();

        // First valid file
        let file1 = audio_dir.join("valid1.mp3");
        fs::write(&file1, b"fake").unwrap();
        db.with(|c| {
            insert_track(
                c,
                &crate::models::NewTrack {
                    title: "Valid 1".into(),
                    artist: Some("A".into()),
                    album: Some("Al".into()),
                    track_number: Some(1),
                    duration_ms: 1000,
                    source: "local".into(),
                    source_ref: file1.to_string_lossy().to_string(),
                    ..Default::default()
                },
            )
        })
        .unwrap();

        // Invalid record (missing file)
        db.with(|c| {
            insert_track(
                c,
                &crate::models::NewTrack {
                    title: "Invalid".into(),
                    artist: Some("B".into()),
                    album: Some("Bl".into()),
                    track_number: Some(1),
                    duration_ms: 1000,
                    source: "local".into(),
                    source_ref: "C:/invalid/path.mp3".to_string(),
                    ..Default::default()
                },
            )
        })
        .unwrap();

        // Second valid file
        let file2 = audio_dir.join("valid2.flac");
        fs::write(&file2, b"fake").unwrap();
        db.with(|c| {
            insert_track(
                c,
                &crate::models::NewTrack {
                    title: "Valid 2".into(),
                    artist: Some("C".into()),
                    album: Some("Cl".into()),
                    track_number: Some(1),
                    duration_ms: 1000,
                    source: "local".into(),
                    source_ref: file2.to_string_lossy().to_string(),
                    ..Default::default()
                },
            )
        })
        .unwrap();

        let scope = MockAssetScope::default();
        grant_local_file_asset_access_with_scope(&scope, &db).unwrap();

        let allowed = scope.allowed_paths.lock().unwrap();
        assert_eq!(allowed.len(), 2);
        assert!(allowed.iter().any(|p| p.contains("valid1.mp3")));
        assert!(allowed.iter().any(|p| p.contains("valid2.flac")));
    }

    #[test]
    fn unrelated_files_do_not_receive_permission() {
        let (db, temp_dir) = create_test_db_with_tracks();
        let scope = MockAssetScope::default();

        // Create unrelated file in temp dir
        let unrelated = temp_dir.join("unrelated.txt");
        fs::write(&unrelated, b"not audio").unwrap();

        grant_local_file_asset_access_with_scope(&scope, &db).unwrap();

        let allowed = scope.allowed_paths.lock().unwrap();
        assert_eq!(allowed.len(), 3);
        // Ensure unrelated file was not added
        assert!(!allowed.iter().any(|p| p.contains("unrelated.txt")));
    }

    #[test]
    fn repeated_restoration_is_safe() {
        let (db, _temp_dir) = create_test_db_with_tracks();
        let scope = MockAssetScope::default();

        // Call multiple times - should be idempotent
        grant_local_file_asset_access_with_scope(&scope, &db).unwrap();
        grant_local_file_asset_access_with_scope(&scope, &db).unwrap();
        grant_local_file_asset_access_with_scope(&scope, &db).unwrap();

        let allowed = scope.allowed_paths.lock().unwrap();
        // Each call adds the paths again (idempotent at Tauri level, but our mock records all calls)
        // The important thing is it doesn't crash
        assert_eq!(allowed.len(), 9); // 3 files * 3 calls
    }
}
