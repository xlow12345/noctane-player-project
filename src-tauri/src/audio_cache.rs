//! Persistent local audio cache foundation (Phase 1).
//!
//! Stores reusable prepared audio artifacts on disk with SQLite-backed metadata.
//! This module provides storage/index primitives only: no playback integration,
//! no yt-dlp/download workers, no frontend scheduler changes, and no stream URL
//! persistence.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::{params, OptionalExtension};
use serde::Serialize;

use crate::db::Db;
use crate::error::{AppError, AppResult};

/// Default persistent audio cache size limit: 20 GB.
/// Applied when the setting is missing, invalid, or not a recognized unlimited marker.
pub const DEFAULT_CACHE_LIMIT_BYTES: u64 = 20 * 1024 * 1024 * 1024;
pub const CACHE_LIMIT_SETTING_KEY: &str = "audio_cache_limit_bytes";
/// Stored value representing unlimited cache size (no size-based eviction).
/// This is the only non-numeric value treated as Unlimited; invalid values fall back to default.
pub const CACHE_LIMIT_UNLIMITED_VALUE: &str = "unlimited";

/// Resolved cache limit setting.
///
/// Representation/persistence (`provider_settings[CACHE_LIMIT_SETTING_KEY]`):
/// - `"unlimited"` => [`CacheLimitSetting::Unlimited`]
/// - positive integer string (bytes, > 0) => [`CacheLimitSetting::Limited`]
/// - missing, empty, `"0"`, negative/unparseable, or any other invalid value => default 20 GB limited
///
/// Existing valid positive numeric values are preserved across upgrades/default changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CacheLimitSetting {
    /// No size-based eviction limit.
    Unlimited,
    /// Finite size-based limit in bytes (> 0).
    Limited(u64),
}

/// Backend cache statistics derived from cache index/database records.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CacheStats {
    /// Total persistent cache usage in bytes (sum of `file_size` for Ready entries).
    pub usage_bytes: u64,
    /// Number of Ready cached tracks in the cache index (`audio_cache_entries.state = 'ready'`).
    pub ready_track_count: u64,
    /// Resolved configured cache limit.
    pub limit: CacheLimitSetting,
    /// Whether unlimited mode is enabled.
    pub unlimited: bool,
}

/// Serializable cache status for backend/Tauri commands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CacheStatus {
    pub usage_bytes: u64,
    pub ready_track_count: u64,
    pub limit_bytes: Option<u64>,
    pub unlimited: bool,
    pub default_limit_bytes: u64,
}

impl From<CacheStats> for CacheStatus {
    fn from(s: CacheStats) -> Self {
        let (limit_bytes, unlimited) = match s.limit {
            CacheLimitSetting::Unlimited => (None, true),
            CacheLimitSetting::Limited(b) => (Some(b), false),
        };
        Self {
            usage_bytes: s.usage_bytes,
            ready_track_count: s.ready_track_count,
            limit_bytes,
            unlimited,
            default_limit_bytes: DEFAULT_CACHE_LIMIT_BYTES,
        }
    }
}

/// Result of clearing eligible cached audio entries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ClearCacheResult {
    pub entries_removed: u64,
    pub bytes_removed: u64,
    pub entries_protected: u64,
    pub entries_failed: u64,
}

/// Result of enforcing the configured cache limit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EnforceCacheLimitResult {
    pub entries_evicted: u64,
    pub bytes_freed: u64,
    pub usage_bytes_before: u64,
    pub usage_bytes_after: u64,
    pub unlimited: bool,
    pub limit_bytes: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioCacheState {
    Partial,
    Ready,
    Failed,
    Quarantined,
}

impl AudioCacheState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Partial => "partial",
            Self::Ready => "ready",
            Self::Failed => "failed",
            Self::Quarantined => "quarantined",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "partial" => Some(Self::Partial),
            "ready" => Some(Self::Ready),
            "failed" => Some(Self::Failed),
            "quarantined" => Some(Self::Quarantined),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioCacheEntry {
    pub id: i64,
    pub provider: String,
    pub provider_track_id: String,
    pub canonical_id: Option<String>,
    pub file_path: String,
    pub file_size: i64,
    pub container: Option<String>,
    pub codec: Option<String>,
    pub bitrate_kbps: Option<i64>,
    pub duration_ms: Option<i64>,
    pub content_hash: Option<String>,
    pub state: AudioCacheState,
    pub failure_reason: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
    pub last_accessed_at: Option<i64>,
    pub last_verified_at: Option<i64>,
    pub pinned: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewAudioCacheEntry<'a> {
    pub provider: &'a str,
    pub provider_track_id: &'a str,
    pub canonical_id: Option<&'a str>,
    pub file_path: &'a Path,
    pub file_size: u64,
    pub container: Option<&'a str>,
    pub codec: Option<&'a str>,
    pub bitrate_kbps: Option<i64>,
    pub duration_ms: Option<i64>,
    pub content_hash: Option<&'a str>,
    pub state: AudioCacheState,
    pub failure_reason: Option<&'a str>,
    pub pinned: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReconcileReport {
    pub removed_partial_files: usize,
    pub missing_ready_files: usize,
    pub invalid_path_records: usize,
    pub size_mismatch_records: usize,
    pub quarantined_records: usize,
}

#[derive(Debug, Clone)]
pub struct AudioCachePaths {
    pub root: PathBuf,
    pub blobs: PathBuf,
    pub partial: PathBuf,
    pub quarantine: PathBuf,
}

pub fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

pub fn resolve_paths(app_data_dir: &Path) -> AudioCachePaths {
    let root = app_data_dir.join("audio-cache");
    AudioCachePaths {
        blobs: root.join("blobs"),
        partial: root.join("partial"),
        quarantine: root.join("quarantine"),
        root,
    }
}

pub fn create_dirs(paths: &AudioCachePaths) -> AppResult<()> {
    fs::create_dir_all(&paths.blobs)?;
    fs::create_dir_all(&paths.partial)?;
    fs::create_dir_all(&paths.quarantine)?;
    Ok(())
}

fn validate_component(name: &str, value: &str) -> AppResult<()> {
    if value.is_empty() {
        return Err(AppError::Provider(format!(
            "audio cache {name} must not be empty"
        )));
    }
    if value.contains('/') || value.contains('\\') || value.contains(':') || value.contains("..") {
        return Err(AppError::Provider(format!(
            "audio cache {name} contains unsafe path characters"
        )));
    }
    let p = Path::new(value);
    let mut comps = p.components();
    match (comps.next(), comps.next()) {
        (Some(Component::Normal(_)), None) => Ok(()),
        _ => Err(AppError::Provider(format!(
            "audio cache {name} is not a safe path component"
        ))),
    }
}

fn sanitize_for_path(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.') {
            out.push(ch);
        } else {
            out.push('_');
        }
    }
    if out.is_empty() || out == "." || out == ".." {
        "_".to_string()
    } else {
        out
    }
}

fn ensure_inside(root: &Path, candidate: &Path) -> AppResult<PathBuf> {
    let mut normalized = PathBuf::new();
    for comp in candidate.components() {
        match comp {
            Component::Prefix(p) => normalized.push(p.as_os_str()),
            Component::RootDir => normalized.push(Path::new(std::path::MAIN_SEPARATOR_STR)),
            Component::CurDir => {}
            Component::ParentDir => {
                if !normalized.pop() {
                    return Err(AppError::Provider(
                        "audio cache path escapes cache root".into(),
                    ));
                }
            }
            Component::Normal(n) => normalized.push(n),
        }
    }
    let root_norm = normalize_for_compare(root);
    let cand_norm = normalize_for_compare(&normalized);
    if !cand_norm.starts_with(&root_norm) {
        return Err(AppError::Provider(
            "audio cache path escapes cache root".into(),
        ));
    }
    Ok(normalized)
}

fn normalize_for_compare(p: &Path) -> PathBuf {
    let s = p.to_string_lossy();
    if let Some(stripped) = s.strip_prefix(r"\\?\") {
        PathBuf::from(stripped)
    } else {
        p.to_path_buf()
    }
}

/// Thread-safe, reference-counted active-use registry for cached audio blobs.
/// Protects canonical validated blob paths from eviction while in use (e.g. by mpv).
///
/// B1: `eviction_gate` serializes blob registration against blob deletion paths.
/// Lock order: `eviction_gate` -> `inner` (never invert). No async awaits while held.
#[derive(Debug, Clone, Default)]
pub struct ActiveUseRegistry {
    inner: Arc<Mutex<HashMap<PathBuf, usize>>>,
    eviction_gate: Arc<Mutex<()>>,
}

