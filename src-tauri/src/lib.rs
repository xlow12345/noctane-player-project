mod artwork_cache;
mod artwork_log;
mod audio_cache;
mod audio_ingest;
mod auth;
mod catalog;
mod commands;
mod db;
mod discord;
mod error;
mod models;
mod perf_logging;
mod player;
mod repo;
mod scanner;
mod supabase;

use std::sync::Arc;
use std::time::Duration;

use tauri::Manager;

use crate::catalog::config::{KeyringStore, ProviderConfig};
use crate::error::AppError;

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_fs::init())
        .setup(|app| {
            // NOCTANE_DATA_DIR lets development/testing runs use an isolated library.
            let dir = match std::env::var_os("NOCTANE_DATA_DIR") {
                Some(custom) => std::path::PathBuf::from(custom),
                None => app.path().app_data_dir()?,
            };
            std::fs::create_dir_all(&dir)?;
            // Optional provider credentials, kept next to the database (see README).
            catalog::config::load_env_file(&dir.join(".env"));
            let conn = db::open(&dir.join("noctane.db"))?;
            let database = db::Db::new(conn);
            // Persistent audio cache foundation (Phase 1): create directories and reconcile
            // index/filesystem state inside the dedicated cache root only. No playback changes.
            let audio_cache_paths = audio_cache::resolve_paths(&dir);
            audio_cache::create_dirs(&audio_cache_paths)?;
            let database_for_config = database.clone();
            let catalog = catalog::service::Catalog::new(database.clone());
            // Explicit, bounded, resumable metadata snapshot backfill (no background worker/unbounded startup).
            // Progress persists in provider_settings; remaining work resumes on later initialization/runs.
            match catalog.backfill_metadata_cache(8, 200) {
                Ok(Some(progress)) => {
                    eprintln!(
                        "[catalog-cache] metadata snapshot backfill batch: status={:?} processed={} inserted={} skipped_existing={} complete={}",
                        progress.status,
                        progress.processed,
                        progress.inserted,
                        progress.skipped_existing,
                        progress.complete
                    );
                }
                Ok(None) => {}
                Err(e) => {
                    eprintln!("[catalog-cache] metadata snapshot backfill initialization error (resumable): {e}");
                }
            }
            app.manage(catalog);
            // Restore asset protocol access for existing local library files.
            // This enables the HTML fallback engine to play them via convertFileSrc().
            if let Err(e) = commands::restore_local_file_asset_access(&app.handle(), &database) {
                eprintln!("[asset-protocol] startup restore failed: {e}");
            }
            // Single app-owned registry + tracker shared by player, tracker, cache maintenance/eviction, and ingest.
            let audio_cache_registry = audio_cache::ActiveUseRegistry::new();
            // Startup maintenance ordering (explicit): reconcile cache index/fs before ingest-job recovery.
            audio_cache::reconcile_on_startup(
                &database,
                &audio_cache_paths,
                Some(&audio_cache_registry),
            )
            .map_err(|e| AppError::Provider(format!("[audio-cache] startup reconcile failed: {e}")))?;

            // Lifecycle-only ingestion infrastructure: bounded workers + recovery, real provider ingestion remains disabled.
            let audio_ingest_manager = audio_ingest::AudioIngestManager::new(
                audio_cache_paths.clone(),
                database.clone(),
                std::sync::Arc::new(audio_ingest::NoopFetcher),
                32,                                   // bounded queue capacity
                2,                                    // bounded worker concurrency
                3,                                    // max retries (policy/fetcher remain fail-closed for real providers)
                std::time::Duration::from_millis(500),
                Some(audio_cache_registry.clone()),
            );
            audio_ingest_manager
                .recover_interrupted_jobs()
                .map_err(|e| AppError::Provider(format!("[audio-ingest] startup recovery failed: {e}")))?;

            // Safe finite-limit enforcement at startup (Unlimited skips size-based eviction; uses active-use protection).
            audio_cache::enforce_cache_limit(&database, &audio_cache_paths, Some(&audio_cache_registry))
                .map_err(|e| AppError::Provider(format!("[audio-cache] startup limit enforcement failed: {e}")))?;

            let cached_use_tracker = crate::player::cached_use::CachedUseTracker::new(
                audio_cache_registry.clone(),
                audio_cache_paths.clone(),
            );
            audio_ingest_manager.start_workers();

            app.manage(audio_cache_registry);
            app.manage(cached_use_tracker);
            app.manage(audio_ingest_manager);
            app.manage(audio_cache_paths);
            // Artwork cache foundation (Phase 5.4): create directories, registry,
            // and reconcile storage/index state. No downloads or networking enabled yet.
            let artwork_cache_paths = artwork_cache::resolve_paths(&dir);
            artwork_cache::create_dirs(&artwork_cache_paths)?;
            let artwork_cache_registry = artwork_cache::ArtworkActiveUseRegistry::new();
            artwork_cache::reconcile_on_startup(
                &database,
                &artwork_cache_paths,
                &artwork_cache_registry,
            )
            .map_err(|e| AppError::Provider(format!("[artwork-cache] startup reconcile failed: {e}")))?;
            let artwork_lease_manager = artwork_cache::ArtworkLeaseManager::new(artwork_cache_registry.clone());
            let lease_manager_clone = artwork_lease_manager.clone();
            app.manage(artwork_cache_registry);
            app.manage(artwork_cache_paths);
            app.manage(artwork_lease_manager);
            tauri::async_runtime::spawn(async move {
                let mut interval = tokio::time::interval(Duration::from_secs(20));
                loop {
                    interval.tick().await;
                    let _ = lease_manager_clone.expire_leases();
                }
            });
            // Verify configured providers in the background so Settings shows facts.
            let handle = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                handle
                    .state::<catalog::service::Catalog>()
                    .check_configured()
                    .await;
            });
            app.manage(database);
            app.manage(player::Player::new(app.handle()));
            app.manage(commands::ArtworkDir(dir.join("artwork")));
            app.manage(commands::ImportLock::default());
            // Google OAuth authentication service.
            let http_client = reqwest::Client::builder()
                .user_agent("Noctane/0.1.0")
                .build()
                .map_err(|e| AppError::Provider(format!("HTTP client: {e}")))?;
            let config = ProviderConfig::load(database_for_config.clone(), Arc::new(KeyringStore));
            app.manage(auth::build_auth(http_client, config));
            app.manage(auth::AuthPending::default());
            // Supabase authentication service.
            let supabase_client = reqwest::Client::builder()
                .user_agent("Noctane/0.1.0")
                .build()
                .map_err(|e| AppError::Provider(format!("Supabase HTTP client: {e}")))?;
            let supabase_config = ProviderConfig::load(database_for_config.clone(), Arc::new(KeyringStore));
            app.manage(supabase::build_supabase(supabase_client, supabase_config));
            // Initialize persistent performance logging.
            perf_logging::init().map_err(|e| AppError::Provider(format!("perf log: {e}")))?;
            // Initialize artwork debug logging.
            artwork_log::init().map_err(|e| AppError::Provider(format!("artwork log: {e}")))?;
            if let Some(logger) = perf_logging::get() {
                logger.log(perf_logging::PerfEntry {
                    op_id: perf_logging::new_op_id(),
                    elapsed_ms: 0,
                    provider: None,
                    event: "app.start".to_string(),
                    details: Some(format!("cold_start={}", logger.is_cold_start())),
                });
            }
            // Discord Rich Presence manager.
            let discord_manager = discord::DiscordManager::new();
            app.manage(discord_manager);
            // Auto-connect to Discord in the background (reconnects if Discord starts later).
            let handle = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                discord::auto_connect_task(handle).await;
            });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::get_tracks,
            commands::get_tracks_by_artist,
            commands::get_tracks_by_album,
            commands::get_liked_tracks,
            commands::search_tracks,
            commands::get_artists,
            commands::get_artist,
            commands::get_albums,
            commands::get_albums_by_artist,
            commands::get_album,
            commands::get_playlists,
            commands::get_playlist,
            commands::import_paths,
            catalog::commands::catalog_providers,
            catalog::commands::catalog_home,
            catalog::commands::catalog_search,
            catalog::commands::catalog_search_more,
            catalog::commands::catalog_artist,
            catalog::commands::catalog_artist_albums,
            catalog::commands::catalog_artist_singles_discography,
            catalog::commands::catalog_album,
            catalog::commands::catalog_playback,
            catalog::commands::catalog_prefetch,
            catalog::commands::catalog_prefetch_yt_dlp,
            catalog::commands::catalog_configure_provider,
            catalog::commands::catalog_clear_credentials,
            catalog::commands::catalog_set_enabled,
            catalog::commands::catalog_set_approved,
            catalog::commands::catalog_check_provider,
            catalog::commands::catalog_report_play,
            catalog::commands::catalog_set_provider_setting,
            catalog::commands::catalog_get_provider_setting,
            catalog::commands::catalog_watch_next,
            #[cfg(debug_assertions)]
            catalog::commands::catalog_diag_ytm_artist_discography,
            auth::commands::auth_google_set_client_id,
            auth::commands::auth_google_connect,
            auth::commands::auth_google_callback,
            auth::commands::auth_google_status,
            auth::commands::auth_google_disconnect,
            supabase::commands::supabase_set_config,
            supabase::commands::supabase_sign_up,
            supabase::commands::supabase_sign_in,
            supabase::commands::supabase_sign_out,
            supabase::commands::supabase_status,
            commands::cache_get_status,
            commands::cache_set_limit,
            commands::cache_clear,
            commands::cache_enforce_limit,
            commands::artwork_cache_get_status,
            commands::artwork_cache_set_limit,
            commands::artwork_cache_enforce_limit,
            commands::artwork_cache_invalidate_entry,
            commands::artwork_cache_invalidate_by_provider,
            commands::artwork_cache_invalidate_by_entity,
            commands::artwork_cache_invalidate_by_url,
            commands::artwork_cache_acquire_lease,
            commands::artwork_cache_release_lease,
            commands::artwork_cache_heartbeat_lease,
            player::player_available,
            player::player_prepare,
            player::player_play,
            player::player_pause,
            player::player_resume,
            player::player_stop,
            player::player_seek,
            player::player_set_volume,
            player::player_set_muted,
            #[cfg(all(debug_assertions, windows))]
            player::player_debug_play_seeded_cache_entry,
            #[cfg(all(debug_assertions, windows))]
            player::player_debug_play_seeded_cache_entry_track2,
            perf_logging::perf_log_event,
            perf_logging::perf_log_open_folder,
            perf_logging::perf_log_export,
            artwork_log::artwork_log_write,
            artwork_log::artwork_log_open,
            discord::commands::discord_get_settings,
            discord::commands::discord_set_settings,
            discord::commands::discord_update_presence,
            discord::commands::discord_clear_presence,
            discord::commands::discord_is_connected,
            discord::commands::discord_status,
        ])
        .build(tauri::generate_context!())
        .expect("error while building Noctane")
        .run(|handle, event| {
            // App exit lifecycle: stop ingest work, then stop/terminate mpv and perform bounded cached-use release checks.
            // Best-effort only: managed state or the async runtime may be unavailable during late teardown.
            if let tauri::RunEvent::Exit = event {
                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    tauri::async_runtime::block_on(async {
                        if let Some(ingest) = handle
                            .try_state::<audio_ingest::AudioIngestManager<audio_ingest::NoopFetcher>>()
                        {
                            // Stop accepting/cancel/wait bounded; leaves interrupted jobs recoverable.
                            // On timeout/failure this is not successful teardown: drivers/jobs may
                            // still be active. We do not abort drivers (unsafe during shared-state
                            // mutation). We still proceed to player shutdown to stop playback
                            // promptly on app exit; active ingest work remains bounded by existing
                            // cache/registry safety checks and DB recovery semantics, but may continue
                            // briefly until process teardown completes.
                            let outcome = ingest.shutdown(std::time::Duration::from_secs(3)).await;
                            if outcome != audio_ingest::ShutdownOutcome::Complete {
                                eprintln!(
                                    "[audio-ingest] shutdown incomplete (not successful teardown): {:?} (jobs recoverable; drivers may remain active)",
                                    outcome
                                );
                            }
                        }
                        if let Some(player) = handle.try_state::<player::Player>() {
                            // Delegates to Player::shutdown() (engine shutdown first, then bounded tracker shutdown).
                            player.shutdown().await;
                        }
                    });
                }));
            }
        });
}