impl ActiveUseRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    fn canonical_blob_key(paths: &AudioCachePaths, path: &Path) -> AppResult<PathBuf> {
        let p = ensure_inside(&paths.root, path)?;
        if !p.starts_with(&paths.blobs) {
            return Err(AppError::Provider(
                "active-use path must be inside blob cache".into(),
            ));
        }
        Ok(normalize_for_compare(&p))
    }

    /// Registers active use of a canonical validated cache blob path. Repeated registrations are safe.
    /// Fail-closed: acquires eviction exclusion and verifies the blob exists before retaining protection,
    /// so a racing blob deletion cannot leave a protected-but-missing playable path.
    pub fn register(&self, paths: &AudioCachePaths, path: &Path) -> AppResult<()> {
        let key = Self::canonical_blob_key(paths, path)?;
        let gate = self
            .eviction_gate
            .lock()
            .map_err(|_| AppError::Database("active-use eviction gate poisoned".into()))?;
        let mut guard = self
            .inner
            .lock()
            .map_err(|_| AppError::Database("active-use registry lock poisoned".into()))?;
        // Fail-closed existence check while serialized with blob deletion.
        match fs::metadata(&key) {
            Ok(m) if m.is_file() => {}
            _ => {
                return Err(AppError::Player(
                    "cached blob missing or invalid at registration (eviction race or inconsistent state)"
                        .into(),
                ));
            }
        }
        *guard.entry(key).or_insert(0) += 1;
        drop(guard);
        drop(gate);
        Ok(())
    }

    /// Releases one active-use reference. Repeated/safe releases never underflow.
    pub fn release(&self, paths: &AudioCachePaths, path: &Path) -> AppResult<()> {
        let key = Self::canonical_blob_key(paths, path)?;
        let gate = self
            .eviction_gate
            .lock()
            .map_err(|_| AppError::Database("active-use eviction gate poisoned".into()))?;
        let mut guard = self
            .inner
            .lock()
            .map_err(|_| AppError::Database("active-use registry lock poisoned".into()))?;
        if let Some(count) = guard.get_mut(&key) {
            if *count <= 1 {
                guard.remove(&key);
            } else {
                *count -= 1;
            }
        }
        drop(guard);
        drop(gate);
        Ok(())
    }

    pub fn is_active_path(&self, paths: &AudioCachePaths, path: &Path) -> bool {
        let Ok(key) = Self::canonical_blob_key(paths, path) else {
            return false;
        };
        self.inner
            .lock()
            .map(|g| g.get(&key).copied().unwrap_or(0) > 0)
            .unwrap_or(false)
    }

    pub fn snapshot_active_paths(&self) -> HashSet<PathBuf> {
        self.inner
            .lock()
            .map(|g| {
                g.iter()
                    .filter(|(_, c)| **c > 0)
                    .map(|(p, _)| p.clone())
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Returns true if `key` (canonical normalized blob path) is currently active.
    fn is_active_key_locked(guard: &HashMap<PathBuf, usize>, key: &Path) -> bool {
        guard.get(key).copied().unwrap_or(0) > 0
    }

    /// Executes `f` under eviction exclusion with the active-use map locked (lock order: gate -> inner).
    /// For blob deletion paths to check activity and delete atomically w.r.t. registration.
    fn with_eviction_exclusion<R>(
        &self,
        f: impl FnOnce(&HashMap<PathBuf, usize>) -> R,
    ) -> AppResult<R> {
        let gate = self
            .eviction_gate
            .lock()
            .map_err(|_| AppError::Database("active-use eviction gate poisoned".into()))?;
        let guard = self
            .inner
            .lock()
            .map_err(|_| AppError::Database("active-use registry lock poisoned".into()))?;
        let r = f(&guard);
        drop(guard);
        drop(gate);
        Ok(r)
    }

    /// Test-only barrier hook support: expose gate lock for deterministic race tests.
    #[cfg(test)]
    pub(crate) fn lock_eviction_gate_for_test(&self) -> std::sync::MutexGuard<'_, ()> {
        self.eviction_gate.lock().unwrap()
    }

    #[cfg(test)]
    pub(crate) fn is_active_key_for_test(&self, key: &Path) -> bool {
        self.inner
            .lock()
            .map(|g| Self::is_active_key_locked(&g, key))
            .unwrap_or(false)
    }
}

pub fn build_final_path(
    paths: &AudioCachePaths,
    provider: &str,
    provider_track_id: &str,
    ext: &str,
) -> AppResult<PathBuf> {
    validate_component("provider", provider)?;
    validate_component("provider_track_id", provider_track_id)?;
    let provider_safe = sanitize_for_path(provider);
    let id_safe = sanitize_for_path(provider_track_id);
    let ext_safe = sanitize_for_path(ext.trim_start_matches('.'));
    let shard = id_safe.get(0..2).unwrap_or(&id_safe).to_string();
    let filename = if ext_safe.is_empty() {
        id_safe.clone()
    } else {
        format!("{id_safe}.{ext_safe}")
    };
    let candidate = paths.blobs.join(provider_safe).join(shard).join(filename);
    ensure_inside(&paths.root, &candidate)
}

pub fn create_partial_path(
    paths: &AudioCachePaths,
    provider: &str,
    provider_track_id: &str,
) -> AppResult<PathBuf> {
    validate_component("provider", provider)?;
    validate_component("provider_track_id", provider_track_id)?;
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let name = format!(
        "{}_{}_{}.part",
        sanitize_for_path(provider),
        sanitize_for_path(provider_track_id),
        nonce
    );
    let candidate = paths.partial.join(name);
    ensure_inside(&paths.root, &candidate)
}

/// Atomically promotes a completed partial file into its final cache location.
/// The partial file must already contain complete, validated bytes. This never marks
/// a DB entry ready; callers must persist metadata only after promotion succeeds.
///
/// Unguarded promotion is unsafe for managed blob targets because registration/deletion
/// exclusion is not held. Prefer [`atomic_promote_partial_guarded`] for ingestion paths.
pub fn atomic_promote_partial(
    partial_path: &Path,
    final_path: &Path,
    paths: &AudioCachePaths,
) -> AppResult<u64> {
    atomic_promote_partial_inner(partial_path, final_path, paths)
}

fn atomic_promote_partial_inner(
    partial_path: &Path,
    final_path: &Path,
    paths: &AudioCachePaths,
) -> AppResult<u64> {
    ensure_inside(&paths.root, partial_path)?;
    ensure_inside(&paths.root, final_path)?;
    if !partial_path.starts_with(&paths.partial) {
        return Err(AppError::Provider(
            "partial file must be inside the partial cache directory".into(),
        ));
    }
    if !final_path.starts_with(&paths.blobs) {
        return Err(AppError::Provider(
            "final file must be inside the blob cache directory".into(),
        ));
    }
    let meta = fs::metadata(partial_path)?;
    if !meta.is_file() {
        return Err(AppError::Provider(
            "partial cache path is not a file".into(),
        ));
    }
    if meta.len() == 0 {
        return Err(AppError::Provider("partial cache file is empty".into()));
    }
    if let Some(parent) = final_path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::rename(partial_path, final_path)?;
    Ok(fs::metadata(final_path)?.len())
}

/// Fail-closed, gate-aware promotion into a managed blob target.
///
/// Holds eviction exclusion (`eviction_gate -> ActiveUseRegistry.inner`) across target
/// safety checks and the no-clobber rename so registration/deletion cannot race with
/// promotion. Rejects active targets and existing targets (no silent overwrite). Callers
/// must remove/resolve existing targets only via the same exclusion mechanism before retry.
pub fn atomic_promote_partial_guarded(
    partial_path: &Path,
    final_path: &Path,
    paths: &AudioCachePaths,
    active_registry: &ActiveUseRegistry,
) -> AppResult<u64> {
    ensure_inside(&paths.root, partial_path)?;
    let safe_final = ensure_inside(&paths.root, final_path)?;
    if !partial_path.starts_with(&paths.partial) {
        return Err(AppError::Provider(
            "partial file must be inside the partial cache directory".into(),
        ));
    }
    if !safe_final.starts_with(&paths.blobs) {
        return Err(AppError::Provider(
            "final file must be inside the blob cache directory".into(),
        ));
    }
    let canon_final = normalize_for_compare(&safe_final);
    active_registry.with_eviction_exclusion(|guard| {
        if ActiveUseRegistry::is_active_key_locked(guard, &canon_final) {
            return Err(AppError::Player(
                "cannot promote into active/protected cache blob target".into(),
            ));
        }
        match fs::symlink_metadata(&safe_final) {
            Ok(_) => {
                return Err(AppError::Provider(
                    "cannot promote: managed blob target already exists (no-clobber)".into(),
                ));
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(AppError::Io(e.to_string())),
        }
        // Validate partial and perform no-clobber rename while exclusion is held.
        let meta = fs::metadata(partial_path)?;
        if !meta.is_file() {
            return Err(AppError::Provider(
                "partial cache path is not a file".into(),
            ));
        }
        if meta.len() == 0 {
            return Err(AppError::Provider("partial cache file is empty".into()));
        }
        if let Some(parent) = safe_final.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::rename(partial_path, &safe_final)?;
        Ok(fs::metadata(&safe_final)?.len())
    })?
}

pub fn file_exists_and_size(path: &Path) -> AppResult<Option<u64>> {
    match fs::metadata(path) {
        Ok(m) if m.is_file() => Ok(Some(m.len())),
        Ok(_) => Ok(None),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

pub fn record_entry(
    db: &Db,
    paths: &AudioCachePaths,
    entry: &NewAudioCacheEntry<'_>,
) -> AppResult<i64> {
    ensure_inside(&paths.root, entry.file_path)?;
    if entry.file_path.as_os_str().is_empty() {
        return Err(AppError::Provider("audio cache file path is empty".into()));
    }
    db.with(|conn| {
        let now = now_unix();
        conn.execute(
            "INSERT INTO audio_cache_entries (
                provider, provider_track_id, canonical_id, file_path, file_size, container, codec,
                bitrate_kbps, duration_ms, content_hash, state, failure_reason, created_at, updated_at,
                last_accessed_at, last_verified_at, pinned
             ) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,NULL,NULL,?15)
             ON CONFLICT(provider, provider_track_id) DO UPDATE SET
                canonical_id=excluded.canonical_id,
                file_path=excluded.file_path,
                file_size=excluded.file_size,
                container=excluded.container,
                codec=excluded.codec,
                bitrate_kbps=excluded.bitrate_kbps,
                duration_ms=excluded.duration_ms,
                content_hash=excluded.content_hash,
                state=excluded.state,
                failure_reason=excluded.failure_reason,
                updated_at=excluded.updated_at,
                pinned=excluded.pinned",
            params![
                entry.provider,
                entry.provider_track_id,
                entry.canonical_id,
                entry.file_path.to_string_lossy().to_string(),
                entry.file_size as i64,
                entry.container,
                entry.codec,
                entry.bitrate_kbps,
                entry.duration_ms,
                entry.content_hash,
                entry.state.as_str(),
                entry.failure_reason,
                now,
                now,
                if entry.pinned { 1 } else { 0 },
            ],
        )?;
        let id = conn.query_row(
            "SELECT id FROM audio_cache_entries WHERE provider = ?1 AND provider_track_id = ?2",
            params![entry.provider, entry.provider_track_id],
            |r| r.get(0),
        )?;
        Ok(id)
    })
}

fn row_to_entry(row: &rusqlite::Row<'_>) -> rusqlite::Result<AudioCacheEntry> {
    let state_str: String = row.get(11)?;
    let state = AudioCacheState::parse(&state_str).unwrap_or(AudioCacheState::Failed);
    let pinned_i: i64 = row.get(17)?;
    Ok(AudioCacheEntry {
        id: row.get(0)?,
        provider: row.get(1)?,
        provider_track_id: row.get(2)?,
        canonical_id: row.get(3)?,
        file_path: row.get(4)?,
        file_size: row.get(5)?,
        container: row.get(6)?,
        codec: row.get(7)?,
        bitrate_kbps: row.get(8)?,
        duration_ms: row.get(9)?,
        content_hash: row.get(10)?,
        state,
        failure_reason: row.get(12)?,
        created_at: row.get(13)?,
        updated_at: row.get(14)?,
        last_accessed_at: row.get(15)?,
        last_verified_at: row.get(16)?,
        pinned: pinned_i != 0,
    })
}

const ENTRY_SELECT: &str = "SELECT id, provider, provider_track_id, canonical_id, file_path, file_size, container, codec, bitrate_kbps, duration_ms, content_hash, state, failure_reason, created_at, updated_at, last_accessed_at, last_verified_at, pinned FROM audio_cache_entries";

pub fn get_entry(
    db: &Db,
    provider: &str,
    provider_track_id: &str,
) -> AppResult<Option<AudioCacheEntry>> {
    db.with(|conn| {
        conn.query_row(
            &format!("{ENTRY_SELECT} WHERE provider = ?1 AND provider_track_id = ?2"),
            params![provider, provider_track_id],
            row_to_entry,
        )
        .optional()
        .map_err(Into::into)
    })
}

pub fn list_entries(db: &Db) -> AppResult<Vec<AudioCacheEntry>> {
    db.with(|conn| {
        let mut stmt = conn.prepare(&format!("{ENTRY_SELECT} ORDER BY id ASC"))?;
        let rows = stmt.query_map([], row_to_entry)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
    })
}

/// Returns a ready entry only if it exists, is marked ready, has a valid in-root path,
/// and the backing file exists with matching size. Invalid/missing/quarantined entries
/// are never returned as playable.
pub fn get_playable_ready_entry(
    db: &Db,
    paths: &AudioCachePaths,
    provider: &str,
    provider_track_id: &str,
) -> AppResult<Option<AudioCacheEntry>> {
    let Some(entry) = get_entry(db, provider, provider_track_id)? else {
        return Ok(None);
    };
    if entry.state != AudioCacheState::Ready || entry.file_size <= 0 {
        return Ok(None);
    }
    let p = PathBuf::from(&entry.file_path);
    if ensure_inside(&paths.root, &p).is_err() {
        return Ok(None);
    }
    match file_exists_and_size(&p)? {
        Some(size) if size as i64 == entry.file_size => Ok(Some(entry)),
        _ => Ok(None),
    }
}

/// Updates `last_accessed_at` (and `updated_at`) for a cache entry when it is used for playback.
/// Best-effort helper; callers should treat failures as non-fatal.
pub fn touch_last_accessed(db: &Db, provider: &str, provider_track_id: &str) -> AppResult<bool> {
    let now = now_unix();
    db.with(|conn| {
        let n = conn.execute(
            "UPDATE audio_cache_entries SET last_accessed_at = ?1, updated_at = ?1 WHERE provider = ?2 AND provider_track_id = ?3 AND state = 'ready'",
            params![now, provider, provider_track_id],
        )?;
        Ok(n > 0)
    })
}

/// Removes a cache entry and its blob file. Fail-closed for blob deletion:
/// requires `active_registry` to establish safe non-active state under eviction exclusion.
/// If safe deletion cannot be established (no registry, active/protected, in-flight, or sharing/error),
/// the file/row is not deleted and `Ok(false)` is returned.
pub fn remove_entry(
    db: &Db,
    paths: &AudioCachePaths,
    provider: &str,
    provider_track_id: &str,
    active_registry: Option<&ActiveUseRegistry>,
) -> AppResult<bool> {
    let Some(entry) = get_entry(db, provider, provider_track_id)? else {
        return Ok(false);
    };
    let Some(reg) = active_registry else {
        // B1/B2: no safe deletion proof without registry/exclusion.
        return Ok(false);
    };
    let key = (provider.to_string(), provider_track_id.to_string());
    let inflight = list_inflight_ingest_provider_tracks(db)?;
    if inflight.contains(&key) {
        return Ok(false);
    }
    let path = PathBuf::from(&entry.file_path);
    let Ok(safe_path) = ensure_inside(&paths.root, &path) else {
        return Ok(false);
    };
    if !safe_path.starts_with(&paths.blobs) {
        return Ok(false);
    }
    let canon = normalize_for_compare(&safe_path);
    let delete_result = reg.with_eviction_exclusion(|guard| {
        if ActiveUseRegistry::is_active_key_locked(guard, &canon) {
            return Ok::<bool, std::io::Error>(false);
        }
        match fs::remove_file(&safe_path) {
            Ok(()) => Ok(true),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(true),
            Err(e) if is_sharing_violation(&e) => Ok(false),
            Err(_) => Ok(false),
        }
    })??;
    if !delete_result {
        return Ok(false);
    }
    // Registry refcount state is unchanged by file deletion; delete DB row only after safe file handling.
    match db.with(|conn| {
        conn.execute(
            "DELETE FROM audio_cache_entries WHERE provider = ?1 AND provider_track_id = ?2",
            params![provider, provider_track_id],
        )
        .map(|n| n > 0)
        .map_err(Into::into)
    }) {
        Ok(true) => Ok(true),
        Ok(false) | Err(_) => {
            // Blob removed but DB index not deleted: quarantine so a missing blob is not treated as Ready.
            let _ = quarantine_entry_after_blob_removed(
                db,
                provider,
                provider_track_id,
                "blob_removed_db_delete_failed",
            );
            Ok(false)
        }
    }
}

pub fn total_cache_usage_bytes(db: &Db) -> AppResult<u64> {
    db.with(|conn| {
        let total: Option<i64> = conn.query_row(
            "SELECT SUM(file_size) FROM audio_cache_entries WHERE state = 'ready'",
            [],
            |r| r.get(0),
        )?;
        Ok(total.unwrap_or(0).max(0) as u64)
    })
}

/// Resolves the configured cache limit from `provider_settings`.
///
/// Missing/invalid values safely resolve to the 20 GB default. Only the explicit
/// `"unlimited"` marker enables unlimited mode.
pub fn get_cache_limit_setting(db: &Db) -> AppResult<CacheLimitSetting> {
    db.with(|conn| {
        let raw: Option<String> = conn
            .query_row(
                "SELECT value FROM provider_settings WHERE key = ?1",
                params![CACHE_LIMIT_SETTING_KEY],
                |r| r.get(0),
            )
            .optional()?;
        let Some(raw) = raw else {
            return Ok(CacheLimitSetting::Limited(DEFAULT_CACHE_LIMIT_BYTES));
        };
        let trimmed = raw.trim();
        if trimmed.eq_ignore_ascii_case(CACHE_LIMIT_UNLIMITED_VALUE) {
            return Ok(CacheLimitSetting::Unlimited);
        }
        match trimmed.parse::<u64>() {
            Ok(bytes) if bytes > 0 => Ok(CacheLimitSetting::Limited(bytes)),
            _ => Ok(CacheLimitSetting::Limited(DEFAULT_CACHE_LIMIT_BYTES)),
        }
    })
}

/// Returns whether unlimited cache mode is enabled.
pub fn is_cache_unlimited(db: &Db) -> AppResult<bool> {
    Ok(matches!(
        get_cache_limit_setting(db)?,
        CacheLimitSetting::Unlimited
    ))
}

/// Persists a finite cache limit in bytes. `bytes` must be > 0.
pub fn set_cache_limit_bytes(db: &Db, bytes: u64) -> AppResult<()> {
    if bytes == 0 {
        return Err(AppError::Provider(
            "cache limit must be greater than 0 (use unlimited for no size limit)".into(),
        ));
    }
    set_cache_limit(db, CacheLimitSetting::Limited(bytes))
}

/// Persists cache limit setting (finite bytes or unlimited).
pub fn set_cache_limit(db: &Db, setting: CacheLimitSetting) -> AppResult<()> {
    let value = match setting {
        CacheLimitSetting::Unlimited => CACHE_LIMIT_UNLIMITED_VALUE.to_string(),
        CacheLimitSetting::Limited(bytes) => {
            if bytes == 0 {
                return Err(AppError::Provider(
                    "cache limit must be greater than 0 (use unlimited for no size limit)".into(),
                ));
            }
            bytes.to_string()
        }
    };
    db.with(|conn| {
        conn.execute(
            "INSERT INTO provider_settings (key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![CACHE_LIMIT_SETTING_KEY, value],
        )?;
        Ok(())
    })
}

/// Total persistent cache usage in bytes from Ready cache index entries.
pub fn get_cache_usage_bytes(db: &Db) -> AppResult<u64> {
    total_cache_usage_bytes(db)
}

/// Number of Ready cached tracks in the cache index (`state = 'ready'`).
pub fn count_ready_cached_tracks(db: &Db) -> AppResult<u64> {
    db.with(|conn| {
        let count: i64 = conn.query_row(
            "SELECT COUNT(*) FROM audio_cache_entries WHERE state = 'ready'",
            [],
            |r| r.get(0),
        )?;
        Ok(count.max(0) as u64)
    })
}

/// Returns cache statistics: usage, Ready track count, resolved limit, and unlimited flag.
pub fn get_cache_stats(db: &Db) -> AppResult<CacheStats> {
    let limit = get_cache_limit_setting(db)?;
    Ok(CacheStats {
        usage_bytes: get_cache_usage_bytes(db)?,
        ready_track_count: count_ready_cached_tracks(db)?,
        unlimited: matches!(limit, CacheLimitSetting::Unlimited),
        limit,
    })
}

fn list_inflight_ingest_provider_tracks(db: &Db) -> AppResult<HashSet<(String, String)>> {
    db.with(|conn| {
        let mut stmt = conn.prepare(
            "SELECT provider, provider_track_id FROM audio_ingest_jobs WHERE state IN ('queued','running','retrying')",
        )?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
        let mut set = HashSet::new();
        for row in rows {
            set.insert(row?);
        }
        Ok(set)
    })
}

/// Returns eviction candidates (LRU first) excluding pinned, protected provider/track IDs,
/// actively-used blob paths, invalid/unsafe paths, and in-flight ingest jobs.
/// No files are deleted by this function.
pub fn list_eviction_candidates(
    db: &Db,
    paths: &AudioCachePaths,
    protected_provider_tracks: &HashSet<(String, String)>,
    active_registry: Option<&ActiveUseRegistry>,
) -> AppResult<Vec<AudioCacheEntry>> {
    let inflight = list_inflight_ingest_provider_tracks(db)?;
    let active_paths = active_registry.map(|r| r.snapshot_active_paths());
    let entries = list_entries(db)?;
    let mut candidates: Vec<AudioCacheEntry> = entries
        .into_iter()
        .filter(|e| {
            if e.state != AudioCacheState::Ready || e.pinned {
                return false;
            }
            let key = (e.provider.clone(), e.provider_track_id.clone());
            if protected_provider_tracks.contains(&key) || inflight.contains(&key) {
                return false;
            }
            let p = PathBuf::from(&e.file_path);
            let Ok(safe) = ensure_inside(&paths.root, &p) else {
                return false;
            };
            if !safe.starts_with(&paths.blobs) {
                return false;
            }
            if let Some(active) = &active_paths {
                if active.contains(&normalize_for_compare(&safe)) {
                    return false;
                }
            }
            true
        })
        .collect();
    candidates.sort_by(|a, b| {
        let a_key = a
            .last_accessed_at
            .unwrap_or(a.last_verified_at.unwrap_or(a.updated_at));
        let b_key = b
            .last_accessed_at
            .unwrap_or(b.last_verified_at.unwrap_or(b.updated_at));
        a_key.cmp(&b_key).then(a.id.cmp(&b.id))
    });
    Ok(candidates)
}

/// Outcome of a single safe eviction/removal attempt for a Ready cache entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum EvictAttemptOutcome {
    Removed {
        bytes: u64,
    },
    /// Skipped because deletion could not be proven safe (active/protected, in-flight, pinned,
    /// missing registry proof, invalid/unsafe entry, sharing violation treated as protected, etc.).
    Protected,
    /// A filesystem or database failure prevented safe removal.
    Failed,
}

/// Best-effort consistency repair after a blob has been safely removed/missing but the DB row
/// could not be deleted: mark the entry non-Ready so it is never treated as a valid/playable/
/// accounted Ready cache entry. Uses existing state semantics; startup reconciliation can
/// re-evaluate/repair quarantined records.
fn quarantine_entry_after_blob_removed(
    db: &Db,
    provider: &str,
    provider_track_id: &str,
    reason: &str,
) -> bool {
    let now = now_unix();
    db.with(|conn| {
        conn.execute(
            "UPDATE audio_cache_entries SET state = 'quarantined', failure_reason = ?1, updated_at = ?2, last_verified_at = ?2 WHERE provider = ?3 AND provider_track_id = ?4",
            params![reason, now, provider, provider_track_id],
        )
        .map(|n| n > 0)
        .map_err(Into::into)
    })
    .unwrap_or(false)
}

/// Attempts to evict a single ready entry safely. Skips if pinned, actively used, in-flight,
/// invalid/unsafe, or when safe deletion cannot be proven. File removal happens under eviction
/// exclusion and the DB row is removed only after the file operation is handled safely.
/// If the blob was removed but DB deletion fails, the entry is quarantined (non-Ready) so it
/// cannot remain a valid Ready entry; the attempt is reported as failed (not removed).
fn try_evict_entry_detailed(
    db: &Db,
    paths: &AudioCachePaths,
    provider: &str,
    provider_track_id: &str,
    protected_provider_tracks: &HashSet<(String, String)>,
    active_registry: Option<&ActiveUseRegistry>,
) -> AppResult<EvictAttemptOutcome> {
    let Some(entry) = get_entry(db, provider, provider_track_id)? else {
        return Ok(EvictAttemptOutcome::Protected);
    };
    if entry.state != AudioCacheState::Ready || entry.pinned || entry.file_size <= 0 {
        return Ok(EvictAttemptOutcome::Protected);
    }
    let key = (provider.to_string(), provider_track_id.to_string());
    if protected_provider_tracks.contains(&key) {
        return Ok(EvictAttemptOutcome::Protected);
    }
    let inflight = list_inflight_ingest_provider_tracks(db)?;
    if inflight.contains(&key) {
        return Ok(EvictAttemptOutcome::Protected);
    }
    let raw_path = PathBuf::from(&entry.file_path);
    let Ok(safe_path) = ensure_inside(&paths.root, &raw_path) else {
        return Ok(EvictAttemptOutcome::Protected);
    };
    if !safe_path.starts_with(&paths.blobs) {
        return Ok(EvictAttemptOutcome::Protected);
    }
    let Some(reg) = active_registry else {
        // Fail closed: no safe deletion proof without registry/exclusion.
        return Ok(EvictAttemptOutcome::Protected);
    };
    let canon = normalize_for_compare(&safe_path);
    #[cfg(test)]
    crate::audio_cache::test_hooks::maybe_pause_before_eviction_delete(&canon);

    // Hold eviction exclusion across final active check + file delete to prevent TOCTOU with registration.
    // Sharing violations are treated as protected/in-use (fail closed). Other fs errors are failures.
    let file_op = reg.with_eviction_exclusion(|guard| {
        if ActiveUseRegistry::is_active_key_locked(guard, &canon) {
            return Ok::<(&'static str), std::io::Error>("protected");
        }
        match fs::remove_file(&safe_path) {
            Ok(()) => Ok("deleted"),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok("deleted"),
            Err(e) if is_sharing_violation(&e) => Ok("protected"),
            Err(_) => Ok("failed"),
        }
    })??;
    match file_op {
        "protected" => return Ok(EvictAttemptOutcome::Protected),
        "failed" => return Ok(EvictAttemptOutcome::Failed),
        "deleted" => {}
        _ => return Ok(EvictAttemptOutcome::Failed),
    }

    // Registry refcount state is unchanged by file deletion; delete DB row only after safe file handling.
    let deleted_res = db.with(|conn| {
        conn.execute(
            "DELETE FROM audio_cache_entries WHERE provider = ?1 AND provider_track_id = ?2 AND state = 'ready' AND pinned = 0",
            params![provider, provider_track_id],
        )
        .map(|n| n > 0)
        .map_err(Into::into)
    });
    match deleted_res {
        Ok(true) => Ok(EvictAttemptOutcome::Removed {
            bytes: entry.file_size.max(0) as u64,
        }),
        Ok(false) | Err(_) => {
            // Blob is already removed/missing but DB index was not deleted: quarantine to ensure the
            // missing blob is never treated as a valid Ready entry. Not reported as removed.
            let _ = quarantine_entry_after_blob_removed(
                db,
                provider,
                provider_track_id,
                "blob_removed_db_delete_failed",
            );
            Ok(EvictAttemptOutcome::Failed)
        }
    }
}

/// Attempts to evict a single ready entry safely. Returns `Ok(true)` only when removed.
pub fn try_evict_entry(
    db: &Db,
    paths: &AudioCachePaths,
    provider: &str,
    provider_track_id: &str,
    protected_provider_tracks: &HashSet<(String, String)>,
    active_registry: Option<&ActiveUseRegistry>,
) -> AppResult<bool> {
    match try_evict_entry_detailed(
        db,
        paths,
        provider,
        provider_track_id,
        protected_provider_tracks,
        active_registry,
    )? {
        EvictAttemptOutcome::Removed { .. } => Ok(true),
        EvictAttemptOutcome::Protected | EvictAttemptOutcome::Failed => Ok(false),
    }
}

/// Controlled/manual eviction helper. Removes entries explicitly selected by candidate ordering
/// until `target_bytes` usage is reached or candidates end. Safe to call outside playback hot path.
/// Returns removed `(provider, provider_track_id)` pairs (compatibility API).
pub fn evict_ready_entries_to_target(
    db: &Db,
    paths: &AudioCachePaths,
    target_bytes: u64,
    protected_provider_tracks: &HashSet<(String, String)>,
    active_registry: Option<&ActiveUseRegistry>,
) -> AppResult<Vec<(String, String)>> {
    let (removed, _bytes_freed) = evict_ready_entries_to_target_detailed(
        db,
        paths,
        target_bytes,
        protected_provider_tracks,
        active_registry,
    )?;
    Ok(removed)
}

fn evict_ready_entries_to_target_detailed(
    db: &Db,
    paths: &AudioCachePaths,
    target_bytes: u64,
    protected_provider_tracks: &HashSet<(String, String)>,
    active_registry: Option<&ActiveUseRegistry>,
) -> AppResult<(Vec<(String, String)>, u64)> {
    let mut usage = total_cache_usage_bytes(db)?;
    if usage <= target_bytes {
        return Ok((Vec::new(), 0));
    }
    let candidates =
        list_eviction_candidates(db, paths, protected_provider_tracks, active_registry)?;
    let mut removed = Vec::new();
    let mut bytes_freed = 0u64;
    for candidate in candidates {
        if usage <= target_bytes {
            break;
        }
        match try_evict_entry_detailed(
            db,
            paths,
            &candidate.provider,
            &candidate.provider_track_id,
            protected_provider_tracks,
            active_registry,
        )? {
            EvictAttemptOutcome::Removed { bytes } => {
                usage = usage.saturating_sub(bytes);
                bytes_freed = bytes_freed.saturating_add(bytes);
                removed.push((candidate.provider, candidate.provider_track_id));
            }
            EvictAttemptOutcome::Protected | EvictAttemptOutcome::Failed => {}
        }
    }
    Ok((removed, bytes_freed))
}

/// Clears all eligible Ready cached audio entries (best-effort, safe).
/// Never deletes entries protected by the active-use registry, in-flight ingest, or pinned state.
/// Repeated calls are safe.
pub fn clear_eligible_cache_entries(
    db: &Db,
    paths: &AudioCachePaths,
    active_registry: &ActiveUseRegistry,
) -> AppResult<ClearCacheResult> {
    let entries = list_entries(db)?;
    let protected = HashSet::new();
    let mut result = ClearCacheResult::default();
    for entry in entries {
        if entry.state != AudioCacheState::Ready {
            continue;
        }
        match try_evict_entry_detailed(
            db,
            paths,
            &entry.provider,
            &entry.provider_track_id,
            &protected,
            Some(active_registry),
        )? {
            EvictAttemptOutcome::Removed { bytes } => {
                result.entries_removed = result.entries_removed.saturating_add(1);
                result.bytes_removed = result.bytes_removed.saturating_add(bytes);
            }
            EvictAttemptOutcome::Protected => {
                result.entries_protected = result.entries_protected.saturating_add(1);
            }
            EvictAttemptOutcome::Failed => {
                result.entries_failed = result.entries_failed.saturating_add(1);
            }
        }
    }
    Ok(result)
}

/// Returns serializable cache status (usage, ready count, limit/unlimited).
pub fn get_cache_status(db: &Db) -> AppResult<CacheStatus> {
    Ok(get_cache_stats(db)?.into())
}

/// Enforces the currently configured cache limit and returns eviction statistics.
/// Unlimited mode skips size-based eviction. Never interrupts playback.
pub fn enforce_cache_limit_with_stats(
    db: &Db,
    paths: &AudioCachePaths,
    active_registry: &ActiveUseRegistry,
) -> AppResult<EnforceCacheLimitResult> {
    let usage_before = total_cache_usage_bytes(db)?;
    let (unlimited, limit_bytes, limit_for_evict) = match get_cache_limit_setting(db)? {
        CacheLimitSetting::Unlimited => (true, None, None),
        CacheLimitSetting::Limited(bytes) => (false, Some(bytes), Some(bytes)),
    };
    let (entries_evicted, bytes_freed) = if let Some(target) = limit_for_evict {
        if usage_before <= target {
            (0u64, 0u64)
        } else {
            let protected = HashSet::new();
            let (removed, freed) = evict_ready_entries_to_target_detailed(
                db,
                paths,
                target,
                &protected,
                Some(active_registry),
            )?;
            (removed.len() as u64, freed)
        }
    } else {
        (0u64, 0u64)
    };
    let usage_after = total_cache_usage_bytes(db)?;
    Ok(EnforceCacheLimitResult {
        entries_evicted,
        bytes_freed,
        usage_bytes_before: usage_before,
        usage_bytes_after: usage_after,
        unlimited,
        limit_bytes,
    })
}

/// Automatic LRU eviction when cache usage exceeds the configured finite limit.
/// No size-based eviction is performed when unlimited mode is enabled.
/// Runs outside playback hot path and outside long DB-critical sections; safe to no-op under limit/unlimited.
pub fn enforce_cache_limit(
    db: &Db,
    paths: &AudioCachePaths,
    active_registry: Option<&ActiveUseRegistry>,
) -> AppResult<Vec<(String, String)>> {
    let limit = match get_cache_limit_setting(db)? {
        CacheLimitSetting::Unlimited => return Ok(Vec::new()),
        CacheLimitSetting::Limited(bytes) => bytes,
    };
    let usage = total_cache_usage_bytes(db)?;
    if usage <= limit {
        return Ok(Vec::new());
    }
    let protected = HashSet::new();
    evict_ready_entries_to_target(db, paths, limit, &protected, active_registry)
}

pub fn remove_orphan_partial_files(paths: &AudioCachePaths) -> AppResult<usize> {
    ensure_inside(&paths.root, &paths.partial)?;
    let mut removed = 0usize;
    if !paths.partial.exists() {
        return Ok(0);
    }
    for entry in fs::read_dir(&paths.partial)? {
        let entry = entry?;
        let path = entry.path();
        if ensure_inside(&paths.root, &path).is_err() {
            continue;
        }
        let ft = entry.file_type()?;
        if ft.is_file() {
            fs::remove_file(&path)?;
            removed += 1;
        } else if ft.is_dir() {
            fs::remove_dir_all(&path)?;
            removed += 1;
        }
    }
    Ok(removed)
}

/// Best-effort blob deletion helper for managed cache blobs. B1: requires eviction exclusion and
/// non-active proof; if `active_registry` is None or deletion cannot be proven safe, does not delete.
pub fn delete_managed_blob_if_safe(
    paths: &AudioCachePaths,
    path: &Path,
    active_registry: Option<&ActiveUseRegistry>,
) -> bool {
    let Ok(safe_path) = ensure_inside(&paths.root, path) else {
        return false;
    };
    if !safe_path.starts_with(&paths.blobs) {
        return false;
    }
    let Some(reg) = active_registry else {
        return false;
    };
    let canon = normalize_for_compare(&safe_path);
    let res = reg.with_eviction_exclusion(|guard| {
        if ActiveUseRegistry::is_active_key_locked(guard, &canon) {
            return Ok::<bool, std::io::Error>(false);
        }
        match fs::remove_file(&safe_path) {
            Ok(()) => Ok(true),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(true),
            Err(e) if is_sharing_violation(&e) => Ok(false),
            Err(_) => Ok(false),
        }
    });
    matches!(res, Ok(Ok(true)))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReleaseProbeResult {
    /// Exclusive-open probe succeeded at this instant (point-in-time best-effort signal, not a guarantee).
    Releasable,
    /// File appears in use / sharing conflict at this instant.
    InUse,
    /// File missing; treat as releasable for cleanup purposes.
    Missing,
    /// Probe could not determine state due to transient error; keep protected.
    Unknown,
}

fn is_sharing_violation(e: &std::io::Error) -> bool {
    e.raw_os_error() == Some(32)
}

/// Best-effort Windows release probe for a managed cached blob.
/// Uses read access with deny-all sharing (share_mode(0)) and closes immediately on success.
/// Point-in-time signal only (TOCTOU remains), not an absolute release guarantee.
/// On non-Windows platforms returns Unknown (conservative).
pub fn probe_managed_blob_release(paths: &AudioCachePaths, path: &Path) -> ReleaseProbeResult {
    let Ok(safe) = ensure_inside(&paths.root, path) else {
        return ReleaseProbeResult::Unknown;
    };
    if !safe.starts_with(&paths.blobs) {
        return ReleaseProbeResult::Unknown;
    }
    #[cfg(windows)]
    {
        use std::fs::OpenOptions;
        use std::os::windows::fs::OpenOptionsExt;
        match OpenOptions::new().read(true).share_mode(0).open(&safe) {
            Ok(f) => {
                drop(f);
                ReleaseProbeResult::Releasable
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => ReleaseProbeResult::Missing,
            Err(e) if is_sharing_violation(&e) => ReleaseProbeResult::InUse,
            Err(_) => ReleaseProbeResult::Unknown,
        }
    }
    #[cfg(not(windows))]
    {
        let _ = safe;
        ReleaseProbeResult::Unknown
    }
}

/// Internal persistent audio storage policy. Real/remote catalog providers are always
/// `StreamingOnly` by default; permanent storage is never enabled implicitly.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioStoragePolicy {
    /// No persistent audio ingestion/storage allowed. Existing streaming behavior must remain unchanged.
    StreamingOnly,
    /// Allowed only for explicitly controlled internal test paths using a mock fetcher.
    /// Not a real provider and never enabled for production catalog ingestion.
    MockOnlyTest,
}

/// Explicit mock provider key allowed only in tests and explicitly controlled internal test paths.
/// This is not a real catalog provider.
pub const MOCK_INGEST_PROVIDER: &str = "mock_audio_ingest_test";

/// Returns the storage policy for a provider key. Unknown and future remote providers default to
/// `StreamingOnly`. Only the explicit internal mock test provider key may be `MockOnlyTest`.
pub fn storage_policy_for_provider(provider: &str) -> AudioStoragePolicy {
    if provider == MOCK_INGEST_PROVIDER {
        AudioStoragePolicy::MockOnlyTest
    } else {
        AudioStoragePolicy::StreamingOnly
    }
}

/// Returns the storage policy for a known catalog provider. All real catalog providers are
/// `StreamingOnly` by default.
pub fn storage_policy_for_catalog_provider(
    provider: crate::catalog::model::ProviderId,
) -> AudioStoragePolicy {
    let _ = provider;
    AudioStoragePolicy::StreamingOnly
}

/// Guard for future ingestion entrypoints. Real providers and unknown providers cannot enter the
/// persistent ingestion pipeline by default.
pub fn can_enter_persistent_ingest_pipeline(provider: &str, mock_test_path: bool) -> bool {
    match storage_policy_for_provider(provider) {
        AudioStoragePolicy::StreamingOnly => false,
        AudioStoragePolicy::MockOnlyTest => mock_test_path,
    }
}

/// Startup reconciliation: detects/remediates index-vs-filesystem inconsistencies inside the
/// dedicated audio-cache directory only. Never deletes unknown user files outside cache root.
/// B1: any blob file deletion must use eviction exclusion and fail closed without a safe proof;
/// when `active_registry` is None, blob files are not deleted (DB may be quarantined).
pub fn reconcile_on_startup(
    db: &Db,
    paths: &AudioCachePaths,
    active_registry: Option<&ActiveUseRegistry>,
) -> AppResult<ReconcileReport> {
    create_dirs(paths)?;
    let removed_partial_files = remove_orphan_partial_files(paths)?;
    let entries = list_entries(db)?;
    let now = now_unix();
    let mut report = ReconcileReport {
        removed_partial_files,
        missing_ready_files: 0,
        invalid_path_records: 0,
        size_mismatch_records: 0,
        quarantined_records: 0,
    };

    for entry in entries {
        let path = PathBuf::from(&entry.file_path);
        let invalid_path = ensure_inside(&paths.root, &path).is_err();
        if invalid_path {
            report.invalid_path_records += 1;
        }
        let actual = if invalid_path {
            None
        } else {
            file_exists_and_size(&path)?
        };
        let mut quarantine_reason: Option<&'static str> = None;
        match entry.state {
            AudioCacheState::Partial => {
                quarantine_reason = Some("partial_entry_not_ready");
            }
            AudioCacheState::Ready => {
                if invalid_path {
                    quarantine_reason = Some("invalid_cache_path");
                } else if actual.is_none() {
                    report.missing_ready_files += 1;
                    quarantine_reason = Some("missing_file");
                } else if actual.unwrap() as i64 != entry.file_size || entry.file_size <= 0 {
                    report.size_mismatch_records += 1;
                    quarantine_reason = Some("size_mismatch");
                }
            }
            AudioCacheState::Failed | AudioCacheState::Quarantined => {}
        }

        if let Some(reason) = quarantine_reason {
            report.quarantined_records += 1;
            db.with(|conn| {
                conn.execute(
                    "UPDATE audio_cache_entries SET state = 'quarantined', failure_reason = ?1, updated_at = ?2, last_verified_at = ?2 WHERE id = ?3",
                    params![reason, now, entry.id],
                )?;
                Ok(())
            })?;
            if matches!(entry.state, AudioCacheState::Ready) {
                if !invalid_path {
                    if let Some(size) = actual {
                        if size as i64 != entry.file_size {
                            if let Ok(safe) = ensure_inside(&paths.root, &path) {
                                // B1: fail closed without safe deletion proof; quarantine record remains.
                                let _ = delete_managed_blob_if_safe(paths, &safe, active_registry);
                            }
                        }
                    }
                }
            }
        } else if entry.state == AudioCacheState::Ready {
            db.with(|conn| {
                conn.execute(
                    "UPDATE audio_cache_entries SET last_verified_at = ?1, updated_at = ?1, failure_reason = NULL WHERE id = ?2",
                    params![now, entry.id],
                )?;
                Ok(())
            })?;
        }
    }
    Ok(report)
}

#[cfg(test)]
pub(crate) mod test_hooks {
    use std::path::{Path, PathBuf};
    use std::sync::{Condvar, Mutex, OnceLock};

    #[derive(Default)]
    struct EvictionPause {
        target: Option<PathBuf>,
        paused: bool,
        released: bool,
    }

    static EVICTION_PAUSE: OnceLock<(Mutex<EvictionPause>, Condvar)> = OnceLock::new();

    fn state() -> &'static (Mutex<EvictionPause>, Condvar) {
        EVICTION_PAUSE.get_or_init(|| (Mutex::new(EvictionPause::default()), Condvar::new()))
    }

    /// Arms a one-shot pause for `target` (canonical/normalized compare by string equality with caller key).
    /// `try_evict_entry` will notify when paused and block until `release_eviction_pause` is called.
    pub fn arm_eviction_pause(target: PathBuf) {
        let (m, _) = state();
        let mut g = m.lock().unwrap();
        *g = EvictionPause {
            target: Some(target),
            paused: false,
            released: false,
        };
    }

    pub fn wait_until_eviction_paused() {
        let (m, cv) = state();
        let mut g = m.lock().unwrap();
        while !g.paused {
            g = cv.wait(g).unwrap();
        }
    }

    pub fn release_eviction_pause() {
        let (m, cv) = state();
        let mut g = m.lock().unwrap();
        g.released = true;
        cv.notify_all();
    }

    pub fn clear_eviction_pause() {
        let (m, cv) = state();
        let mut g = m.lock().unwrap();
        *g = EvictionPause::default();
        cv.notify_all();
    }

    pub(crate) fn maybe_pause_before_eviction_delete(canon: &Path) {
        let (m, cv) = state();
        let mut g = m.lock().unwrap();
        let matches = g.target.as_ref().map(|t| t == canon).unwrap_or(false);
        if !matches || g.released {
            return;
        }
        g.paused = true;
        cv.notify_all();
        while !g.released {
            g = cv.wait(g).unwrap();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::Connection;
    use std::sync::atomic::{AtomicU64, Ordering};

    static CTR: AtomicU64 = AtomicU64::new(0);

    fn temp_root(label: &str) -> PathBuf {
        let n = CTR.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "noctane-audio-cache-{}-{}-{}",
            label,
            std::process::id(),
            n
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn test_db() -> Db {
        let conn = Connection::open_in_memory().unwrap();
        crate::db::migrate(&conn).unwrap();
        Db::new(conn)
    }

    fn new_entry<'a>(
        provider: &'a str,
        track: &'a str,
        path: &'a Path,
        size: u64,
        state: AudioCacheState,
        pinned: bool,
    ) -> NewAudioCacheEntry<'a> {
        NewAudioCacheEntry {
            provider,
            provider_track_id: track,
            canonical_id: None,
            file_path: path,
            file_size: size,
            container: Some("webm"),
            codec: Some("opus"),
            bitrate_kbps: Some(160),
            duration_ms: Some(1000),
            content_hash: None,
            state,
            failure_reason: None,
            pinned,
        }
    }

    #[test]
    fn database_migration_creates_audio_cache_table() {
        let conn = Connection::open_in_memory().unwrap();
        crate::db::migrate(&conn).unwrap();
        let version: i32 = conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(version, 7);
        let name: String = conn
            .query_row(
                "SELECT name FROM sqlite_master WHERE type='table' AND name='audio_cache_entries'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(name, "audio_cache_entries");
        let jobs: String = conn
            .query_row(
                "SELECT name FROM sqlite_master WHERE type='table' AND name='audio_ingest_jobs'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(jobs, "audio_ingest_jobs");
        // unique(provider, provider_track_id) enforced
        conn.execute(
            "INSERT INTO audio_cache_entries (provider, provider_track_id, file_path, file_size, state, created_at, updated_at, pinned) VALUES ('yt','id1','x',1,'ready',1,1,0)",
            [],
        ).unwrap();
        let dup = conn.execute(
            "INSERT INTO audio_cache_entries (provider, provider_track_id, file_path, file_size, state, created_at, updated_at, pinned) VALUES ('yt','id1','y',2,'ready',1,1,0)",
            [],
        );
        assert!(dup.is_err());
    }

    #[test]
    fn cache_directory_creation() {
        let root = temp_root("dirs");
        let paths = resolve_paths(&root);
        assert!(paths.root.ends_with("audio-cache"));
        create_dirs(&paths).unwrap();
        assert!(paths.blobs.is_dir());
        assert!(paths.partial.is_dir());
        assert!(paths.quarantine.is_dir());
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn safe_path_generation_and_traversal_rejection() {
        let root = temp_root("paths");
        let paths = resolve_paths(&root);
        create_dirs(&paths).unwrap();
        let p = build_final_path(&paths, "youtubemusic", "abcDEF123_-", "webm").unwrap();
        assert!(p.starts_with(&paths.blobs));
        assert!(build_final_path(&paths, "../evil", "id", "webm").is_err());
        assert!(build_final_path(&paths, "yt", "../id", "webm").is_err());
        assert!(build_final_path(&paths, "yt", "id/../../x", "webm").is_err());
        assert!(create_partial_path(&paths, "..", "id").is_err());
        let partial = create_partial_path(&paths, "youtubemusic", "abcDEF123_-").unwrap();
        assert!(partial.starts_with(&paths.partial));
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn partial_to_final_atomic_promotion_and_no_incomplete_exposure() {
        let root = temp_root("promote");
        let paths = resolve_paths(&root);
        create_dirs(&paths).unwrap();
        let db = test_db();
        let partial = create_partial_path(&paths, "youtubemusic", "vid1").unwrap();
        let final_path = build_final_path(&paths, "youtubemusic", "vid1", "webm").unwrap();
        fs::write(&partial, b"complete-audio-bytes").unwrap();
        assert!(
            get_playable_ready_entry(&db, &paths, "youtubemusic", "vid1")
                .unwrap()
                .is_none()
        );
        let size = atomic_promote_partial(&partial, &final_path, &paths).unwrap();
        assert!(!partial.exists());
        assert!(final_path.exists());
        assert_eq!(size, b"complete-audio-bytes".len() as u64);
        record_entry(
            &db,
            &paths,
            &new_entry(
                "youtubemusic",
                "vid1",
                &final_path,
                size,
                AudioCacheState::Ready,
                false,
            ),
        )
        .unwrap();
        assert!(
            get_playable_ready_entry(&db, &paths, "youtubemusic", "vid1")
                .unwrap()
                .is_some()
        );
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn missing_file_detection_size_mismatch_and_invalid_not_playable() {
        let root = temp_root("invalid");
        let paths = resolve_paths(&root);
        create_dirs(&paths).unwrap();
        let db = test_db();
        let final_path = build_final_path(&paths, "youtubemusic", "vid2", "webm").unwrap();
        fs::create_dir_all(final_path.parent().unwrap()).unwrap();
        fs::write(&final_path, b"12345").unwrap();
        record_entry(
            &db,
            &paths,
            &new_entry(
                "youtubemusic",
                "vid2",
                &final_path,
                5,
                AudioCacheState::Ready,
                false,
            ),
        )
        .unwrap();
        assert!(
            get_playable_ready_entry(&db, &paths, "youtubemusic", "vid2")
                .unwrap()
                .is_some()
        );
        fs::write(&final_path, b"123").unwrap();
        assert!(
            get_playable_ready_entry(&db, &paths, "youtubemusic", "vid2")
                .unwrap()
                .is_none()
        );
        fs::remove_file(&final_path).unwrap();
        assert!(
            get_playable_ready_entry(&db, &paths, "youtubemusic", "vid2")
                .unwrap()
                .is_none()
        );
        let p3 = build_final_path(&paths, "youtubemusic", "vid3", "webm").unwrap();
        fs::write(&p3, b"abc").unwrap();
        record_entry(
            &db,
            &paths,
            &new_entry(
                "youtubemusic",
                "vid3",
                &p3,
                3,
                AudioCacheState::Partial,
                false,
            ),
        )
        .unwrap();
        assert!(
            get_playable_ready_entry(&db, &paths, "youtubemusic", "vid3")
                .unwrap()
                .is_none()
        );
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn cache_usage_lru_candidates_pinned_and_active_protection() {
        let root = temp_root("usage");
        let paths = resolve_paths(&root);
        create_dirs(&paths).unwrap();
        let db = test_db();
        for (id, size, pinned, last_access) in [
            ("a", 100u64, false, 10i64),
            ("b", 200u64, true, 5i64),
            ("c", 300u64, false, 20i64),
            ("d", 400u64, false, 1i64),
        ] {
            let p = build_final_path(&paths, "yt", id, "webm").unwrap();
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(&p, vec![0u8; size as usize]).unwrap();
            record_entry(
                &db,
                &paths,
                &new_entry("yt", id, &p, size, AudioCacheState::Ready, pinned),
            )
            .unwrap();
            db.with(|conn| {
                conn.execute(
                    "UPDATE audio_cache_entries SET last_accessed_at = ?1, updated_at = ?1 WHERE provider='yt' AND provider_track_id=?2",
                    params![last_access, id],
                )?;
                Ok(())
            })
            .unwrap();
        }
        assert_eq!(total_cache_usage_bytes(&db).unwrap(), 1000);
        let mut protected = HashSet::new();
        protected.insert(("yt".to_string(), "c".to_string()));
        let registry = ActiveUseRegistry::new();
        let candidates =
            list_eviction_candidates(&db, &paths, &protected, Some(&registry)).unwrap();
        let ids: Vec<String> = candidates
            .into_iter()
            .map(|e| e.provider_track_id)
            .collect();
        assert_eq!(ids, vec!["d".to_string(), "a".to_string()]);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn orphan_partial_cleanup_and_startup_reconciliation() {
        let root = temp_root("reconcile");
        let paths = resolve_paths(&root);
        create_dirs(&paths).unwrap();
        let db = test_db();
        let orphan = paths.partial.join("orphan.part");
        fs::write(&orphan, b"partial").unwrap();
        fs::create_dir_all(paths.partial.join("orphan_dir")).unwrap();
        let missing = build_final_path(&paths, "yt", "missing", "webm").unwrap();
        record_entry(
            &db,
            &paths,
            &new_entry("yt", "missing", &missing, 10, AudioCacheState::Ready, false),
        )
        .unwrap();
        let p_partial = build_final_path(&paths, "yt", "partialdb", "webm").unwrap();
        fs::create_dir_all(p_partial.parent().unwrap()).unwrap();
        fs::write(&p_partial, b"abc").unwrap();
        record_entry(
            &db,
            &paths,
            &new_entry(
                "yt",
                "partialdb",
                &p_partial,
                3,
                AudioCacheState::Partial,
                false,
            ),
        )
        .unwrap();
        let mism = build_final_path(&paths, "yt", "mism", "webm").unwrap();
        fs::create_dir_all(mism.parent().unwrap()).unwrap();
        fs::write(&mism, b"abcd").unwrap();
        record_entry(
            &db,
            &paths,
            &new_entry("yt", "mism", &mism, 99, AudioCacheState::Ready, false),
        )
        .unwrap();
        db.with(|conn| {
            conn.execute(
                "INSERT INTO audio_cache_entries (provider, provider_track_id, file_path, file_size, state, created_at, updated_at, pinned) VALUES ('yt','bad','C:/outside/evil.bin',10,'ready',1,1,0)",
                [],
            )?;
            Ok(())
        }).unwrap();

        let reg = ActiveUseRegistry::new();
        let report = reconcile_on_startup(&db, &paths, Some(&reg)).unwrap();
        assert_eq!(report.removed_partial_files, 2);
        assert_eq!(report.missing_ready_files, 1);
        assert!(report.invalid_path_records >= 1);
        assert_eq!(report.size_mismatch_records, 1);
        assert!(report.quarantined_records >= 4);
        assert!(!paths.partial.join("orphan.part").exists());
        assert!(!paths.partial.join("orphan_dir").exists());
        assert!(!mism.exists());
        assert!(get_playable_ready_entry(&db, &paths, "yt", "missing")
            .unwrap()
            .is_none());
        assert!(get_playable_ready_entry(&db, &paths, "yt", "partialdb")
            .unwrap()
            .is_none());
        assert!(get_playable_ready_entry(&db, &paths, "yt", "bad")
            .unwrap()
            .is_none());
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn restart_persistence_of_indexed_entries() {
        let root = temp_root("restart");
        let paths = resolve_paths(&root);
        create_dirs(&paths).unwrap();
        let db_path = root.join("test.db");
        let final_path = build_final_path(&paths, "yt", "persisted", "webm").unwrap();
        fs::create_dir_all(final_path.parent().unwrap()).unwrap();
        fs::write(&final_path, b"persisted-bytes").unwrap();
        {
            let conn = Connection::open(&db_path).unwrap();
            crate::db::migrate(&conn).unwrap();
            let db = Db::new(conn);
            record_entry(
                &db,
                &paths,
                &new_entry(
                    "yt",
                    "persisted",
                    &final_path,
                    b"persisted-bytes".len() as u64,
                    AudioCacheState::Ready,
                    false,
                ),
            )
            .unwrap();
        }
        {
            let conn = Connection::open(&db_path).unwrap();
            crate::db::migrate(&conn).unwrap();
            let db = Db::new(conn);
            let reg = ActiveUseRegistry::new();
            reconcile_on_startup(&db, &paths, Some(&reg)).unwrap();
            let entry = get_playable_ready_entry(&db, &paths, "yt", "persisted").unwrap();
            assert!(entry.is_some());
            assert_eq!(entry.unwrap().provider_track_id, "persisted");
        }
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn touch_last_accessed_updates_ready_entry() {
        let root = temp_root("touch");
        let paths = resolve_paths(&root);
        create_dirs(&paths).unwrap();
        let db = test_db();
        let final_path = build_final_path(&paths, "youtubemusic", "vidtouch", "webm").unwrap();
        fs::create_dir_all(final_path.parent().unwrap()).unwrap();
        fs::write(&final_path, b"abc").unwrap();
        record_entry(
            &db,
            &paths,
            &new_entry(
                "youtubemusic",
                "vidtouch",
                &final_path,
                3,
                AudioCacheState::Ready,
                false,
            ),
        )
        .unwrap();
        let before = get_entry(&db, "youtubemusic", "vidtouch").unwrap().unwrap();
        assert!(before.last_accessed_at.is_none());
        assert!(touch_last_accessed(&db, "youtubemusic", "vidtouch").unwrap());
        let after = get_entry(&db, "youtubemusic", "vidtouch").unwrap().unwrap();
        assert!(after.last_accessed_at.is_some());
        assert!(after.updated_at >= before.updated_at);
        // Non-ready/unknown should not be updated as ready-use.
        assert!(!touch_last_accessed(&db, "youtubemusic", "missing").unwrap());
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn real_providers_default_to_streaming_only_and_mock_is_controlled() {
        assert_eq!(
            storage_policy_for_provider("youtubemusic"),
            AudioStoragePolicy::StreamingOnly
        );
        assert_eq!(
            storage_policy_for_provider("soundcloud"),
            AudioStoragePolicy::StreamingOnly
        );
        assert_eq!(
            storage_policy_for_provider("massive"),
            AudioStoragePolicy::StreamingOnly
        );
        assert_eq!(
            storage_policy_for_provider("some_future_provider"),
            AudioStoragePolicy::StreamingOnly
        );
        assert_eq!(
            storage_policy_for_provider(""),
            AudioStoragePolicy::StreamingOnly
        );
        assert_eq!(
            storage_policy_for_catalog_provider(crate::catalog::model::ProviderId::YouTubeMusic),
            AudioStoragePolicy::StreamingOnly
        );
        assert_eq!(
            storage_policy_for_catalog_provider(crate::catalog::model::ProviderId::Soundcloud),
            AudioStoragePolicy::StreamingOnly
        );
        assert_eq!(
            storage_policy_for_catalog_provider(crate::catalog::model::ProviderId::Massive),
            AudioStoragePolicy::StreamingOnly
        );
        assert_eq!(
            storage_policy_for_provider(MOCK_INGEST_PROVIDER),
            AudioStoragePolicy::MockOnlyTest
        );
        assert!(!can_enter_persistent_ingest_pipeline("youtubemusic", false));
        assert!(!can_enter_persistent_ingest_pipeline("youtubemusic", true));
        assert!(!can_enter_persistent_ingest_pipeline("soundcloud", true));
        assert!(!can_enter_persistent_ingest_pipeline("massive", true));
        assert!(!can_enter_persistent_ingest_pipeline(
            "unknown_remote",
            true
        ));
        assert!(!can_enter_persistent_ingest_pipeline(
            MOCK_INGEST_PROVIDER,
            false
        ));
        assert!(can_enter_persistent_ingest_pipeline(
            MOCK_INGEST_PROVIDER,
            true
        ));
    }

    #[test]
    fn migrate_v5_to_v6_preserves_audio_cache_entries_and_is_idempotent() {
        let root = temp_root("v5-v6-migrate");
        let db_path = root.join("v5.db");
        {
            let conn = Connection::open(&db_path).unwrap();
            conn.execute_batch("PRAGMA journal_mode = WAL; PRAGMA foreign_keys = ON;")
                .unwrap();
            // Realistic v5 schema baseline (library/catalog/provider tables + v5 audio cache).
            conn.execute_batch(
                "
                CREATE TABLE artists (id INTEGER PRIMARY KEY);
                CREATE TABLE albums (id INTEGER PRIMARY KEY);
                CREATE TABLE tracks (id INTEGER PRIMARY KEY);
                CREATE TABLE playlists (id INTEGER PRIMARY KEY);
                CREATE TABLE playlist_tracks (id INTEGER PRIMARY KEY);
                CREATE TABLE liked_tracks (track_id INTEGER PRIMARY KEY);
                CREATE TABLE catalog_cache (key TEXT PRIMARY KEY, payload TEXT NOT NULL, fetched_at INTEGER NOT NULL);
                CREATE TABLE provider_settings (key TEXT PRIMARY KEY, value TEXT NOT NULL);
                CREATE TABLE audio_cache_entries (
                    id                INTEGER PRIMARY KEY AUTOINCREMENT,
                    provider          TEXT NOT NULL,
                    provider_track_id TEXT NOT NULL,
                    canonical_id      TEXT,
                    file_path         TEXT NOT NULL,
                    file_size         INTEGER NOT NULL,
                    container         TEXT,
                    codec             TEXT,
                    bitrate_kbps      INTEGER,
                    duration_ms       INTEGER,
                    content_hash      TEXT,
                    state             TEXT NOT NULL,
                    failure_reason    TEXT,
                    created_at        INTEGER NOT NULL,
                    updated_at        INTEGER NOT NULL,
                    last_accessed_at  INTEGER,
                    last_verified_at  INTEGER,
                    pinned            INTEGER NOT NULL DEFAULT 0,
                    UNIQUE(provider, provider_track_id)
                );
                CREATE INDEX idx_audio_cache_entries_state ON audio_cache_entries(state);
                CREATE INDEX idx_audio_cache_entries_last_accessed ON audio_cache_entries(last_accessed_at);
                CREATE INDEX idx_audio_cache_entries_pinned_state ON audio_cache_entries(pinned, state);
                PRAGMA user_version = 5;
                ",
            )
            .unwrap();
            conn.execute(
                "INSERT INTO audio_cache_entries (
                    provider, provider_track_id, canonical_id, file_path, file_size, container, codec,
                    bitrate_kbps, duration_ms, content_hash, state, failure_reason, created_at, updated_at,
                    last_accessed_at, last_verified_at, pinned
                ) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17)",
                params![
                    "youtubemusic",
                    "v5track",
                    Option::<String>::None,
                    "C:\\cache\\audio-cache\\blobs\\youtubemusic\\v5\\v5track.webm",
                    54321i64,
                    "webm",
                    "opus",
                    160i64,
                    3210i64,
                    "hash123",
                    "ready",
                    Option::<String>::None,
                    1000i64,
                    2000i64,
                    1500i64,
                    1800i64,
                    1i64,
                ],
            )
            .unwrap();

            crate::db::migrate(&conn).unwrap();

            let version: i32 = conn
                .query_row("PRAGMA user_version", [], |r| r.get(0))
                .unwrap();
            assert_eq!(version, 7);

            let row: (String, String, Option<String>, String, i64, Option<String>, Option<String>, Option<i64>, Option<i64>, Option<String>, String, Option<String>, i64, i64, Option<i64>, Option<i64>, i64) = conn
                .query_row(
                    "SELECT provider, provider_track_id, canonical_id, file_path, file_size, container, codec, bitrate_kbps, duration_ms, content_hash, state, failure_reason, created_at, updated_at, last_accessed_at, last_verified_at, pinned
                     FROM audio_cache_entries WHERE provider='youtubemusic' AND provider_track_id='v5track'",
                    [],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?, r.get(8)?, r.get(9)?, r.get(10)?, r.get(11)?, r.get(12)?, r.get(13)?, r.get(14)?, r.get(15)?, r.get(16)?)),
                )
                .unwrap();
            assert_eq!(row.0, "youtubemusic");
            assert_eq!(row.1, "v5track");
            assert_eq!(row.2, None);
            assert_eq!(
                row.3,
                "C:\\cache\\audio-cache\\blobs\\youtubemusic\\v5\\v5track.webm"
            );
            assert_eq!(row.4, 54321);
            assert_eq!(row.5.as_deref(), Some("webm"));
            assert_eq!(row.6.as_deref(), Some("opus"));
            assert_eq!(row.7, Some(160));
            assert_eq!(row.8, Some(3210));
            assert_eq!(row.9.as_deref(), Some("hash123"));
            assert_eq!(row.10, "ready");
            assert_eq!(row.11, None);
            assert_eq!(row.12, 1000);
            assert_eq!(row.13, 2000);
            assert_eq!(row.14, Some(1500));
            assert_eq!(row.15, Some(1800));
            assert_eq!(row.16, 1);

            let jobs_table: String = conn
                .query_row(
                    "SELECT name FROM sqlite_master WHERE type='table' AND name='audio_ingest_jobs'",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(jobs_table, "audio_ingest_jobs");

            let index_names: Vec<String> = conn
                .prepare("SELECT name FROM sqlite_master WHERE type='index' AND tbl_name='audio_ingest_jobs'")
                .unwrap()
                .query_map([], |r| r.get(0))
                .unwrap()
                .collect::<Result<Vec<_>, _>>()
                .unwrap();
            assert!(index_names
                .iter()
                .any(|n| n == "idx_audio_ingest_jobs_state_priority_retry"));
            assert!(index_names
                .iter()
                .any(|n| n == "idx_audio_ingest_jobs_lease"));
            assert!(index_names
                .iter()
                .any(|n| n == "idx_audio_ingest_jobs_updated"));

            let count_before: i64 = conn
                .query_row("SELECT COUNT(*) FROM audio_cache_entries", [], |r| r.get(0))
                .unwrap();
            let jobs_before: i64 = conn
                .query_row("SELECT COUNT(*) FROM audio_ingest_jobs", [], |r| r.get(0))
                .unwrap();

            // Idempotency: running migration again must not destroy or duplicate data.
            crate::db::migrate(&conn).unwrap();
            let version_after: i32 = conn
                .query_row("PRAGMA user_version", [], |r| r.get(0))
                .unwrap();
            assert_eq!(version_after, 7);
            let count_after: i64 = conn
                .query_row("SELECT COUNT(*) FROM audio_cache_entries", [], |r| r.get(0))
                .unwrap();
            let jobs_after: i64 = conn
                .query_row("SELECT COUNT(*) FROM audio_ingest_jobs", [], |r| r.get(0))
                .unwrap();
            assert_eq!(count_before, 1);
            assert_eq!(count_after, 1);
            assert_eq!(jobs_before, 0);
            assert_eq!(jobs_after, 0);

            let row_after: (String, String, i64, String, i64) = conn
                .query_row(
                    "SELECT provider, provider_track_id, file_size, state, pinned FROM audio_cache_entries WHERE provider='youtubemusic' AND provider_track_id='v5track'",
                    [],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
                )
                .unwrap();
            assert_eq!(
                row_after,
                (
                    "youtubemusic".to_string(),
                    "v5track".to_string(),
                    54321,
                    "ready".to_string(),
                    1
                )
            );
        }
        let _ = fs::remove_dir_all(root);
    }

    fn seed_ready_entry(
        db: &Db,
        paths: &AudioCachePaths,
        provider: &str,
        id: &str,
        size: u64,
        last_access: i64,
        pinned: bool,
    ) -> PathBuf {
        let p = build_final_path(paths, provider, id, "webm").unwrap();
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(&p, vec![0u8; size as usize]).unwrap();
        record_entry(
            db,
            paths,
            &new_entry(provider, id, &p, size, AudioCacheState::Ready, pinned),
        )
        .unwrap();
        db.with(|conn| {
            conn.execute(
                "UPDATE audio_cache_entries SET last_accessed_at = ?1, updated_at = ?1 WHERE provider=?2 AND provider_track_id=?3",
                params![last_access, provider, id],
            )?;
            Ok(())
        })
        .unwrap();
        p
    }

    #[test]
    fn active_file_cannot_be_evicted() {
        let root = temp_root("active-no-evict");
        let paths = resolve_paths(&root);
        create_dirs(&paths).unwrap();
        let db = test_db();
        let p = seed_ready_entry(&db, &paths, "yt", "active", 100, 1, false);
        let reg = ActiveUseRegistry::new();
        reg.register(&paths, &p).unwrap();
        let removed =
            evict_ready_entries_to_target(&db, &paths, 0, &HashSet::new(), Some(&reg)).unwrap();
        assert!(removed.is_empty());
        assert!(p.exists());
        assert!(get_entry(&db, "yt", "active").unwrap().is_some());
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn reference_counting_requires_all_releases() {
        let root = temp_root("refcount");
        let paths = resolve_paths(&root);
        create_dirs(&paths).unwrap();
        let db = test_db();
        let p = seed_ready_entry(&db, &paths, "yt", "rc", 100, 1, false);
        let reg = ActiveUseRegistry::new();
        reg.register(&paths, &p).unwrap();
        reg.register(&paths, &p).unwrap();
        reg.release(&paths, &p).unwrap();
        assert!(reg.is_active_path(&paths, &p));
        let removed =
            evict_ready_entries_to_target(&db, &paths, 0, &HashSet::new(), Some(&reg)).unwrap();
        assert!(removed.is_empty());
        reg.release(&paths, &p).unwrap();
        assert!(!reg.is_active_path(&paths, &p));
        // extra release is safe
        reg.release(&paths, &p).unwrap();
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn release_permits_later_eviction() {
        let root = temp_root("release-evict");
        let paths = resolve_paths(&root);
        create_dirs(&paths).unwrap();
        let db = test_db();
        let p = seed_ready_entry(&db, &paths, "yt", "rel", 100, 1, false);
        let reg = ActiveUseRegistry::new();
        reg.register(&paths, &p).unwrap();
        reg.release(&paths, &p).unwrap();
        let removed =
            evict_ready_entries_to_target(&db, &paths, 0, &HashSet::new(), Some(&reg)).unwrap();
        assert_eq!(removed, vec![("yt".to_string(), "rel".to_string())]);
        assert!(!p.exists());
        assert!(get_entry(&db, "yt", "rel").unwrap().is_none());
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn pinned_files_remain_protected() {
        let root = temp_root("pinned");
        let paths = resolve_paths(&root);
        create_dirs(&paths).unwrap();
        let db = test_db();
        let p = seed_ready_entry(&db, &paths, "yt", "pin", 100, 1, true);
        let reg = ActiveUseRegistry::new();
        let removed =
            evict_ready_entries_to_target(&db, &paths, 0, &HashSet::new(), Some(&reg)).unwrap();
        assert!(removed.is_empty());
        assert!(p.exists());
        assert!(get_entry(&db, "yt", "pin").unwrap().is_some());
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn inflight_ingest_files_remain_protected() {
        let root = temp_root("inflight");
        let paths = resolve_paths(&root);
        create_dirs(&paths).unwrap();
        let db = test_db();
        let p = seed_ready_entry(&db, &paths, "mock_audio_ingest_test", "job1", 100, 1, false);
        db.with(|conn| {
            conn.execute(
                "INSERT INTO audio_ingest_jobs (provider, provider_track_id, state, priority, attempt_count, created_at, updated_at)
                 VALUES (?1, ?2, 'running', 0, 1, 1, 1)",
                params!["mock_audio_ingest_test", "job1"],
            )?;
            Ok(())
        })
        .unwrap();
        let reg = ActiveUseRegistry::new();
        let removed =
            evict_ready_entries_to_target(&db, &paths, 0, &HashSet::new(), Some(&reg)).unwrap();
        assert!(removed.is_empty());
        assert!(p.exists());
        // queued/retrying also protected
        db.with(|conn| {
            conn.execute(
                "UPDATE audio_ingest_jobs SET state='queued' WHERE provider_track_id='job1'",
                [],
            )?;
            Ok(())
        })
        .unwrap();
        let removed =
            evict_ready_entries_to_target(&db, &paths, 0, &HashSet::new(), Some(&reg)).unwrap();
        assert!(removed.is_empty());
        db.with(|conn| {
            conn.execute(
                "UPDATE audio_ingest_jobs SET state='retrying' WHERE provider_track_id='job1'",
                [],
            )?;
            Ok(())
        })
        .unwrap();
        let removed =
            evict_ready_entries_to_target(&db, &paths, 0, &HashSet::new(), Some(&reg)).unwrap();
        assert!(removed.is_empty());
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn lru_ordering_evicts_least_recently_used_first() {
        let root = temp_root("lru");
        let paths = resolve_paths(&root);
        create_dirs(&paths).unwrap();
        let db = test_db();
        seed_ready_entry(&db, &paths, "yt", "new", 100, 30, false);
        seed_ready_entry(&db, &paths, "yt", "old", 100, 10, false);
        seed_ready_entry(&db, &paths, "yt", "mid", 100, 20, false);
        let reg = ActiveUseRegistry::new();
        let removed =
            evict_ready_entries_to_target(&db, &paths, 200, &HashSet::new(), Some(&reg)).unwrap();
        assert_eq!(removed[0], ("yt".to_string(), "old".to_string()));
        assert_eq!(removed.len(), 1);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn cache_under_limit_does_not_evict() {
        let root = temp_root("under");
        let paths = resolve_paths(&root);
        create_dirs(&paths).unwrap();
        let db = test_db();
        seed_ready_entry(&db, &paths, "yt", "a", 100, 1, false);
        db.with(|conn| {
            conn.execute(
                "INSERT INTO provider_settings (key, value) VALUES (?1, ?2)",
                params![CACHE_LIMIT_SETTING_KEY, "1024"],
            )?;
            Ok(())
        })
        .unwrap();
        let reg = ActiveUseRegistry::new();
        let removed = enforce_cache_limit(&db, &paths, Some(&reg)).unwrap();
        assert!(removed.is_empty());
        assert_eq!(total_cache_usage_bytes(&db).unwrap(), 100);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn cache_over_limit_reaches_target_where_possible() {
        let root = temp_root("over");
        let paths = resolve_paths(&root);
        create_dirs(&paths).unwrap();
        let db = test_db();
        seed_ready_entry(&db, &paths, "yt", "old", 100, 1, false);
        seed_ready_entry(&db, &paths, "yt", "mid", 100, 2, false);
        let pinned_path = seed_ready_entry(&db, &paths, "yt", "pin", 100, 3, true);
        db.with(|conn| {
            conn.execute(
                "INSERT INTO provider_settings (key, value) VALUES (?1, ?2)",
                params![CACHE_LIMIT_SETTING_KEY, "150"],
            )?;
            Ok(())
        })
        .unwrap();
        let reg = ActiveUseRegistry::new();
        let removed = enforce_cache_limit(&db, &paths, Some(&reg)).unwrap();
        assert!(removed.contains(&("yt".to_string(), "old".to_string())));
        assert!(removed.contains(&("yt".to_string(), "mid".to_string())));
        assert!(!removed.iter().any(|(_, id)| id == "pin"));
        assert!(pinned_path.exists());
        assert_eq!(total_cache_usage_bytes(&db).unwrap(), 100);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn concurrent_registration_and_eviction_safety() {
        let root = temp_root("concurrent");
        let paths = resolve_paths(&root);
        create_dirs(&paths).unwrap();
        let db = test_db();
        let p = seed_ready_entry(&db, &paths, "yt", "race", 100, 1, false);
        let reg = ActiveUseRegistry::new();
        reg.register(&paths, &p).unwrap();

        let reg1 = reg.clone();
        let paths1 = paths.clone();
        let p1 = p.clone();
        let t1 = std::thread::spawn(move || {
            for _ in 0..200 {
                let _ = reg1.register(&paths1, &p1);
                let _ = reg1.release(&paths1, &p1);
            }
        });
        let reg2 = reg.clone();
        let paths2 = paths.clone();
        let db2 = db.clone();
        let t2 = std::thread::spawn(move || {
            for _ in 0..50 {
                let _ =
                    evict_ready_entries_to_target(&db2, &paths2, 0, &HashSet::new(), Some(&reg2));
            }
        });
        t1.join().unwrap();
        t2.join().unwrap();

        // Still considered active due to initial registration not released in loop balance.
        assert!(reg.is_active_path(&paths, &p));
        reg.release(&paths, &p).unwrap();
        let removed =
            evict_ready_entries_to_target(&db, &paths, 0, &HashSet::new(), Some(&reg)).unwrap();
        assert!(
            removed.iter().any(|(_, id)| id == "race")
                || !p.exists()
                || get_entry(&db, "yt", "race").unwrap().is_none()
        );
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn register_fails_closed_when_managed_blob_missing_under_gate() {
        let root = temp_root("register-missing");
        let paths = resolve_paths(&root);
        create_dirs(&paths).unwrap();
        let missing = build_final_path(&paths, "yt", "missing", "bin").unwrap();
        fs::create_dir_all(missing.parent().unwrap()).unwrap();
        // Valid managed blob path but file does not exist: registration must fail closed and not retain protection.
        let reg = ActiveUseRegistry::new();
        let err = reg.register(&paths, &missing).unwrap_err();
        let msg = format!("{err}");
        assert!(
            msg.contains("cached blob missing or invalid at registration"),
            "unexpected error: {msg}"
        );
        assert!(!reg.is_active_path(&paths, &missing));
        assert!(reg.snapshot_active_paths().is_empty());
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn cache_limit_defaults_to_20gb_for_new_installation() {
        let db = test_db();
        assert_eq!(
            get_cache_limit_setting(&db).unwrap(),
            CacheLimitSetting::Limited(DEFAULT_CACHE_LIMIT_BYTES)
        );
        assert_eq!(DEFAULT_CACHE_LIMIT_BYTES, 20 * 1024 * 1024 * 1024);
        assert!(!is_cache_unlimited(&db).unwrap());
    }

    #[test]
    fn existing_valid_custom_cache_limit_is_preserved() {
        let db = test_db();
        db.with(|conn| {
            conn.execute(
                "INSERT INTO provider_settings (key, value) VALUES (?1, ?2)",
                params![CACHE_LIMIT_SETTING_KEY, "123456789"],
            )?;
            Ok(())
        })
        .unwrap();
        assert_eq!(
            get_cache_limit_setting(&db).unwrap(),
            CacheLimitSetting::Limited(123456789)
        );
    }

    #[test]
    fn cache_limit_can_be_changed_and_retrieved() {
        let db = test_db();
        set_cache_limit_bytes(&db, 42 * 1024 * 1024).unwrap();
        assert_eq!(
            get_cache_limit_setting(&db).unwrap(),
            CacheLimitSetting::Limited(42 * 1024 * 1024)
        );
        set_cache_limit(&db, CacheLimitSetting::Limited(77)).unwrap();
        assert_eq!(
            get_cache_limit_setting(&db).unwrap(),
            CacheLimitSetting::Limited(77)
        );
    }

    #[test]
    fn cache_limit_unlimited_can_be_enabled_and_retrieved() {
        let db = test_db();
        set_cache_limit(&db, CacheLimitSetting::Unlimited).unwrap();
        assert_eq!(
            get_cache_limit_setting(&db).unwrap(),
            CacheLimitSetting::Unlimited
        );
        assert!(is_cache_unlimited(&db).unwrap());
        let raw: Option<String> = db
            .with(|conn| {
                conn.query_row(
                    "SELECT value FROM provider_settings WHERE key = ?1",
                    params![CACHE_LIMIT_SETTING_KEY],
                    |r| r.get(0),
                )
                .optional()
                .map_err(Into::into)
            })
            .unwrap();
        assert_eq!(raw.as_deref(), Some(CACHE_LIMIT_UNLIMITED_VALUE));
    }

    #[test]
    fn invalid_cache_limit_settings_fall_back_to_default() {
        let db = test_db();
        let cases = [
            Some(""),
            Some("0"),
            Some("-1"),
            Some("not-a-number"),
            Some("18446744073709551616"), // overflow u64
            Some("null"),
            Some("unlimited_extra"),
        ];
        for raw in cases {
            db.with(|conn| {
                conn.execute(
                    "INSERT INTO provider_settings (key, value) VALUES (?1, ?2)
                     ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                    params![CACHE_LIMIT_SETTING_KEY, raw.unwrap()],
                )?;
                Ok(())
            })
            .unwrap();
            assert_eq!(
                get_cache_limit_setting(&db).unwrap(),
                CacheLimitSetting::Limited(DEFAULT_CACHE_LIMIT_BYTES),
                "invalid value {raw:?} must fall back to default"
            );
        }
    }

    #[test]
    fn enforce_cache_limit_does_not_evict_for_size_when_unlimited() {
        let root = temp_root("unlimited-enforce");
        let paths = resolve_paths(&root);
        create_dirs(&paths).unwrap();
        let db = test_db();
        let p1 = seed_ready_entry(&db, &paths, "yt", "a", 100, 1, false);
        let p2 = seed_ready_entry(&db, &paths, "yt", "b", 100, 2, false);
        set_cache_limit(&db, CacheLimitSetting::Unlimited).unwrap();

        let reg = ActiveUseRegistry::new();
        let removed = enforce_cache_limit(&db, &paths, Some(&reg)).unwrap();
        assert!(removed.is_empty(), "unlimited mode must not size-evict");
        assert_eq!(get_cache_usage_bytes(&db).unwrap(), 200);
        assert_eq!(count_ready_cached_tracks(&db).unwrap(), 2);
        assert!(p1.exists());
        assert!(p2.exists());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn cache_usage_and_ready_track_count_are_accurate() {
        let root = temp_root("stats-usage");
        let paths = resolve_paths(&root);
        create_dirs(&paths).unwrap();
        let db = test_db();
        seed_ready_entry(&db, &paths, "yt", "r1", 100, 1, false);
        seed_ready_entry(&db, &paths, "yt", "r2", 250, 2, false);
        let partial_path = paths.blobs.join("yt").join("p1.bin");
        std::fs::create_dir_all(partial_path.parent().unwrap()).unwrap();
        std::fs::write(&partial_path, vec![0u8; 999]).unwrap();
        record_entry(
            &db,
            &paths,
            &new_entry(
                "yt",
                "p1",
                &partial_path,
                999,
                AudioCacheState::Partial,
                false,
            ),
        )
        .unwrap();
        let failed_path = paths.blobs.join("yt").join("f1.bin");
        std::fs::create_dir_all(failed_path.parent().unwrap()).unwrap();
        std::fs::write(&failed_path, vec![0u8; 500]).unwrap();
        record_entry(
            &db,
            &paths,
            &new_entry(
                "yt",
                "f1",
                &failed_path,
                500,
                AudioCacheState::Failed,
                false,
            ),
        )
        .unwrap();

        assert_eq!(get_cache_usage_bytes(&db).unwrap(), 350);
        assert_eq!(count_ready_cached_tracks(&db).unwrap(), 2);
        let stats = get_cache_stats(&db).unwrap();
        assert_eq!(stats.usage_bytes, 350);
        assert_eq!(stats.ready_track_count, 2);
        assert_eq!(
            stats.limit,
            CacheLimitSetting::Limited(DEFAULT_CACHE_LIMIT_BYTES)
        );
        assert!(!stats.unlimited);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn repeated_cache_limit_set_get_operations_are_stable() {
        let db = test_db();
        for _ in 0..5 {
            set_cache_limit_bytes(&db, 12345).unwrap();
            assert_eq!(
                get_cache_limit_setting(&db).unwrap(),
                CacheLimitSetting::Limited(12345)
            );
            set_cache_limit(&db, CacheLimitSetting::Unlimited).unwrap();
            assert_eq!(
                get_cache_limit_setting(&db).unwrap(),
                CacheLimitSetting::Unlimited
            );
            set_cache_limit_bytes(&db, DEFAULT_CACHE_LIMIT_BYTES).unwrap();
            assert_eq!(
                get_cache_limit_setting(&db).unwrap(),
                CacheLimitSetting::Limited(DEFAULT_CACHE_LIMIT_BYTES)
            );
        }
        let raw_count: i64 = db
            .with(|conn| {
                conn.query_row(
                    "SELECT COUNT(*) FROM provider_settings WHERE key = ?1",
                    params![CACHE_LIMIT_SETTING_KEY],
                    |r| r.get(0),
                )
                .map_err(Into::into)
            })
            .unwrap();
        assert_eq!(
            raw_count, 1,
            "repeated set/get must keep a single setting row"
        );
    }

    #[test]
    fn set_cache_limit_bytes_rejects_zero() {
        let db = test_db();
        let err = set_cache_limit_bytes(&db, 0).unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains("cache limit must be greater than 0"), "{msg}");
    }

    #[test]
    fn clear_eligible_cache_removes_unprotected_ready_entry() {
        let root = temp_root("clear-unprotected");
        let paths = resolve_paths(&root);
        create_dirs(&paths).unwrap();
        let db = test_db();
        let p = seed_ready_entry(&db, &paths, "yt", "a", 100, 1, false);
        assert!(p.exists());
        let reg = ActiveUseRegistry::new();
        let res = clear_eligible_cache_entries(&db, &paths, &reg).unwrap();
        assert_eq!(res.entries_removed, 1);
        assert_eq!(res.bytes_removed, 100);
        assert_eq!(res.entries_protected, 0);
        assert_eq!(res.entries_failed, 0);
        assert!(!p.exists(), "blob must be removed");
        assert!(
            get_entry(&db, "yt", "a").unwrap().is_none(),
            "DB row must be removed"
        );
        assert_eq!(get_cache_usage_bytes(&db).unwrap(), 0);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn clear_eligible_cache_skips_actively_protected_entry() {
        let root = temp_root("clear-protected");
        let paths = resolve_paths(&root);
        create_dirs(&paths).unwrap();
        let db = test_db();
        let p = seed_ready_entry(&db, &paths, "yt", "active", 100, 1, false);
        let reg = ActiveUseRegistry::new();
        reg.register(&paths, &p).unwrap();
        let res = clear_eligible_cache_entries(&db, &paths, &reg).unwrap();
        assert_eq!(res.entries_removed, 0);
        assert_eq!(res.bytes_removed, 0);
        assert_eq!(res.entries_protected, 1);
        assert_eq!(res.entries_failed, 0);
        assert!(p.exists(), "protected blob must remain");
        assert!(
            get_entry(&db, "yt", "active").unwrap().is_some(),
            "protected DB row must remain"
        );
        reg.release(&paths, &p).unwrap();
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn clear_eligible_cache_mixed_protected_and_unprotected() {
        let root = temp_root("clear-mixed");
        let paths = resolve_paths(&root);
        create_dirs(&paths).unwrap();
        let db = test_db();
        let p_ok = seed_ready_entry(&db, &paths, "yt", "ok", 100, 1, false);
        let p_active = seed_ready_entry(&db, &paths, "yt", "active", 200, 2, false);
        let p_pinned = seed_ready_entry(&db, &paths, "yt", "pinned", 300, 3, true);
        let reg = ActiveUseRegistry::new();
        reg.register(&paths, &p_active).unwrap();
        let res = clear_eligible_cache_entries(&db, &paths, &reg).unwrap();
        assert_eq!(res.entries_removed, 1);
        assert_eq!(res.bytes_removed, 100);
        assert_eq!(
            res.entries_protected, 2,
            "active + pinned must be protected/skipped"
        );
        assert_eq!(res.entries_failed, 0);
        assert!(!p_ok.exists());
        assert!(p_active.exists());
        assert!(p_pinned.exists());
        assert!(get_entry(&db, "yt", "ok").unwrap().is_none());
        assert!(get_entry(&db, "yt", "active").unwrap().is_some());
        assert!(get_entry(&db, "yt", "pinned").unwrap().is_some());
        reg.release(&paths, &p_active).unwrap();
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn clear_eligible_cache_repeated_operations_are_safe() {
        let root = temp_root("clear-repeat");
        let paths = resolve_paths(&root);
        create_dirs(&paths).unwrap();
        let db = test_db();
        let p = seed_ready_entry(&db, &paths, "yt", "a", 100, 1, false);
        let reg = ActiveUseRegistry::new();
        let r1 = clear_eligible_cache_entries(&db, &paths, &reg).unwrap();
        assert_eq!(r1.entries_removed, 1);
        assert_eq!(r1.bytes_removed, 100);
        assert!(!p.exists());
        let r2 = clear_eligible_cache_entries(&db, &paths, &reg).unwrap();
        assert_eq!(r2.entries_removed, 0);
        assert_eq!(r2.bytes_removed, 0);
        assert_eq!(r2.entries_protected, 0);
        assert_eq!(r2.entries_failed, 0);
        assert_eq!(get_cache_usage_bytes(&db).unwrap(), 0);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn clear_eligible_cache_reports_filesystem_failure() {
        let root = temp_root("clear-fsfail");
        let paths = resolve_paths(&root);
        create_dirs(&paths).unwrap();
        let db = test_db();
        // Create a valid ready entry, then replace blob file with a directory to force remove_file failure.
        let p = seed_ready_entry(&db, &paths, "yt", "bad", 100, 1, false);
        std::fs::remove_file(&p).unwrap();
        std::fs::create_dir_all(&p).unwrap();
        let reg = ActiveUseRegistry::new();
        let res = clear_eligible_cache_entries(&db, &paths, &reg).unwrap();
        assert_eq!(res.entries_removed, 0);
        assert_eq!(res.bytes_removed, 0);
        assert_eq!(res.entries_failed, 1, "filesystem failure must be reported");
        assert!(
            get_entry(&db, "yt", "bad").unwrap().is_some(),
            "DB row must remain on fs failure"
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn clear_eligible_cache_reports_database_failure_on_row_delete_and_quarantines_missing_blob() {
        let root = temp_root("clear-dbfail");
        let paths = resolve_paths(&root);
        create_dirs(&paths).unwrap();
        let db = test_db();
        let p = seed_ready_entry(&db, &paths, "yt", "dbfail", 100, 1, false);
        // Simulate DB row-delete failure after successful blob deletion.
        db.with(|conn| {
            conn.execute_batch(
                "CREATE TRIGGER fail_delete_audio_cache_entries BEFORE DELETE ON audio_cache_entries \
                 BEGIN SELECT RAISE(ABORT, 'delete failed'); END;",
            )?;
            Ok(())
        })
        .unwrap();
        let reg = ActiveUseRegistry::new();
        let res = clear_eligible_cache_entries(&db, &paths, &reg).unwrap();
        assert_eq!(
            res.entries_removed, 0,
            "must not report removed when DB/index state not removed"
        );
        assert_eq!(res.bytes_removed, 0);
        assert_eq!(
            res.entries_failed, 1,
            "DB delete failure must be reported safely"
        );
        assert!(!p.exists(), "blob was safely deleted before DB failure");
        db.with(|conn| {
            conn.execute_batch("DROP TRIGGER fail_delete_audio_cache_entries;")?;
            Ok(())
        })
        .unwrap();
        let entry = get_entry(&db, "yt", "dbfail")
            .unwrap()
            .expect("index row must remain for recoverable consistency");
        assert_ne!(
            entry.state,
            AudioCacheState::Ready,
            "missing blob must not remain a valid Ready entry"
        );
        assert_eq!(entry.state, AudioCacheState::Quarantined);
        assert_eq!(
            entry.failure_reason.as_deref(),
            Some("blob_removed_db_delete_failed")
        );
        assert!(
            get_playable_ready_entry(&db, &paths, "yt", "dbfail")
                .unwrap()
                .is_none(),
            "quarantined/missing entry must not be playable"
        );
        assert_eq!(get_cache_usage_bytes(&db).unwrap(), 0);
        assert_eq!(count_ready_cached_tracks(&db).unwrap(), 0);
        let stats = get_cache_stats(&db).unwrap();
        assert_eq!(stats.usage_bytes, 0);
        assert_eq!(stats.ready_track_count, 0);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn enforce_cache_limit_with_stats_finite_evicts_to_limit() {
        let root = temp_root("enforce-finite");
        let paths = resolve_paths(&root);
        create_dirs(&paths).unwrap();
        let db = test_db();
        seed_ready_entry(&db, &paths, "yt", "old", 100, 1, false);
        seed_ready_entry(&db, &paths, "yt", "new", 100, 2, false);
        set_cache_limit_bytes(&db, 100).unwrap();
        let reg = ActiveUseRegistry::new();
        let res = enforce_cache_limit_with_stats(&db, &paths, &reg).unwrap();
        assert!(!res.unlimited);
        assert_eq!(res.limit_bytes, Some(100));
        assert_eq!(res.usage_bytes_before, 200);
        assert_eq!(res.entries_evicted, 1);
        assert_eq!(res.bytes_freed, 100);
        assert_eq!(res.usage_bytes_after, 100);
        assert_eq!(get_cache_usage_bytes(&db).unwrap(), 100);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn enforce_cache_limit_with_stats_unlimited_skips_size_eviction() {
        let root = temp_root("enforce-unlimited");
        let paths = resolve_paths(&root);
        create_dirs(&paths).unwrap();
        let db = test_db();
        seed_ready_entry(&db, &paths, "yt", "a", 100, 1, false);
        seed_ready_entry(&db, &paths, "yt", "b", 100, 2, false);
        set_cache_limit(&db, CacheLimitSetting::Unlimited).unwrap();
        let reg = ActiveUseRegistry::new();
        let res = enforce_cache_limit_with_stats(&db, &paths, &reg).unwrap();
        assert!(res.unlimited);
        assert_eq!(res.limit_bytes, None);
        assert_eq!(res.entries_evicted, 0);
        assert_eq!(res.bytes_freed, 0);
        assert_eq!(res.usage_bytes_before, 200);
        assert_eq!(res.usage_bytes_after, 200);
        assert_eq!(get_cache_usage_bytes(&db).unwrap(), 200);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn enforce_cache_limit_with_stats_respects_active_playback_protection() {
        let root = temp_root("enforce-active");
        let paths = resolve_paths(&root);
        create_dirs(&paths).unwrap();
        let db = test_db();
        let p_active = seed_ready_entry(&db, &paths, "yt", "active", 100, 1, false);
        let p_other = seed_ready_entry(&db, &paths, "yt", "other", 100, 2, false);
        set_cache_limit_bytes(&db, 0u64.saturating_add(100)).unwrap();
        let reg = ActiveUseRegistry::new();
        reg.register(&paths, &p_active).unwrap();
        let res = enforce_cache_limit_with_stats(&db, &paths, &reg).unwrap();
        assert_eq!(
            res.entries_evicted, 1,
            "only unprotected entry should be evicted"
        );
        assert_eq!(res.bytes_freed, 100);
        assert!(p_active.exists(), "actively protected blob must remain");
        assert!(
            !p_other.exists(),
            "unprotected blob should be evicted to meet limit"
        );
        assert!(get_entry(&db, "yt", "active").unwrap().is_some());
        assert!(get_entry(&db, "yt", "other").unwrap().is_none());
        reg.release(&paths, &p_active).unwrap();
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn setting_limit_through_exposed_backend_path_persists_and_reflects_in_status() {
        let db = test_db();
        // finite via exposed setter path
        set_cache_limit_bytes(&db, 7 * 1024 * 1024).unwrap();
        let st = get_cache_status(&db).unwrap();
        assert_eq!(st.limit_bytes, Some(7 * 1024 * 1024));
        assert!(!st.unlimited);
        assert_eq!(st.default_limit_bytes, DEFAULT_CACHE_LIMIT_BYTES);
        // unlimited via exposed setter path
        set_cache_limit(&db, CacheLimitSetting::Unlimited).unwrap();
        let st2 = get_cache_status(&db).unwrap();
        assert_eq!(st2.limit_bytes, None);
        assert!(st2.unlimited);
        // invalid input rejected by exposed path
        assert!(set_cache_limit_bytes(&db, 0).is_err());
        // survives re-read (persistence)
        let st3 = get_cache_status(&db).unwrap();
        assert!(st3.unlimited);
    }

    #[test]
    fn try_evict_db_delete_failure_after_blob_removal_quarantines_and_not_ready() {
        let root = temp_root("evict-dbfail");
        let paths = resolve_paths(&root);
        create_dirs(&paths).unwrap();
        let db = test_db();
        let p = seed_ready_entry(&db, &paths, "yt", "e1", 120, 1, false);
        db.with(|conn| {
            conn.execute_batch(
                "CREATE TRIGGER fail_delete_audio_cache_entries BEFORE DELETE ON audio_cache_entries \
                 BEGIN SELECT RAISE(ABORT, 'delete failed'); END;",
            )?;
            Ok(())
        })
        .unwrap();
        let reg = ActiveUseRegistry::new();
        let protected = HashSet::new();
        let removed = try_evict_entry(&db, &paths, "yt", "e1", &protected, Some(&reg)).unwrap();
        assert!(
            !removed,
            "must not report removed when DB/index state not removed"
        );
        assert!(
            !p.exists(),
            "blob must be removed under eviction exclusion before DB failure"
        );
        db.with(|conn| {
            conn.execute_batch("DROP TRIGGER fail_delete_audio_cache_entries;")?;
            Ok(())
        })
        .unwrap();
        let entry = get_entry(&db, "yt", "e1")
            .unwrap()
            .expect("row must remain");
        assert_eq!(entry.state, AudioCacheState::Quarantined);
        assert_ne!(entry.state, AudioCacheState::Ready);
        assert_eq!(
            entry.failure_reason.as_deref(),
            Some("blob_removed_db_delete_failed")
        );
        assert!(get_playable_ready_entry(&db, &paths, "yt", "e1")
            .unwrap()
            .is_none());
        assert_eq!(get_cache_usage_bytes(&db).unwrap(), 0);
        assert_eq!(count_ready_cached_tracks(&db).unwrap(), 0);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn remove_entry_db_delete_failure_after_blob_removal_quarantines_and_not_ready() {
        let root = temp_root("remove-dbfail");
        let paths = resolve_paths(&root);
        create_dirs(&paths).unwrap();
        let db = test_db();
        let p = seed_ready_entry(&db, &paths, "yt", "r1", 90, 1, false);
        db.with(|conn| {
            conn.execute_batch(
                "CREATE TRIGGER fail_delete_audio_cache_entries BEFORE DELETE ON audio_cache_entries \
                 BEGIN SELECT RAISE(ABORT, 'delete failed'); END;",
            )?;
            Ok(())
        })
        .unwrap();
        let reg = ActiveUseRegistry::new();
        let removed = remove_entry(&db, &paths, "yt", "r1", Some(&reg)).unwrap();
        assert!(
            !removed,
            "must not report removed when DB/index state not removed"
        );
        assert!(!p.exists(), "blob must be removed before DB failure");
        db.with(|conn| {
            conn.execute_batch("DROP TRIGGER fail_delete_audio_cache_entries;")?;
            Ok(())
        })
        .unwrap();
        let entry = get_entry(&db, "yt", "r1")
            .unwrap()
            .expect("row must remain");
        assert_eq!(entry.state, AudioCacheState::Quarantined);
        assert_eq!(
            entry.failure_reason.as_deref(),
            Some("blob_removed_db_delete_failed")
        );
        assert!(get_playable_ready_entry(&db, &paths, "yt", "r1")
            .unwrap()
            .is_none());
        assert_eq!(get_cache_usage_bytes(&db).unwrap(), 0);
        assert_eq!(count_ready_cached_tracks(&db).unwrap(), 0);
        let _ = std::fs::remove_dir_all(root);
    }

    // ========================================================================
    // Phase C4: File Integrity and Recovery Tests
    // ========================================================================

    #[test]
    fn c4_truncated_partial_file_rejected() {
        let root = temp_root("c4-truncated-partial");
        let paths = resolve_paths(&root);
        create_dirs(&paths).unwrap();
        let _db = test_db();
        // Create an empty truncated partial file
        let partial = create_partial_path(&paths, "yt", "truncated").unwrap();
        fs::write(&partial, b"").unwrap();
        // Try to validate via audio_ingest validation - empty file should fail
        let result = crate::audio_ingest::validate_audio_file(&partial, 0);
        assert!(result.is_err(), "empty partial must fail validation");
        // Verify partial remains (not promoted to Ready)
        assert!(partial.exists());
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn c4_invalid_audio_magic_bytes_rejected() {
        let root = temp_root("c4-invalid-magic");
        let paths = resolve_paths(&root);
        create_dirs(&paths).unwrap();
        let _db = test_db();
        // Create partial with invalid magic bytes
        let partial = create_partial_path(&paths, "yt", "badmagic").unwrap();
        fs::write(&partial, b"NOTAUDIO123456").unwrap();
        // Validate should fail
        let result = crate::audio_ingest::validate_audio_file(&partial, 14);
        assert!(result.is_err(), "invalid magic bytes must be rejected");
        let err = result.unwrap_err().to_string();
        assert!(
            err.contains("unsupported") || err.contains("container"),
            "unexpected error: {err}"
        );
        // Partial should remain, not promoted
        assert!(partial.exists());
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn c4_size_mismatch_rejected() {
        let root = temp_root("c4-size-mismatch");
        let paths = resolve_paths(&root);
        create_dirs(&paths).unwrap();
        let _db = test_db();
        // Create a partial file
        let partial = create_partial_path(&paths, "yt", "sizemismatch").unwrap();
        fs::write(&partial, b"12345").unwrap();
        // Validate with wrong reported size
        let result = crate::audio_ingest::validate_audio_file(&partial, 100);
        assert!(result.is_err(), "size mismatch must be rejected");
        let err = result.unwrap_err().to_string();
        assert!(err.contains("size mismatch"), "unexpected error: {err}");
        assert!(partial.exists());
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn c4_interrupted_promotion_leaves_no_ready_entry() {
        let root = temp_root("c4-interrupted-promote");
        let paths = resolve_paths(&root);
        create_dirs(&paths).unwrap();
        let db = test_db();
        // Create a valid WAV partial file
        let valid_wav = {
            let mut b = Vec::new();
            b.extend_from_slice(b"RIFF");
            b.extend_from_slice(&(36u32 + 16u32).to_le_bytes());
            b.extend_from_slice(b"WAVE");
            b.extend_from_slice(b"fmt ");
            b.extend_from_slice(&16u32.to_le_bytes());
            b.extend_from_slice(&1u16.to_le_bytes());
            b.extend_from_slice(&1u16.to_le_bytes());
            b.extend_from_slice(&8000u32.to_le_bytes());
            b.extend_from_slice(&8000u32.to_le_bytes());
            b.extend_from_slice(&1u16.to_le_bytes());
            b.extend_from_slice(&8u16.to_le_bytes());
            b.extend_from_slice(b"data");
            b.extend_from_slice(&16u32.to_le_bytes());
            b.extend_from_slice(&[128u8; 16]);
            b
        };
        let partial = create_partial_path(&paths, "yt", "interrupt").unwrap();
        fs::write(&partial, &valid_wav).unwrap();
        let final_path = build_final_path(&paths, "yt", "interrupt", "wav").unwrap();
        // Promote succeeds
        let size = atomic_promote_partial(&partial, &final_path, &paths).unwrap();
        assert_eq!(size, valid_wav.len() as u64);
        assert!(final_path.exists());
        assert!(!partial.exists());
        // But don't record in DB - simulate interruption
        // Verify no playable ready entry exists
        assert!(
            get_playable_ready_entry(&db, &paths, "yt", "interrupt")
                .unwrap()
                .is_none(),
            "interrupted promotion must not create Ready entry"
        );
        // File exists on disk but not indexed as Ready
        assert!(final_path.exists());
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn c4_orphan_partial_cleanup() {
        let root = temp_root("c4-orphan-partial");
        let paths = resolve_paths(&root);
        create_dirs(&paths).unwrap();
        // Create orphan partial files
        let orphan1 = paths.partial.join("orphan1.part");
        let orphan2 = paths.partial.join("orphan2.part");
        fs::write(&orphan1, b"partial1").unwrap();
        fs::write(&orphan2, b"partial2").unwrap();
        // Also create orphan directory
        fs::create_dir_all(paths.partial.join("orphan_dir")).unwrap();
        // Run cleanup
        let removed = remove_orphan_partial_files(&paths).unwrap();
        assert_eq!(removed, 3, "two files + one dir");
        assert!(!orphan1.exists());
        assert!(!orphan2.exists());
        assert!(!paths.partial.join("orphan_dir").exists());
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn c4_missing_ready_file_detected_on_startup() {
        let root = temp_root("c4-missing-ready");
        let paths = resolve_paths(&root);
        create_dirs(&paths).unwrap();
        let db = test_db();
        // Create a Ready entry but delete the file
        let final_path = build_final_path(&paths, "yt", "missing", "webm").unwrap();
        fs::create_dir_all(final_path.parent().unwrap()).unwrap();
        fs::write(&final_path, b"audio").unwrap();
        record_entry(
            &db,
            &paths,
            &new_entry(
                "yt",
                "missing",
                &final_path,
                5,
                AudioCacheState::Ready,
                false,
            ),
        )
        .unwrap();
        fs::remove_file(&final_path).unwrap();
        // Run reconciliation
        let reg = ActiveUseRegistry::new();
        let report = reconcile_on_startup(&db, &paths, Some(&reg)).unwrap();
        assert_eq!(report.missing_ready_files, 1);
        assert!(report.quarantined_records >= 1);
        // Entry should be quarantined
        assert!(
            get_playable_ready_entry(&db, &paths, "yt", "missing")
                .unwrap()
                .is_none(),
            "missing file must not be playable"
        );
        let entry = get_entry(&db, "yt", "missing").unwrap().unwrap();
        assert_eq!(entry.state, AudioCacheState::Quarantined);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn c4_size_mismatch_ready_file_detected_on_startup() {
        let root = temp_root("c4-size-mismatch-ready");
        let paths = resolve_paths(&root);
        create_dirs(&paths).unwrap();
        let db = test_db();
        // Create a Ready entry with wrong file size
        let final_path = build_final_path(&paths, "yt", "mismatch", "webm").unwrap();
        fs::create_dir_all(final_path.parent().unwrap()).unwrap();
        fs::write(&final_path, b"123").unwrap(); // 3 bytes
        record_entry(
            &db,
            &paths,
            &new_entry(
                "yt",
                "mismatch",
                &final_path,
                100,
                AudioCacheState::Ready,
                false,
            ),
        )
        .unwrap();
        // Run reconciliation
        let reg = ActiveUseRegistry::new();
        let report = reconcile_on_startup(&db, &paths, Some(&reg)).unwrap();
        assert_eq!(report.size_mismatch_records, 1);
        assert!(report.quarantined_records >= 1);
        // Entry should be quarantined
        assert!(
            get_playable_ready_entry(&db, &paths, "yt", "mismatch")
                .unwrap()
                .is_none(),
            "size mismatch entry must not be playable"
        );
        let entry = get_entry(&db, "yt", "mismatch").unwrap().unwrap();
        assert_eq!(entry.state, AudioCacheState::Quarantined);
        // The mismatched file should be deleted (safe deletion proof available since not active)
        assert!(!final_path.exists());
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn c4_startup_reconciliation_after_simulated_interruption() {
        let root = temp_root("c4-reconcile-interrupt");
        let paths = resolve_paths(&root);
        create_dirs(&paths).unwrap();
        let db = test_db();
        // Simulate interrupted state:
        // 1. Orphan partials
        let orphan = paths.partial.join("interrupted.part");
        fs::write(&orphan, b"partial").unwrap();
        // 2. Ready entry with missing file
        let missing_path = build_final_path(&paths, "yt", "missing", "webm").unwrap();
        fs::create_dir_all(missing_path.parent().unwrap()).unwrap();
        fs::write(&missing_path, b"audio").unwrap();
        record_entry(
            &db,
            &paths,
            &new_entry(
                "yt",
                "missing",
                &missing_path,
                5,
                AudioCacheState::Ready,
                false,
            ),
        )
        .unwrap();
        fs::remove_file(&missing_path).unwrap();
        // 3. Ready entry with size mismatch
        let mismatch_path = build_final_path(&paths, "yt", "mismatch", "webm").unwrap();
        fs::create_dir_all(mismatch_path.parent().unwrap()).unwrap();
        fs::write(&mismatch_path, b"short").unwrap();
        record_entry(
            &db,
            &paths,
            &new_entry(
                "yt",
                "mismatch",
                &mismatch_path,
                100,
                AudioCacheState::Ready,
                false,
            ),
        )
        .unwrap();
        // 4. Valid Ready entry (should survive)
        let valid_path = build_final_path(&paths, "yt", "valid", "webm").unwrap();
        fs::create_dir_all(valid_path.parent().unwrap()).unwrap();
        fs::write(&valid_path, b"valid-audio-bytes").unwrap();
        record_entry(
            &db,
            &paths,
            &new_entry(
                "yt",
                "valid",
                &valid_path,
                17,
                AudioCacheState::Ready,
                false,
            ),
        )
        .unwrap();
        // Run reconciliation
        let reg = ActiveUseRegistry::new();
        let report = reconcile_on_startup(&db, &paths, Some(&reg)).unwrap();
        assert_eq!(report.removed_partial_files, 1);
        assert_eq!(report.missing_ready_files, 1);
        assert_eq!(report.size_mismatch_records, 1);
        assert!(report.quarantined_records >= 3);
        // Valid entry must remain playable
        assert!(
            get_playable_ready_entry(&db, &paths, "yt", "valid")
                .unwrap()
                .is_some(),
            "valid entry must survive reconciliation"
        );
        // Invalid entries must be quarantined
        assert!(
            get_playable_ready_entry(&db, &paths, "yt", "missing")
                .unwrap()
                .is_none(),
            "missing file must be quarantined"
        );
        assert!(
            get_playable_ready_entry(&db, &paths, "yt", "mismatch")
                .unwrap()
                .is_none(),
            "size mismatch file must be quarantined"
        );
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn c4_never_promotes_incomplete_or_invalid_to_ready() {
        let root = temp_root("c4-never-promote-invalid");
        let paths = resolve_paths(&root);
        create_dirs(&paths).unwrap();
        let db = test_db();
        let reg = ActiveUseRegistry::new();
        // Test 1: empty partial - atomic_promote_partial should reject
        let partial1 = create_partial_path(&paths, "yt", "empty").unwrap();
        fs::write(&partial1, b"").unwrap();
        let final1 = build_final_path(&paths, "yt", "empty", "webm").unwrap();
        let result1 = atomic_promote_partial_guarded(&partial1, &final1, &paths, &reg);
        assert!(result1.is_err());
        assert!(
            get_playable_ready_entry(&db, &paths, "yt", "empty")
                .unwrap()
                .is_none(),
            "empty partial must never be Ready"
        );
        // Test 2: size mismatch in audio_ingest validation (prevents Ready publication)
        let partial2 = create_partial_path(&paths, "yt", "sizemismatch").unwrap();
        fs::write(&partial2, b"12345").unwrap();
        let validated = crate::audio_ingest::validate_audio_file(&partial2, 100);
        assert!(validated.is_err(), "size mismatch must fail validation");
        // Test 3: invalid magic bytes
        let partial3 = create_partial_path(&paths, "yt", "badmagic").unwrap();
        fs::write(&partial3, b"NOTAUDIO").unwrap();
        let validated3 = crate::audio_ingest::validate_audio_file(&partial3, 8);
        assert!(
            validated3.is_err(),
            "invalid magic bytes must fail validation"
        );
        // Verify no Ready entries were created for any of these
        assert!(
            get_playable_ready_entry(&db, &paths, "yt", "empty")
                .unwrap()
                .is_none(),
            "empty must not be Ready"
        );
        let _ = fs::remove_dir_all(root);
    }
}
