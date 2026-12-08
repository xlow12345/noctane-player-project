//! Persistent artwork cache storage foundation (Phase 5.4.2).
//!
//! Provides on-disk storage primitives for catalog artwork only: path
//! resolution, directory creation, SHA-256 content addressing, safe path
//! sanitization/validation, final blob path construction, and unique partial
//! path creation.
//!
//! This module is intentionally storage-only: no database, no downloads, no
//! networking, no workers, no eviction, no reference tracking, and no Tauri
//! commands. Artwork storage is fully separate from the Audio Cache.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Barrier, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use sha2::{Digest, Sha256};

use rusqlite::{params, OptionalExtension};

use async_trait::async_trait;

use serde::{Deserialize, Serialize};

use crate::audio_cache::now_unix;
use crate::db::Db;
use crate::error::{AppError, AppResult};

use tokio::sync::{watch, Semaphore};

use uuid::Uuid;

/// Default artwork cache size limit: 2 GB.
/// Applied when the setting is missing, invalid, or unlimited is not selected.
pub const DEFAULT_ARTWORK_CACHE_LIMIT_BYTES: u64 = 2 * 1024 * 1024 * 1024;

/// Root directory name for the artwork cache, sibling of the audio cache.
const ARTWORK_CACHE_DIR_NAME: &str = "artwork-cache";

/// Subdirectory for ready, hash-verified artwork blobs.
const BLOBS_DIR_NAME: &str = "blobs";

/// Subdirectory for in-progress artwork downloads.
const PARTIAL_DIR_NAME: &str = "partial";

/// Subdirectory for quarantined/corrupt artwork files.
const QUARANTINE_DIR_NAME: &str = "quarantine";

/// Number of hash characters used for the blob shard directory.
const HASH_SHARD_LEN: usize = 2;

/// Lease TTL: artwork cache leases expire if not renewed within this duration.
const LEASE_TTL_SECONDS: u64 = 90;

/// State of an artwork cache entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArtworkCacheState {
    Partial,
    Ready,
    Failed,
    Quarantined,
}

impl ArtworkCacheState {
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

/// Resolved artwork cache directories.
#[derive(Debug, Clone)]
pub struct ArtworkCachePaths {
    pub root: PathBuf,
    pub blobs: PathBuf,
    pub partial: PathBuf,
    pub quarantine: PathBuf,
}

/// Resolves artwork cache directories under the app data directory.
pub fn resolve_paths(app_data_dir: &Path) -> ArtworkCachePaths {
    let root = app_data_dir.join(ARTWORK_CACHE_DIR_NAME);
    ArtworkCachePaths {
        blobs: root.join(BLOBS_DIR_NAME),
        partial: root.join(PARTIAL_DIR_NAME),
        quarantine: root.join(QUARANTINE_DIR_NAME),
        root,
    }
}

/// Creates all artwork cache directories.
pub fn create_dirs(paths: &ArtworkCachePaths) -> AppResult<()> {
    fs::create_dir_all(&paths.blobs)?;
    fs::create_dir_all(&paths.partial)?;
    fs::create_dir_all(&paths.quarantine)?;
    Ok(())
}

/// Computes the lowercase hex SHA-256 digest of `data`.
pub fn content_hash(data: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(data);
    let result = hasher.finalize();
    let mut out = String::with_capacity(64);
    for byte in result {
        out.push_str(&format!("{:02x}", byte));
    }
    out
}

/// Maps a MIME type to a file extension.
pub fn artwork_extension(mime: Option<&str>) -> &'static str {
    match mime {
        Some("image/png") => "png",
        Some("image/gif") => "gif",
        Some("image/webp") => "webp",
        Some("image/bmp") => "bmp",
        Some("image/svg+xml") => "svg",
        _ => "jpg",
    }
}

fn validate_component(name: &str, value: &str) -> AppResult<()> {
    if value.is_empty() {
        return Err(AppError::Provider(format!(
            "artwork cache {name} must not be empty"
        )));
    }
    if value.contains('/') || value.contains('\\') || value.contains(':') || value.contains("..") {
        return Err(AppError::Provider(format!(
            "artwork cache {name} contains unsafe path characters"
        )));
    }
    let p = Path::new(value);
    let mut comps = p.components();
    match (comps.next(), comps.next()) {
        (Some(Component::Normal(_)), None) => Ok(()),
        _ => Err(AppError::Provider(format!(
            "artwork cache {name} is not a safe path component"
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

fn normalize_for_compare(p: &Path) -> PathBuf {
    let s = p.to_string_lossy();
    if let Some(stripped) = s.strip_prefix(r"\\?\") {
        PathBuf::from(stripped)
    } else {
        p.to_path_buf()
    }
}

/// Ensures `candidate` resolves inside `root` and returns the normalized path.
pub fn ensure_inside(root: &Path, candidate: &Path) -> AppResult<PathBuf> {
    let mut normalized = PathBuf::new();
    for comp in candidate.components() {
        match comp {
            Component::Prefix(p) => normalized.push(p.as_os_str()),
            Component::RootDir => normalized.push(Path::new(std::path::MAIN_SEPARATOR_STR)),
            Component::CurDir => {}
            Component::ParentDir => {
                if !normalized.pop() {
                    return Err(AppError::Provider(
                        "artwork cache path escapes cache root".into(),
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
            "artwork cache path escapes cache root".into(),
        ));
    }
    Ok(normalized)
}

/// Builds the final content-addressed blob path: `blobs/<shard>/<hash>-<len>.<ext>`.
pub fn build_final_path(
    paths: &ArtworkCachePaths,
    content_hash: &str,
    content_size: u64,
    ext: &str,
) -> AppResult<PathBuf> {
    validate_component("ext", ext)?;
    let ext_safe = sanitize_for_path(ext.trim_start_matches('.'));
    if ext_safe.is_empty() {
        return Err(AppError::Provider(
            "artwork cache extension must not be empty".into(),
        ));
    }
    let shard = &content_hash[..HASH_SHARD_LEN.min(content_hash.len())];
    let shard_safe = sanitize_for_path(shard);
    let filename = format!("{content_hash}-{content_size}.{ext_safe}");
    let candidate = paths.blobs.join(shard_safe).join(filename);
    ensure_inside(&paths.root, &candidate)
}

/// Creates a unique partial download path: `partial/<nonce>.part`.
pub fn create_partial_path(paths: &ArtworkCachePaths) -> AppResult<PathBuf> {
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let name = format!("{nonce}.part");
    let candidate = paths.partial.join(name);
    ensure_inside(&paths.root, &candidate)
}

/// Returns the file size if `path` exists and is a regular file.
pub fn file_exists_and_size(path: &Path) -> AppResult<Option<u64>> {
    match fs::metadata(path) {
        Ok(m) if m.is_file() => Ok(Some(m.len())),
        Ok(_) => Ok(None),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

/// ---------------------------------------------------------------------------
// Database primitives (Phase 5.4.3).
// ---------------------------------------------------------------------------

/// State of an artwork blob (physical file).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArtworkBlobState {
    Ready,
    Quarantined,
    Deleting,
}

impl ArtworkBlobState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ready => "ready",
            Self::Quarantined => "quarantined",
            Self::Deleting => "deleting",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "ready" => Some(Self::Ready),
            "quarantined" => Some(Self::Quarantined),
            "deleting" => Some(Self::Deleting),
            _ => None,
        }
    }
}

/// A completed, hash-verified artwork blob.
#[derive(Debug, Clone)]
pub struct ArtworkBlob {
    pub content_hash: String,
    pub content_size: u64,
    pub mime_type: Option<String>,
    pub file_path: String,
    pub blob_state: ArtworkBlobState,
    pub created_at: i64,
    pub updated_at: i64,
}

/// Input for inserting a new blob.
#[derive(Debug, Clone)]
pub struct NewArtworkBlob<'a> {
    pub content_hash: &'a str,
    pub content_size: u64,
    pub mime_type: Option<&'a str>,
    pub file_path: &'a str,
}

/// An artwork entry mapping a provider/entity to a blob.
#[derive(Debug, Clone)]
pub struct ArtworkEntry {
    pub entry_id: i64,
    pub cache_key: String,
    pub provider: String,
    pub entity_type: String,
    pub entity_id: String,
    pub source_url: Option<String>,
    pub blob_id: Option<String>,
    pub entry_state: ArtworkCacheState,
    pub ref_count: i32,
    pub pinned: bool,
    pub created_at: i64,
    pub updated_at: i64,
    pub last_accessed_at: Option<i64>,
}

/// Input for creating a new entry.
#[derive(Debug, Clone)]
pub struct NewArtworkEntry<'a> {
    pub cache_key: &'a str,
    pub provider: &'a str,
    pub entity_type: &'a str,
    pub entity_id: &'a str,
    pub source_url: Option<&'a str>,
    pub entry_state: ArtworkCacheState,
}

/// Inserts a new ready blob row. Fails if a blob with the same hash already exists.
pub fn insert_blob(db: &Db, blob: &NewArtworkBlob<'_>) -> AppResult<()> {
    db.with(|conn| {
        conn.execute(
            "INSERT INTO artwork_blobs (content_hash, content_size, mime_type, file_path, blob_state, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, 'ready', ?5, ?5)",
            rusqlite::params![
                blob.content_hash,
                blob.content_size as i64,
                blob.mime_type,
                blob.file_path,
                now_unix(),
            ],
        )?;
        Ok(())
    })
}

/// Retrieves a blob by its content hash.
pub fn get_blob_by_hash(db: &Db, content_hash: &str) -> AppResult<Option<ArtworkBlob>> {
    db.with(|conn| {
        let result: Option<ArtworkBlob> = conn
            .query_row(
                "SELECT content_hash, content_size, mime_type, file_path, blob_state, created_at, updated_at
                 FROM artwork_blobs WHERE content_hash = ?1",
                [content_hash],
                |row| row_to_blob(row),
            )
            .optional()?;
        Ok(result)
    })
}

/// Creates a new artwork entry (partial/failed/quarantined state only; blob_id is NULL).
pub fn create_entry(db: &Db, entry: &NewArtworkEntry<'_>) -> AppResult<i64> {
    db.with(|conn| {
        let now = now_unix();
        conn.execute(
            "INSERT INTO artwork_entries (cache_key, provider, entity_type, entity_id, source_url, blob_id, entry_state, ref_count, pinned, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, NULL, ?6, 0, 0, ?7, ?7)",
            rusqlite::params![
                entry.cache_key,
                entry.provider,
                entry.entity_type,
                entry.entity_id,
                entry.source_url,
                entry.entry_state.as_str(),
                now,
            ],
        )?;
        Ok(conn.last_insert_rowid())
    })
}

/// Retrieves an entry by its cache key.
pub fn get_entry_by_key(db: &Db, cache_key: &str) -> AppResult<Option<ArtworkEntry>> {
    db.with(|conn| {
        let result: Option<ArtworkEntry> = conn
            .query_row(
                "SELECT entry_id, cache_key, provider, entity_type, entity_id, source_url, blob_id, entry_state, ref_count, pinned, created_at, updated_at, last_accessed_at
                 FROM artwork_entries WHERE cache_key = ?1",
                [cache_key],
                row_to_entry,
            )
            .optional()?;
        Ok(result)
    })
}

/// Links an entry to a ready blob, marking the entry ready.
/// Runs in a transaction: verifies the blob is ready, then links.
pub fn link_entry_to_blob(db: &Db, cache_key: &str, content_hash: &str) -> AppResult<()> {
    db.with(|conn| {
        let tx = conn.transaction()?;
        let blob_state: String = tx.query_row(
            "SELECT blob_state FROM artwork_blobs WHERE content_hash = ?1",
            [content_hash],
            |r| r.get(0),
        )?;
        if blob_state != "ready" {
            return Err(AppError::Database(format!(
                "blob {content_hash} is not ready (state={blob_state})"
            )));
        }
        let now = now_unix();
        tx.execute(
            "UPDATE artwork_entries SET blob_id = ?1, entry_state = 'ready', updated_at = ?2 WHERE cache_key = ?3",
            rusqlite::params![content_hash, now, cache_key],
        )?;
        tx.commit()?;
        Ok(())
    })
}

/// Unlinks an entry from its blob, marking the entry failed.
pub fn unlink_entry_from_blob(db: &Db, cache_key: &str) -> AppResult<()> {
    db.with(|conn| {
        let now = now_unix();
        conn.execute(
            "UPDATE artwork_entries SET blob_id = NULL, entry_state = 'failed', updated_at = ?1 WHERE cache_key = ?2",
            rusqlite::params![now, cache_key],
        )?;
        Ok(())
    })
}

/// Acquires a reference on an entry (increments ref_count).
pub fn acquire_entry_ref(db: &Db, cache_key: &str) -> AppResult<()> {
    db.with(|conn| {
        let now = now_unix();
        conn.execute(
            "UPDATE artwork_entries SET ref_count = ref_count + 1, last_accessed_at = ?1, updated_at = ?1 WHERE cache_key = ?2",
            rusqlite::params![now, cache_key],
        )?;
        Ok(())
    })
}

/// Releases a reference on an entry (decrements ref_count, never below 0).
pub fn release_entry_ref(db: &Db, cache_key: &str) -> AppResult<()> {
    db.with(|conn| {
        let now = now_unix();
        conn.execute(
            "UPDATE artwork_entries SET ref_count = MAX(ref_count - 1, 0), updated_at = ?1 WHERE cache_key = ?2 AND ref_count > 0",
            rusqlite::params![now, cache_key],
        )?;
        Ok(())
    })
}

/// Lists ready entries, ordered by last accessed (LRU).
pub fn list_ready_entries(db: &Db) -> AppResult<Vec<ArtworkEntry>> {
    db.with(|conn| {
        let mut stmt = conn.prepare(
            "SELECT entry_id, cache_key, provider, entity_type, entity_id, source_url, blob_id, entry_state, ref_count, pinned, created_at, updated_at, last_accessed_at
             FROM artwork_entries WHERE entry_state = 'ready'
             ORDER BY COALESCE(last_accessed_at, updated_at) ASC, entry_id ASC"
        )?;
        let rows = stmt.query_map([], row_to_entry)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
    })
}

/// Lists blobs by state.
pub fn list_blobs_by_state(db: &Db, state: ArtworkBlobState) -> AppResult<Vec<ArtworkBlob>> {
    db.with(|conn| {
        let mut stmt = conn.prepare(
            "SELECT content_hash, content_size, mime_type, file_path, blob_state, created_at, updated_at
             FROM artwork_blobs WHERE blob_state = ?1
             ORDER BY updated_at ASC"
        )?;
        let rows = stmt.query_map([state.as_str()], |row| row_to_blob(row))?;
        rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
    })
}

/// Counts ready entries referencing a blob (derived reference count for eviction safety).
pub fn count_ready_entries_for_blob(db: &Db, content_hash: &str) -> AppResult<i64> {
    db.with(|conn| {
        conn.query_row(
            "SELECT COUNT(*) FROM artwork_entries WHERE blob_id = ?1 AND entry_state = 'ready'",
            [content_hash],
            |r| r.get(0),
        )
        .map_err(Into::into)
    })
}

/// Maps a rusqlite row to an ArtworkBlob.
fn row_to_blob(row: &rusqlite::Row<'_>) -> rusqlite::Result<ArtworkBlob> {
    Ok(ArtworkBlob {
        content_hash: row.get(0)?,
        content_size: row.get::<_, i64>(1)? as u64,
        mime_type: row.get(2)?,
        file_path: row.get(3)?,
        blob_state: ArtworkBlobState::parse(&row.get::<_, String>(4)?).ok_or_else(|| {
            rusqlite::Error::InvalidColumnType(
                4,
                "blob_state".to_string(),
                rusqlite::types::Type::Text,
            )
        })?,
        created_at: row.get(5)?,
        updated_at: row.get(6)?,
    })
}

/// Maps a rusqlite row to an ArtworkEntry.
fn row_to_entry(row: &rusqlite::Row<'_>) -> rusqlite::Result<ArtworkEntry> {
    Ok(ArtworkEntry {
        entry_id: row.get(0)?,
        cache_key: row.get(1)?,
        provider: row.get(2)?,
        entity_type: row.get(3)?,
        entity_id: row.get(4)?,
        source_url: row.get(5)?,
        blob_id: row.get(6)?,
        entry_state: ArtworkCacheState::parse(&row.get::<_, String>(7)?).ok_or_else(|| {
            rusqlite::Error::InvalidColumnType(
                7,
                "entry_state".to_string(),
                rusqlite::types::Type::Text,
            )
        })?,
        ref_count: row.get::<_, i32>(8)?,
        pinned: row.get::<_, i32>(9)? != 0,
        created_at: row.get(10)?,
        updated_at: row.get(11)?,
        last_accessed_at: row.get(12)?,
    })
}

// ===========================================================================
// Phase A: Artwork Active-Use Registry (in-memory protection)
// ===========================================================================

/// RAII guard that holds an active-use reference on an artwork blob.
/// Dropping the guard releases one reference. The blob remains protected
/// until the final guard is dropped.
pub struct ActiveUseGuard<'a> {
    registry: &'a ArtworkActiveUseRegistry,
    content_hash: String,
}

impl<'a> Drop for ActiveUseGuard<'a> {
    fn drop(&mut self) {
        // Release is best-effort on drop: a poisoned lock means the count
        // stays incremented (fail-safe: over-protection prevents premature eviction).
        let _ = self.registry.release(&self.content_hash);
    }
}

/// Thread-safe in-memory active-use registry for artwork blobs.
/// Keyed by content hash (artwork is content-addressed).
///
/// Lock order: `eviction_gate` -> `inner` (never invert). No async awaits
/// while either lock is held.
#[derive(Debug, Clone, Default)]
pub struct ArtworkActiveUseRegistry {
    inner: Arc<Mutex<HashMap<String, usize>>>,
    eviction_gate: Arc<Mutex<()>>,
}

impl ArtworkActiveUseRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Acquires an active-use reference on `content_hash`.
    /// Returns an RAII guard that releases on drop.
    /// Fail-closed: a poisoned lock produces an error and no guard.
    pub fn acquire(&self, content_hash: &str) -> AppResult<ActiveUseGuard<'_>> {
        let _gate = self
            .eviction_gate
            .lock()
            .map_err(|_| AppError::Database("artwork active-use gate poisoned".into()))?;
        let mut guard = self
            .inner
            .lock()
            .map_err(|_| AppError::Database("artwork active-use registry lock poisoned".into()))?;
        *guard.entry(content_hash.to_string()).or_insert(0) += 1;
        drop(guard);
        Ok(ActiveUseGuard {
            registry: self,
            content_hash: content_hash.to_string(),
        })
    }

    /// Releases one reference on `content_hash`.
    /// Duplicate releases are harmless (count never underflows).
    pub fn release(&self, content_hash: &str) -> AppResult<()> {
        let _gate = self
            .eviction_gate
            .lock()
            .map_err(|_| AppError::Database("artwork active-use gate poisoned".into()))?;
        let mut guard = self
            .inner
            .lock()
            .map_err(|_| AppError::Database("artwork active-use registry lock poisoned".into()))?;
        if let Some(count) = guard.get_mut(content_hash) {
            if *count <= 1 {
                guard.remove(content_hash);
            } else {
                *count -= 1;
            }
        }
        Ok(())
    }

    /// Returns true if `content_hash` has at least one active-use reference.
    pub fn is_active(&self, content_hash: &str) -> bool {
        self.inner
            .lock()
            .map(|g| g.get(content_hash).copied().unwrap_or(0) > 0)
            .unwrap_or(false)
    }

    /// Returns a snapshot of all content hashes with active references.
    pub fn snapshot_active_hashes(&self) -> HashSet<String> {
        self.inner
            .lock()
            .map(|g| {
                g.iter()
                    .filter(|(_, c)| **c > 0)
                    .map(|(k, _)| k.clone())
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Executes `f` under eviction exclusion with the active-use map locked
    /// (lock order: gate -> inner). Used by deletion paths to check activity
    /// and perform file operations atomically w.r.t. registration.
    fn with_eviction_exclusion<R>(
        &self,
        f: impl FnOnce(&HashMap<String, usize>) -> AppResult<R>,
    ) -> AppResult<R> {
        let gate = self
            .eviction_gate
            .lock()
            .map_err(|_| AppError::Database("artwork eviction gate poisoned".into()))?;
        let guard = self
            .inner
            .lock()
            .map_err(|_| AppError::Database("artwork registry lock poisoned".into()))?;
        let r = f(&guard)?;
        drop(guard);
        drop(gate);
        Ok(r)
    }

    /// Test-only: expose gate lock for deterministic race tests.
    #[cfg(test)]
    pub(crate) fn lock_eviction_gate_for_test(&self) -> std::sync::MutexGuard<'_, ()> {
        self.eviction_gate.lock().unwrap()
    }

    /// Test-only: check active status under the lock.
    #[cfg(test)]
    pub(crate) fn is_active_key_for_test(&self, content_hash: &str) -> bool {
        self.inner
            .lock()
            .map(|g| g.get(content_hash).copied().unwrap_or(0) > 0)
            .unwrap_or(false)
    }

    /// Test-only: return exact active-use reference count for a content hash.
    #[cfg(test)]
    pub(crate) fn ref_count_for_test(&self, content_hash: &str) -> usize {
        self.inner
            .lock()
            .map(|g| g.get(content_hash).copied().unwrap_or(0))
            .unwrap_or(0)
    }
}

/// Outcome of an attempted entry eviction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EvictionOutcome {
    /// Entry was protected (in use, pinned, referenced, or not eligible).
    Protected,
    /// Entry was evicted and blob removed.
    Removed { bytes: u64 },
    /// Eviction failed due to a transient error; tombstone preserved.
    Failed,
}

/// Outcome of an attempted entry invalidation.
///
/// Correctness-driven invalidation differs from eviction: it is not driven by
/// cache size limits, but by the need to remove artwork that is no longer
/// valid (e.g., source URL changed, entity deleted, artwork no longer
/// authorized). It preserves shared blobs and respects active-use protection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InvalidationOutcome {
    /// Entry was unlinked and blob removed (if it was the last reference).
    Removed { bytes: u64 },
    /// Entry could not be invalidated (pinned, referenced, active, missing, etc.).
    Protected,
    /// Invalidation failed due to a transient error; tombstone preserved.
    Failed,
}

/// Check whether `content_hash` is active under an already-held registry guard.
fn is_active_locked(guard: &HashMap<String, usize>, content_hash: &str) -> bool {
    guard.get(content_hash).copied().unwrap_or(0) > 0
}

fn is_sharing_violation(e: &std::io::Error) -> bool {
    e.raw_os_error() == Some(32)
}

// ===========================================================================
// Phase B + C: Eviction exclusion gate and safe deletion workflow
// ===========================================================================

/// Evicts a single artwork entry safely.
///
/// Steps (all atomic w.r.t. concurrent eviction/registration):
/// 1. Verify entry is `ready`, `ref_count == 0`, not `pinned`.
/// 2. Verify no other `ready` entry references the same blob.
/// 3. Verify blob is not active in the registry.
/// 4. Transaction: unlink entry (`blob_id = NULL`, state = `failed`) and
///    mark blob as `deleting` (tombstone committed before file removal).
/// 5. Under exclusion gate: re-check registry not active, remove physical file.
/// 6. Delete blob row (FK RESTRICT is satisfied because entry was unlinked).
///
/// If the file removal fails, the tombstone (`deleting`) is preserved so
/// startup reconciliation can retry.
pub fn evict_entry(
    db: &Db,
    paths: &ArtworkCachePaths,
    registry: &ArtworkActiveUseRegistry,
    cache_key: &str,
) -> AppResult<EvictionOutcome> {
    // --- Phase 1: Validate path (needs blob file_path) ---
    let file_path_opt = db.with(|conn| {
        let entry = match get_entry_by_key_locked(conn, cache_key)? {
            Some(e) => e,
            None => return Ok(None),
        };
        if entry.entry_state != ArtworkCacheState::Ready {
            return Ok(None);
        }
        if entry.pinned || entry.ref_count > 0 {
            return Ok(None);
        }
        let Some(ch) = &entry.blob_id else {
            return Ok(None);
        };
        let blob = match get_blob_by_hash_locked(conn, ch)? {
            Some(b) => b,
            None => return Ok(None),
        };
        if blob.blob_state != ArtworkBlobState::Ready {
            return Ok(None);
        }
        Ok(Some(blob.file_path.clone()))
    })?;
    let Some(file_path_str) = file_path_opt else {
        return Ok(EvictionOutcome::Protected);
    };

    let _safe_path = match ensure_inside(&paths.root, Path::new(&file_path_str)) {
        Ok(p) if p.starts_with(&paths.blobs) => p,
        _ => return Ok(EvictionOutcome::Protected),
    };

    // --- Phase 2: Under eviction exclusion gate + DB transaction ---
    let result = registry.with_eviction_exclusion(|_guard| {
        db.with(|conn| {
            let tx = conn.transaction()?;

            // Re-check entry eligibility inside the gate.
            let entry: Option<ArtworkEntry> = tx.query_row(
                "SELECT entry_id, cache_key, provider, entity_type, entity_id, source_url, blob_id, entry_state, ref_count, pinned, created_at, updated_at, last_accessed_at
                 FROM artwork_entries WHERE cache_key = ?1",
                rusqlite::params![cache_key],
                row_to_entry,
            )
            .optional()?;
            let Some(entry) = entry else {
                tx.rollback()?;
                return Ok(EvictionOutcome::Protected);
            };
            if entry.entry_state != ArtworkCacheState::Ready || entry.pinned || entry.ref_count > 0 {
                tx.rollback()?;
                return Ok(EvictionOutcome::Protected);
            }
            let Some(content_hash) = &entry.blob_id else {
                tx.rollback()?;
                return Ok(EvictionOutcome::Protected);
            };

            // Re-check blob state inside the gate.
            let blob: Option<ArtworkBlob> = tx.query_row(
                "SELECT content_hash, content_size, mime_type, file_path, blob_state, created_at, updated_at
                 FROM artwork_blobs WHERE content_hash = ?1",
                rusqlite::params![content_hash],
                row_to_blob,
            )
            .optional()?;
            let Some(blob) = blob else {
                tx.rollback()?;
                return Ok(EvictionOutcome::Protected);
            };
            if blob.blob_state != ArtworkBlobState::Ready {
                tx.rollback()?;
                return Ok(EvictionOutcome::Protected);
            }

            // Re-check shared-blob count inside the gate.
            let count: i64 = tx.query_row(
                "SELECT COUNT(*) FROM artwork_entries WHERE blob_id = ?1 AND entry_state = 'ready'",
                rusqlite::params![content_hash],
                |r| r.get(0),
            )?;
            if count > 1 {
                tx.rollback()?;
                return Ok(EvictionOutcome::Protected);
            }

            // Re-check active use under the held guard.
            if is_active_locked(_guard, content_hash) {
                tx.rollback()?;
                return Ok(EvictionOutcome::Protected);
            }

            // Path validation (already done above, re-verify against gate-held state).
            let safe_path = match ensure_inside(&paths.root, Path::new(&blob.file_path)) {
                Ok(p) if p.starts_with(&paths.blobs) => p,
                _ => {
                    tx.rollback()?;
                    return Ok(EvictionOutcome::Protected);
                }
            };

            let now = now_unix();
            tx.execute(
                "UPDATE artwork_entries SET blob_id = NULL, entry_state = 'failed', updated_at = ?1 WHERE cache_key = ?2",
                rusqlite::params![now, cache_key],
            )?;
            tx.execute(
                "UPDATE artwork_blobs SET blob_state = 'deleting', updated_at = ?1 WHERE content_hash = ?2",
                rusqlite::params![now, content_hash],
            )?;

            let file_removed = match fs::remove_file(&safe_path) {
                Ok(()) => true,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => true,
                Err(e) if is_sharing_violation(&e) => {
                    tx.rollback()?;
                    return Ok(EvictionOutcome::Protected);
                }
                Err(_) => {
                    tx.rollback()?;
                    return Ok(EvictionOutcome::Failed);
                }
            };

            if !file_removed {
                tx.rollback()?;
                return Ok(EvictionOutcome::Failed);
            }

            tx.execute(
                "DELETE FROM artwork_blobs WHERE content_hash = ?1 AND blob_state = 'deleting'",
                rusqlite::params![content_hash],
            )?;

            tx.commit()?;
            Ok(EvictionOutcome::Removed {
                bytes: blob.content_size,
            })
        })
    })?;

    Ok(result)
}

/// Invalidates a single artwork entry safely.
///
/// Correctness-driven invalidation: removes an entry because its artwork is no
/// longer valid (e.g., source URL changed, entity deleted, artwork no longer
/// authorized), not because of cache size pressure.
///
/// Steps (all atomic w.r.t. concurrent eviction/registration):
/// 1. Verify entry is `ready`, `ref_count == 0`, not `pinned`, and `blob_id` is set.
/// 2. Verify no other `ready` entry references the same blob.
/// 3. Verify blob is not active in the registry.
/// 4. Transaction: unlink entry (`blob_id = NULL`, state = `failed`) and
///    mark blob as `deleting` (tombstone committed before file removal).
/// 5. Under exclusion gate: re-check registry not active, remove physical file.
/// 6. Delete blob row (FK RESTRICT is satisfied because entry was unlinked).
///
/// If the entry shares its blob with other entries, the entry is unlinked but
/// the blob is preserved; `Removed { bytes: 0 }` is returned to indicate no
/// bytes were freed.
///
/// If the file removal fails, the tombstone (`deleting`) is preserved so
/// startup reconciliation can retry.
pub fn invalidate_entry(
    db: &Db,
    paths: &ArtworkCachePaths,
    registry: &ArtworkActiveUseRegistry,
    cache_key: &str,
) -> AppResult<InvalidationOutcome> {
    // --- Phase 1: Validate path (needs blob file_path) ---
    let file_path_opt = db.with(|conn| {
        let entry = match get_entry_by_key_locked(conn, cache_key)? {
            Some(e) => e,
            None => return Ok(None), // Missing entry -> Protected (not successful)
        };
        if entry.entry_state != ArtworkCacheState::Ready {
            return Ok(None);
        }
        if entry.pinned || entry.ref_count > 0 {
            return Ok(None);
        }
        let Some(ch) = &entry.blob_id else {
            return Ok(None);
        };
        let blob = match get_blob_by_hash_locked(conn, ch)? {
            Some(b) => b,
            None => return Ok(None),
        };
        if blob.blob_state != ArtworkBlobState::Ready {
            return Ok(None);
        }
        Ok(Some(blob.file_path.clone()))
    })?;
    let Some(file_path_str) = file_path_opt else {
        return Ok(InvalidationOutcome::Protected);
    };

    let _safe_path = match ensure_inside(&paths.root, Path::new(&file_path_str)) {
        Ok(p) if p.starts_with(&paths.blobs) => p,
        _ => return Ok(InvalidationOutcome::Protected),
    };

    // --- Phase 2: Under eviction exclusion gate + DB transaction ---
    let result = registry.with_eviction_exclusion(|_guard| {
        db.with(|conn| {
            let tx = conn.transaction()?;

            // Re-check entry eligibility inside the gate.
            let entry: Option<ArtworkEntry> = tx.query_row(
                "SELECT entry_id, cache_key, provider, entity_type, entity_id, source_url, blob_id, entry_state, ref_count, pinned, created_at, updated_at, last_accessed_at
                 FROM artwork_entries WHERE cache_key = ?1",
                rusqlite::params![cache_key],
                row_to_entry,
            )
            .optional()?;
            let Some(entry) = entry else {
                tx.rollback()?;
                return Ok(InvalidationOutcome::Protected);
            };
            if entry.entry_state != ArtworkCacheState::Ready || entry.pinned || entry.ref_count > 0 {
                tx.rollback()?;
                return Ok(InvalidationOutcome::Protected);
            }
            let Some(content_hash) = &entry.blob_id else {
                tx.rollback()?;
                return Ok(InvalidationOutcome::Protected);
            };

            // Re-check blob state inside the gate.
            let blob: Option<ArtworkBlob> = tx.query_row(
                "SELECT content_hash, content_size, mime_type, file_path, blob_state, created_at, updated_at
                 FROM artwork_blobs WHERE content_hash = ?1",
                rusqlite::params![content_hash],
                row_to_blob,
            )
            .optional()?;
            let Some(blob) = blob else {
                tx.rollback()?;
                return Ok(InvalidationOutcome::Protected);
            };
            if blob.blob_state != ArtworkBlobState::Ready {
                tx.rollback()?;
                return Ok(InvalidationOutcome::Protected);
            }

            // Re-check shared-blob count inside the gate.
            let count: i64 = tx.query_row(
                "SELECT COUNT(*) FROM artwork_entries WHERE blob_id = ?1 AND entry_state = 'ready'",
                rusqlite::params![content_hash],
                |r| r.get(0),
            )?;
            if count > 1 {
                // Shared blob: unlink entry only, preserve blob. Return Removed{bytes:0}.
                tx.execute(
                    "UPDATE artwork_entries SET blob_id = NULL, entry_state = 'failed', updated_at = ?1 WHERE cache_key = ?2",
                    rusqlite::params![now_unix(), cache_key],
                )?;
                tx.commit()?;
                return Ok(InvalidationOutcome::Removed { bytes: 0 });
            }

            // Re-check active use under the held guard.
            if is_active_locked(_guard, content_hash) {
                tx.rollback()?;
                return Ok(InvalidationOutcome::Protected);
            }

            // Path validation (already done above, re-verify against gate-held state).
            let safe_path = match ensure_inside(&paths.root, Path::new(&blob.file_path)) {
                Ok(p) if p.starts_with(&paths.blobs) => p,
                _ => {
                    tx.rollback()?;
                    return Ok(InvalidationOutcome::Protected);
                }
            };

            let now = now_unix();
            tx.execute(
                "UPDATE artwork_entries SET blob_id = NULL, entry_state = 'failed', updated_at = ?1 WHERE cache_key = ?2",
                rusqlite::params![now, cache_key],
            )?;
            tx.execute(
                "UPDATE artwork_blobs SET blob_state = 'deleting', updated_at = ?1 WHERE content_hash = ?2",
                rusqlite::params![now, content_hash],
            )?;

            let file_removed = match fs::remove_file(&safe_path) {
                Ok(()) => true,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => true,
                Err(e) if is_sharing_violation(&e) => {
                    tx.rollback()?;
                    return Ok(InvalidationOutcome::Protected);
                }
                Err(_) => {
                    tx.rollback()?;
                    return Ok(InvalidationOutcome::Failed);
                }
            };

            if !file_removed {
                tx.rollback()?;
                return Ok(InvalidationOutcome::Failed);
            }

            tx.execute(
                "DELETE FROM artwork_blobs WHERE content_hash = ?1 AND blob_state = 'deleting'",
                rusqlite::params![content_hash],
            )?;

            tx.commit()?;
            Ok(InvalidationOutcome::Removed {
                bytes: blob.content_size,
            })
        })
    })?;

    Ok(result)
}

/// Summary of a provider-wide or URL-based invalidation operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InvalidationSummary {
    /// Number of entries successfully invalidated (unlinked, even if shared blob remains).
    pub entries_invalidated: u64,
    /// Number of entries skipped due to protection (pinned, ref_count > 0, active use).
    pub entries_protected: u64,
    /// Number of entries that failed due to transient errors.
    pub entries_failed: u64,
    /// Total bytes freed from deleted blobs.
    pub bytes_freed: u64,
}

/// Invalidates all ready artwork entries belonging to a specific provider.
///
/// Delegates each entry to [`invalidate_entry`], preserving all safety checks
/// (pinned, ref_count > 0, active-use registry, shared-blob protection).
/// Continues processing remaining entries when an individual entry is
/// protected or fails.
pub fn invalidate_by_provider(
    db: &Db,
    paths: &ArtworkCachePaths,
    registry: &ArtworkActiveUseRegistry,
    provider: &str,
) -> AppResult<InvalidationSummary> {
    // Collect matching cache keys first (outside any transaction) to avoid
    // holding a DB lock while calling invalidate_entry.
    let cache_keys: Vec<String> = db.with(|conn| {
        conn.prepare(
            "SELECT cache_key FROM artwork_entries WHERE provider = ?1 AND entry_state = 'ready'",
        )
        .map_err(|e| AppError::Database(e.to_string()))?
        .query_map(rusqlite::params![provider], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<String>, _>>()
        .map_err(|e| AppError::Database(e.to_string()))
    })?;

    let mut summary = InvalidationSummary {
        entries_invalidated: 0,
        entries_protected: 0,
        entries_failed: 0,
        bytes_freed: 0,
    };

    for key in cache_keys {
        match invalidate_entry(db, paths, registry, &key)? {
            InvalidationOutcome::Removed { bytes } => {
                summary.entries_invalidated += 1;
                summary.bytes_freed += bytes;
            }
            InvalidationOutcome::Protected => {
                summary.entries_protected += 1;
            }
            InvalidationOutcome::Failed => {
                summary.entries_failed += 1;
            }
        }
    }

    Ok(summary)
}

/// Invalidates a single entity's artwork entry by provider, entity type,
/// and entity ID, using the project's cache-key convention:
/// `artwork:<provider>:<entity_type>:<entity_id>`.
///
/// Delegates safety and deletion behavior to [`invalidate_entry`].
pub fn invalidate_by_entity(
    db: &Db,
    paths: &ArtworkCachePaths,
    registry: &ArtworkActiveUseRegistry,
    _provider: &str,
    entity_type: &str,
    entity_id: &str,
) -> AppResult<InvalidationOutcome> {
    let cache_key = format!("artwork:{_provider}:{entity_type}:{entity_id}");
    invalidate_entry(db, paths, registry, &cache_key)
}

/// Invalidates all ready artwork entries whose `source_url` exactly matches
/// the supplied URL.
///
/// Delegates each entry to [`invalidate_entry`], preserving all safety checks.
/// Continues processing remaining entries when an individual entry is
/// protected or fails.
///
/// URLs are matched exactly as stored; no normalization or rewriting is
/// performed.
pub fn invalidate_by_url(
    db: &Db,
    paths: &ArtworkCachePaths,
    registry: &ArtworkActiveUseRegistry,
    source_url: &str,
) -> AppResult<InvalidationSummary> {
    // Collect matching cache keys first (outside any transaction).
    let cache_keys: Vec<String> = db.with(|conn| {
        conn.prepare(
            "SELECT cache_key FROM artwork_entries WHERE source_url = ?1 AND entry_state = 'ready'",
        )
        .map_err(|e| AppError::Database(e.to_string()))?
        .query_map(rusqlite::params![source_url], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<String>, _>>()
        .map_err(|e| AppError::Database(e.to_string()))
    })?;

    let mut summary = InvalidationSummary {
        entries_invalidated: 0,
        entries_protected: 0,
        entries_failed: 0,
        bytes_freed: 0,
    };

    for key in cache_keys {
        match invalidate_entry(db, paths, registry, &key)? {
            InvalidationOutcome::Removed { bytes } => {
                summary.entries_invalidated += 1;
                summary.bytes_freed += bytes;
            }
            InvalidationOutcome::Protected => {
                summary.entries_protected += 1;
            }
            InvalidationOutcome::Failed => {
                summary.entries_failed += 1;
            }
        }
    }

    Ok(summary)
}

/// Helper: get entry by key with an already-locked DB connection.
fn get_entry_by_key_locked(
    conn: &mut rusqlite::Connection,
    cache_key: &str,
) -> rusqlite::Result<Option<ArtworkEntry>> {
    conn.query_row(
        "SELECT entry_id, cache_key, provider, entity_type, entity_id, source_url, blob_id, entry_state, ref_count, pinned, created_at, updated_at, last_accessed_at
         FROM artwork_entries WHERE cache_key = ?1",
        [cache_key],
        row_to_entry,
    )
    .optional()
}

/// Helper: count ready entries referencing a blob with an already-locked DB connection.
fn count_ready_entries_for_blob_locked(
    conn: &mut rusqlite::Connection,
    content_hash: &str,
) -> rusqlite::Result<i64> {
    conn.query_row(
        "SELECT COUNT(*) FROM artwork_entries WHERE blob_id = ?1 AND entry_state = 'ready'",
        [content_hash],
        |r| r.get(0),
    )
}

/// Helper: get blob by hash with an already-locked DB connection.
fn get_blob_by_hash_locked(
    conn: &mut rusqlite::Connection,
    content_hash: &str,
) -> rusqlite::Result<Option<ArtworkBlob>> {
    conn.query_row(
        "SELECT content_hash, content_size, mime_type, file_path, blob_state, created_at, updated_at
         FROM artwork_blobs WHERE content_hash = ?1",
        [content_hash],
        row_to_blob,
    )
    .optional()
}

// ===========================================================================
// Phase D: Startup reconciliation
// ===========================================================================

/// Report produced by startup reconciliation.
#[derive(Debug, Default, Clone)]
pub struct ReconcileReport {
    /// Number of `deleting` blobs whose tombstones were recovered (file removed, row deleted).
    pub deleting_recovered: usize,
    /// Number of `ready` blobs whose files were verified present and intact.
    pub ready_verified: usize,
    /// Number of `ready` blobs whose files were missing or corrupt (handled conservatively).
    pub ready_missing_or_corrupt: usize,
    /// Number of orphan files (in `blobs/` with no DB row) that were logged but not deleted.
    pub orphan_files_logged: usize,
}

/// Conservative startup reconciliation for artwork-cache storage.
///
/// Runs only after the database and artwork-cache directories are initialized.
/// Reconciles only paths owned by the artwork-cache root. Never touches the
/// separate `artwork/` directory (local library artwork) or the audio cache.
///
/// Actions:
/// - Recover `deleting` blobs: validate path, remove remaining file, delete row.
/// - Verify `ready` blobs: file exists inside `blobs/`; hash and size match.
///   Missing/corrupt files are handled conservatively (not silently marked ready).
/// - Preserve quarantined files and records.
/// - Detect orphan files (no DB row), log them, do NOT delete.
/// - Idempotent and safe to run more than once.
pub fn reconcile_on_startup(
    db: &Db,
    paths: &ArtworkCachePaths,
    registry: &ArtworkActiveUseRegistry,
) -> AppResult<ReconcileReport> {
    let mut report = ReconcileReport::default();

    // 1. Recover `deleting` blobs (interrupted deletions).
    let deleting_blobs = list_blobs_by_state(&db, ArtworkBlobState::Deleting)?;
    for blob in &deleting_blobs {
        // Validate path is inside artwork-cache root.
        let Ok(safe_path) = ensure_inside(&paths.root, Path::new(&blob.file_path)) else {
            eprintln!(
                "[artwork-cache] reconcile: rejecting deleting blob {hash} with path outside root: {path}",
                hash = blob.content_hash,
                path = blob.file_path
            );
            continue;
        };
        // Confirm not active in registry (fail closed).
        if registry.is_active(&blob.content_hash) {
            eprintln!(
                "[artwork-cache] reconcile: skipping deleting blob {hash} still active in registry",
                hash = blob.content_hash
            );
            continue;
        }
        // Check all entries referencing this deleting blob before deleting.
        // Only entries that have already been unlinked (blob_id = NULL) should
        // allow deletion. If any entry still references this blob, preserve data.
        let ref_count: i64 = db.with(|conn| {
            let count: i64 = conn.query_row(
                "SELECT COUNT(*) FROM artwork_entries WHERE blob_id = ?1",
                rusqlite::params![&blob.content_hash],
                |r| r.get(0),
            )?;
            Ok(count)
        })?;
        if ref_count > 0 {
            eprintln!(
                "[artwork-cache] reconcile: skipping deleting blob {hash}: {ref_count} entries still reference it",
                hash = blob.content_hash,
                ref_count = ref_count
            );
            continue;
        }

        // Remove remaining file if present.
        if safe_path.exists() {
            match fs::remove_file(&safe_path) {
                Ok(()) => {}
                Err(e) => {
                    eprintln!(
                        "[artwork-cache] reconcile: failed to remove deleting blob {hash}: {e}",
                        hash = blob.content_hash
                    );
                    continue; // tombstone preserved
                }
            }
        }
        // Finalize: delete blob row.
        match db.with(|conn| {
            conn.execute(
                "DELETE FROM artwork_blobs WHERE content_hash = ?1 AND blob_state = 'deleting'",
                [&blob.content_hash],
            )?;
            Ok(())
        }) {
            Ok(_) => report.deleting_recovered += 1,
            Err(e) => {
                eprintln!(
                    "[artwork-cache] reconcile: failed to delete tombstone row {hash}: {e}",
                    hash = blob.content_hash
                );
            }
        }
    }

    // 2. Verify `ready` blobs.
    let ready_blobs = list_blobs_by_state(&db, ArtworkBlobState::Ready)?;
    for blob in &ready_blobs {
        let Ok(safe_path) = ensure_inside(&paths.root, Path::new(&blob.file_path)) else {
            eprintln!(
                "[artwork-cache] reconcile: ready blob {hash} path outside root, marking quarantined",
                hash = blob.content_hash
            );
            // Conservatively mark as quarantined (fail-safe).
            let _ = db.with(|conn| {
                conn.execute(
                    "UPDATE artwork_blobs SET blob_state = 'quarantined', updated_at = ?1 WHERE content_hash = ?2",
                    rusqlite::params![now_unix(), &blob.content_hash],
                )?;
                Ok(())
            });
            report.ready_missing_or_corrupt += 1;
            continue;
        };
        if !safe_path.starts_with(&paths.blobs) {
            eprintln!(
                "[artwork-cache] reconcile: ready blob {hash} not in blobs dir, marking quarantined",
                hash = blob.content_hash
            );
            let _ = db.with(|conn| {
                conn.execute(
                    "UPDATE artwork_blobs SET blob_state = 'quarantined', updated_at = ?1 WHERE content_hash = ?2",
                    rusqlite::params![now_unix(), &blob.content_hash],
                )?;
                Ok(())
            });
            report.ready_missing_or_corrupt += 1;
            continue;
        }
        match fs::metadata(&safe_path) {
            Ok(m) if m.is_file() => {
                if m.len() != blob.content_size as u64 {
                    eprintln!(
                        "[artwork-cache] reconcile: ready blob {} size mismatch (db={}, fs={}), marking quarantined",
                        blob.content_hash, blob.content_size, m.len()
                    );
                    let _ = db.with(|conn| {
                conn.execute(
                    "UPDATE artwork_blobs SET blob_state = 'quarantined', updated_at = ?1 WHERE content_hash = ?2",
                    rusqlite::params![now_unix(), &blob.content_hash],
                )?;
                Ok(())
            });
                    report.ready_missing_or_corrupt += 1;
                    continue;
                }
                // Optionally verify SHA-256 hash (expensive; done here for integrity).
                match verify_blob_hash(&safe_path, &blob.content_hash) {
                    Ok(true) => report.ready_verified += 1,
                    Ok(false) => {
                        eprintln!(
                            "[artwork-cache] reconcile: ready blob {hash} hash mismatch, marking quarantined",
                            hash = blob.content_hash
                        );
                        let _ = db.with(|conn| {
                    conn.execute(
                        "UPDATE artwork_blobs SET blob_state = 'quarantined', updated_at = ?1 WHERE content_hash = ?2",
                        rusqlite::params![now_unix(), &blob.content_hash],
                    )?;
                    Ok(())
                });
                        report.ready_missing_or_corrupt += 1;
                    }
                    Err(e) => {
                        eprintln!(
                            "[artwork-cache] reconcile: ready blob {hash} hash verification failed: {e}",
                            hash = blob.content_hash
                        );
                        report.ready_missing_or_corrupt += 1;
                    }
                }
            }
            Ok(_) => {
                // Not a regular file (e.g. directory). Conservative: quarantine.
                eprintln!(
                    "[artwork-cache] reconcile: ready blob {hash} path is not a regular file",
                    hash = blob.content_hash
                );
                let _ = db.with(|conn| {
                    conn.execute(
                        "UPDATE artwork_blobs SET blob_state = 'quarantined', updated_at = ?1 WHERE content_hash = ?2",
                        rusqlite::params![now_unix(), &blob.content_hash],
                    )?;
                    Ok(())
                });
                report.ready_missing_or_corrupt += 1;
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                // Missing file: handle conservatively, do not silently mark as ready.
                eprintln!(
                    "[artwork-cache] reconcile: ready blob {hash} file missing, marking quarantined",
                    hash = blob.content_hash
                );
                let _ = db.with(|conn| {
                    conn.execute(
                        "UPDATE artwork_blobs SET blob_state = 'quarantined', updated_at = ?1 WHERE content_hash = ?2",
                        rusqlite::params![now_unix(), &blob.content_hash],
                    )?;
                    Ok(())
                });
                report.ready_missing_or_corrupt += 1;
            }
            Err(e) => {
                eprintln!(
                    "[artwork-cache] reconcile: ready blob {hash} metadata error: {e}",
                    hash = blob.content_hash
                );
                report.ready_missing_or_corrupt += 1;
            }
        }
    }

    // 3. Detect orphan files (in blobs/ with no DB row). Log only, do NOT delete.
    // Recursively walk blobs/ including shard subdirectories (blobs/<2-char>/<hash>-<len>.<ext>).
    // Never deletes, never touches local library artwork or audio cache,
    // never follows symlinks, handles read errors safely.
    if let Err(e) = scan_blobs_for_orphans(db, &paths, &mut report) {
        eprintln!("[artwork-cache] reconcile: orphan scan error: {e}");
    }

    Ok(report)
}

/// Recursively scan `blobs/` for orphan files (files with no corresponding DB row).
///
/// Walks shard subdirectories deterministically. Logs orphans but never deletes them.
/// Skips symlinks entirely so they cannot escape the artwork cache root.
/// Errors on individual directories are logged and skipped.
fn scan_blobs_for_orphans(
    db: &Db,
    paths: &ArtworkCachePaths,
    report: &mut ReconcileReport,
) -> AppResult<()> {
    fn walk_dir(
        db: &Db,
        dir: &Path,
        root: &Path,
        blobs_dir: &Path,
        report: &mut ReconcileReport,
    ) -> AppResult<()> {
        let entries = match fs::read_dir(dir) {
            Ok(e) => e,
            Err(e) => {
                eprintln!(
                    "[artwork-cache] reconcile: cannot read directory {}: {e}",
                    dir.display()
                );
                return Ok(());
            }
        };

        // Collect and sort for deterministic ordering.
        let mut entry_paths: Vec<PathBuf> =
            entries.filter_map(|e| e.ok().map(|e| e.path())).collect();
        entry_paths.sort();

        for path in entry_paths {
            // Skip symlinks entirely: they cannot be trusted to stay inside root.
            if let Ok(meta) = fs::symlink_metadata(&path) {
                if meta.file_type().is_symlink() {
                    eprintln!(
                        "[artwork-cache] reconcile: skipping symlink: {}",
                        path.display()
                    );
                    continue;
                }
            }

            if path.is_dir() {
                // Recurse into subdirectories (e.g. shard dirs).
                let _ = walk_dir(db, &path, root, blobs_dir, report);
                continue;
            }

            if !path.is_file() {
                continue;
            }

            // Ensure path is inside artwork-cache root.
            let Ok(safe_path) = ensure_inside(root, &path) else {
                eprintln!(
                    "[artwork-cache] reconcile: rejecting file outside root: {}",
                    path.display()
                );
                continue;
            };
            // Only consider files inside blobs/ (not partial/, quarantine/, etc.).
            if !safe_path.starts_with(blobs_dir) {
                continue;
            }

            let file_name = match path.file_name().and_then(|n| n.to_str()) {
                Some(n) => n.to_string(),
                None => continue,
            };

            // Extract content_hash from filename: <hash>-<size>.<ext>
            let Some(hash_part) = file_name.split('-').next() else {
                continue;
            };
            if hash_part.len() != 64 {
                continue;
            }

            let db_has_blob: bool = db.with(|conn| {
                Ok(conn
                    .query_row(
                        "SELECT COUNT(*) FROM artwork_blobs WHERE content_hash = ?1",
                        [hash_part],
                        |r| r.get::<_, i64>(0),
                    )
                    .map(|count| count > 0)
                    .unwrap_or(false))
            })?;

            if !db_has_blob {
                eprintln!(
                    "[artwork-cache] reconcile: orphan blob file logged (not deleted): {}",
                    safe_path.display()
                );
                report.orphan_files_logged += 1;
            }
        }

        Ok(())
    }

    walk_dir(db, &paths.blobs, &paths.root, &paths.blobs, report)
}

/// Verifies that the SHA-256 hash of `path` matches `expected_hash`.
fn verify_blob_hash(path: &Path, expected_hash: &str) -> AppResult<bool> {
    let data = fs::read(path)?;
    let actual = content_hash(&data);
    Ok(actual == expected_hash)
}

// ===========================================================================
// Phase E: Cache usage accounting, limit configuration, LRU eviction
// ===========================================================================

/// Setting key for artwork cache limit in `provider_settings`.
pub const ARTWORK_CACHE_LIMIT_SETTING_KEY: &str = "artwork_cache_limit_bytes";

/// Unlimited marker value.
pub const ARTWORK_CACHE_LIMIT_UNLIMITED_VALUE: &str = "unlimited";

/// Cache limit setting (finite bytes or unlimited).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArtworkCacheLimitSetting {
    /// No size-based eviction limit.
    Unlimited,
    /// Finite size-based limit in bytes (> 0).
    Limited(u64),
}

/// Backend cache statistics derived from cache index/database records.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ArtworkCacheStats {
    /// Total persistent cache usage in bytes (sum of `content_size` for Ready blobs).
    pub usage_bytes: u64,
    /// Number of Ready content-addressed blobs (counted once each, regardless of
    /// how many entries reference them).
    pub ready_blob_count: u64,
    /// Number of Ready entries (entity-to-blob mappings).
    pub ready_entry_count: u64,
    /// Resolved configured cache limit.
    pub limit: ArtworkCacheLimitSetting,
    /// Whether unlimited mode is enabled.
    pub unlimited: bool,
}

/// Serializable cache status for backend/Tauri commands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ArtworkCacheStatus {
    pub usage_bytes: u64,
    pub ready_blob_count: u64,
    pub ready_entry_count: u64,
    pub limit_bytes: Option<u64>,
    pub unlimited: bool,
    pub default_limit_bytes: u64,
}

impl From<ArtworkCacheStats> for ArtworkCacheStatus {
    fn from(s: ArtworkCacheStats) -> Self {
        let (limit_bytes, unlimited) = match s.limit {
            ArtworkCacheLimitSetting::Unlimited => (None, true),
            ArtworkCacheLimitSetting::Limited(b) => (Some(b), false),
        };
        Self {
            usage_bytes: s.usage_bytes,
            ready_blob_count: s.ready_blob_count,
            ready_entry_count: s.ready_entry_count,
            limit_bytes,
            unlimited,
            default_limit_bytes: DEFAULT_ARTWORK_CACHE_LIMIT_BYTES,
        }
    }
}

/// Result of enforcing the configured artwork cache limit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EnforceArtworkCacheLimitResult {
    pub entries_evicted: u64,
    pub bytes_freed: u64,
    pub usage_bytes_before: u64,
    pub usage_bytes_after: u64,
    pub unlimited: bool,
    pub limit_bytes: Option<u64>,
}

/// Request to set the artwork cache limit.
#[derive(Debug, Clone)]
pub struct SetArtworkCacheLimitRequest {
    pub bytes: Option<u64>,
    pub unlimited: Option<bool>,
}

/// Total ready artwork cache usage in bytes.
/// Counts each physical blob once (by `content_hash`), even when multiple
/// entries reference the same blob. Partial/failed/quarantined/deleting
/// blobs are not counted.
pub fn total_cache_usage_bytes(db: &Db) -> AppResult<u64> {
    db.with(|conn| {
        let total: Option<i64> = conn.query_row(
            "SELECT SUM(content_size) FROM artwork_blobs WHERE blob_state = 'ready'",
            [],
            |r| r.get(0),
        )?;
        Ok(total.unwrap_or(0).max(0) as u64)
    })
}

/// Count of ready (content-addressed) blobs.
pub fn ready_blob_count(db: &Db) -> AppResult<u64> {
    db.with(|conn| {
        let count: i64 = conn.query_row(
            "SELECT COUNT(*) FROM artwork_blobs WHERE blob_state = 'ready'",
            [],
            |r| r.get(0),
        )?;
        Ok(count.max(0) as u64)
    })
}

/// Count of ready entries (entity-to-blob mappings).
pub fn ready_entry_count(db: &Db) -> AppResult<u64> {
    db.with(|conn| {
        let count: i64 = conn.query_row(
            "SELECT COUNT(*) FROM artwork_entries WHERE entry_state = 'ready'",
            [],
            |r| r.get(0),
        )?;
        Ok(count.max(0) as u64)
    })
}

/// Resolves the configured artwork cache limit from `provider_settings`.
///
/// Missing/invalid values safely resolve to the 2 GB default. Only the explicit
/// `"unlimited"` marker enables unlimited mode.
pub fn get_artwork_cache_limit(db: &Db) -> AppResult<ArtworkCacheLimitSetting> {
    db.with(|conn| {
        let raw: Option<String> = conn
            .query_row(
                "SELECT value FROM provider_settings WHERE key = ?1",
                [ARTWORK_CACHE_LIMIT_SETTING_KEY],
                |r| r.get(0),
            )
            .optional()?;
        let Some(raw) = raw else {
            return Ok(ArtworkCacheLimitSetting::Limited(
                DEFAULT_ARTWORK_CACHE_LIMIT_BYTES,
            ));
        };
        let trimmed = raw.trim();
        if trimmed.eq_ignore_ascii_case(ARTWORK_CACHE_LIMIT_UNLIMITED_VALUE) {
            return Ok(ArtworkCacheLimitSetting::Unlimited);
        }
        match trimmed.parse::<u64>() {
            Ok(bytes) if bytes > 0 => Ok(ArtworkCacheLimitSetting::Limited(bytes)),
            _ => Ok(ArtworkCacheLimitSetting::Limited(
                DEFAULT_ARTWORK_CACHE_LIMIT_BYTES,
            )),
        }
    })
}

/// Returns whether unlimited cache mode is enabled.
pub fn is_artwork_cache_unlimited(db: &Db) -> AppResult<bool> {
    Ok(matches!(
        get_artwork_cache_limit(db)?,
        ArtworkCacheLimitSetting::Unlimited
    ))
}

/// Persists cache limit setting (finite bytes or unlimited).
pub fn set_artwork_cache_limit(db: &Db, setting: ArtworkCacheLimitSetting) -> AppResult<()> {
    let value = match setting {
        ArtworkCacheLimitSetting::Unlimited => ARTWORK_CACHE_LIMIT_UNLIMITED_VALUE.to_string(),
        ArtworkCacheLimitSetting::Limited(bytes) => {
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
            rusqlite::params![ARTWORK_CACHE_LIMIT_SETTING_KEY, &value],
        )?;
        Ok(())
    })
}

/// Result of evicting ready entries to a target size.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct EvictToTargetResult {
    pub entries_evicted: u64,
    pub bytes_freed: u64,
    pub candidates_skipped: u64,
    pub final_usage_bytes: u64,
}

/// Evicts least-recently-used ready entries until usage is at or below
/// `target_bytes`, or no eligible candidates remain.
///
/// Skips entries that are pinned, referenced (ref_count > 0), shared blobs,
/// or actively used. Counts bytes freed only when a physical blob is actually
/// deleted (not when just unlinking one of multiple entries sharing a blob).
pub fn evict_ready_entries_to_target(
    db: &Db,
    paths: &ArtworkCachePaths,
    registry: &ArtworkActiveUseRegistry,
    target_bytes: u64,
) -> AppResult<EvictToTargetResult> {
    let mut result = EvictToTargetResult::default();

    loop {
        let usage = total_cache_usage_bytes(db)?;
        if usage <= target_bytes {
            result.final_usage_bytes = usage;
            return Ok(result);
        }

        let entries = list_ready_entries(db)?;
        let mut evicted_one = false;

        for entry in &entries {
            // Skip pinned or referenced entries.
            if entry.pinned || entry.ref_count > 0 {
                result.candidates_skipped += 1;
                continue;
            }

            let Some(ch) = &entry.blob_id else {
                result.candidates_skipped += 1;
                continue;
            };

            // Skip shared blobs (more than one ready entry references them).
            let count = count_ready_entries_for_blob(db, ch)?;
            if count > 1 {
                result.candidates_skipped += 1;
                continue;
            }

            // Try to evict this entry.
            match evict_entry(db, paths, registry, &entry.cache_key)? {
                EvictionOutcome::Removed { bytes } => {
                    result.entries_evicted += 1;
                    result.bytes_freed += bytes;
                    evicted_one = true;
                    break; // Re-check usage after each eviction
                }
                EvictionOutcome::Protected => {
                    result.candidates_skipped += 1;
                    continue;
                }
                EvictionOutcome::Failed => {
                    result.candidates_skipped += 1;
                    continue;
                }
            }
        }

        if !evicted_one {
            // No eligible candidates could be evicted this pass.
            result.final_usage_bytes = total_cache_usage_bytes(db)?;
            return Ok(result);
        }
    }
}

/// Enforces the configured artwork cache limit.
/// No size-based eviction is performed when unlimited mode is enabled.
/// Runs outside playback hot path; safe to no-op under limit/unlimited.
pub fn enforce_artwork_cache_limit(
    db: &Db,
    paths: &ArtworkCachePaths,
    registry: &ArtworkActiveUseRegistry,
) -> AppResult<EnforceArtworkCacheLimitResult> {
    let usage_before = total_cache_usage_bytes(db)?;
    let (unlimited, limit_bytes, limit_for_evict) = match get_artwork_cache_limit(db)? {
        ArtworkCacheLimitSetting::Unlimited => (true, None, None),
        ArtworkCacheLimitSetting::Limited(bytes) => (false, Some(bytes), Some(bytes)),
    };

    let (entries_evicted, bytes_freed) = if let Some(target) = limit_for_evict {
        if usage_before <= target {
            (0u64, 0u64)
        } else {
            let evict_result = evict_ready_entries_to_target(db, paths, registry, target)?;
            (evict_result.entries_evicted, evict_result.bytes_freed)
        }
    } else {
        (0u64, 0u64)
    };

    let usage_after = total_cache_usage_bytes(db)?;
    Ok(EnforceArtworkCacheLimitResult {
        entries_evicted,
        bytes_freed,
        usage_bytes_before: usage_before,
        usage_bytes_after: usage_after,
        unlimited,
        limit_bytes,
    })
}

/// Returns full cache statistics.
pub fn get_artwork_cache_stats(db: &Db) -> AppResult<ArtworkCacheStats> {
    let usage = total_cache_usage_bytes(db)?;
    let blob_count = ready_blob_count(db)?;
    let entry_count = ready_entry_count(db)?;
    let limit = get_artwork_cache_limit(db)?;
    Ok(ArtworkCacheStats {
        usage_bytes: usage,
        ready_blob_count: blob_count,
        ready_entry_count: entry_count,
        limit,
        unlimited: matches!(limit, ArtworkCacheLimitSetting::Unlimited),
    })
}

/// Returns serializable cache status.
pub fn get_artwork_cache_status(db: &Db) -> AppResult<ArtworkCacheStatus> {
    Ok(get_artwork_cache_stats(db)?.into())
}

// ===========================================================================
// Phase F: Artwork fetching abstraction (Phase 5.4.7.1)
// ===========================================================================

/// Abstracts fetching artwork bytes from a source URL.
///
/// Implementations must never return fabricated or empty successful bytes.
/// Real network fetching is disabled by default; `NoopArtworkFetcher`
/// rejects every request.
#[async_trait]
pub trait ArtworkFetcher: Send + Sync {
    /// Fetches artwork bytes from `source_url`.
    ///
    /// Returns the raw image bytes on success, or an `AppError` if the fetch
    /// fails or is not permitted.
    async fn fetch(&self, source_url: &str) -> AppResult<Vec<u8>>;
}

/// No-op artwork fetcher that rejects every fetch request.
///
/// Used as the default fetcher until explicit per-provider artwork storage
/// authorization is implemented. Keeps artwork fetching fail-closed.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoopArtworkFetcher;

#[async_trait]
impl ArtworkFetcher for NoopArtworkFetcher {
    async fn fetch(&self, _source_url: &str) -> AppResult<Vec<u8>> {
        Err(AppError::Provider("artwork fetching is disabled".into()))
    }
}

// ===========================================================================
// Phase G: Artwork storage authorization (Phase 5.4.7.2)
// ===========================================================================

/// Explicit artwork storage authorization policy.
///
/// This is independent from streaming permission. A provider may be allowed to
/// stream audio but still be denied persistent artwork storage.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArtworkStoragePolicy {
    /// Persistent artwork storage is not allowed for this provider.
    Denied,
    /// Persistent artwork storage is explicitly authorized for this provider.
    /// This does not by itself enable real network fetching; NoopArtworkFetcher
    /// remains the active default until a real fetcher is wired in.
    Authorized,
    /// Allowed only for explicitly controlled internal test paths using a mock fetcher.
    /// Not a real catalog provider.
    MockOnlyTest,
}

/// Setting key prefix for per-provider artwork storage authorization.
/// Full key: `artwork_storage_authorized:<provider_id>`.
pub const ARTWORK_STORAGE_AUTHORIZATION_KEY_PREFIX: &str = "artwork_storage_authorized";

/// Internal mock provider key allowed only in tests and explicitly controlled
/// internal test paths. Not a real catalog provider.
pub const MOCK_ARTWORK_PROVIDER: &str = "mock_artwork_test";

/// Returns whether `provider` is explicitly authorized to persist artwork bytes.
///
/// Independent from streaming permission. Unknown providers and any missing or
/// malformed setting fail closed (return `Ok(false)`).
pub fn can_persist_artwork(provider: &str, db: &Db) -> AppResult<bool> {
    // Mock test path is explicitly allowed for test-controlled paths.
    if provider == MOCK_ARTWORK_PROVIDER {
        return Ok(true);
    }

    let key = format!("{ARTWORK_STORAGE_AUTHORIZATION_KEY_PREFIX}:{provider}");
    let raw: Option<String> = db.with(|conn| {
        conn.query_row(
            "SELECT value FROM provider_settings WHERE key = ?1",
            [&key],
            |r| r.get(0),
        )
        .optional()
        .map_err(|e| AppError::Database(e.to_string()))
    })?;

    match raw.as_deref() {
        Some("1") | Some("true") => Ok(true),
        // Missing, empty, or any other value fails closed.
        _ => Ok(false),
    }
}

/// Persists the artwork storage authorization decision for a provider.
///
/// Only `true` (authorized) or `false` (denied) are meaningful; any other value
/// fails closed on read. This does not enable real network fetching.
pub fn set_artwork_storage_authorized(db: &Db, provider: &str, authorized: bool) -> AppResult<()> {
    let key = format!("{ARTWORK_STORAGE_AUTHORIZATION_KEY_PREFIX}:{provider}");
    let value = if authorized { "true" } else { "false" };
    db.with(|conn| {
        conn.execute(
            "INSERT INTO provider_settings (key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            [&key, value],
        )?;
        Ok(())
    })
}

// ===========================================================================
// Phase H: ArtworkCacheManager Foundation (Phase 5.4.7.3)
// ===========================================================================

/// Outcome of submitting an artwork fetch to the manager.
///
/// All callers for the same cache key receive the same result: either the
/// fetched bytes or the error from the single shared fetch operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubmitResult {
    /// Request was accepted; `bytes` is the number of bytes fetched.
    Accepted { bytes: usize },
}

/// Shared state for a single in-flight fetch operation. All callers for the
/// same cache key await this entry and receive the same result.
#[derive(Debug)]
struct InFlightEntry {
    /// Watch channel used to publish the fetch result to all waiters.
    /// Uses `Arc<AppResult<PersistedArtwork>>` so the channel is `Clone` without
    /// requiring `AppError: Clone`.
    tx: watch::Sender<Arc<AppResult<PersistedArtwork>>>,
}

/// Coordinates artwork cache fetch operations: authorization, concurrency
/// control, and in-flight request deduplication.
///
/// Does not perform real network fetching by default; `NoopArtworkFetcher`
/// rejects every request.
///
/// Cancellation policy: the fetch task is spawned independently of any
/// individual caller, so cancelling one caller does not abort work shared
/// by other callers. The task always publishes its result (success or
/// failure) and removes itself from the in-flight registry when done.
#[derive(Clone)]
pub struct ArtworkCacheManager {
    paths: ArtworkCachePaths,
    db: Db,
    registry: ArtworkActiveUseRegistry,
    fetcher: Arc<dyn ArtworkFetcher>,
    max_concurrent: usize,
    semaphore: Arc<Semaphore>,
    in_flight: Arc<Mutex<HashMap<String, Arc<InFlightEntry>>>>,
}

impl ArtworkCacheManager {
    /// Default maximum concurrent artwork fetch operations.
    pub const DEFAULT_MAX_CONCURRENT: usize = 2;

    /// Creates a new manager with the given fetcher and concurrency limit.
    pub fn new(
        paths: ArtworkCachePaths,
        db: Db,
        registry: ArtworkActiveUseRegistry,
        fetcher: Arc<dyn ArtworkFetcher>,
        max_concurrent: usize,
    ) -> Self {
        Self {
            paths,
            db,
            registry,
            fetcher,
            max_concurrent,
            semaphore: Arc::new(Semaphore::new(max_concurrent)),
            in_flight: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// Creates a new manager with `NoopArtworkFetcher` as the fetcher.
    pub fn with_noop_fetcher(
        paths: ArtworkCachePaths,
        db: Db,
        registry: ArtworkActiveUseRegistry,
        max_concurrent: usize,
    ) -> Self {
        Self::new(
            paths,
            db,
            registry,
            Arc::new(NoopArtworkFetcher),
            max_concurrent,
        )
    }

    /// Returns the configured maximum concurrent fetch operations.
    pub fn max_concurrent(&self) -> usize {
        self.max_concurrent
    }

    /// Returns the number of in-flight fetch operations.
    pub fn in_flight_count(&self) -> usize {
        self.in_flight.lock().map(|g| g.len()).unwrap_or(0)
    }

    /// Returns true if `cache_key` currently has an in-flight fetch.
    pub fn is_in_flight(&self, cache_key: &str) -> bool {
        self.in_flight
            .lock()
            .map(|g| g.contains_key(cache_key))
            .unwrap_or(false)
    }

    /// Submits an artwork fetch request.
    ///
    /// Performs authorization check (fail-closed), in-flight deduplication,
    /// concurrency limiting, and fetch execution. Concurrent callers for the
    /// same cache key share the same fetch operation and receive the same
    /// result. The `NoopArtworkFetcher` rejects every request, so successful
    /// fetches are not possible without a real fetcher implementation.
    pub async fn submit_fetch(
        &self,
        cache_key: &str,
        source_url: &str,
        provider: &str,
    ) -> AppResult<SubmitResult> {
        // 1. Authorization check — independent from streaming permission.
        if !can_persist_artwork(provider, &self.db)? {
            return Err(AppError::Provider(
                "artwork storage not authorized for provider".into(),
            ));
        }

        // 2. Check or create an in-flight entry for this cache key.
        let entry = {
            let mut in_flight = self
                .in_flight
                .lock()
                .map_err(|_| AppError::Database("artwork cache manager lock poisoned".into()))?;

            if let Some(existing) = in_flight.get(cache_key) {
                // Same key already in flight: share the existing operation.
                Arc::clone(existing)
            } else {
                // No entry yet: create one and spawn the fetch task.
                let (tx, _rx) =
                    watch::channel(Arc::new(Err(AppError::Database("fetch pending".into()))));
                let entry = Arc::new(InFlightEntry { tx });
                in_flight.insert(cache_key.to_string(), Arc::clone(&entry));

                // Spawn the fetch task independently of this caller, so
                // cancelling this caller does not abort work shared by others.
                let mgr = self.clone();
                let key = cache_key.to_string();
                let url = source_url.to_string();
                let prov = provider.to_string();
                let entry_clone = Arc::clone(&entry);

                tokio::spawn(async move {
                    mgr.run_fetch(key, url, prov, entry_clone).await;
                });

                entry
            }
        };

        // 3. Wait for the shared fetch result.
        let mut rx = entry.tx.subscribe();
        rx.changed()
            .await
            .map_err(|_| AppError::Database("fetch task completed without result".into()))?;

        let arc = (*rx.borrow()).clone(); // Arc<AppResult<PersistedArtwork>> — Arc is always Clone
        match arc.as_ref() {
            Ok(art) => Ok(SubmitResult::Accepted {
                bytes: art.content_size as usize,
            }),
            Err(e) => Err(match e {
                AppError::Database(m) => AppError::Database(m.clone()),
                AppError::Io(m) => AppError::Io(m.clone()),
                AppError::Scan(m) => AppError::Scan(m.clone()),
                AppError::NotFound(m) => AppError::NotFound(m.clone()),
                AppError::Network(m) => AppError::Network(m.clone()),
                AppError::Provider(m) => AppError::Provider(m.clone()),
                AppError::Player(m) => AppError::Player(m.clone()),
            }),
        }
    }

    /// Runs the fetch for a single cache key in a spawned task.
    ///
    /// Always publishes a result (success or failure) and removes itself
    /// from the in-flight registry, even on error.
    async fn run_fetch(
        &self,
        cache_key: String,
        source_url: String,
        provider: String,
        entry: Arc<InFlightEntry>,
    ) {
        // Acquire concurrency slot.
        let permit = match self.semaphore.acquire().await {
            Ok(p) => p,
            Err(_) => {
                let _ = entry
                    .tx
                    .send(Arc::new(Err(AppError::Database("semaphore closed".into()))));
                let _ = self.in_flight.lock().ok().map(|mut g| g.remove(&cache_key));
                return;
            }
        };

        // Fetch through the configured fetcher.
        let result = self.fetcher.fetch(&source_url).await;

        // Wrap Vec<u8> result into PersistedArtwork for channel compatibility.
        let persisted_result = match &result {
            Ok(bytes) => {
                let hash = content_hash(bytes);
                Ok(PersistedArtwork {
                    cache_key: cache_key.clone(),
                    content_hash: hash,
                    content_size: bytes.len() as u64,
                    mime_type: None,
                    file_path: String::new(),
                })
            }
            Err(e) => Err(match e {
                AppError::Database(m) => AppError::Database(m.clone()),
                AppError::Io(m) => AppError::Io(m.clone()),
                AppError::Scan(m) => AppError::Scan(m.clone()),
                AppError::NotFound(m) => AppError::NotFound(m.clone()),
                AppError::Network(m) => AppError::Network(m.clone()),
                AppError::Provider(m) => AppError::Provider(m.clone()),
                AppError::Player(m) => AppError::Player(m.clone()),
            }),
        };

        // Publish result and notify all waiters.
        let _ = entry.tx.send(Arc::new(persisted_result));

        // Clean up so later calls for the same key can retry.
        let _ = self.in_flight.lock().ok().map(|mut g| g.remove(&cache_key));
        drop(permit);
    }
}

// ===========================================================================
// Phase I: Artwork fetch-to-cache persistence pipeline (Phase 5.4.7.4)
// ===========================================================================

/// Maximum artwork payload size in bytes (5 MB).
/// Payloads larger than this are rejected before persistence.
pub const MAX_ARTWORK_PAYLOAD_BYTES: u64 = 5 * 1024 * 1024;

/// Result of persisting fetched artwork to the cache.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PersistedArtwork {
    pub cache_key: String,
    pub content_hash: String,
    pub content_size: u64,
    pub mime_type: Option<String>,
    pub file_path: String,
}

/// Detects image format from raw magic bytes.
///
/// Returns the MIME type string, or None if the bytes do not match any
/// supported image format. Only the file header is inspected; the URL,
/// MIME type, or file extension are never trusted.
pub fn detect_image_format(bytes: &[u8]) -> Option<&'static str> {
    if bytes.len() < 2 {
        return None;
    }
    match bytes {
        [0xFF, 0xD8, 0xFF, ..] => Some("image/jpeg"),
        [0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, ..] => Some("image/png"),
        [0x47, 0x49, 0x46, 0x38, ..] => Some("image/gif"),
        [0x42, 0x4D, ..] => Some("image/bmp"),
        [0x52, 0x49, 0x46, 0x46, ..] => {
            // WEBP: RIFF header followed by WEBP at offset 8
            if bytes.len() >= 12 && &bytes[8..12] == b"WEBP" {
                Some("image/webp")
            } else {
                None
            }
        }
        _ => None,
    }
}

/// Maps a MIME type to a file extension.
pub fn mime_to_extension(mime: &str) -> Option<&'static str> {
    match mime {
        "image/jpeg" => Some("jpg"),
        "image/png" => Some("png"),
        "image/gif" => Some("gif"),
        "image/webp" => Some("webp"),
        "image/bmp" => Some("bmp"),
        _ => None,
    }
}

impl ArtworkCacheManager {
    /// Submits an artwork fetch and persists the result to the cache.
    ///
    /// Performs authorization check, in-flight deduplication, fetch,
    /// validation, content-addressed storage, and DB linking atomically.
    /// Concurrent callers for the same cache key share the same operation
    /// and receive the same result.
    pub async fn submit_fetch_and_cache(
        &self,
        cache_key: &str,
        source_url: &str,
        provider: &str,
    ) -> AppResult<PersistedArtwork> {
        // 1. Authorization check — independent from streaming permission.
        if !can_persist_artwork(provider, &self.db)? {
            return Err(AppError::Provider(
                "artwork storage not authorized for provider".into(),
            ));
        }

        // 2. Check or create an in-flight entry for this cache key.
        let entry = {
            let mut in_flight = self
                .in_flight
                .lock()
                .map_err(|_| AppError::Database("artwork cache manager lock poisoned".into()))?;

            if let Some(existing) = in_flight.get(cache_key) {
                Arc::clone(existing)
            } else {
                let (tx, _rx) =
                    watch::channel(Arc::new(Err(AppError::Database("fetch pending".into()))));
                let entry = Arc::new(InFlightEntry { tx });
                in_flight.insert(cache_key.to_string(), Arc::clone(&entry));

                let mgr = self.clone();
                let key = cache_key.to_string();
                let url = source_url.to_string();
                let prov = provider.to_string();
                let entry_clone = Arc::clone(&entry);

                tokio::spawn(async move {
                    mgr.run_fetch_and_cache(key, url, prov, entry_clone).await;
                });

                entry
            }
        };

        // 3. Wait for the shared fetch+persist result.
        let mut rx = entry.tx.subscribe();
        rx.changed()
            .await
            .map_err(|_| AppError::Database("fetch task completed without result".into()))?;
        let arc: Arc<AppResult<PersistedArtwork>> = rx.borrow().clone();
        match arc.as_ref() {
            Ok(art) => Ok(art.clone()),
            Err(e) => Err(match e {
                AppError::Database(m) => AppError::Database(m.clone()),
                AppError::Io(m) => AppError::Io(m.clone()),
                AppError::Scan(m) => AppError::Scan(m.clone()),
                AppError::NotFound(m) => AppError::NotFound(m.clone()),
                AppError::Network(m) => AppError::Network(m.clone()),
                AppError::Provider(m) => AppError::Provider(m.clone()),
                AppError::Player(m) => AppError::Player(m.clone()),
            }),
        }
    }

    /// Runs the fetch+persist pipeline for a single cache key in a spawned task.
    ///
    /// Always publishes a result (success or failure) and removes itself
    /// from the in-flight registry, even on error.
    async fn run_fetch_and_cache(
        &self,
        cache_key: String,
        source_url: String,
        _provider: String,
        entry: Arc<InFlightEntry>,
    ) {
        // Acquire concurrency slot.
        let permit = match self.semaphore.acquire().await {
            Ok(p) => p,
            Err(_) => {
                let _ = entry
                    .tx
                    .send(Arc::new(Err(AppError::Database("semaphore closed".into()))));
                let _ = self.in_flight.lock().ok().map(|mut g| g.remove(&cache_key));
                return;
            }
        };

        let result = self
            .run_fetch_and_cache_inner(&cache_key, &source_url)
            .await;

        // Publish result and notify all waiters.
        let _ = entry.tx.send(Arc::new(result));

        // Clean up so later calls for the same key can retry.
        let _ = self.in_flight.lock().ok().map(|mut g| g.remove(&cache_key));
        drop(permit);
    }

    /// Core fetch+persist logic (runs inside the concurrency slot).
    async fn run_fetch_and_cache_inner(
        &self,
        cache_key: &str,
        source_url: &str,
    ) -> AppResult<PersistedArtwork> {
        // 1. Fetch through the configured fetcher.
        let bytes = match self.fetcher.fetch(source_url).await {
            Ok(b) => b,
            Err(e) => return Err(e),
        };

        // 2. Reject empty payloads.
        if bytes.is_empty() {
            return Err(AppError::Provider("empty artwork payload".into()));
        }

        // 3. Reject oversized payloads.
        if bytes.len() as u64 > MAX_ARTWORK_PAYLOAD_BYTES {
            return Err(AppError::Provider(format!(
                "artwork payload exceeds {} bytes",
                MAX_ARTWORK_PAYLOAD_BYTES
            )));
        }

        // 4. Detect image format from actual bytes (not URL/MIME/extension).
        let mime_type = detect_image_format(&bytes)
            .ok_or_else(|| AppError::Provider("unsupported image format".into()))?;

        let ext = mime_to_extension(mime_type)
            .ok_or_else(|| AppError::Provider("unsupported image extension".into()))?;

        // 4b. Create entry in partial state (needed before linking to blob).
        // cache_key format: artwork:<provider>:<entity_type>:<entity_id>
        let parts: Vec<&str> = cache_key.splitn(4, ':').collect();
        let provider = parts.get(1).copied().unwrap_or("");
        let entity_type = parts.get(2).copied().unwrap_or("");
        let entity_id = parts.get(3).copied().unwrap_or("");
        create_entry(
            &self.db,
            &NewArtworkEntry {
                cache_key,
                provider,
                entity_type,
                entity_id,
                source_url: Some(source_url),
                entry_state: ArtworkCacheState::Partial,
            },
        )?;

        // 5. Compute content hash.
        let digest = content_hash(&bytes);

        // 6. Check if blob already exists (content-addressed dedup).
        if get_blob_by_hash(&self.db, &digest)?.is_some() {
            // Blob already exists: just link entry to it.
            link_entry_to_blob(&self.db, cache_key, &digest)?;
            let file_path = build_final_path(&self.paths, &digest, bytes.len() as u64, ext)?;
            return Ok(PersistedArtwork {
                cache_key: cache_key.to_string(),
                content_hash: digest.clone(),
                content_size: bytes.len() as u64,
                mime_type: Some(mime_type.to_string()),
                file_path: file_path.to_string_lossy().to_string(),
            });
        }

        // 7. Write to partial file first.
        let partial_path = create_partial_path(&self.paths)?;
        fs::create_dir_all(&self.paths.partial)?;
        fs::write(&partial_path, &bytes)?;

        // 8. Verify written file size and hash.
        let metadata = fs::metadata(&partial_path)?;
        if metadata.len() != bytes.len() as u64 {
            let _ = fs::remove_file(&partial_path);
            return Err(AppError::Provider("partial file size mismatch".into()));
        }
        let actual_hash = {
            let data = fs::read(&partial_path)?;
            content_hash(&data)
        };
        if actual_hash != digest {
            let _ = fs::remove_file(&partial_path);
            return Err(AppError::Provider("partial file hash mismatch".into()));
        }

        // 9. Compute final content-addressed path.
        let final_path = build_final_path(&self.paths, &digest, bytes.len() as u64, ext)?;

        // 10. Never overwrite an existing valid blob.
        if final_path.exists() {
            let _ = fs::remove_file(&partial_path);
            // Blob exists but wasn't in DB (race): link entry to existing blob.
            link_entry_to_blob(&self.db, cache_key, &digest)?;
            return Ok(PersistedArtwork {
                cache_key: cache_key.to_string(),
                content_hash: digest.clone(),
                content_size: bytes.len() as u64,
                mime_type: Some(mime_type.to_string()),
                file_path: final_path.to_string_lossy().to_string(),
            });
        }

        // 11. Atomic promote partial → final.
        if let Some(parent) = final_path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::rename(&partial_path, &final_path)?;

        // 12. Insert blob row (use INSERT OR IGNORE for race safety).
        self.db.with(|conn| {
            conn.execute(
                "INSERT OR IGNORE INTO artwork_blobs (content_hash, content_size, mime_type, file_path, blob_state, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, 'ready', ?5, ?5)",
                rusqlite::params![
                    digest,
                    bytes.len() as i64,
                    mime_type,
                    final_path.to_string_lossy(),
                    now_unix(),
                ],
            )?;
            Ok(())
        })?;

        // 13. Link entry to blob (marks entry ready).
        link_entry_to_blob(&self.db, cache_key, &digest)?;

        Ok(PersistedArtwork {
            cache_key: cache_key.to_string(),
            content_hash: digest.clone(),
            content_size: bytes.len() as u64,
            mime_type: Some(mime_type.to_string()),
            file_path: final_path.to_string_lossy().to_string(),
        })
    }
}

// ===========================================================================
// Phase J: Artwork Cache Resolver (Phase 5.4.7.5)
// ===========================================================================

/// Result of resolving artwork for a catalog entity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResolvedArtwork {
    /// Local cached artwork is available and safe to serve.
    Local { path: String, content_hash: String },
    /// Remote URL should be used as fallback.
    Remote { url: String },
    /// No artwork is available.
    Unavailable,
}

/// RAII guard tying active-use protection to a resolved local artwork.
/// Dropping the guard releases the active-use reference on the blob.
pub struct ResolvedArtworkGuard {
    registry: ArtworkActiveUseRegistry,
    content_hash: String,
}

impl Drop for ResolvedArtworkGuard {
    fn drop(&mut self) {
        let _ = self.registry.release(&self.content_hash);
    }
}

/// Resolved artwork with an optional active-use guard attached for local entries.
pub struct ResolvedArtworkWithGuard {
    pub artwork: ResolvedArtwork,
    _guard: Option<ResolvedArtworkGuard>,
}

/// Resolves artwork for a catalog entity, preferring cached local artwork
/// over remote URLs.
///
/// Resolution does not trigger fetching, does not call the artwork fetcher,
/// does not modify provider authorization, and does not alter metadata cache
/// or catalog IPC contracts.
pub struct ArtworkCacheResolver {
    paths: ArtworkCachePaths,
    db: Db,
    registry: ArtworkActiveUseRegistry,
}

impl ArtworkCacheResolver {
    pub fn new(paths: ArtworkCachePaths, db: Db, registry: ArtworkActiveUseRegistry) -> Self {
        Self {
            paths,
            db,
            registry,
        }
    }

    /// Resolve artwork for a catalog entity.
    ///
    /// Resolution order:
    /// 1. If a matching ready cache entry exists with a valid ready blob
    ///    whose file exists inside the artwork-cache root and passes
    ///    integrity verification, return the local path with an
    ///    active-use guard.
    /// 2. If no valid cached artwork exists but a remote URL is provided,
    ///    return the remote URL as fallback.
    /// 3. Otherwise, return `Unavailable`.
    ///
    /// Resolution of cached artwork does not require provider storage
    /// authorization — authorization controls new persistence, not reading
    /// existing cached data.
    pub fn resolve(
        &self,
        cache_key: &str,
        _provider: &str,
        source_url: Option<&str>,
    ) -> ResolvedArtworkWithGuard {
        // 1. Check for a valid cached entry.
        if let Ok(Some(entry)) = self.get_ready_entry(cache_key) {
            if let Ok(Some(blob)) = self.get_ready_blob(&entry) {
                if let Ok(safe_path) = ensure_inside(&self.paths.root, Path::new(&blob.file_path)) {
                    if safe_path.starts_with(&self.paths.blobs) {
                        let content_hash = blob.content_hash.clone();

                        // Acquire active-use protection under eviction gate BEFORE
                        // final file validation. Lock order: eviction_gate -> inner.
                        // This guarantees no eviction can delete the blob between
                        // our validation and the increment, closing a race where
                        // eviction could remove the file after validation but
                        // before we incremented the reference count.
                        let protected = match self.registry.eviction_gate.lock() {
                            Ok(gate) => match self.registry.inner.lock() {
                                Ok(mut inner) => {
                                    *inner.entry(content_hash.clone()).or_insert(0) += 1;
                                    drop(inner);
                                    drop(gate);
                                    true
                                }
                                Err(_) => {
                                    drop(gate);
                                    false
                                }
                            },
                            Err(_) => false,
                        };

                        if protected {
                            // Validate under protection: the blob cannot be
                            // evicted while our reference is held.
                            if let Ok(metadata) = fs::metadata(&safe_path) {
                                if metadata.is_file() && metadata.len() == blob.content_size {
                                    if verify_blob_hash(&safe_path, &blob.content_hash)
                                        .unwrap_or(false)
                                    {
                                        // Valid cached artwork found.
                                        // Update last-accessed metadata.
                                        let _ = self.update_last_accessed(cache_key);

                                        return ResolvedArtworkWithGuard {
                                            artwork: ResolvedArtwork::Local {
                                                path: safe_path.to_string_lossy().to_string(),
                                                content_hash: blob.content_hash.clone(),
                                            },
                                            _guard: Some(ResolvedArtworkGuard {
                                                registry: self.registry.clone(),
                                                content_hash: blob.content_hash,
                                            }),
                                        };
                                    }
                                }
                            }
                            // Validation failed - release the protection we
                            // acquired so we don't leak a reference.
                            let _ = self.registry.release(&content_hash);
                        }
                    }
                }
            }
        }

        // 2. Fall back to remote URL.
        if let Some(url) = source_url.filter(|u| !u.is_empty()) {
            return ResolvedArtworkWithGuard {
                artwork: ResolvedArtwork::Remote {
                    url: url.to_string(),
                },
                _guard: None,
            };
        }

        // 3. Unavailable.
        ResolvedArtworkWithGuard {
            artwork: ResolvedArtwork::Unavailable,
            _guard: None,
        }
    }

    /// Get a ready entry with a non-null blob_id.
    fn get_ready_entry(&self, cache_key: &str) -> AppResult<Option<ArtworkEntry>> {
        self.db.with(|conn| {
            let result: Option<ArtworkEntry> = conn.query_row(
                "SELECT entry_id, cache_key, provider, entity_type, entity_id, source_url, blob_id, entry_state, ref_count, pinned, created_at, updated_at, last_accessed_at
                 FROM artwork_entries WHERE cache_key = ?1 AND entry_state = 'ready' AND blob_id IS NOT NULL",
                [cache_key],
                row_to_entry,
            )
            .optional()?;
            Ok(result)
        })
    }

    /// Get a ready blob referenced by an entry.
    fn get_ready_blob(&self, entry: &ArtworkEntry) -> AppResult<Option<ArtworkBlob>> {
        let Some(content_hash) = &entry.blob_id else {
            return Ok(None);
        };
        self.db.with(|conn| {
            let result: Option<ArtworkBlob> = conn.query_row(
                "SELECT content_hash, content_size, mime_type, file_path, blob_state, created_at, updated_at
                 FROM artwork_blobs WHERE content_hash = ?1 AND blob_state = 'ready'",
                [content_hash],
                row_to_blob,
            )
            .optional()?;
            Ok(result)
        })
    }

    /// Update last-accessed timestamp for an entry.
    fn update_last_accessed(&self, cache_key: &str) -> AppResult<()> {
        let now = now_unix();
        self.db.with(|conn| {
            conn.execute(
                "UPDATE artwork_entries SET last_accessed_at = ?1, updated_at = ?1 WHERE cache_key = ?2",
                rusqlite::params![now, cache_key],
            )?;
            Ok(())
        })
    }
}

// ===========================================================================
// Phase K: Artwork Lease Manager (Phase 5.4.8.2)
// ===========================================================================

/// Lease entry in the lease map.
struct LeaseEntry {
    content_hash: String,
    last_heartbeat: Instant,
}

/// Manages leases for artwork blobs. A lease ties an active-use reference
/// to a frontend consumer. Leases expire automatically if not renewed
/// within LEASE_TTL_SECONDS, at which point the active-use reference is
/// released and the blob becomes eligible for eviction.
#[derive(Clone)]
pub struct ArtworkLeaseManager {
    leases: Arc<Mutex<HashMap<Uuid, LeaseEntry>>>,
    registry: ArtworkActiveUseRegistry,
}

impl ArtworkLeaseManager {
    pub fn new(registry: ArtworkActiveUseRegistry) -> Self {
        Self {
            leases: Arc::new(Mutex::new(HashMap::new())),
            registry,
        }
    }

    /// Acquire a lease for artwork identified by cache_key.
    ///
    /// Resolves the artwork via the catalog resolver. If the artwork is
    /// available locally (Cached), increments the active-use reference
    /// count and creates a lease. Returns the lease ID and resolved
    /// artwork information.
    pub fn acquire_lease(
        &self,
        db: &Db,
        paths: &ArtworkCachePaths,
        cache_key: &str,
        provider: &str,
        source_url: Option<&str>,
    ) -> AppResult<AcquireLeaseDto> {
        let resolver = ArtworkCacheResolver::new(paths.clone(), db.clone(), self.registry.clone());
        let resolved = resolver.resolve(cache_key, provider, source_url);

        match resolved.artwork {
            ResolvedArtwork::Local { path, content_hash } => {
                // Increment active-use reference count.
                {
                    let mut inner = self.registry.inner.lock().map_err(|_| {
                        AppError::Database("artwork active-use registry lock poisoned".into())
                    })?;
                    *inner.entry(content_hash.clone()).or_insert(0) += 1;
                }

                // Create lease.
                let lease_id = Uuid::new_v4();
                let entry = LeaseEntry {
                    content_hash: content_hash.clone(),
                    last_heartbeat: Instant::now(),
                };
                self.leases.lock().unwrap().insert(lease_id, entry);

                Ok(AcquireLeaseDto {
                    artwork: ResolvedArtworkDto {
                        kind: "Local".to_string(),
                        path: Some(path),
                        url: None,
                        content_hash: Some(content_hash),
                    },
                    lease_id: Some(lease_id.to_string()),
                })
            }
            ResolvedArtwork::Remote { url } => Ok(AcquireLeaseDto {
                artwork: ResolvedArtworkDto {
                    kind: "Remote".to_string(),
                    path: None,
                    url: Some(url),
                    content_hash: None,
                },
                lease_id: None,
            }),
            ResolvedArtwork::Unavailable => Ok(AcquireLeaseDto {
                artwork: ResolvedArtworkDto {
                    kind: "Unavailable".to_string(),
                    path: None,
                    url: None,
                    content_hash: None,
                },
                lease_id: None,
            }),
        }
    }

    /// Release a lease, decrementing the active-use reference count.
    /// Duplicate releases are harmless (returns released: false).
    pub fn release_lease(&self, lease_id: &str) -> AppResult<ReleaseLeaseDto> {
        let lease_id =
            Uuid::parse_str(lease_id).map_err(|_| AppError::Provider("invalid lease ID".into()))?;

        let mut leases = self.leases.lock().unwrap();
        if let Some(entry) = leases.remove(&lease_id) {
            self.registry.release(&entry.content_hash)?;
            Ok(ReleaseLeaseDto { released: true })
        } else {
            Ok(ReleaseLeaseDto { released: false })
        }
    }

    /// Heartbeat a lease, updating its last_heartbeat timestamp.
    /// Returns ok: false if the lease ID is unknown.
    pub fn heartbeat_lease(&self, lease_id: &str) -> AppResult<HeartbeatLeaseDto> {
        let lease_id =
            Uuid::parse_str(lease_id).map_err(|_| AppError::Provider("invalid lease ID".into()))?;

        let mut leases = self.leases.lock().unwrap();
        if let Some(entry) = leases.get_mut(&lease_id) {
            entry.last_heartbeat = Instant::now();
            Ok(HeartbeatLeaseDto { ok: true })
        } else {
            Ok(HeartbeatLeaseDto { ok: false })
        }
    }

    /// Expire all leases whose last_heartbeat is older than LEASE_TTL_SECONDS.
    /// Releases the corresponding active-use references.
    /// Returns the list of expired lease IDs.
    pub fn expire_leases(&self) -> AppResult<Vec<String>> {
        let mut leases = self.leases.lock().unwrap();
        let now = Instant::now();
        let expired: Vec<Uuid> = leases
            .iter()
            .filter(|(_, entry)| {
                now.duration_since(entry.last_heartbeat) > Duration::from_secs(LEASE_TTL_SECONDS)
            })
            .map(|(id, _)| *id)
            .collect();

        for id in &expired {
            if let Some(entry) = leases.remove(id) {
                let _ = self.registry.release(&entry.content_hash);
            }
        }

        Ok(expired.into_iter().map(|id| id.to_string()).collect())
    }
}

/// Serializable DTO for artwork cache resolve response.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ResolvedArtworkDto {
    pub kind: String, // "Local" | "Remote" | "Unavailable"
    pub path: Option<String>,
    pub url: Option<String>,
    pub content_hash: Option<String>,
}

/// Serializable DTO for acquire lease response.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AcquireLeaseDto {
    pub artwork: ResolvedArtworkDto,
    pub lease_id: Option<String>,
}

/// Serializable DTO for release lease response.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReleaseLeaseDto {
    pub released: bool,
}

/// Serializable DTO for heartbeat lease response.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HeartbeatLeaseDto {
    pub ok: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    static TEST_DIR_COUNTER: AtomicUsize = AtomicUsize::new(0);

    fn temp_dir(name: &str) -> PathBuf {
        let counter = TEST_DIR_COUNTER.fetch_add(1, Ordering::Relaxed);
        let d = std::env::temp_dir().join(format!(
            "noctane-test-artwork-{}-{}-{}",
            name,
            std::process::id(),
            counter
        ));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn content_hash_is_deterministic_and_64_chars() {
        let data = b"artwork test payload";
        let h1 = content_hash(data);
        let h2 = content_hash(data);
        assert_eq!(h1, h2);
        assert_eq!(h1.len(), 64);
        assert!(h1.chars().all(|c| c.is_ascii_hexdigit()));
    }

    #[test]
    fn content_hash_differs_for_different_input() {
        let h1 = content_hash(b"a");
        let h2 = content_hash(b"b");
        assert_ne!(h1, h2);
    }

    #[test]
    fn content_hash_empty_input_is_valid() {
        let h = content_hash(b"");
        assert_eq!(h.len(), 64);
        assert!(h.chars().all(|c| c.is_ascii_hexdigit()));
    }

    #[test]
    fn sanitize_for_path_replaces_unsafe_chars() {
        assert_eq!(sanitize_for_path("a/b:c\\d..e"), "a_b_c_d..e");
        assert_eq!(sanitize_for_path(""), "_");
        assert_eq!(sanitize_for_path("."), "_");
        assert_eq!(sanitize_for_path(".."), "_");
        assert_eq!(sanitize_for_path("normal-name.123"), "normal-name.123");
    }

    #[test]
    fn validate_component_rejects_unsafe() {
        assert!(validate_component("ext", "").is_err());
        assert!(validate_component("ext", "../x").is_err());
        assert!(validate_component("ext", "a/b").is_err());
        assert!(validate_component("ext", "jpg").is_ok());
        assert!(validate_component("ext", "jpeg").is_ok());
    }

    #[test]
    fn ensure_inside_allows_child_and_rejects_traversal() {
        let root = temp_dir("root");
        let inside = root.join("blobs").join("file.jpg");
        assert!(ensure_inside(&root, &inside).is_ok());

        let traversal = root.join("..").join("escape.txt");
        assert!(ensure_inside(&root, &traversal).is_err());

        let absolute = PathBuf::from(r"C:\escape.txt");
        assert!(ensure_inside(&root, &absolute).is_err());
    }

    #[test]
    fn build_final_path_uses_shard_and_hash_name() {
        let root = temp_dir("artwork");
        let paths = resolve_paths(&root);
        let hash = content_hash(b"image bytes");
        let size = 1234u64;
        let p = build_final_path(&paths, &hash, size, "png").unwrap();
        let expected_shard = &hash[..2];
        assert!(p.starts_with(&paths.blobs));
        assert!(p.to_string_lossy().contains(expected_shard));
        assert!(p.to_string_lossy().ends_with(&format!("{hash}-{size}.png")));
        assert!(p.parent().unwrap().ends_with(expected_shard));
    }

    #[test]
    fn build_final_path_rejects_unsafe_ext() {
        let root = temp_dir("artwork");
        let paths = resolve_paths(&root);
        let hash = content_hash(b"x");
        assert!(build_final_path(&paths, &hash, 1, "../evil").is_err());
        assert!(build_final_path(&paths, &hash, 1, "").is_err());
    }

    #[test]
    fn create_partial_path_is_inside_partial() {
        let root = temp_dir("artwork");
        let paths = resolve_paths(&root);
        let p = create_partial_path(&paths).unwrap();
        assert!(p.starts_with(&paths.partial));
        assert_eq!(p.extension().and_then(|e| e.to_str()), Some("part"));
    }

    #[test]
    fn resolve_paths_creates_expected_layout() {
        let root = temp_dir("appdata");
        let paths = resolve_paths(&root);
        assert_eq!(paths.root, root.join("artwork-cache"));
        assert_eq!(paths.blobs, root.join("artwork-cache").join("blobs"));
        assert_eq!(paths.partial, root.join("artwork-cache").join("partial"));
        assert_eq!(
            paths.quarantine,
            root.join("artwork-cache").join("quarantine")
        );
    }

    #[test]
    fn file_exists_and_size_reports_ready_file() {
        let root = temp_dir("artwork");
        let paths = resolve_paths(&root);
        fs::create_dir_all(&paths.blobs).unwrap();
        let file = paths.blobs.join("test.txt");
        fs::write(&file, b"hello").unwrap();
        assert_eq!(file_exists_and_size(&file).unwrap(), Some(5));
        assert_eq!(
            file_exists_and_size(&paths.blobs.join("missing.txt")).unwrap(),
            None
        );
    }

    // -----------------------------------------------------------------------
    // Database primitive tests (Phase 5.4.3)
    // -----------------------------------------------------------------------

    fn v8_db() -> Db {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        crate::db::migrate(&conn).unwrap();
        Db::new(conn)
    }

    fn blob_path(hash: &str, subdir: &str) -> String {
        format!("/artwork-cache/{subdir}/{}/{}", &hash[..2], hash)
    }

    #[test]
    fn insert_and_get_blob() {
        let db = v8_db();
        let hash = content_hash(b"image bytes");
        insert_blob(
            &db,
            &NewArtworkBlob {
                content_hash: &hash,
                content_size: 1234,
                mime_type: Some("image/png"),
                file_path: &blob_path(&hash, "blobs"),
            },
        )
        .unwrap();
        let blob = get_blob_by_hash(&db, &hash).unwrap().unwrap();
        assert_eq!(blob.content_hash, hash);
        assert_eq!(blob.content_size, 1234);
        assert_eq!(blob.mime_type, Some("image/png".to_string()));
        assert_eq!(blob.blob_state, ArtworkBlobState::Ready);
    }

    #[test]
    fn get_blob_by_hash_missing_returns_none() {
        let db = v8_db();
        assert!(get_blob_by_hash(&db, "nonexistent").unwrap().is_none());
    }

    #[test]
    fn create_and_get_entry() {
        let db = v8_db();
        let entry_id = create_entry(
            &db,
            &NewArtworkEntry {
                cache_key: "artwork:youtubemusic:track:abc",
                provider: "youtubemusic",
                entity_type: "track",
                entity_id: "abc",
                source_url: Some("https://example.com/art.jpg"),
                entry_state: ArtworkCacheState::Partial,
            },
        )
        .unwrap();
        assert!(entry_id > 0);
        let entry = get_entry_by_key(&db, "artwork:youtubemusic:track:abc")
            .unwrap()
            .unwrap();
        assert_eq!(entry.entry_id, entry_id);
        assert_eq!(entry.entry_state, ArtworkCacheState::Partial);
        assert_eq!(entry.blob_id, None);
        assert_eq!(entry.ref_count, 0);
        assert_eq!(
            entry.source_url,
            Some("https://example.com/art.jpg".to_string())
        );
    }

    #[test]
    fn source_url_is_nullable() {
        let db = v8_db();
        create_entry(
            &db,
            &NewArtworkEntry {
                cache_key: "artwork:local:artist:xyz",
                provider: "local",
                entity_type: "artist",
                entity_id: "xyz",
                source_url: None,
                entry_state: ArtworkCacheState::Quarantined,
            },
        )
        .unwrap();
        let entry = get_entry_by_key(&db, "artwork:local:artist:xyz")
            .unwrap()
            .unwrap();
        assert_eq!(entry.source_url, None);
    }

    #[test]
    fn link_entry_to_ready_blob() {
        let db = v8_db();
        let hash = content_hash(b"image bytes");
        insert_blob(
            &db,
            &NewArtworkBlob {
                content_hash: &hash,
                content_size: 100,
                mime_type: Some("image/jpg"),
                file_path: &blob_path(&hash, "blobs"),
            },
        )
        .unwrap();
        create_entry(
            &db,
            &NewArtworkEntry {
                cache_key: "artwork:youtubemusic:album:abc",
                provider: "youtubemusic",
                entity_type: "album",
                entity_id: "abc",
                source_url: Some("https://example.com/art.jpg"),
                entry_state: ArtworkCacheState::Partial,
            },
        )
        .unwrap();
        link_entry_to_blob(&db, "artwork:youtubemusic:album:abc", &hash).unwrap();
        let entry = get_entry_by_key(&db, "artwork:youtubemusic:album:abc")
            .unwrap()
            .unwrap();
        assert_eq!(entry.entry_state, ArtworkCacheState::Ready);
        assert_eq!(entry.blob_id, Some(hash.clone()));
    }

    #[test]
    fn ready_entry_cannot_reference_non_ready_blob() {
        let db = v8_db();
        let hash = content_hash(b"quarantined blob");
        insert_blob(
            &db,
            &NewArtworkBlob {
                content_hash: &hash,
                content_size: 100,
                mime_type: Some("image/jpg"),
                file_path: &blob_path(&hash, "quarantine"),
            },
        )
        .unwrap();
        // Mark the blob quarantined directly (simulating integrity failure).
        db.with(|conn| {
            conn.execute(
                "UPDATE artwork_blobs SET blob_state = 'quarantined' WHERE content_hash = ?1",
                [&hash],
            )?;
            Ok(())
        })
        .unwrap();
        create_entry(
            &db,
            &NewArtworkEntry {
                cache_key: "artwork:youtubemusic:track:q1",
                provider: "youtubemusic",
                entity_type: "track",
                entity_id: "q1",
                source_url: Some("https://example.com/art.jpg"),
                entry_state: ArtworkCacheState::Partial,
            },
        )
        .unwrap();
        // Linking to a non-ready blob while marking the entry ready must be rejected by the trigger.
        let result = link_entry_to_blob(&db, "artwork:youtubemusic:track:q1", &hash);
        assert!(result.is_err());
        // Entry must remain partial (unchanged).
        let entry = get_entry_by_key(&db, "artwork:youtubemusic:track:q1")
            .unwrap()
            .unwrap();
        assert_eq!(entry.entry_state, ArtworkCacheState::Partial);
        assert_eq!(entry.blob_id, None);
    }

    #[test]
    fn quarantined_entry_cannot_reference_ready_blob() {
        let db = v8_db();
        let hash = content_hash(b"ready blob");
        insert_blob(
            &db,
            &NewArtworkBlob {
                content_hash: &hash,
                content_size: 100,
                mime_type: Some("image/png"),
                file_path: &blob_path(&hash, "blobs"),
            },
        )
        .unwrap();
        // Create a quarantined entry directly via SQL, then try to link it to a ready blob.
        db.with(|conn| {
            conn.execute(
                "INSERT INTO artwork_entries (cache_key, provider, entity_type, entity_id, source_url, blob_id, entry_state, ref_count, pinned, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'quarantined', 0, 0, ?7, ?7)",
                rusqlite::params![
                    "artwork:youtubemusic:track:q2",
                    "youtubemusic",
                    "track",
                    "q2",
                    Some("https://example.com/art.jpg"),
                    &hash,
                    now_unix(),
                ],
            )?;
            Ok(())
        })
        .unwrap_err(); // trigger aborts: quarantined entry must not reference a ready blob
    }

    #[test]
    fn partial_and_failed_entries_have_null_blob_id() {
        let db = v8_db();
        for (key, state) in [
            ("artwork:youtubemusic:track:p1", ArtworkCacheState::Partial),
            ("artwork:youtubemusic:track:f1", ArtworkCacheState::Failed),
        ] {
            create_entry(
                &db,
                &NewArtworkEntry {
                    cache_key: key,
                    provider: "youtubemusic",
                    entity_type: "track",
                    entity_id: key.split(':').last().unwrap(),
                    source_url: Some("https://example.com/art.jpg"),
                    entry_state: state,
                },
            )
            .unwrap();
            let entry = get_entry_by_key(&db, key).unwrap().unwrap();
            assert_eq!(entry.entry_state, state);
            assert_eq!(entry.blob_id, None);
        }
    }

    #[test]
    fn foreign_key_restrict_prevents_blob_deletion() {
        let db = v8_db();
        let hash = content_hash(b"referenced blob");
        insert_blob(
            &db,
            &NewArtworkBlob {
                content_hash: &hash,
                content_size: 100,
                mime_type: Some("image/png"),
                file_path: &blob_path(&hash, "blobs"),
            },
        )
        .unwrap();
        create_entry(
            &db,
            &NewArtworkEntry {
                cache_key: "artwork:youtubemusic:track:ref1",
                provider: "youtubemusic",
                entity_type: "track",
                entity_id: "ref1",
                source_url: Some("https://example.com/art.jpg"),
                entry_state: ArtworkCacheState::Partial,
            },
        )
        .unwrap();
        link_entry_to_blob(&db, "artwork:youtubemusic:track:ref1", &hash).unwrap();
        // FK RESTRICT: cannot delete a blob referenced by any entry.
        let result = db.with(|conn| {
            conn.execute("DELETE FROM artwork_blobs WHERE content_hash = ?1", [&hash])?;
            Ok(())
        });
        assert!(result.is_err());
        // Blob still exists.
        assert!(get_blob_by_hash(&db, &hash).unwrap().is_some());
    }

    #[test]
    fn multiple_entries_share_one_blob() {
        let db = v8_db();
        let hash = content_hash(b"shared image");
        insert_blob(
            &db,
            &NewArtworkBlob {
                content_hash: &hash,
                content_size: 200,
                mime_type: Some("image/webp"),
                file_path: &blob_path(&hash, "blobs"),
            },
        )
        .unwrap();
        for key in [
            "artwork:youtubemusic:track:t1",
            "artwork:youtubemusic:track:t2",
        ] {
            create_entry(
                &db,
                &NewArtworkEntry {
                    cache_key: key,
                    provider: "youtubemusic",
                    entity_type: "track",
                    entity_id: key.split(':').last().unwrap(),
                    source_url: Some("https://example.com/art.jpg"),
                    entry_state: ArtworkCacheState::Partial,
                },
            )
            .unwrap();
            link_entry_to_blob(&db, key, &hash).unwrap();
        }
        let count = count_ready_entries_for_blob(&db, &hash).unwrap();
        assert_eq!(count, 2);
    }

    #[test]
    fn unlink_one_entry_preserves_shared_blob() {
        let db = v8_db();
        let hash = content_hash(b"shared image 2");
        insert_blob(
            &db,
            &NewArtworkBlob {
                content_hash: &hash,
                content_size: 300,
                mime_type: Some("image/gif"),
                file_path: &blob_path(&hash, "blobs"),
            },
        )
        .unwrap();
        for key in [
            "artwork:youtubemusic:track:s1",
            "artwork:youtubemusic:track:s2",
        ] {
            create_entry(
                &db,
                &NewArtworkEntry {
                    cache_key: key,
                    provider: "youtubemusic",
                    entity_type: "track",
                    entity_id: key.split(':').last().unwrap(),
                    source_url: Some("https://example.com/art.jpg"),
                    entry_state: ArtworkCacheState::Partial,
                },
            )
            .unwrap();
            link_entry_to_blob(&db, key, &hash).unwrap();
        }
        unlink_entry_from_blob(&db, "artwork:youtubemusic:track:s1").unwrap();
        let entry1 = get_entry_by_key(&db, "artwork:youtubemusic:track:s1")
            .unwrap()
            .unwrap();
        assert_eq!(entry1.entry_state, ArtworkCacheState::Failed);
        assert_eq!(entry1.blob_id, None);
        let entry2 = get_entry_by_key(&db, "artwork:youtubemusic:track:s2")
            .unwrap()
            .unwrap();
        assert_eq!(entry2.entry_state, ArtworkCacheState::Ready);
        assert_eq!(entry2.blob_id, Some(hash.clone()));
        let count = count_ready_entries_for_blob(&db, &hash).unwrap();
        assert_eq!(count, 1);
        // Blob still exists.
        assert!(get_blob_by_hash(&db, &hash).unwrap().is_some());
    }

    #[test]
    fn ref_count_cannot_be_negative() {
        let db = v8_db();
        create_entry(
            &db,
            &NewArtworkEntry {
                cache_key: "artwork:youtubemusic:track:rc1",
                provider: "youtubemusic",
                entity_type: "track",
                entity_id: "rc1",
                source_url: Some("https://example.com/art.jpg"),
                entry_state: ArtworkCacheState::Partial,
            },
        )
        .unwrap();
        // Release without acquiring: ref_count stays at 0 (never negative).
        release_entry_ref(&db, "artwork:youtubemusic:track:rc1").unwrap();
        release_entry_ref(&db, "artwork:youtubemusic:track:rc1").unwrap();
        let entry = get_entry_by_key(&db, "artwork:youtubemusic:track:rc1")
            .unwrap()
            .unwrap();
        assert_eq!(entry.ref_count, 0);
    }

    #[test]
    fn acquire_and_release_entry_ref() {
        let db = v8_db();
        create_entry(
            &db,
            &NewArtworkEntry {
                cache_key: "artwork:youtubemusic:track:ar1",
                provider: "youtubemusic",
                entity_type: "track",
                entity_id: "ar1",
                source_url: Some("https://example.com/art.jpg"),
                entry_state: ArtworkCacheState::Partial,
            },
        )
        .unwrap();
        acquire_entry_ref(&db, "artwork:youtubemusic:track:ar1").unwrap();
        acquire_entry_ref(&db, "artwork:youtubemusic:track:ar1").unwrap();
        let entry = get_entry_by_key(&db, "artwork:youtubemusic:track:ar1")
            .unwrap()
            .unwrap();
        assert_eq!(entry.ref_count, 2);
        release_entry_ref(&db, "artwork:youtubemusic:track:ar1").unwrap();
        let entry = get_entry_by_key(&db, "artwork:youtubemusic:track:ar1")
            .unwrap()
            .unwrap();
        assert_eq!(entry.ref_count, 1);
    }

    #[test]
    fn pinned_entries_block_eviction_eligibility() {
        let db = v8_db();
        create_entry(
            &db,
            &NewArtworkEntry {
                cache_key: "artwork:youtubemusic:track:pin1",
                provider: "youtubemusic",
                entity_type: "track",
                entity_id: "pin1",
                source_url: Some("https://example.com/art.jpg"),
                entry_state: ArtworkCacheState::Partial,
            },
        )
        .unwrap();
        db.with(|conn| {
            conn.execute(
                "UPDATE artwork_entries SET pinned = 1 WHERE cache_key = ?1",
                ["artwork:youtubemusic:track:pin1"],
            )?;
            Ok(())
        })
        .unwrap();
        let entry = get_entry_by_key(&db, "artwork:youtubemusic:track:pin1")
            .unwrap()
            .unwrap();
        assert!(entry.pinned);
        // Pinned entries are not returned by list_ready_entries if not ready;
        // the eviction checker in a later phase will skip pinned=1 entries.
        assert_eq!(list_ready_entries(&db).unwrap().len(), 0);
    }

    #[test]
    fn transaction_rollback_preserves_consistency() {
        let db = v8_db();
        let hash = content_hash(b"rollback test");
        insert_blob(
            &db,
            &NewArtworkBlob {
                content_hash: &hash,
                content_size: 400,
                mime_type: Some("image/bmp"),
                file_path: &blob_path(&hash, "blobs"),
            },
        )
        .unwrap();
        // Start a transaction, insert an entry referencing the blob, then roll back.
        let result = db.with(|conn| {
            let tx = conn.transaction()?;
            tx.execute(
                "INSERT INTO artwork_entries (cache_key, provider, entity_type, entity_id, source_url, blob_id, entry_state, ref_count, pinned, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'ready', 0, 0, ?7, ?7)",
                rusqlite::params![
                    "artwork:youtubemusic:track:rb1",
                    "youtubemusic",
                    "track",
                    "rb1",
                    Some("https://example.com/art.jpg"),
                    &hash,
                    now_unix(),
                ],
            )?;
            // Drop the transaction without committing -> rollback.
            drop(tx);
            Ok(())
        });
        assert!(result.is_ok());
        // The rolled-back entry must not exist.
        assert!(get_entry_by_key(&db, "artwork:youtubemusic:track:rb1")
            .unwrap()
            .is_none());
        // Blob still exists and is unaffected.
        assert!(get_blob_by_hash(&db, &hash).unwrap().is_some());
    }

    // -----------------------------------------------------------------------
    // Phase A: Active-Use Registry tests
    // -----------------------------------------------------------------------

    #[test]
    fn registry_one_guard_protects_blob() {
        let registry = ArtworkActiveUseRegistry::new();
        let hash = content_hash(b"protected blob");
        let _guard = registry.acquire(&hash).unwrap();
        assert!(registry.is_active(&hash));
    }

    #[test]
    fn registry_multiple_guards_protect_same_blob() {
        let registry = ArtworkActiveUseRegistry::new();
        let hash = content_hash(b"multi guard blob");
        let g1 = registry.acquire(&hash).unwrap();
        let g2 = registry.acquire(&hash).unwrap();
        assert!(registry.is_active(&hash));
        drop(g1);
        assert!(registry.is_active(&hash));
        drop(g2);
        assert!(!registry.is_active(&hash));
    }

    #[test]
    fn registry_release_one_does_not_unprotect_while_other_remains() {
        let registry = ArtworkActiveUseRegistry::new();
        let hash = content_hash(b"shared blob");
        let g1 = registry.acquire(&hash).unwrap();
        let g2 = registry.acquire(&hash).unwrap();
        assert!(registry.is_active(&hash));
        drop(g1); // Drop one guard, the other still protects
        assert!(registry.is_active(&hash));
        drop(g2);
        assert!(!registry.is_active(&hash));
    }

    #[test]
    fn registry_drop_final_guard_releases_protection() {
        let registry = ArtworkActiveUseRegistry::new();
        let hash = content_hash(b"final guard blob");
        {
            let _g = registry.acquire(&hash).unwrap();
            assert!(registry.is_active(&hash));
        }
        assert!(!registry.is_active(&hash));
    }

    #[test]
    fn registry_duplicate_release_is_harmless() {
        let registry = ArtworkActiveUseRegistry::new();
        let hash = content_hash(b"dup release blob");
        let g = registry.acquire(&hash).unwrap();
        registry.release(&hash).unwrap();
        registry.release(&hash).unwrap(); // duplicate, no underflow
        assert!(!registry.is_active(&hash));
        drop(g); // guard drop is also a no-op release
        assert!(!registry.is_active(&hash));
    }

    #[test]
    fn registry_different_hashes_are_isolated() {
        let registry = ArtworkActiveUseRegistry::new();
        let h1 = content_hash(b"hash one");
        let h2 = content_hash(b"hash two");
        let _g1 = registry.acquire(&h1).unwrap();
        assert!(registry.is_active(&h1));
        assert!(!registry.is_active(&h2));
    }

    #[test]
    fn registry_concurrent_acquire_release_consistent() {
        use std::sync::Barrier;
        let registry = ArtworkActiveUseRegistry::new();
        let hash = content_hash(b"concurrent blob");
        let barrier = Arc::new(Barrier::new(4));
        let mut handles = vec![];
        for _ in 0..4 {
            let r = registry.clone();
            let h = hash.clone();
            let b = barrier.clone();
            handles.push(std::thread::spawn(move || {
                b.wait();
                let _g = r.acquire(&h).unwrap();
            }));
        }
        for h in handles {
            h.join().unwrap();
        }
        // All guards dropped at thread end; verify no panic/crash occurred.
        let _ = registry.snapshot_active_hashes();
    }

    #[test]
    fn registry_acquire_returns_guard() {
        let registry = ArtworkActiveUseRegistry::new();
        let hash = content_hash(b"guard return blob");
        let guard = registry.acquire(&hash).unwrap();
        assert!(!guard.content_hash.is_empty());
        assert_eq!(guard.content_hash, hash);
        drop(guard);
        assert!(!registry.is_active(&hash));
    }

    // -----------------------------------------------------------------------
    // Phase B + C: Eviction and tombstone deletion tests
    // -----------------------------------------------------------------------

    fn setup_eviction_ready(db: &Db) -> (String, String) {
        let hash = content_hash(b"eviction target");
        insert_blob(
            &db,
            &NewArtworkBlob {
                content_hash: &hash,
                content_size: 500,
                mime_type: Some("image/png"),
                file_path: &blob_path(&hash, "blobs"),
            },
        )
        .unwrap();
        // Create the actual file so path validation passes.
        let root = temp_dir("evict_fs");
        let paths = resolve_paths(&root);
        fs::create_dir_all(&paths.blobs).unwrap();
        let shard = &hash[..2];
        let file_path = paths.blobs.join(shard).join(format!("{hash}-500.png"));
        fs::create_dir_all(file_path.parent().unwrap()).unwrap();
        fs::write(&file_path, b"dummy image content").unwrap();
        create_entry(
            &db,
            &NewArtworkEntry {
                cache_key: "artwork:youtubemusic:track:evict1",
                provider: "youtubemusic",
                entity_type: "track",
                entity_id: "evict1",
                source_url: Some("https://example.com/art.jpg"),
                entry_state: ArtworkCacheState::Partial,
            },
        )
        .unwrap();
        link_entry_to_blob(&db, "artwork:youtubemusic:track:evict1", &hash).unwrap();
        (hash, root.to_string_lossy().to_string())
    }

    #[test]
    fn eviction_blocked_by_active_use() {
        let db = v8_db();
        let hash = content_hash(b"active use blob");
        insert_blob(
            &db,
            &NewArtworkBlob {
                content_hash: &hash,
                content_size: 100,
                mime_type: Some("image/png"),
                file_path: &blob_path(&hash, "blobs"),
            },
        )
        .unwrap();
        create_entry(
            &db,
            &NewArtworkEntry {
                cache_key: "artwork:youtubemusic:track:active1",
                provider: "youtubemusic",
                entity_type: "track",
                entity_id: "active1",
                source_url: Some("https://example.com/art.jpg"),
                entry_state: ArtworkCacheState::Partial,
            },
        )
        .unwrap();
        link_entry_to_blob(&db, "artwork:youtubemusic:track:active1", &hash).unwrap();

        let registry = ArtworkActiveUseRegistry::new();
        let _guard = registry.acquire(&hash).unwrap();

        // Need paths for evict_entry; create temp dir structure.
        let root = temp_dir("evict_active");
        let paths = resolve_paths(&root);
        fs::create_dir_all(&paths.blobs).unwrap();
        // Create the blob file at the expected location.
        let shard = &hash[..2];
        let file_path = paths.blobs.join(shard).join(format!("{hash}-100.png"));
        fs::create_dir_all(file_path.parent().unwrap()).unwrap();
        fs::write(&file_path, b"x").unwrap();
        // Fix the blob's file_path to match our temp dir.
        db.with(|conn| {
            conn.execute(
                "UPDATE artwork_blobs SET file_path = ?1 WHERE content_hash = ?2",
                rusqlite::params![file_path.to_string_lossy(), &hash],
            )?;
            Ok(())
        })
        .unwrap();

        let result = evict_entry(&db, &paths, &registry, "artwork:youtubemusic:track:active1");
        assert!(result.is_ok());
        assert_eq!(result.unwrap(), EvictionOutcome::Protected);
        // Blob still exists.
        assert!(get_blob_by_hash(&db, &hash).unwrap().is_some());
    }

    #[test]
    fn eviction_blocked_by_entry_ref_count() {
        let db = v8_db();
        let hash = content_hash(b"refcount blob");
        insert_blob(
            &db,
            &NewArtworkBlob {
                content_hash: &hash,
                content_size: 100,
                mime_type: Some("image/png"),
                file_path: &blob_path(&hash, "blobs"),
            },
        )
        .unwrap();
        create_entry(
            &db,
            &NewArtworkEntry {
                cache_key: "artwork:youtubemusic:track:rc2",
                provider: "youtubemusic",
                entity_type: "track",
                entity_id: "rc2",
                source_url: Some("https://example.com/art.jpg"),
                entry_state: ArtworkCacheState::Partial,
            },
        )
        .unwrap();
        link_entry_to_blob(&db, "artwork:youtubemusic:track:rc2", &hash).unwrap();
        // Set ref_count > 0.
        acquire_entry_ref(&db, "artwork:youtubemusic:track:rc2").unwrap();

        let root = temp_dir("evict_refcount");
        let paths = resolve_paths(&root);
        fs::create_dir_all(&paths.blobs).unwrap();
        let shard = &hash[..2];
        let file_path = paths.blobs.join(shard).join(format!("{hash}-100.png"));
        fs::create_dir_all(file_path.parent().unwrap()).unwrap();
        fs::write(&file_path, b"x").unwrap();
        db.with(|conn| {
            conn.execute(
                "UPDATE artwork_blobs SET file_path = ?1 WHERE content_hash = ?2",
                rusqlite::params![file_path.to_string_lossy(), &hash],
            )?;
            Ok(())
        })
        .unwrap();

        let registry = ArtworkActiveUseRegistry::new();
        let result = evict_entry(&db, &paths, &registry, "artwork:youtubemusic:track:rc2");
        assert!(result.is_ok());
        assert_eq!(result.unwrap(), EvictionOutcome::Protected);
        assert!(get_blob_by_hash(&db, &hash).unwrap().is_some());
    }

    #[test]
    fn eviction_blocked_by_pinned_entry() {
        let db = v8_db();
        let hash = content_hash(b"pinned blob");
        insert_blob(
            &db,
            &NewArtworkBlob {
                content_hash: &hash,
                content_size: 100,
                mime_type: Some("image/png"),
                file_path: &blob_path(&hash, "blobs"),
            },
        )
        .unwrap();
        create_entry(
            &db,
            &NewArtworkEntry {
                cache_key: "artwork:youtubemusic:track:pin2",
                provider: "youtubemusic",
                entity_type: "track",
                entity_id: "pin2",
                source_url: Some("https://example.com/art.jpg"),
                entry_state: ArtworkCacheState::Partial,
            },
        )
        .unwrap();
        link_entry_to_blob(&db, "artwork:youtubemusic:track:pin2", &hash).unwrap();
        db.with(|conn| {
            conn.execute(
                "UPDATE artwork_entries SET pinned = 1 WHERE cache_key = ?1",
                ["artwork:youtubemusic:track:pin2"],
            )?;
            Ok(())
        })
        .unwrap();

        let root = temp_dir("evict_pinned");
        let paths = resolve_paths(&root);
        fs::create_dir_all(&paths.blobs).unwrap();
        let shard = &hash[..2];
        let file_path = paths.blobs.join(shard).join(format!("{hash}-100.png"));
        fs::create_dir_all(file_path.parent().unwrap()).unwrap();
        fs::write(&file_path, b"x").unwrap();
        db.with(|conn| {
            conn.execute(
                "UPDATE artwork_blobs SET file_path = ?1 WHERE content_hash = ?2",
                rusqlite::params![file_path.to_string_lossy(), &hash],
            )?;
            Ok(())
        })
        .unwrap();

        let registry = ArtworkActiveUseRegistry::new();
        let result = evict_entry(&db, &paths, &registry, "artwork:youtubemusic:track:pin2");
        assert!(result.is_ok());
        assert_eq!(result.unwrap(), EvictionOutcome::Protected);
        assert!(get_blob_by_hash(&db, &hash).unwrap().is_some());
    }

    #[test]
    fn shared_blob_survives_eviction_of_one_entry() {
        let db = v8_db();
        let hash = content_hash(b"shared survival blob");
        insert_blob(
            &db,
            &NewArtworkBlob {
                content_hash: &hash,
                content_size: 200,
                mime_type: Some("image/webp"),
                file_path: &blob_path(&hash, "blobs"),
            },
        )
        .unwrap();
        for key in [
            "artwork:youtubemusic:track:sh1",
            "artwork:youtubemusic:track:sh2",
        ] {
            create_entry(
                &db,
                &NewArtworkEntry {
                    cache_key: key,
                    provider: "youtubemusic",
                    entity_type: "track",
                    entity_id: key.split(':').last().unwrap(),
                    source_url: Some("https://example.com/art.jpg"),
                    entry_state: ArtworkCacheState::Partial,
                },
            )
            .unwrap();
            link_entry_to_blob(&db, key, &hash).unwrap();
        }

        let root = temp_dir("evict_shared");
        let paths = resolve_paths(&root);
        fs::create_dir_all(&paths.blobs).unwrap();
        let shard = &hash[..2];
        let file_path = paths.blobs.join(shard).join(format!("{hash}-200.webp"));
        fs::create_dir_all(file_path.parent().unwrap()).unwrap();
        fs::write(&file_path, b"x").unwrap();
        db.with(|conn| {
            conn.execute(
                "UPDATE artwork_blobs SET file_path = ?1 WHERE content_hash = ?2",
                rusqlite::params![file_path.to_string_lossy(), &hash],
            )?;
            Ok(())
        })
        .unwrap();

        let registry = ArtworkActiveUseRegistry::new();
        // Evicting one entry should be Protected because the blob is shared.
        let result = evict_entry(&db, &paths, &registry, "artwork:youtubemusic:track:sh1");
        assert_eq!(result.unwrap(), EvictionOutcome::Protected);
        // Both entries still intact, blob still exists.
        assert!(get_entry_by_key(&db, "artwork:youtubemusic:track:sh1")
            .unwrap()
            .is_some());
        assert!(get_entry_by_key(&db, "artwork:youtubemusic:track:sh2")
            .unwrap()
            .is_some());
        assert!(get_blob_by_hash(&db, &hash).unwrap().is_some());
    }

    #[test]
    fn blob_deletable_after_final_entry_unlinked() {
        let db = v8_db();
        let hash = content_hash(b"final unlink blob");
        insert_blob(
            &db,
            &NewArtworkBlob {
                content_hash: &hash,
                content_size: 300,
                mime_type: Some("image/jpg"),
                file_path: &blob_path(&hash, "blobs"),
            },
        )
        .unwrap();
        create_entry(
            &db,
            &NewArtworkEntry {
                cache_key: "artwork:youtubemusic:track:fu1",
                provider: "youtubemusic",
                entity_type: "track",
                entity_id: "fu1",
                source_url: Some("https://example.com/art.jpg"),
                entry_state: ArtworkCacheState::Partial,
            },
        )
        .unwrap();
        link_entry_to_blob(&db, "artwork:youtubemusic:track:fu1", &hash).unwrap();

        let root = temp_dir("evict_final");
        let paths = resolve_paths(&root);
        fs::create_dir_all(&paths.blobs).unwrap();
        let shard = &hash[..2];
        let file_path = paths.blobs.join(shard).join(format!("{hash}-300.jpg"));
        fs::create_dir_all(file_path.parent().unwrap()).unwrap();
        fs::write(&file_path, b"x").unwrap();
        db.with(|conn| {
            conn.execute(
                "UPDATE artwork_blobs SET file_path = ?1 WHERE content_hash = ?2",
                rusqlite::params![file_path.to_string_lossy(), &hash],
            )?;
            Ok(())
        })
        .unwrap();

        let registry = ArtworkActiveUseRegistry::new();
        let result = evict_entry(&db, &paths, &registry, "artwork:youtubemusic:track:fu1");
        assert_eq!(result.unwrap(), EvictionOutcome::Removed { bytes: 300 });
        // Blob row and file both gone.
        assert!(get_blob_by_hash(&db, &hash).unwrap().is_none());
        assert!(!file_path.exists());
    }

    #[test]
    fn recovery_of_interrupted_deletion_file_exists() {
        let db = v8_db();
        let hash = content_hash(b"recover exists blob");
        // Insert a blob in `deleting` state with a file present.
        insert_blob(
            &db,
            &NewArtworkBlob {
                content_hash: &hash,
                content_size: 100,
                mime_type: Some("image/png"),
                file_path: &blob_path(&hash, "blobs"),
            },
        )
        .unwrap();
        db.with(|conn| {
            conn.execute(
                "UPDATE artwork_blobs SET blob_state = 'deleting' WHERE content_hash = ?1",
                [&hash],
            )?;
            Ok(())
        })
        .unwrap();

        let root = temp_dir("recover_exists");
        let paths = resolve_paths(&root);
        fs::create_dir_all(&paths.blobs).unwrap();
        let shard = &hash[..2];
        let file_path = paths.blobs.join(shard).join(format!("{hash}-100.png"));
        fs::create_dir_all(file_path.parent().unwrap()).unwrap();
        fs::write(&file_path, b"x").unwrap();
        db.with(|conn| {
            conn.execute(
                "UPDATE artwork_blobs SET file_path = ?1 WHERE content_hash = ?2",
                rusqlite::params![file_path.to_string_lossy(), &hash],
            )?;
            Ok(())
        })
        .unwrap();

        let registry = ArtworkActiveUseRegistry::new();
        let report = reconcile_on_startup(&db, &paths, &registry).unwrap();
        assert_eq!(report.deleting_recovered, 1);
        assert!(get_blob_by_hash(&db, &hash).unwrap().is_none());
        assert!(!file_path.exists());
    }

    #[test]
    fn recovery_of_interrupted_deletion_file_missing() {
        let db = v8_db();
        let hash = content_hash(b"recover missing blob");
        insert_blob(
            &db,
            &NewArtworkBlob {
                content_hash: &hash,
                content_size: 100,
                mime_type: Some("image/png"),
                file_path: &blob_path(&hash, "blobs"),
            },
        )
        .unwrap();
        db.with(|conn| {
            conn.execute(
                "UPDATE artwork_blobs SET blob_state = 'deleting' WHERE content_hash = ?1",
                [&hash],
            )?;
            Ok(())
        })
        .unwrap();

        let root = temp_dir("recover_missing");
        let paths = resolve_paths(&root);
        fs::create_dir_all(&paths.blobs).unwrap();
        // No file created. Update blob file_path to temp dir path.
        let shard = &hash[..2];
        let file_path = paths.blobs.join(shard).join(format!("{hash}-100.png"));
        db.with(|conn| {
            conn.execute(
                "UPDATE artwork_blobs SET file_path = ?1 WHERE content_hash = ?2",
                rusqlite::params![file_path.to_string_lossy(), &hash],
            )?;
            Ok(())
        })
        .unwrap();

        let registry = ArtworkActiveUseRegistry::new();
        let report = reconcile_on_startup(&db, &paths, &registry).unwrap();
        assert_eq!(report.deleting_recovered, 1);
        assert!(get_blob_by_hash(&db, &hash).unwrap().is_none());
    }

    #[test]
    fn ready_record_missing_file_handled_conservatively() {
        let db = v8_db();
        let hash = content_hash(b"missing file blob");
        insert_blob(
            &db,
            &NewArtworkBlob {
                content_hash: &hash,
                content_size: 100,
                mime_type: Some("image/png"),
                file_path: &blob_path(&hash, "blobs"),
            },
        )
        .unwrap();
        // No file created.

        let root = temp_dir("ready_missing");
        let paths = resolve_paths(&root);
        fs::create_dir_all(&paths.blobs).unwrap();

        let registry = ArtworkActiveUseRegistry::new();
        let report = reconcile_on_startup(&db, &paths, &registry).unwrap();
        assert_eq!(report.ready_missing_or_corrupt, 1);
        let blob = get_blob_by_hash(&db, &hash).unwrap().unwrap();
        assert_eq!(blob.blob_state, ArtworkBlobState::Quarantined);
    }

    #[test]
    fn hash_size_mismatch_handled_conservatively() {
        let db = v8_db();
        let hash = content_hash(b"size mismatch blob");
        // DB says 999 bytes but we'll write 10 bytes.
        insert_blob(
            &db,
            &NewArtworkBlob {
                content_hash: &hash,
                content_size: 999,
                mime_type: Some("image/png"),
                file_path: &blob_path(&hash, "blobs"),
            },
        )
        .unwrap();

        let root = temp_dir("size_mismatch");
        let paths = resolve_paths(&root);
        fs::create_dir_all(&paths.blobs).unwrap();
        let shard = &hash[..2];
        let file_path = paths.blobs.join(shard).join(format!("{hash}-999.png"));
        fs::create_dir_all(file_path.parent().unwrap()).unwrap();
        fs::write(&file_path, b"short").unwrap();
        db.with(|conn| {
            conn.execute(
                "UPDATE artwork_blobs SET file_path = ?1 WHERE content_hash = ?2",
                rusqlite::params![file_path.to_string_lossy(), &hash],
            )?;
            Ok(())
        })
        .unwrap();

        let registry = ArtworkActiveUseRegistry::new();
        let report = reconcile_on_startup(&db, &paths, &registry).unwrap();
        assert_eq!(report.ready_missing_or_corrupt, 1);
        let blob = get_blob_by_hash(&db, &hash).unwrap().unwrap();
        assert_eq!(blob.blob_state, ArtworkBlobState::Quarantined);
    }

    #[test]
    fn quarantined_files_remain_untouched() {
        let db = v8_db();
        let hash = content_hash(b"quarantine untouched blob");
        insert_blob(
            &db,
            &NewArtworkBlob {
                content_hash: &hash,
                content_size: 100,
                mime_type: Some("image/png"),
                file_path: &blob_path(&hash, "quarantine"),
            },
        )
        .unwrap();
        db.with(|conn| {
            conn.execute(
                "UPDATE artwork_blobs SET blob_state = 'quarantined' WHERE content_hash = ?1",
                [&hash],
            )?;
            Ok(())
        })
        .unwrap();

        let root = temp_dir("quarantine_touch");
        let paths = resolve_paths(&root);
        fs::create_dir_all(&paths.quarantine).unwrap();
        let file_path = paths.quarantine.join(format!("{hash}-100.png"));
        fs::create_dir_all(file_path.parent().unwrap()).unwrap();
        fs::write(&file_path, b"quarantined data").unwrap();
        db.with(|conn| {
            conn.execute(
                "UPDATE artwork_blobs SET file_path = ?1 WHERE content_hash = ?2",
                rusqlite::params![file_path.to_string_lossy(), &hash],
            )?;
            Ok(())
        })
        .unwrap();

        let registry = ArtworkActiveUseRegistry::new();
        let _report = reconcile_on_startup(&db, &paths, &registry).unwrap();
        let blob = get_blob_by_hash(&db, &hash).unwrap().unwrap();
        assert_eq!(blob.blob_state, ArtworkBlobState::Quarantined);
        assert!(file_path.exists());
    }

    #[test]
    fn orphan_files_logged_but_not_deleted() {
        let db = v8_db();
        let root = temp_dir("orphan");
        let paths = resolve_paths(&root);
        fs::create_dir_all(&paths.blobs).unwrap();
        // Create a file with no corresponding DB row (filename looks like a content hash).
        let orphan_hash = "0000000000000000000000000000000000000000000000000000000000000000";
        let orphan_path = paths.blobs.join(format!("{orphan_hash}-100.png"));
        fs::create_dir_all(orphan_path.parent().unwrap()).unwrap();
        fs::write(&orphan_path, b"orphan").unwrap();

        let registry = ArtworkActiveUseRegistry::new();
        let report = reconcile_on_startup(&db, &paths, &registry).unwrap();
        assert_eq!(report.orphan_files_logged, 1);
        // File still exists (not deleted).
        assert!(orphan_path.exists());
    }

    #[test]
    fn paths_outside_artwork_cache_rejected() {
        let db = v8_db();
        let root = temp_dir("outside");
        let paths = resolve_paths(&root);
        fs::create_dir_all(&paths.blobs).unwrap();
        // A path outside the artwork-cache root should fail ensure_inside.
        let outside = PathBuf::from(r"C:\outside\art.jpg");
        assert!(ensure_inside(&paths.root, &outside).is_err());
    }

    #[test]
    fn reconciliation_is_idempotent() {
        let db = v8_db();
        let file_content = b"x";
        let correct_hash = content_hash(file_content);
        insert_blob(
            &db,
            &NewArtworkBlob {
                content_hash: &correct_hash,
                content_size: 1,
                mime_type: Some("image/png"),
                file_path: &blob_path(&correct_hash, "blobs"),
            },
        )
        .unwrap();

        let root = temp_dir("idempotent");
        let paths = resolve_paths(&root);
        fs::create_dir_all(&paths.blobs).unwrap();
        let shard = &correct_hash[..2];
        let file_path = paths
            .blobs
            .join(shard)
            .join(format!("{correct_hash}-1.png"));
        fs::create_dir_all(file_path.parent().unwrap()).unwrap();
        fs::write(&file_path, file_content).unwrap();
        db.with(|conn| {
            conn.execute(
                "UPDATE artwork_blobs SET file_path = ?1 WHERE content_hash = ?2",
                rusqlite::params![file_path.to_string_lossy(), &correct_hash],
            )?;
            Ok(())
        })
        .unwrap();

        let registry = ArtworkActiveUseRegistry::new();
        let r1 = reconcile_on_startup(&db, &paths, &registry).unwrap();
        let r2 = reconcile_on_startup(&db, &paths, &registry).unwrap();
        assert_eq!(r1.ready_verified, r2.ready_verified);
        assert_eq!(r1.ready_missing_or_corrupt, r2.ready_missing_or_corrupt);
        assert_eq!(r1.orphan_files_logged, r2.orphan_files_logged);
    }

    #[test]
    fn local_artwork_and_audio_cache_never_touched() {
        let db = v8_db();
        // Create artwork-cache dirs.
        let root = temp_dir("isolate");
        let paths = resolve_paths(&root);
        fs::create_dir_all(&paths.blobs).unwrap();
        fs::create_dir_all(&paths.partial).unwrap();
        fs::create_dir_all(&paths.quarantine).unwrap();

        // Create a file in a separate "artwork" dir (local library artwork).
        let local_art_dir = root.join("artwork");
        fs::create_dir_all(&local_art_dir).unwrap();
        let local_art_file = local_art_dir.join("library_cover.jpg");
        fs::write(&local_art_file, b"local artwork").unwrap();

        // Create a file in a separate "audio-cache" dir.
        let audio_cache_dir = root.join("audio-cache");
        fs::create_dir_all(&audio_cache_dir).unwrap();
        let audio_file = audio_cache_dir.join("track.mp3");
        fs::write(&audio_file, b"audio data").unwrap();

        let registry = ArtworkActiveUseRegistry::new();
        let _report = reconcile_on_startup(&db, &paths, &registry).unwrap();

        // Local artwork and audio-cache files must be untouched.
        assert!(local_art_file.exists());
        assert!(audio_file.exists());
    }

    // -----------------------------------------------------------------------
    // Phase 5.4.10.2: Recursive orphan reconciliation tests
    // -----------------------------------------------------------------------

    #[test]
    fn orphan_file_directly_in_blobs_root_is_logged() {
        let db = v8_db();
        let root = temp_dir("orphan_root");
        let paths = resolve_paths(&root);
        fs::create_dir_all(&paths.blobs).unwrap();

        // Create an orphan file directly in blobs/ (no shard subdirectory).
        let orphan_hash = "2222222222222222222222222222222222222222222222222222222222222222";
        let orphan_path = paths.blobs.join(format!("{orphan_hash}-100.png"));
        fs::write(&orphan_path, b"orphan").unwrap();

        let registry = ArtworkActiveUseRegistry::new();
        let report = reconcile_on_startup(&db, &paths, &registry).unwrap();
        assert_eq!(report.orphan_files_logged, 1);
        // File still exists (not deleted).
        assert!(orphan_path.exists());
    }

    #[test]
    fn orphan_file_in_shard_directory_is_logged() {
        let db = v8_db();
        let root = temp_dir("orphan_shard");
        let paths = resolve_paths(&root);
        fs::create_dir_all(&paths.blobs).unwrap();

        // Create an orphan file inside a shard subdirectory (no DB row).
        let orphan_hash = "1111111111111111111111111111111111111111111111111111111111111111";
        let shard = &orphan_hash[..2];
        let shard_dir = paths.blobs.join(shard);
        fs::create_dir_all(&shard_dir).unwrap();
        let orphan_path = shard_dir.join(format!("{orphan_hash}-100.png"));
        fs::write(&orphan_path, b"orphan").unwrap();

        let registry = ArtworkActiveUseRegistry::new();
        let report = reconcile_on_startup(&db, &paths, &registry).unwrap();
        assert_eq!(report.orphan_files_logged, 1);
        // File still exists (not deleted).
        assert!(orphan_path.exists());
    }

    #[test]
    fn valid_blob_in_shard_directory_is_not_orphan() {
        let db = v8_db();
        let root = temp_dir("valid_shard");
        let paths = resolve_paths(&root);
        fs::create_dir_all(&paths.blobs).unwrap();

        // Insert a valid blob into DB and create its file in a shard dir.
        let content = b"valid blob content";
        let correct_hash = content_hash(content);
        let shard = &correct_hash[..2];
        let shard_dir = paths.blobs.join(shard);
        fs::create_dir_all(&shard_dir).unwrap();
        let file_path = shard_dir.join(format!("{correct_hash}-{}.png", content.len()));
        fs::write(&file_path, content).unwrap();

        insert_blob(
            &db,
            &NewArtworkBlob {
                content_hash: &correct_hash,
                content_size: content.len() as u64,
                mime_type: Some("image/png"),
                file_path: &file_path.to_string_lossy(),
            },
        )
        .unwrap();

        let registry = ArtworkActiveUseRegistry::new();
        let report = reconcile_on_startup(&db, &paths, &registry).unwrap();
        assert_eq!(report.orphan_files_logged, 0);
        assert_eq!(report.ready_verified, 1);
    }

    #[test]
    fn nested_unexpected_directories_handled_safely() {
        let db = v8_db();
        let root = temp_dir("nested_dirs");
        let paths = resolve_paths(&root);
        fs::create_dir_all(&paths.blobs).unwrap();

        // Create nested directories with non-conforming names.
        let nested = paths.blobs.join("a").join("b").join("c");
        fs::create_dir_all(&nested).unwrap();
        fs::write(nested.join("not-a-hash-file.txt"), b"data").unwrap();

        // Create an orphan deep in a shard-like directory.
        let orphan_hash = "3333333333333333333333333333333333333333333333333333333333333333";
        let deep_dir = paths.blobs.join("33").join("deep").join("nested");
        fs::create_dir_all(&deep_dir).unwrap();
        let deep_orphan = deep_dir.join(format!("{orphan_hash}-50.png"));
        fs::write(&deep_orphan, b"deep orphan").unwrap();

        let registry = ArtworkActiveUseRegistry::new();
        let report = reconcile_on_startup(&db, &paths, &registry).unwrap();
        assert_eq!(report.orphan_files_logged, 1);
        assert!(deep_orphan.exists());
    }

    #[cfg(unix)]
    #[test]
    fn symlink_outside_artwork_cache_root_is_skipped() {
        let db = v8_db();
        let root = temp_dir("symlink_test");
        let paths = resolve_paths(&root);
        fs::create_dir_all(&paths.blobs).unwrap();

        // Create a symlink inside blobs/ pointing outside the cache root.
        let symlink_path = paths.blobs.join("escape_symlink");
        std::os::unix::fs::symlink("/etc/passwd", &symlink_path).unwrap();

        let registry = ArtworkActiveUseRegistry::new();
        let _report = reconcile_on_startup(&db, &paths, &registry).unwrap();

        // Should not crash, and should not follow the symlink.
        assert!(symlink_path.exists());
    }

    #[test]
    fn orphan_files_across_multiple_shards_all_logged() {
        let db = v8_db();
        let root = temp_dir("multi_shard");
        let paths = resolve_paths(&root);
        fs::create_dir_all(&paths.blobs).unwrap();

        // Create orphan files in multiple shard directories.
        for i in 0..3u8 {
            let orphan_hash = format!("{:064x}", i);
            let shard = &orphan_hash[..2];
            let shard_dir = paths.blobs.join(shard);
            fs::create_dir_all(&shard_dir).unwrap();
            let orphan_path = shard_dir.join(format!("{orphan_hash}-100.png"));
            fs::write(&orphan_path, b"orphan").unwrap();
        }

        let registry = ArtworkActiveUseRegistry::new();
        let report = reconcile_on_startup(&db, &paths, &registry).unwrap();
        assert_eq!(report.orphan_files_logged, 3);
    }

    // -----------------------------------------------------------------------
    // Phase 5.4.5: Usage accounting, limit configuration, LRU eviction tests
    // -----------------------------------------------------------------------

    #[test]
    fn usage_accounting_counts_shared_blob_once() {
        let db = v8_db();
        let hash = content_hash(b"shared accounting blob");
        insert_blob(
            &db,
            &NewArtworkBlob {
                content_hash: &hash,
                content_size: 500,
                mime_type: Some("image/png"),
                file_path: &blob_path(&hash, "blobs"),
            },
        )
        .unwrap();
        // Two entries reference the same blob.
        for key in [
            "artwork:youtubemusic:track:ua1",
            "artwork:youtubemusic:track:ua2",
        ] {
            create_entry(
                &db,
                &NewArtworkEntry {
                    cache_key: key,
                    provider: "youtubemusic",
                    entity_type: "track",
                    entity_id: key.split(':').last().unwrap(),
                    source_url: Some("https://example.com/art.jpg"),
                    entry_state: ArtworkCacheState::Partial,
                },
            )
            .unwrap();
            link_entry_to_blob(&db, key, &hash).unwrap();
        }

        let stats = get_artwork_cache_stats(&db).unwrap();
        // Blob counted once (500 bytes), even though 2 entries reference it.
        assert_eq!(stats.usage_bytes, 500);
        assert_eq!(stats.ready_blob_count, 1);
        assert_eq!(stats.ready_entry_count, 2);
        assert!(!stats.unlimited);
    }

    #[test]
    fn usage_accounting_excludes_non_ready() {
        let db = v8_db();
        // Ready blob counts.
        let ready_hash = content_hash(b"ready accounting blob");
        insert_blob(
            &db,
            &NewArtworkBlob {
                content_hash: &ready_hash,
                content_size: 100,
                mime_type: Some("image/png"),
                file_path: &blob_path(&ready_hash, "blobs"),
            },
        )
        .unwrap();
        create_entry(
            &db,
            &NewArtworkEntry {
                cache_key: "artwork:youtubemusic:track:ua_ready",
                provider: "youtubemusic",
                entity_type: "track",
                entity_id: "ua_ready",
                source_url: Some("https://example.com/art.jpg"),
                entry_state: ArtworkCacheState::Partial,
            },
        )
        .unwrap();
        link_entry_to_blob(&db, "artwork:youtubemusic:track:ua_ready", &ready_hash).unwrap();

        // Quarantined blob does NOT count.
        let q_hash = content_hash(b"quarantined accounting blob");
        insert_blob(
            &db,
            &NewArtworkBlob {
                content_hash: &q_hash,
                content_size: 9999,
                mime_type: Some("image/png"),
                file_path: &blob_path(&q_hash, "quarantine"),
            },
        )
        .unwrap();
        db.with(|conn| {
            conn.execute(
                "UPDATE artwork_blobs SET blob_state = 'quarantined' WHERE content_hash = ?1",
                [&q_hash],
            )?;
            Ok(())
        })
        .unwrap();

        let stats = get_artwork_cache_stats(&db).unwrap();
        assert_eq!(stats.usage_bytes, 100);
        assert_eq!(stats.ready_blob_count, 1);
    }

    #[test]
    fn lru_ordering_and_deterministic_ties() {
        let db = v8_db();
        let now = now_unix();
        let hashes = [
            (content_hash(b"lru oldest"), 100),
            (content_hash(b"lru middle"), 200),
            (content_hash(b"lru newest"), 300),
        ];
        for (i, (hash, size)) in hashes.iter().enumerate() {
            insert_blob(
                &db,
                &NewArtworkBlob {
                    content_hash: hash,
                    content_size: *size,
                    mime_type: Some("image/png"),
                    file_path: &blob_path(hash, "blobs"),
                },
            )
            .unwrap();
            create_entry(
                &db,
                &NewArtworkEntry {
                    cache_key: &format!("artwork:youtubemusic:track:lru{i}"),
                    provider: "youtubemusic",
                    entity_type: "track",
                    entity_id: &format!("lru{i}"),
                    source_url: Some("https://example.com/art.jpg"),
                    entry_state: ArtworkCacheState::Partial,
                },
            )
            .unwrap();
            link_entry_to_blob(&db, &format!("artwork:youtubemusic:track:lru{i}"), hash).unwrap();
        }

        // Set last_accessed_at to control LRU order: newest first (highest = most recent)
        // oldest gets lowest last_accessed_at → evicted first.
        let entries = list_ready_entries(&db).unwrap();
        assert_eq!(entries.len(), 3);
        // LRU order: ascending by last_accessed_at (oldest first)
        assert_eq!(entries[0].cache_key, "artwork:youtubemusic:track:lru0");
        assert_eq!(entries[1].cache_key, "artwork:youtubemusic:track:lru1");
        assert_eq!(entries[2].cache_key, "artwork:youtubemusic:track:lru2");
    }

    #[test]
    fn eviction_to_target_size() {
        let db = v8_db();
        let registry = ArtworkActiveUseRegistry::new();
        let root = temp_dir("evict_target");
        let paths = resolve_paths(&root);
        fs::create_dir_all(&paths.blobs).unwrap();

        let blobs = [
            (content_hash(b"target blob 1"), 100, "lru1"),
            (content_hash(b"target blob 2"), 200, "lru2"),
            (content_hash(b"target blob 3"), 300, "lru3"),
        ];
        for (i, (hash, size, id)) in blobs.iter().enumerate() {
            insert_blob(
                &db,
                &NewArtworkBlob {
                    content_hash: hash,
                    content_size: *size,
                    mime_type: Some("image/png"),
                    file_path: &blob_path(hash, "blobs"),
                },
            )
            .unwrap();
            // Create file on disk.
            let shard = &hash[..2];
            let file_path = paths.blobs.join(shard).join(format!("{hash}-{size}.png"));
            fs::create_dir_all(file_path.parent().unwrap()).unwrap();
            fs::write(&file_path, b"x").unwrap();
            db.with(|conn| {
                conn.execute(
                    "UPDATE artwork_blobs SET file_path = ?1 WHERE content_hash = ?2",
                    rusqlite::params![file_path.to_string_lossy(), hash],
                )?;
                Ok(())
            })
            .unwrap();

            create_entry(
                &db,
                &NewArtworkEntry {
                    cache_key: &format!("artwork:youtubemusic:track:t{i}"),
                    provider: "youtubemusic",
                    entity_type: "track",
                    entity_id: id,
                    source_url: Some("https://example.com/art.jpg"),
                    entry_state: ArtworkCacheState::Partial,
                },
            )
            .unwrap();
            link_entry_to_blob(&db, &format!("artwork:youtubemusic:track:t{i}"), hash).unwrap();
        }

        let usage_before = total_cache_usage_bytes(&db).unwrap();
        assert_eq!(usage_before, 600);

        // Evict to target 250 bytes → should remove blob 3 (300) and blob 2 (200) = 500 freed,
        // leaving 100 bytes (blob 1). But LRU order: lru1 (100) evicted first, then lru2 (200).
        // After evicting lru1: 500 remaining. Still > 250. After evicting lru2: 300 remaining.
        // Still > 250. After evicting lru3: 0 remaining. <= 250. Stop.
        let result = evict_ready_entries_to_target(&db, &paths, &registry, 250).unwrap();
        assert_eq!(result.entries_evicted, 3);
        assert_eq!(result.bytes_freed, 600);
        assert_eq!(result.final_usage_bytes, 0);
        assert_eq!(result.candidates_skipped, 0);

        // All blobs should be gone.
        assert!(get_blob_by_hash(&db, &blobs[0].0).unwrap().is_none());
        assert!(get_blob_by_hash(&db, &blobs[1].0).unwrap().is_none());
        assert!(get_blob_by_hash(&db, &blobs[2].0).unwrap().is_none());
    }

    #[test]
    fn eviction_to_target_stops_under_limit() {
        let db = v8_db();
        let registry = ArtworkActiveUseRegistry::new();
        let root = temp_dir("evict_stop");
        let paths = resolve_paths(&root);
        fs::create_dir_all(&paths.blobs).unwrap();

        let hash = content_hash(b"stop blob");
        insert_blob(
            &db,
            &NewArtworkBlob {
                content_hash: &hash,
                content_size: 100,
                mime_type: Some("image/png"),
                file_path: &blob_path(&hash, "blobs"),
            },
        )
        .unwrap();
        let shard = &hash[..2];
        let file_path = paths.blobs.join(shard).join(format!("{hash}-100.png"));
        fs::create_dir_all(file_path.parent().unwrap()).unwrap();
        fs::write(&file_path, b"x").unwrap();
        db.with(|conn| {
            conn.execute(
                "UPDATE artwork_blobs SET file_path = ?1 WHERE content_hash = ?2",
                rusqlite::params![file_path.to_string_lossy(), &hash],
            )?;
            Ok(())
        })
        .unwrap();

        create_entry(
            &db,
            &NewArtworkEntry {
                cache_key: "artwork:youtubemusic:track:stop1",
                provider: "youtubemusic",
                entity_type: "track",
                entity_id: "stop1",
                source_url: Some("https://example.com/art.jpg"),
                entry_state: ArtworkCacheState::Partial,
            },
        )
        .unwrap();
        link_entry_to_blob(&db, "artwork:youtubemusic:track:stop1", &hash).unwrap();

        // Target 200, usage is 100 → no eviction needed.
        let result = evict_ready_entries_to_target(&db, &paths, &registry, 200).unwrap();
        assert_eq!(result.entries_evicted, 0);
        assert_eq!(result.bytes_freed, 0);
        assert_eq!(result.final_usage_bytes, 100);
        assert!(get_blob_by_hash(&db, &hash).unwrap().is_some());
    }

    #[test]
    fn eviction_no_eligible_candidates() {
        let db = v8_db();
        let registry = ArtworkActiveUseRegistry::new();
        let root = temp_dir("evict_none");
        let paths = resolve_paths(&root);
        fs::create_dir_all(&paths.blobs).unwrap();

        let hash = content_hash(b"pinned blob");
        insert_blob(
            &db,
            &NewArtworkBlob {
                content_hash: &hash,
                content_size: 500,
                mime_type: Some("image/png"),
                file_path: &blob_path(&hash, "blobs"),
            },
        )
        .unwrap();
        let shard = &hash[..2];
        let file_path = paths.blobs.join(shard).join(format!("{hash}-500.png"));
        fs::create_dir_all(file_path.parent().unwrap()).unwrap();
        fs::write(&file_path, b"x").unwrap();
        db.with(|conn| {
            conn.execute(
                "UPDATE artwork_blobs SET file_path = ?1 WHERE content_hash = ?2",
                rusqlite::params![file_path.to_string_lossy(), &hash],
            )?;
            Ok(())
        })
        .unwrap();

        create_entry(
            &db,
            &NewArtworkEntry {
                cache_key: "artwork:youtubemusic:track:pinned_only",
                provider: "youtubemusic",
                entity_type: "track",
                entity_id: "pinned_only",
                source_url: Some("https://example.com/art.jpg"),
                entry_state: ArtworkCacheState::Partial,
            },
        )
        .unwrap();
        link_entry_to_blob(&db, "artwork:youtubemusic:track:pinned_only", &hash).unwrap();
        // Pin the entry.
        db.with(|conn| {
            conn.execute(
                "UPDATE artwork_entries SET pinned = 1 WHERE cache_key = ?1",
                ["artwork:youtubemusic:track:pinned_only"],
            )?;
            Ok(())
        })
        .unwrap();

        // Target 0 bytes, but entry is pinned → no eviction possible.
        let result = evict_ready_entries_to_target(&db, &paths, &registry, 0).unwrap();
        assert_eq!(result.entries_evicted, 0);
        assert_eq!(result.bytes_freed, 0);
        assert_eq!(result.candidates_skipped, 1);
        assert_eq!(result.final_usage_bytes, 500);
        assert!(get_blob_by_hash(&db, &hash).unwrap().is_some());
    }

    #[test]
    fn limit_default_is_2gb() {
        let db = v8_db();
        let limit = get_artwork_cache_limit(&db).unwrap();
        assert_eq!(
            limit,
            ArtworkCacheLimitSetting::Limited(DEFAULT_ARTWORK_CACHE_LIMIT_BYTES)
        );
        assert!(!is_artwork_cache_unlimited(&db).unwrap());
    }

    #[test]
    fn limit_invalid_falls_back_to_default() {
        let db = v8_db();
        // Set an invalid value.
        db.with(|conn| {
            conn.execute(
                "INSERT INTO provider_settings (key, value) VALUES (?1, ?2)",
                rusqlite::params![ARTWORK_CACHE_LIMIT_SETTING_KEY, "not_a_number"],
            )?;
            Ok(())
        })
        .unwrap();

        let limit = get_artwork_cache_limit(&db).unwrap();
        assert_eq!(
            limit,
            ArtworkCacheLimitSetting::Limited(DEFAULT_ARTWORK_CACHE_LIMIT_BYTES)
        );
    }

    #[test]
    fn limit_zero_falls_back_to_default() {
        let db = v8_db();
        db.with(|conn| {
            conn.execute(
                "INSERT INTO provider_settings (key, value) VALUES (?1, ?2)",
                rusqlite::params![ARTWORK_CACHE_LIMIT_SETTING_KEY, "0"],
            )?;
            Ok(())
        })
        .unwrap();

        let limit = get_artwork_cache_limit(&db).unwrap();
        assert_eq!(
            limit,
            ArtworkCacheLimitSetting::Limited(DEFAULT_ARTWORK_CACHE_LIMIT_BYTES)
        );
    }

    #[test]
    fn limit_unlimited() {
        let db = v8_db();
        set_artwork_cache_limit(&db, ArtworkCacheLimitSetting::Unlimited).unwrap();
        assert!(is_artwork_cache_unlimited(&db).unwrap());
        let limit = get_artwork_cache_limit(&db).unwrap();
        assert!(matches!(limit, ArtworkCacheLimitSetting::Unlimited));
    }

    #[test]
    fn limit_set_and_get_finite() {
        let db = v8_db();
        set_artwork_cache_limit(&db, ArtworkCacheLimitSetting::Limited(12345)).unwrap();
        let limit = get_artwork_cache_limit(&db).unwrap();
        assert_eq!(limit, ArtworkCacheLimitSetting::Limited(12345));
        assert!(!is_artwork_cache_unlimited(&db).unwrap());
    }

    #[test]
    fn enforce_limit_unlimited_skips_eviction() {
        let db = v8_db();
        let registry = ArtworkActiveUseRegistry::new();
        let root = temp_dir("enforce_unlimited");
        let paths = resolve_paths(&root);
        fs::create_dir_all(&paths.blobs).unwrap();

        set_artwork_cache_limit(&db, ArtworkCacheLimitSetting::Unlimited).unwrap();

        // Even with usage > 0, unlimited skips eviction.
        let result = enforce_artwork_cache_limit(&db, &paths, &registry).unwrap();
        assert!(result.unlimited);
        assert_eq!(result.entries_evicted, 0);
        assert_eq!(result.bytes_freed, 0);
    }

    #[test]
    fn enforce_limit_under_target_no_op() {
        let db = v8_db();
        let registry = ArtworkActiveUseRegistry::new();
        let root = temp_dir("enforce_under");
        let paths = resolve_paths(&root);
        fs::create_dir_all(&paths.blobs).unwrap();

        let hash = content_hash(b"enforce small");
        insert_blob(
            &db,
            &NewArtworkBlob {
                content_hash: &hash,
                content_size: 50,
                mime_type: Some("image/png"),
                file_path: &blob_path(&hash, "blobs"),
            },
        )
        .unwrap();
        let shard = &hash[..2];
        let file_path = paths.blobs.join(shard).join(format!("{hash}-50.png"));
        fs::create_dir_all(file_path.parent().unwrap()).unwrap();
        fs::write(&file_path, b"x").unwrap();
        db.with(|conn| {
            conn.execute(
                "UPDATE artwork_blobs SET file_path = ?1 WHERE content_hash = ?2",
                rusqlite::params![file_path.to_string_lossy(), &hash],
            )?;
            Ok(())
        })
        .unwrap();

        create_entry(
            &db,
            &NewArtworkEntry {
                cache_key: "artwork:youtubemusic:track:enf1",
                provider: "youtubemusic",
                entity_type: "track",
                entity_id: "enf1",
                source_url: Some("https://example.com/art.jpg"),
                entry_state: ArtworkCacheState::Partial,
            },
        )
        .unwrap();
        link_entry_to_blob(&db, "artwork:youtubemusic:track:enf1", &hash).unwrap();

        // Set limit to 1000, usage is 50 → no eviction.
        set_artwork_cache_limit(&db, ArtworkCacheLimitSetting::Limited(1000)).unwrap();
        let result = enforce_artwork_cache_limit(&db, &paths, &registry).unwrap();
        assert!(!result.unlimited);
        assert_eq!(result.limit_bytes, Some(1000));
        assert_eq!(result.entries_evicted, 0);
        assert_eq!(result.bytes_freed, 0);
        assert_eq!(result.usage_bytes_before, 50);
        assert_eq!(result.usage_bytes_after, 50);
    }

    #[test]
    fn tombstone_reconciliation_with_outstanding_references() {
        let db = v8_db();
        let hash = content_hash(b"tombstone ref blob");
        insert_blob(
            &db,
            &NewArtworkBlob {
                content_hash: &hash,
                content_size: 100,
                mime_type: Some("image/png"),
                file_path: &blob_path(&hash, "blobs"),
            },
        )
        .unwrap();
        // Mark as deleting (simulating interrupted eviction).
        db.with(|conn| {
            conn.execute(
                "UPDATE artwork_blobs SET blob_state = 'deleting' WHERE content_hash = ?1",
                [&hash],
            )?;
            Ok(())
        })
        .unwrap();

        // Temporarily drop the state-consistency trigger so we can create the
        // invalid state (ready entry referencing a deleting blob) that the
        // trigger normally prevents. This simulates corruption that
        // reconciliation must handle safely.
        db.with(|conn| {
            conn.execute_batch(
                "DROP TRIGGER IF EXISTS trg_entry_blob_state_consistent_update;
                 DROP TRIGGER IF EXISTS trg_entry_blob_state_consistent_insert;",
            )?;
            Ok(())
        })
        .unwrap();

        // Create a ready entry referencing the deleting blob (invalid state).
        db.with(|conn| {
            conn.execute(
                "INSERT INTO artwork_entries (cache_key, provider, entity_type, entity_id, source_url, blob_id, entry_state, ref_count, pinned, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'ready', 0, 0, ?7, ?7)",
                rusqlite::params![
                    "artwork:youtubemusic:track:tref1",
                    "youtubemusic",
                    "track",
                    "tref1",
                    Some("https://example.com/art.jpg"),
                    &hash,
                    now_unix(),
                ],
            )?;
            Ok(())
        })
        .unwrap();

        // Recreate triggers.
        db.with(|conn| {
            conn.execute_batch(
                "CREATE TRIGGER IF NOT EXISTS trg_entry_blob_state_consistent_insert
                 BEFORE INSERT ON artwork_entries
                 FOR EACH ROW
                 WHEN NEW.blob_id IS NOT NULL
                 BEGIN
                     SELECT CASE
                         WHEN NEW.entry_state = 'ready' THEN
                             CASE WHEN (SELECT blob_state FROM artwork_blobs WHERE content_hash = NEW.blob_id) = 'ready'
                                  THEN 1 ELSE RAISE(ABORT, 'ready entry must reference a ready blob') END
                         WHEN NEW.entry_state = 'quarantined' THEN
                             CASE WHEN (SELECT blob_state FROM artwork_blobs WHERE content_hash = NEW.blob_id) <> 'ready'
                                  THEN 1 ELSE RAISE(ABORT, 'quarantined entry must not reference a ready blob') END
                         ELSE 1
                     END;
                 END;

                 CREATE TRIGGER IF NOT EXISTS trg_entry_blob_state_consistent_update
                 BEFORE UPDATE OF entry_state, blob_id ON artwork_entries
                 FOR EACH ROW
                 WHEN NEW.blob_id IS NOT NULL
                 BEGIN
                     SELECT CASE
                         WHEN NEW.entry_state = 'ready' THEN
                             CASE WHEN (SELECT blob_state FROM artwork_blobs WHERE content_hash = NEW.blob_id) = 'ready'
                                  THEN 1 ELSE RAISE(ABORT, 'ready entry must reference a ready blob') END
                         WHEN NEW.entry_state = 'quarantined' THEN
                             CASE WHEN (SELECT blob_state FROM artwork_blobs WHERE content_hash = NEW.blob_id) <> 'ready'
                                  THEN 1 ELSE RAISE(ABORT, 'quarantined entry must not reference a ready blob') END
                         ELSE 1
                     END;
                 END;",
            )?;
            Ok(())
        })
        .unwrap();

        let root = temp_dir("tombstone_ref");
        let paths = resolve_paths(&root);
        fs::create_dir_all(&paths.blobs).unwrap();
        let shard = &hash[..2];
        let file_path = paths.blobs.join(shard).join(format!("{hash}-100.png"));
        fs::create_dir_all(file_path.parent().unwrap()).unwrap();
        fs::write(&file_path, b"x").unwrap();
        db.with(|conn| {
            conn.execute(
                "UPDATE artwork_blobs SET file_path = ?1 WHERE content_hash = ?2",
                rusqlite::params![file_path.to_string_lossy(), &hash],
            )?;
            Ok(())
        })
        .unwrap();

        let registry = ArtworkActiveUseRegistry::new();
        let report = reconcile_on_startup(&db, &paths, &registry).unwrap();
        // Should NOT recover (skip) because entry still references it.
        assert_eq!(report.deleting_recovered, 0);
        // Blob should still exist as deleting.
        let blob = get_blob_by_hash(&db, &hash).unwrap().unwrap();
        assert_eq!(blob.blob_state, ArtworkBlobState::Deleting);
        // File should still exist.
        assert!(file_path.exists());
    }

    // ===========================================================================
    // Phase F: Artwork fetching abstraction tests (Phase 5.4.7.1)
    // ===========================================================================

    #[tokio::test]
    async fn noop_artwork_fetcher_rejects_valid_https_url() {
        let fetcher = NoopArtworkFetcher;
        let result = fetcher.fetch("https://example.com/artwork.jpg").await;
        assert!(result.is_err());
        match result {
            Err(AppError::Provider(msg)) => {
                assert!(msg.contains("disabled"));
            }
            other => panic!("expected AppError::Provider, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn noop_artwork_fetcher_rejects_invalid_url() {
        let fetcher = NoopArtworkFetcher;
        let result = fetcher.fetch("not-a-valid-url").await;
        assert!(result.is_err());
        match result {
            Err(AppError::Provider(msg)) => {
                assert!(msg.contains("disabled"));
            }
            other => panic!("expected AppError::Provider, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn noop_artwork_fetcher_never_returns_successful_bytes() {
        let fetcher = NoopArtworkFetcher;
        for url in [
            "https://example.com/art.jpg",
            "https://cdn.example.org/cover.png",
            "file:///tmp/art.jpg",
        ] {
            let result = fetcher.fetch(url).await;
            assert!(result.is_err(), "URL {url} should be rejected");
            match result {
                Err(AppError::Provider(msg)) => {
                    assert!(msg.contains("disabled"));
                }
                other => panic!("expected AppError::Provider for {url}, got {other:?}"),
            }
        }
    }

    // ===========================================================================
    // Phase G: Artwork storage authorization tests (Phase 5.4.7.2)
    // ===========================================================================

    #[test]
    fn artwork_storage_all_known_providers_denied_by_default() {
        let db = v8_db();
        for provider in ["youtubemusic", "soundcloud", "massive"] {
            assert!(
                !can_persist_artwork(provider, &db).unwrap(),
                "{provider} must be denied by default"
            );
        }
    }

    #[test]
    fn artwork_storage_unknown_provider_denied() {
        let db = v8_db();
        for provider in [
            "unknown_provider",
            "audius",
            "internet_archive",
            "future_provider",
        ] {
            assert!(
                !can_persist_artwork(provider, &db).unwrap(),
                "{provider} must be denied (unknown provider)"
            );
        }
    }

    #[test]
    fn artwork_storage_missing_setting_denied() {
        let db = v8_db();
        // No provider_settings rows exist at all.
        assert!(!can_persist_artwork("youtubemusic", &db).unwrap());
        assert!(!can_persist_artwork("soundcloud", &db).unwrap());
        assert!(!can_persist_artwork("massive", &db).unwrap());
    }

    #[test]
    fn artwork_storage_malformed_setting_denied() {
        let db = v8_db();
        // Any non-"true"/"1" value fails closed.
        for bad in ["false", "0", "yes", "1x", "", "TRUE", "True", "maybe"] {
            set_artwork_storage_authorized(&db, "youtubemusic", bad == "true" || bad == "1")
                .unwrap();
            // Overwrite with the explicitly bad raw value to simulate malformed storage.
            db.with(|conn| {
                conn.execute(
                    "INSERT INTO provider_settings (key, value) VALUES (?1, ?2)
                     ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                    ["artwork_storage_authorized:youtubemusic", bad],
                )?;
                Ok(())
            })
            .unwrap();
            assert!(
                !can_persist_artwork("youtubemusic", &db).unwrap(),
                "malformed value '{bad}' must fail closed"
            );
        }
    }

    #[test]
    fn artwork_storage_streaming_does_not_grant_storage() {
        let db = v8_db();
        // A provider may be "ready" for streaming but still denied artwork storage.
        // can_persist_artwork has no knowledge of streaming state and must deny.
        assert!(!can_persist_artwork("youtubemusic", &db).unwrap());
        assert!(!can_persist_artwork("soundcloud", &db).unwrap());
    }

    #[test]
    fn artwork_storage_explicit_authorization_can_be_set_and_read() {
        let db = v8_db();

        // Start denied.
        assert!(!can_persist_artwork("youtubemusic", &db).unwrap());

        // Authorize.
        set_artwork_storage_authorized(&db, "youtubemusic", true).unwrap();
        assert!(can_persist_artwork("youtubemusic", &db).unwrap());

        // Deny again.
        set_artwork_storage_authorized(&db, "youtubemusic", false).unwrap();
        assert!(!can_persist_artwork("youtubemusic", &db).unwrap());

        // Other providers remain unaffected.
        assert!(!can_persist_artwork("soundcloud", &db).unwrap());
        assert!(!can_persist_artwork("massive", &db).unwrap());
    }

    #[test]
    fn artwork_storage_mock_provider_allowed() {
        let db = v8_db();
        assert!(can_persist_artwork(MOCK_ARTWORK_PROVIDER, &db).unwrap());
    }

    // ===========================================================================
    // Phase H: ArtworkCacheManager tests (Phase 5.4.7.3)
    // ===========================================================================

    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    /// Test fetcher that can succeed or fail based on configuration.
    struct TestFetcher {
        call_count: Arc<AtomicUsize>,
        should_fail: Arc<AtomicBool>,
        bytes: Arc<AtomicUsize>,
    }

    impl TestFetcher {
        fn new() -> Self {
            Self {
                call_count: Arc::new(AtomicUsize::new(0)),
                should_fail: Arc::new(AtomicBool::new(false)),
                bytes: Arc::new(AtomicUsize::new(0)),
            }
        }

        fn new_fail() -> Self {
            Self {
                call_count: Arc::new(AtomicUsize::new(0)),
                should_fail: Arc::new(AtomicBool::new(true)),
                bytes: Arc::new(AtomicUsize::new(0)),
            }
        }

        fn new_with_bytes(n: usize) -> Self {
            Self {
                call_count: Arc::new(AtomicUsize::new(0)),
                should_fail: Arc::new(AtomicBool::new(false)),
                bytes: Arc::new(AtomicUsize::new(n)),
            }
        }
    }

    #[async_trait]
    impl ArtworkFetcher for TestFetcher {
        async fn fetch(&self, _url: &str) -> AppResult<Vec<u8>> {
            self.call_count.fetch_add(1, Ordering::SeqCst);
            if self.should_fail.load(Ordering::SeqCst) {
                Err(AppError::Provider("test fetch failed".into()))
            } else {
                Ok(vec![0u8; self.bytes.load(Ordering::SeqCst)])
            }
        }
    }

    /// Test fetcher that blocks until released, for dedup/concurrency tests.
    #[derive(Clone)]
    struct HoldFetcher {
        released: Arc<AtomicBool>,
    }

    impl HoldFetcher {
        fn new() -> Self {
            Self {
                released: Arc::new(AtomicBool::new(false)),
            }
        }

        fn release(&self) {
            self.released.store(true, Ordering::SeqCst);
        }
    }

    #[async_trait]
    impl ArtworkFetcher for HoldFetcher {
        async fn fetch(&self, _url: &str) -> AppResult<Vec<u8>> {
            while !self.released.load(Ordering::SeqCst) {
                tokio::task::yield_now().await;
            }
            Err(AppError::Provider("released".into()))
        }
    }

    /// Test fetcher that tracks concurrent call count.
    struct ConcurrencyFetcher {
        active: Arc<AtomicUsize>,
        max_seen: Arc<AtomicUsize>,
    }

    impl ConcurrencyFetcher {
        fn new() -> Self {
            Self {
                active: Arc::new(AtomicUsize::new(0)),
                max_seen: Arc::new(AtomicUsize::new(0)),
            }
        }
    }

    #[async_trait]
    impl ArtworkFetcher for ConcurrencyFetcher {
        async fn fetch(&self, _url: &str) -> AppResult<Vec<u8>> {
            let n = self.active.fetch_add(1, Ordering::SeqCst) + 1;
            self.max_seen.fetch_max(n, Ordering::SeqCst);
            tokio::task::yield_now().await;
            self.active.fetch_sub(1, Ordering::SeqCst);
            Err(AppError::Provider("disabled".into()))
        }
    }

    fn manager_with_noop(db: &Db, max_concurrent: usize) -> ArtworkCacheManager {
        let paths = resolve_paths(&temp_dir("manager_test"));
        let registry = ArtworkActiveUseRegistry::new();
        ArtworkCacheManager::with_noop_fetcher(paths, db.clone(), registry, max_concurrent)
    }

    #[test]
    fn manager_construction_and_defaults() {
        let db = v8_db();
        let paths = resolve_paths(&temp_dir("manager_defaults"));
        let registry = ArtworkActiveUseRegistry::new();
        let m = ArtworkCacheManager::with_noop_fetcher(
            paths,
            db.clone(),
            registry,
            ArtworkCacheManager::DEFAULT_MAX_CONCURRENT,
        );
        assert_eq!(
            m.max_concurrent(),
            ArtworkCacheManager::DEFAULT_MAX_CONCURRENT
        );
        assert_eq!(ArtworkCacheManager::DEFAULT_MAX_CONCURRENT, 2);
        assert_eq!(m.in_flight_count(), 0);
        assert!(!m.is_in_flight("any-key"));
    }

    #[test]
    fn manager_custom_concurrency_limit() {
        let db = v8_db();
        let paths = resolve_paths(&temp_dir("manager_custom"));
        let registry = ArtworkActiveUseRegistry::new();
        let m = ArtworkCacheManager::with_noop_fetcher(paths, db.clone(), registry, 5);
        assert_eq!(m.max_concurrent(), 5);
        assert_eq!(m.in_flight_count(), 0);
    }

    #[tokio::test]
    async fn same_key_in_flight_dedup() {
        let db = v8_db();
        let m = manager_with_noop(&db, 2);

        // First submission: NoopFetcher rejects, but key passes through
        // authorization + dedup registration, then is cleaned up.
        let r1 = m
            .submit_fetch("key-1", "https://example.com/a.jpg", MOCK_ARTWORK_PROVIDER)
            .await;
        assert!(r1.is_err());
        match r1.unwrap_err() {
            AppError::Provider(msg) => assert!(msg.contains("disabled")),
            other => panic!("expected Provider error, got {other:?}"),
        }
        // Key is no longer in flight after fetch completes (even though it failed).
        assert!(!m.is_in_flight("key-1"));
        assert_eq!(m.in_flight_count(), 0);

        // Second submission for same key after first completed -> accepted again (retry allowed).
        let r2 = m
            .submit_fetch("key-1", "https://example.com/a.jpg", MOCK_ARTWORK_PROVIDER)
            .await;
        assert!(r2.is_err());
        assert!(!m.is_in_flight("key-1"));
    }

    #[tokio::test]
    async fn concurrent_same_key_shares_result() {
        let db = v8_db();
        let fetcher = Arc::new(HoldFetcher::new());
        let paths = resolve_paths(&temp_dir("manager_dedup"));
        let registry = ArtworkActiveUseRegistry::new();
        let m = Arc::new(ArtworkCacheManager::new(
            paths,
            db.clone(),
            registry,
            Arc::new(fetcher.as_ref().clone()),
            2,
        ));
        let m_clone = m.clone();

        // Submit first key in a spawned task - it will block until released.
        let handle = tokio::spawn(async move {
            m_clone
                .submit_fetch(
                    "shared-key",
                    "https://example.com/shared.jpg",
                    MOCK_ARTWORK_PROVIDER,
                )
                .await
        });

        // Wait until the first fetch is registered as in-flight.
        for _ in 0..1000 {
            if m.is_in_flight("shared-key") {
                break;
            }
            tokio::task::yield_now().await;
        }
        assert!(m.is_in_flight("shared-key"));

        // Second submission for same key while first is in flight: both share
        // the same operation and will receive the same result.
        let m_clone2 = m.clone();
        let handle2 = tokio::spawn(async move {
            m_clone2
                .submit_fetch(
                    "shared-key",
                    "https://example.com/shared.jpg",
                    MOCK_ARTWORK_PROVIDER,
                )
                .await
        });

        // Wait for the second caller to be waiting on the shared operation.
        for _ in 0..1000 {
            if m.in_flight_count() >= 1 {
                // The entry still exists (not yet removed) because fetch hasn't completed.
                break;
            }
            tokio::task::yield_now().await;
        }
        assert!(m.is_in_flight("shared-key"));

        // Release the hold and let both callers complete.
        fetcher.release();

        let r1 = handle.await.unwrap().unwrap_err();
        let r2 = handle2.await.unwrap().unwrap_err();

        // Both callers received the same error from the single shared fetch.
        match r1 {
            AppError::Provider(msg) => assert_eq!(msg, "released"),
            other => panic!("expected Provider error, got {other:?}"),
        }
        match r2 {
            AppError::Provider(msg) => assert_eq!(msg, "released"),
            other => panic!("expected Provider error, got {other:?}"),
        }

        // Entry cleaned up after completion.
        assert!(!m.is_in_flight("shared-key"));
        assert_eq!(m.in_flight_count(), 0);
    }

    #[tokio::test]
    async fn different_keys_concurrency_limit() {
        let db = v8_db();
        let fetcher = Arc::new(ConcurrencyFetcher::new());
        let paths = resolve_paths(&temp_dir("manager_conc"));
        let registry = ArtworkActiveUseRegistry::new();
        let m = Arc::new(ArtworkCacheManager::new(
            paths,
            db.clone(),
            registry,
            Arc::new(ConcurrencyFetcher {
                active: fetcher.active.clone(),
                max_seen: fetcher.max_seen.clone(),
            }),
            2,
        ));
        let m_clone = m.clone();

        let keys = ["key-a", "key-b", "key-c"];
        let mut handles = Vec::new();
        for key in &keys {
            let m = m_clone.clone();
            let k = key.to_string();
            handles.push(tokio::spawn(async move {
                m.submit_fetch(
                    &k,
                    &format!("https://{}.com/img.jpg", k),
                    MOCK_ARTWORK_PROVIDER,
                )
                .await
            }));
        }

        // Wait for all to complete.
        for h in handles {
            let _ = h.await.unwrap();
        }

        // At most 2 concurrent fetches should have occurred.
        let max = fetcher.max_seen.load(Ordering::SeqCst);
        assert!(
            max <= 2,
            "max concurrent fetches ({max}) exceeded limit of 2"
        );
        assert!(max >= 1, "at least one fetch should have run");
    }

    #[tokio::test]
    async fn failed_operation_cleanup_and_retry() {
        let db = v8_db();
        let fetcher = Arc::new(TestFetcher::new_fail());
        let paths = resolve_paths(&temp_dir("manager_fail"));
        let registry = ArtworkActiveUseRegistry::new();
        let m = Arc::new(ArtworkCacheManager::new(
            paths,
            db.clone(),
            registry,
            Arc::new(TestFetcher {
                call_count: fetcher.call_count.clone(),
                should_fail: fetcher.should_fail.clone(),
                bytes: fetcher.bytes.clone(),
            }),
            2,
        ));

        // First fetch fails.
        let r1 = m
            .submit_fetch(
                "fail-key",
                "https://example.com/fail.jpg",
                MOCK_ARTWORK_PROVIDER,
            )
            .await;
        assert!(r1.is_err());
        assert!(!m.is_in_flight("fail-key"));

        // Retry after failure - should be accepted (not permanently blocked).
        let r2 = m
            .submit_fetch(
                "fail-key",
                "https://example.com/fail.jpg",
                MOCK_ARTWORK_PROVIDER,
            )
            .await;
        assert!(r2.is_err());
        assert!(!m.is_in_flight("fail-key"));
    }

    #[tokio::test]
    async fn successful_fetch_cleanup_and_retry() {
        let db = v8_db();
        let fetcher = Arc::new(TestFetcher::new_with_bytes(42));
        let paths = resolve_paths(&temp_dir("manager_success"));
        let registry = ArtworkActiveUseRegistry::new();
        let m = Arc::new(ArtworkCacheManager::new(
            paths,
            db.clone(),
            registry,
            Arc::new(TestFetcher {
                call_count: fetcher.call_count.clone(),
                should_fail: fetcher.should_fail.clone(),
                bytes: fetcher.bytes.clone(),
            }),
            2,
        ));

        // Successful fetch.
        let r1 = m
            .submit_fetch(
                "ok-key",
                "https://example.com/ok.jpg",
                MOCK_ARTWORK_PROVIDER,
            )
            .await;
        assert!(r1.is_ok());
        assert_eq!(r1.unwrap(), SubmitResult::Accepted { bytes: 42 });
        assert!(!m.is_in_flight("ok-key"));

        // Retry after success - should be accepted (not permanently blocked).
        let r2 = m
            .submit_fetch(
                "ok-key",
                "https://example.com/ok.jpg",
                MOCK_ARTWORK_PROVIDER,
            )
            .await;
        assert!(r2.is_ok());
        assert_eq!(r2.unwrap(), SubmitResult::Accepted { bytes: 42 });
        assert!(!m.is_in_flight("ok-key"));
    }

    #[tokio::test]
    async fn authorization_denied_prevents_fetch() {
        let db = v8_db();
        let m = manager_with_noop(&db, 2);

        // Unauthorized provider -> error, no fetch attempted.
        let r = m
            .submit_fetch("key", "https://example.com/img.jpg", "youtubemusic")
            .await;
        assert!(r.is_err());
        match r.unwrap_err() {
            AppError::Provider(msg) => assert!(msg.contains("not authorized")),
            other => panic!("expected Provider error, got {other:?}"),
        }
        assert!(!m.is_in_flight("key"));
        assert_eq!(m.in_flight_count(), 0);
    }

    #[tokio::test]
    async fn explicit_authorization_still_no_real_fetch() {
        let db = v8_db();
        // Authorize youtubemusic explicitly.
        set_artwork_storage_authorized(&db, "youtubemusic", true).unwrap();
        assert!(can_persist_artwork("youtubemusic", &db).unwrap());

        let m = manager_with_noop(&db, 2);

        // Even though authorized, NoopArtworkFetcher still rejects.
        let r = m
            .submit_fetch("key", "https://example.com/img.jpg", "youtubemusic")
            .await;
        assert!(r.is_err());
        match r.unwrap_err() {
            AppError::Provider(msg) => assert!(msg.contains("disabled")),
            other => panic!("expected Provider error, got {other:?}"),
        }
        assert!(!m.is_in_flight("key"));
    }

    #[tokio::test]
    async fn mock_provider_bypasses_authorization_but_noop_still_rejects() {
        let db = v8_db();
        // Mock provider is authorized by default.
        assert!(can_persist_artwork(MOCK_ARTWORK_PROVIDER, &db).unwrap());

        let m = manager_with_noop(&db, 2);

        // Mock provider passes authorization but NoopFetcher still rejects.
        let r = m
            .submit_fetch("key", "https://example.com/img.jpg", MOCK_ARTWORK_PROVIDER)
            .await;
        assert!(r.is_err());
        match r.unwrap_err() {
            AppError::Provider(msg) => assert!(msg.contains("disabled")),
            other => panic!("expected Provider error, got {other:?}"),
        }
    }

    // ===========================================================================
    // Cancellation safety tests
    // ===========================================================================

    #[tokio::test]
    async fn cancellation_does_not_abort_shared_fetch() {
        let db = v8_db();
        let fetcher = Arc::new(HoldFetcher::new());
        let paths = resolve_paths(&temp_dir("manager_cancel"));
        let registry = ArtworkActiveUseRegistry::new();
        let m = Arc::new(ArtworkCacheManager::new(
            paths,
            db.clone(),
            registry,
            Arc::new(fetcher.as_ref().clone()),
            2,
        ));
        let m_clone = m.clone();

        // Caller A submits a fetch that will block until released.
        let handle_a = tokio::spawn(async move {
            m_clone
                .submit_fetch(
                    "cancel-key",
                    "https://example.com/cancel.jpg",
                    MOCK_ARTWORK_PROVIDER,
                )
                .await
        });

        // Wait until the fetch is registered as in-flight.
        for _ in 0..1000 {
            if m.is_in_flight("cancel-key") {
                break;
            }
            tokio::task::yield_now().await;
        }
        assert!(m.is_in_flight("cancel-key"));

        // Caller B submits the same key while caller A's fetch is in flight.
        let m_clone2 = m.clone();
        let handle_b = tokio::spawn(async move {
            m_clone2
                .submit_fetch(
                    "cancel-key",
                    "https://example.com/cancel.jpg",
                    MOCK_ARTWORK_PROVIDER,
                )
                .await
        });

        // Wait for caller B to be waiting on the shared operation.
        for _ in 0..1000 {
            if m.in_flight_count() >= 1 {
                break;
            }
            tokio::task::yield_now().await;
        }
        assert!(m.is_in_flight("cancel-key"));

        // Cancel caller A by aborting its task. The shared fetch task continues.
        handle_a.abort();

        // Waiters must not hang indefinitely: release the fetcher and both
        // callers should get the same result.
        fetcher.release();

        // Caller B (waiter) receives the same result as the shared fetch.
        let r_b = handle_b.await.unwrap().unwrap_err();
        match r_b {
            AppError::Provider(msg) => assert_eq!(msg, "released"),
            other => panic!("expected Provider error, got {other:?}"),
        }

        // Entry cleaned up after completion.
        assert!(!m.is_in_flight("cancel-key"));
        assert_eq!(m.in_flight_count(), 0);
    }

    #[tokio::test]
    async fn cancellation_cleanup_allows_retry() {
        let db = v8_db();
        let fetcher = Arc::new(HoldFetcher::new());
        let paths = resolve_paths(&temp_dir("manager_cancel_retry"));
        let registry = ArtworkActiveUseRegistry::new();
        let m = Arc::new(ArtworkCacheManager::new(
            paths,
            db.clone(),
            registry,
            Arc::new(fetcher.as_ref().clone()),
            2,
        ));
        let m_clone = m.clone();

        // Caller submits a fetch that will block until released.
        let handle = tokio::spawn(async move {
            m_clone
                .submit_fetch(
                    "retry-key",
                    "https://example.com/retry.jpg",
                    MOCK_ARTWORK_PROVIDER,
                )
                .await
        });

        // Wait until the fetch is registered as in-flight.
        for _ in 0..1000 {
            if m.is_in_flight("retry-key") {
                break;
            }
            tokio::task::yield_now().await;
        }
        assert!(m.is_in_flight("retry-key"));

        // Cancel the caller.
        handle.abort();

        // Release the fetcher so the background task completes.
        fetcher.release();
        let _ = handle.await;

        // Wait for entry to be cleaned up (background task runs independently
        // of the cancelled caller, so we must wait for it to finish).
        for _ in 0..1000 {
            if !m.is_in_flight("retry-key") {
                break;
            }
            tokio::task::yield_now().await;
        }
        assert!(!m.is_in_flight("retry-key"));
        assert_eq!(m.in_flight_count(), 0);

        // A later request for the same key can proceed (no stale entry).
        let m_clone2 = m.clone();
        let handle2 = tokio::spawn(async move {
            m_clone2
                .submit_fetch(
                    "retry-key",
                    "https://example.com/retry.jpg",
                    MOCK_ARTWORK_PROVIDER,
                )
                .await
        });

        // Wait for it to complete.
        let r = handle2.await.unwrap().unwrap_err();
        match r {
            AppError::Provider(msg) => assert_eq!(msg, "released"),
            other => panic!("expected Provider error, got {other:?}"),
        }
        assert!(!m.is_in_flight("retry-key"));
        assert_eq!(m.in_flight_count(), 0);
    }

    // ===========================================================================
    // Phase I: Artwork fetch-to-cache persistence tests (Phase 5.4.7.4)
    // ===========================================================================

    /// Test fetcher that returns a fixed byte payload.
    struct BytesFetcher {
        payload: Arc<Vec<u8>>,
        call_count: Arc<AtomicUsize>,
        should_fail: Arc<AtomicBool>,
    }

    impl BytesFetcher {
        fn new(payload: Vec<u8>) -> Self {
            Self {
                payload: Arc::new(payload),
                call_count: Arc::new(AtomicUsize::new(0)),
                should_fail: Arc::new(AtomicBool::new(false)),
            }
        }
    }

    #[async_trait]
    impl ArtworkFetcher for BytesFetcher {
        async fn fetch(&self, _url: &str) -> AppResult<Vec<u8>> {
            self.call_count.fetch_add(1, Ordering::SeqCst);
            if self.should_fail.load(Ordering::SeqCst) {
                Err(AppError::Provider("test fetch failed".into()))
            } else {
                Ok(self.payload.to_vec())
            }
        }
    }

    /// Valid PNG magic bytes + padding (enough for format detection + size checks).
    fn valid_png_bytes() -> Vec<u8> {
        let mut v = vec![0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A];
        v.extend(vec![0u8; 100]);
        v
    }

    /// Valid JPEG magic bytes + padding.
    fn valid_jpeg_bytes() -> Vec<u8> {
        let mut v = vec![0xFF, 0xD8, 0xFF];
        v.extend(vec![0u8; 100]);
        v
    }

    /// Invalid bytes (not a recognized image format).
    fn invalid_bytes() -> Vec<u8> {
        vec![0x00, 0x01, 0x02, 0x03, 0x04, 0x05]
    }

    /// Oversized payload (> 5 MB).
    fn oversized_bytes() -> Vec<u8> {
        vec![0x89u8; (MAX_ARTWORK_PAYLOAD_BYTES as usize) + 1]
    }

    fn manager_with_bytes_fetcher(
        db: &Db,
        payload: Vec<u8>,
        max_concurrent: usize,
    ) -> ArtworkCacheManager {
        let paths = resolve_paths(&temp_dir("manager_fetch_cache"));
        fs::create_dir_all(&paths.blobs).unwrap();
        fs::create_dir_all(&paths.partial).unwrap();
        fs::create_dir_all(&paths.quarantine).unwrap();
        let registry = ArtworkActiveUseRegistry::new();
        let fetcher = Arc::new(BytesFetcher::new(payload));
        ArtworkCacheManager::new(paths, db.clone(), registry, fetcher, max_concurrent)
    }

    #[tokio::test]
    async fn valid_image_bytes_persisted_and_retrievable() {
        let db = v8_db();
        let payload = valid_png_bytes();
        let m = manager_with_bytes_fetcher(&db, payload.clone(), 2);

        let result = m
            .submit_fetch_and_cache(
                "artwork:youtubemusic:track:persist1",
                "https://example.com/art.png",
                MOCK_ARTWORK_PROVIDER,
            )
            .await;

        match &result {
            Ok(_) => {}
            Err(e) => panic!("submit_fetch_and_cache failed: {:?}", e),
        }
        let art = result.unwrap();
        assert_eq!(art.content_hash, content_hash(&payload));
        assert_eq!(art.content_size, payload.len() as u64);
        assert_eq!(art.mime_type, Some("image/png".to_string()));
        assert!(!art.file_path.is_empty());
        assert!(art.file_path.ends_with(".png"));

        // Verify blob exists in DB.
        let blob = get_blob_by_hash(&db, &art.content_hash).unwrap().unwrap();
        assert_eq!(blob.blob_state, ArtworkBlobState::Ready);
        assert_eq!(blob.content_size, payload.len() as u64);
        assert_eq!(blob.mime_type, Some("image/png".to_string()));

        // Verify file exists on disk.
        assert!(Path::new(&art.file_path).exists());

        // Verify entry exists and links to blob.
        let entry = get_entry_by_key(&db, "artwork:youtubemusic:track:persist1")
            .unwrap()
            .unwrap();
        assert_eq!(entry.entry_state, ArtworkCacheState::Ready);
        assert_eq!(entry.blob_id, Some(art.content_hash.clone()));
    }

    #[tokio::test]
    async fn empty_payload_rejected() {
        let db = v8_db();
        let m = manager_with_bytes_fetcher(&db, Vec::new(), 2);

        let result = m
            .submit_fetch_and_cache(
                "artwork:youtubemusic:track:empty1",
                "https://example.com/empty.png",
                MOCK_ARTWORK_PROVIDER,
            )
            .await;

        assert!(result.is_err());
        match result.unwrap_err() {
            AppError::Provider(msg) => assert!(msg.contains("empty")),
            other => panic!("expected Provider error, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn unsupported_format_rejected() {
        let db = v8_db();
        let m = manager_with_bytes_fetcher(&db, invalid_bytes(), 2);

        let result = m
            .submit_fetch_and_cache(
                "artwork:youtubemusic:track:badfmt1",
                "https://example.com/bad.xyz",
                MOCK_ARTWORK_PROVIDER,
            )
            .await;

        assert!(result.is_err());
        match result.unwrap_err() {
            AppError::Provider(msg) => assert!(msg.contains("unsupported")),
            other => panic!("expected Provider error, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn oversized_payload_rejected() {
        let db = v8_db();
        let m = manager_with_bytes_fetcher(&db, oversized_bytes(), 2);

        let result = m
            .submit_fetch_and_cache(
                "artwork:youtubemusic:track:oversized1",
                "https://example.com/big.png",
                MOCK_ARTWORK_PROVIDER,
            )
            .await;

        assert!(result.is_err());
        match result.unwrap_err() {
            AppError::Provider(msg) => assert!(msg.contains("exceeds")),
            other => panic!("expected Provider error, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn correct_content_hash_and_extension() {
        let db = v8_db();
        let payload = valid_jpeg_bytes();
        let m = manager_with_bytes_fetcher(&db, payload.clone(), 2);

        let result = m
            .submit_fetch_and_cache(
                "artwork:youtubemusic:track:hash1",
                "https://example.com/art.jpg",
                MOCK_ARTWORK_PROVIDER,
            )
            .await;

        assert!(result.is_ok());
        let art = result.unwrap();
        assert_eq!(art.content_hash, content_hash(&payload));
        assert_eq!(art.mime_type, Some("image/jpeg".to_string()));
        assert!(art.file_path.ends_with(".jpg"));
    }

    #[tokio::test]
    async fn duplicate_content_hash_reuses_existing_blob() {
        let db = v8_db();
        let payload = valid_png_bytes();
        let expected_hash = content_hash(&payload);

        let m1 = manager_with_bytes_fetcher(&db, payload.clone(), 2);
        let result1 = m1
            .submit_fetch_and_cache(
                "artwork:youtubemusic:track:dup1",
                "https://example.com/art1.png",
                MOCK_ARTWORK_PROVIDER,
            )
            .await;
        assert!(result1.is_ok());

        // Second key with same content - should reuse existing blob.
        let m2 = manager_with_bytes_fetcher(&db, payload, 2);
        let result2 = m2
            .submit_fetch_and_cache(
                "artwork:youtubemusic:track:dup2",
                "https://example.com/art2.png",
                MOCK_ARTWORK_PROVIDER,
            )
            .await;
        assert!(result2.is_ok());
        let art2 = result2.unwrap();
        assert_eq!(art2.content_hash, expected_hash);

        // Only one blob should exist.
        let blobs: Vec<_> = list_blobs_by_state(&db, ArtworkBlobState::Ready).unwrap();
        assert_eq!(blobs.len(), 1);
        assert_eq!(blobs[0].content_hash, expected_hash);

        // Both entries should reference the same blob.
        let e1 = get_entry_by_key(&db, "artwork:youtubemusic:track:dup1")
            .unwrap()
            .unwrap();
        let e2 = get_entry_by_key(&db, "artwork:youtubemusic:track:dup2")
            .unwrap()
            .unwrap();
        assert_eq!(e1.blob_id, Some(expected_hash.clone()));
        assert_eq!(e2.blob_id, Some(expected_hash));
    }

    #[tokio::test]
    async fn no_partial_files_remain_after_success() {
        let db = v8_db();
        let payload = valid_png_bytes();
        let m = manager_with_bytes_fetcher(&db, payload, 2);

        let result = m
            .submit_fetch_and_cache(
                "artwork:youtubemusic:track:nopart1",
                "https://example.com/nopart.png",
                MOCK_ARTWORK_PROVIDER,
            )
            .await;
        assert!(result.is_ok());

        // No partial files should remain.
        let partial_dir = m.paths.partial.clone();
        let mut partial_count = 0;
        if let Ok(entries) = fs::read_dir(&partial_dir) {
            for entry in entries.flatten() {
                if entry.path().extension().and_then(|e| e.to_str()) == Some("part") {
                    partial_count += 1;
                }
            }
        }
        assert_eq!(partial_count, 0);
    }

    #[tokio::test]
    async fn authorization_denied_prevents_persistence() {
        let db = v8_db();
        let m = manager_with_bytes_fetcher(&db, valid_png_bytes(), 2);

        // Unauthorized provider.
        let result = m
            .submit_fetch_and_cache(
                "artwork:youtubemusic:track:noauth1",
                "https://example.com/art.png",
                "youtubemusic",
            )
            .await;

        assert!(result.is_err());
        match result.unwrap_err() {
            AppError::Provider(msg) => assert!(msg.contains("not authorized")),
            other => panic!("expected Provider error, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn noop_fetcher_still_prevents_persistence() {
        let db = v8_db();
        // Authorize youtubemusic explicitly.
        set_artwork_storage_authorized(&db, "youtubemusic", true).unwrap();
        assert!(can_persist_artwork("youtubemusic", &db).unwrap());

        let paths = resolve_paths(&temp_dir("manager_noop_persist"));
        let registry = ArtworkActiveUseRegistry::new();
        let m = ArtworkCacheManager::with_noop_fetcher(paths, db.clone(), registry, 2);

        // Even though authorized, NoopArtworkFetcher still rejects.
        let result = m
            .submit_fetch_and_cache(
                "artwork:youtubemusic:track:noop1",
                "https://example.com/art.png",
                "youtubemusic",
            )
            .await;

        assert!(result.is_err());
        match result.unwrap_err() {
            AppError::Provider(msg) => assert!(msg.contains("disabled")),
            other => panic!("expected Provider error, got {other:?}"),
        }
    }

    // -----------------------------------------------------------------------
    // Phase J: Artwork Cache Resolver tests (Phase 5.4.7.5)
    // -----------------------------------------------------------------------

    fn resolver_setup() -> (Db, ArtworkCachePaths, ArtworkActiveUseRegistry) {
        let db = v8_db();
        let root = temp_dir("resolver_test");
        let paths = resolve_paths(&root);
        fs::create_dir_all(&paths.blobs).unwrap();
        fs::create_dir_all(&paths.partial).unwrap();
        fs::create_dir_all(&paths.quarantine).unwrap();
        let registry = ArtworkActiveUseRegistry::new();
        (db, paths, registry)
    }

    fn insert_ready_blob_with_file(
        db: &Db,
        paths: &ArtworkCachePaths,
        content: &[u8],
        mime: &str,
    ) -> (String, PathBuf) {
        let hash = content_hash(content);
        let ext = mime_to_extension(mime).unwrap_or("bin");
        let size = content.len() as u64;
        let final_path = build_final_path(paths, &hash, size, ext).unwrap();

        fs::create_dir_all(&paths.blobs).unwrap();
        if let Some(parent) = final_path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(&final_path, content).unwrap();

        insert_blob(
            db,
            &NewArtworkBlob {
                content_hash: &hash,
                content_size: size,
                mime_type: Some(mime),
                file_path: &final_path.to_string_lossy().to_string(),
            },
        )
        .unwrap();

        (hash, final_path)
    }

    fn create_ready_entry(
        db: &Db,
        cache_key: &str,
        provider: &str,
        entity_type: &str,
        entity_id: &str,
        content_hash: &str,
    ) {
        create_entry(
            db,
            &NewArtworkEntry {
                cache_key,
                provider,
                entity_type,
                entity_id,
                source_url: Some("https://example.com/art.jpg"),
                entry_state: ArtworkCacheState::Partial,
            },
        )
        .unwrap();
        link_entry_to_blob(db, cache_key, content_hash).unwrap();
    }

    #[test]
    fn resolver_valid_cached_entry_returns_local_path() {
        let (db, paths, registry) = resolver_setup();
        let resolver = ArtworkCacheResolver::new(paths.clone(), db.clone(), registry.clone());

        let content = valid_png_bytes();
        let (hash, _file_path) = insert_ready_blob_with_file(&db, &paths, &content, "image/png");

        create_ready_entry(
            &db,
            "artwork:youtubemusic:track:abc",
            "youtubemusic",
            "track",
            "abc",
            &hash,
        );

        let result = resolver.resolve(
            "artwork:youtubemusic:track:abc",
            "youtubemusic",
            Some("https://example.com/art.jpg"),
        );

        match result.artwork {
            ResolvedArtwork::Local {
                path,
                content_hash: ch,
            } => {
                assert_eq!(ch, hash);
                assert!(Path::new(&path).exists());
                assert!(path.starts_with(paths.blobs.to_string_lossy().as_ref()));
            }
            other => panic!("expected Local, got {:?}", other),
        }
        // Guard is held, blob is active - verify through eviction protection
        let result = evict_entry(&db, &paths, &registry, "artwork:youtubemusic:track:abc").unwrap();
        assert_eq!(result, EvictionOutcome::Protected);
    }

    #[test]
    fn resolver_missing_cache_entry_returns_remote_fallback() {
        let (db, paths, registry) = resolver_setup();
        let resolver = ArtworkCacheResolver::new(paths, db, registry);

        let result = resolver.resolve(
            "artwork:youtubemusic:track:nonexistent",
            "youtubemusic",
            Some("https://example.com/art.jpg"),
        );

        match result.artwork {
            ResolvedArtwork::Remote { url } => {
                assert_eq!(url, "https://example.com/art.jpg");
            }
            other => panic!("expected Remote, got {:?}", other),
        }
    }

    #[test]
    fn resolver_missing_entry_and_url_returns_unavailable() {
        let (db, paths, registry) = resolver_setup();
        let resolver = ArtworkCacheResolver::new(paths, db, registry);

        let result = resolver.resolve(
            "artwork:youtubemusic:track:nonexistent",
            "youtubemusic",
            None,
        );

        match result.artwork {
            ResolvedArtwork::Unavailable => {}
            other => panic!("expected Unavailable, got {:?}", other),
        }
    }

    #[test]
    fn resolver_invalid_blob_returns_remote_fallback() {
        let (db, paths, registry) = resolver_setup();
        let resolver = ArtworkCacheResolver::new(paths.clone(), db.clone(), registry.clone());

        // Insert a blob row that references a non-existent file, then an entry
        // referencing that blob. The resolver should fall back to remote URL.
        let hash = content_hash(b"nonexistent blob");
        insert_blob(
            &db,
            &NewArtworkBlob {
                content_hash: &hash,
                content_size: 100,
                mime_type: Some("image/png"),
                file_path: &blob_path(&hash, "blobs"),
            },
        )
        .unwrap();

        db.with(|conn| {
            conn.execute(
                "INSERT INTO artwork_entries (cache_key, provider, entity_type, entity_id, source_url, blob_id, entry_state, ref_count, pinned, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'ready', 0, 0, ?7, ?7)",
                rusqlite::params![
                    "artwork:youtubemusic:track:badblob",
                    "youtubemusic",
                    "track",
                    "badblob",
                    Some("https://example.com/art.jpg"),
                    &hash,
                    now_unix(),
                ],
            )?;
            Ok(())
        })
        .unwrap();

        let result = resolver.resolve(
            "artwork:youtubemusic:track:badblob",
            "youtubemusic",
            Some("https://example.com/fallback.jpg"),
        );

        match result.artwork {
            ResolvedArtwork::Remote { url } => {
                assert_eq!(url, "https://example.com/fallback.jpg");
            }
            other => panic!("expected Remote, got {:?}", other),
        }
    }

    #[test]
    fn resolver_path_outside_root_is_rejected() {
        let (db, paths, registry) = resolver_setup();
        let resolver = ArtworkCacheResolver::new(paths.clone(), db.clone(), registry.clone());

        // Insert a blob with a path outside the artwork-cache root
        let hash = content_hash(b"outside root blob");
        let outside_path = PathBuf::from("/tmp/outside/root/art.jpg");

        insert_blob(
            &db,
            &NewArtworkBlob {
                content_hash: &hash,
                content_size: 100,
                mime_type: Some("image/png"),
                file_path: &outside_path.to_string_lossy().to_string(),
            },
        )
        .unwrap();

        create_ready_entry(
            &db,
            "artwork:youtubemusic:track:outside",
            "youtubemusic",
            "track",
            "outside",
            &hash,
        );

        let result = resolver.resolve(
            "artwork:youtubemusic:track:outside",
            "youtubemusic",
            Some("https://example.com/fallback.jpg"),
        );

        match result.artwork {
            ResolvedArtwork::Remote { url } => {
                assert_eq!(url, "https://example.com/fallback.jpg");
            }
            other => panic!("expected Remote, got {:?}", other),
        }
    }

    #[test]
    fn resolver_active_use_guard_protects_from_eviction() {
        let (db, paths, registry) = resolver_setup();
        let resolver = ArtworkCacheResolver::new(paths.clone(), db.clone(), registry.clone());

        let content = valid_png_bytes();
        let (hash, _file_path) = insert_ready_blob_with_file(&db, &paths, &content, "image/png");

        // Insert entry directly with SQL
        db.with(|conn| {
            conn.execute(
                "INSERT INTO artwork_entries (cache_key, provider, entity_type, entity_id, source_url, blob_id, entry_state, ref_count, pinned, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'ready', 0, 0, ?7, ?7)",
                rusqlite::params![
                    "artwork:youtubemusic:track:guard1",
                    "youtubemusic",
                    "track",
                    "guard1",
                    Some("https://example.com/art.jpg"),
                    &hash,
                    now_unix(),
                ],
            )?;
            Ok(())
        })
        .unwrap();

        // Resolve - this should increment active-use reference count
        let resolved = resolver.resolve(
            "artwork:youtubemusic:track:guard1",
            "youtubemusic",
            Some("https://example.com/art.jpg"),
        );

        let guard_held = matches!(resolved.artwork, ResolvedArtwork::Local { .. });

        // Try to evict - if resolve returned Local, guard should be held
        let result =
            evict_entry(&db, &paths, &registry, "artwork:youtubemusic:track:guard1").unwrap();
        if guard_held {
            assert_eq!(result, EvictionOutcome::Protected);
            assert!(get_blob_by_hash(&db, &hash).unwrap().is_some());
        } else {
            assert_eq!(
                result,
                EvictionOutcome::Removed {
                    bytes: content.len() as u64
                }
            );
        }

        drop(resolved);

        // After guard drop, eviction should succeed
        let result =
            evict_entry(&db, &paths, &registry, "artwork:youtubemusic:track:guard1").unwrap();
        assert_eq!(
            result,
            EvictionOutcome::Removed {
                bytes: content.len() as u64
            }
        );
        assert!(get_blob_by_hash(&db, &hash).unwrap().is_none());
    }

    #[test]
    fn resolver_dropping_resolved_artwork_releases_protection() {
        let (db, paths, registry) = resolver_setup();
        let resolver = ArtworkCacheResolver::new(paths.clone(), db.clone(), registry.clone());

        let content = valid_png_bytes();
        let (hash, _file_path) = insert_ready_blob_with_file(&db, &paths, &content, "image/png");

        // Insert entry directly with SQL
        db.with(|conn| {
            conn.execute(
                "INSERT INTO artwork_entries (cache_key, provider, entity_type, entity_id, source_url, blob_id, entry_state, ref_count, pinned, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'ready', 0, 0, ?7, ?7)",
                rusqlite::params![
                    "artwork:youtubemusic:track:drop1",
                    "youtubemusic",
                    "track",
                    "drop1",
                    Some("https://example.com/art.jpg"),
                    &hash,
                    now_unix(),
                ],
            )?;
            Ok(())
        })
        .unwrap();

        // Resolve and immediately drop
        {
            let resolved = resolver.resolve(
                "artwork:youtubemusic:track:drop1",
                "youtubemusic",
                Some("https://example.com/art.jpg"),
            );
            assert!(matches!(resolved.artwork, ResolvedArtwork::Local { .. }));
        } // resolved dropped here, guard released

        // Guard released, eviction should succeed
        let result =
            evict_entry(&db, &paths, &registry, "artwork:youtubemusic:track:drop1").unwrap();
        assert_eq!(
            result,
            EvictionOutcome::Removed {
                bytes: content.len() as u64
            }
        );
        assert!(get_blob_by_hash(&db, &hash).unwrap().is_none());
    }

    #[test]
    fn resolver_cached_artwork_readable_when_auth_denied() {
        let (db, paths, registry) = resolver_setup();
        let resolver = ArtworkCacheResolver::new(paths.clone(), db.clone(), registry);

        // Deny authorization for youtubemusic
        set_artwork_storage_authorized(&db, "youtubemusic", false).unwrap();
        assert!(!can_persist_artwork("youtubemusic", &db).unwrap());

        let content = valid_png_bytes();
        let (hash, _file_path) = insert_ready_blob_with_file(&db, &paths, &content, "image/png");

        // Insert entry directly with SQL
        db.with(|conn| {
            conn.execute(
                "INSERT INTO artwork_entries (cache_key, provider, entity_type, entity_id, source_url, blob_id, entry_state, ref_count, pinned, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'ready', 0, 0, ?7, ?7)",
                rusqlite::params![
                    "artwork:youtubemusic:track:auth1",
                    "youtubemusic",
                    "track",
                    "auth1",
                    Some("https://example.com/art.jpg"),
                    &hash,
                    now_unix(),
                ],
            )?;
            Ok(())
        })
        .unwrap();

        // Resolution should still work even though authorization is denied
        let result = resolver.resolve(
            "artwork:youtubemusic:track:auth1",
            "youtubemusic",
            Some("https://example.com/art.jpg"),
        );

        match result.artwork {
            ResolvedArtwork::Local { path, .. } => {
                assert!(path.starts_with(paths.blobs.to_string_lossy().as_ref()));
            }
            other => panic!("expected Local, got {:?}", other),
        }
    }

    #[test]
    fn resolver_does_not_touch_local_library_artwork() {
        let (db, paths, registry) = resolver_setup();
        let resolver = ArtworkCacheResolver::new(paths.clone(), db.clone(), registry);

        // Create a file in a separate local artwork directory (outside artwork-cache)
        let local_art_dir = temp_dir("local_art");
        fs::create_dir_all(&local_art_dir).unwrap();
        let local_art_file = local_art_dir.join("library_cover.jpg");
        fs::write(&local_art_file, b"local artwork content").unwrap();

        // Create a local artwork entry pointing to the local file (not in artwork-cache)
        let local_path = local_art_file.to_string_lossy().to_string();
        let local_hash = content_hash(b"local art");
        insert_blob(
            &db,
            &NewArtworkBlob {
                content_hash: &local_hash,
                content_size: 100,
                mime_type: Some("image/jpeg"),
                file_path: &local_path,
            },
        )
        .unwrap();

        // Insert entry directly with SQL
        db.with(|conn| {
            conn.execute(
                "INSERT INTO artwork_entries (cache_key, provider, entity_type, entity_id, source_url, blob_id, entry_state, ref_count, pinned, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'ready', 0, 0, ?7, ?7)",
                rusqlite::params![
                    "artwork:local:track:local1",
                    "local",
                    "track",
                    "local1",
                    Some("https://example.com/art.jpg"),
                    &local_hash,
                    now_unix(),
                ],
            )?;
            Ok(())
        })
        .unwrap();

        // Resolve - the path is outside artwork-cache root, so it should be rejected
        let result = resolver.resolve(
            "artwork:local:track:local1",
            "local",
            Some("https://example.com/fallback.jpg"),
        );

        match result.artwork {
            ResolvedArtwork::Remote { url } => {
                assert_eq!(url, "https://example.com/fallback.jpg");
            }
            other => panic!("expected Remote, got {:?}", other),
        }

        // Local artwork file is untouched
        assert!(local_art_file.exists());
        assert_eq!(
            fs::read_to_string(&local_art_file).unwrap(),
            "local artwork content"
        );
    }

    // ===========================================================================
    // Phase K: Artwork Cache Invalidation (Phase 5.4.7.6.1)
    // ===========================================================================

    #[test]
    fn invalidate_entry_basic() {
        let db = v8_db();
        let hash = content_hash(b"invalidate basic blob");
        insert_blob(
            &db,
            &NewArtworkBlob {
                content_hash: &hash,
                content_size: 100,
                mime_type: Some("image/png"),
                file_path: &blob_path(&hash, "blobs"),
            },
        )
        .unwrap();
        create_entry(
            &db,
            &NewArtworkEntry {
                cache_key: "artwork:youtubemusic:track:inv1",
                provider: "youtubemusic",
                entity_type: "track",
                entity_id: "inv1",
                source_url: Some("https://example.com/art.jpg"),
                entry_state: ArtworkCacheState::Partial,
            },
        )
        .unwrap();
        link_entry_to_blob(&db, "artwork:youtubemusic:track:inv1", &hash).unwrap();

        let root = temp_dir("inv_basic");
        let paths = resolve_paths(&root);
        fs::create_dir_all(&paths.blobs).unwrap();
        let shard = &hash[..2];
        let file_path = paths.blobs.join(shard).join(format!("{hash}-100.png"));
        fs::create_dir_all(file_path.parent().unwrap()).unwrap();
        fs::write(&file_path, b"x").unwrap();
        db.with(|conn| {
            conn.execute(
                "UPDATE artwork_blobs SET file_path = ?1 WHERE content_hash = ?2",
                rusqlite::params![file_path.to_string_lossy(), &hash],
            )?;
            Ok(())
        })
        .unwrap();

        let registry = ArtworkActiveUseRegistry::new();
        let result = invalidate_entry(&db, &paths, &registry, "artwork:youtubemusic:track:inv1");
        assert!(result.is_ok());
        assert_eq!(result.unwrap(), InvalidationOutcome::Removed { bytes: 100 });

        // Entry is now failed/unlinked.
        let entry = get_entry_by_key(&db, "artwork:youtubemusic:track:inv1")
            .unwrap()
            .unwrap();
        assert_eq!(entry.entry_state, ArtworkCacheState::Failed);
        assert_eq!(entry.blob_id, None);

        // Blob and file are gone.
        assert!(get_blob_by_hash(&db, &hash).unwrap().is_none());
        assert!(!file_path.exists());
    }

    #[test]
    fn invalidate_entry_missing_entry_protected() {
        let db = v8_db();
        let paths = resolve_paths(&temp_dir("inv_missing"));
        fs::create_dir_all(&paths.blobs).unwrap();
        let registry = ArtworkActiveUseRegistry::new();

        let result = invalidate_entry(
            &db,
            &paths,
            &registry,
            "artwork:youtubemusic:track:nonexistent",
        );
        assert!(result.is_ok());
        assert_eq!(result.unwrap(), InvalidationOutcome::Protected);
    }

    #[test]
    fn invalidate_entry_pinned_protected() {
        let db = v8_db();
        let hash = content_hash(b"pinned blob");
        insert_blob(
            &db,
            &NewArtworkBlob {
                content_hash: &hash,
                content_size: 500,
                mime_type: Some("image/png"),
                file_path: &blob_path(&hash, "blobs"),
            },
        )
        .unwrap();
        create_entry(
            &db,
            &NewArtworkEntry {
                cache_key: "artwork:youtubemusic:track:pinned_inv",
                provider: "youtubemusic",
                entity_type: "track",
                entity_id: "pinned_inv",
                source_url: Some("https://example.com/art.jpg"),
                entry_state: ArtworkCacheState::Partial,
            },
        )
        .unwrap();
        link_entry_to_blob(&db, "artwork:youtubemusic:track:pinned_inv", &hash).unwrap();
        db.with(|conn| {
            conn.execute(
                "UPDATE artwork_entries SET pinned = 1 WHERE cache_key = ?1",
                ["artwork:youtubemusic:track:pinned_inv"],
            )?;
            Ok(())
        })
        .unwrap();

        let root = temp_dir("inv_pinned");
        let paths = resolve_paths(&root);
        fs::create_dir_all(&paths.blobs).unwrap();
        let shard = &hash[..2];
        let file_path = paths.blobs.join(shard).join(format!("{hash}-500.png"));
        fs::create_dir_all(file_path.parent().unwrap()).unwrap();
        fs::write(&file_path, b"x").unwrap();
        db.with(|conn| {
            conn.execute(
                "UPDATE artwork_blobs SET file_path = ?1 WHERE content_hash = ?2",
                rusqlite::params![file_path.to_string_lossy(), &hash],
            )?;
            Ok(())
        })
        .unwrap();

        let registry = ArtworkActiveUseRegistry::new();
        let result = invalidate_entry(
            &db,
            &paths,
            &registry,
            "artwork:youtubemusic:track:pinned_inv",
        );
        assert!(result.is_ok());
        assert_eq!(result.unwrap(), InvalidationOutcome::Protected);

        // Entry unchanged.
        let entry = get_entry_by_key(&db, "artwork:youtubemusic:track:pinned_inv")
            .unwrap()
            .unwrap();
        assert_eq!(entry.entry_state, ArtworkCacheState::Ready);
        assert_eq!(entry.blob_id, Some(hash.clone()));
        assert!(get_blob_by_hash(&db, &hash).unwrap().is_some());
        assert!(file_path.exists());
    }

    #[test]
    fn invalidate_entry_refcount_protected() {
        let db = v8_db();
        let hash = content_hash(b"refcount blob");
        insert_blob(
            &db,
            &NewArtworkBlob {
                content_hash: &hash,
                content_size: 500,
                mime_type: Some("image/png"),
                file_path: &blob_path(&hash, "blobs"),
            },
        )
        .unwrap();
        create_entry(
            &db,
            &NewArtworkEntry {
                cache_key: "artwork:youtubemusic:track:rc_inv",
                provider: "youtubemusic",
                entity_type: "track",
                entity_id: "rc_inv",
                source_url: Some("https://example.com/art.jpg"),
                entry_state: ArtworkCacheState::Partial,
            },
        )
        .unwrap();
        link_entry_to_blob(&db, "artwork:youtubemusic:track:rc_inv", &hash).unwrap();
        acquire_entry_ref(&db, "artwork:youtubemusic:track:rc_inv").unwrap();

        let root = temp_dir("inv_refcount");
        let paths = resolve_paths(&root);
        fs::create_dir_all(&paths.blobs).unwrap();
        let shard = &hash[..2];
        let file_path = paths.blobs.join(shard).join(format!("{hash}-500.png"));
        fs::create_dir_all(file_path.parent().unwrap()).unwrap();
        fs::write(&file_path, b"x").unwrap();
        db.with(|conn| {
            conn.execute(
                "UPDATE artwork_blobs SET file_path = ?1 WHERE content_hash = ?2",
                rusqlite::params![file_path.to_string_lossy(), &hash],
            )?;
            Ok(())
        })
        .unwrap();

        let registry = ArtworkActiveUseRegistry::new();
        let result = invalidate_entry(&db, &paths, &registry, "artwork:youtubemusic:track:rc_inv");
        assert!(result.is_ok());
        assert_eq!(result.unwrap(), InvalidationOutcome::Protected);

        // Entry unchanged.
        let entry = get_entry_by_key(&db, "artwork:youtubemusic:track:rc_inv")
            .unwrap()
            .unwrap();
        assert_eq!(entry.entry_state, ArtworkCacheState::Ready);
        assert_eq!(entry.blob_id, Some(hash.clone()));
        assert!(get_blob_by_hash(&db, &hash).unwrap().is_some());
        assert!(file_path.exists());
    }

    #[test]
    fn invalidate_entry_active_use_protected() {
        let db = v8_db();
        let hash = content_hash(b"active use blob");
        insert_blob(
            &db,
            &NewArtworkBlob {
                content_hash: &hash,
                content_size: 100,
                mime_type: Some("image/png"),
                file_path: &blob_path(&hash, "blobs"),
            },
        )
        .unwrap();
        create_entry(
            &db,
            &NewArtworkEntry {
                cache_key: "artwork:youtubemusic:track:active_inv",
                provider: "youtubemusic",
                entity_type: "track",
                entity_id: "active_inv",
                source_url: Some("https://example.com/art.jpg"),
                entry_state: ArtworkCacheState::Partial,
            },
        )
        .unwrap();
        link_entry_to_blob(&db, "artwork:youtubemusic:track:active_inv", &hash).unwrap();

        let root = temp_dir("inv_active");
        let paths = resolve_paths(&root);
        fs::create_dir_all(&paths.blobs).unwrap();
        let shard = &hash[..2];
        let file_path = paths.blobs.join(shard).join(format!("{hash}-100.png"));
        fs::create_dir_all(file_path.parent().unwrap()).unwrap();
        fs::write(&file_path, b"x").unwrap();
        db.with(|conn| {
            conn.execute(
                "UPDATE artwork_blobs SET file_path = ?1 WHERE content_hash = ?2",
                rusqlite::params![file_path.to_string_lossy(), &hash],
            )?;
            Ok(())
        })
        .unwrap();

        let registry = ArtworkActiveUseRegistry::new();
        let _guard = registry.acquire(&hash).unwrap();

        let result = invalidate_entry(
            &db,
            &paths,
            &registry,
            "artwork:youtubemusic:track:active_inv",
        );
        assert!(result.is_ok());
        assert_eq!(result.unwrap(), InvalidationOutcome::Protected);

        // Entry unchanged.
        let entry = get_entry_by_key(&db, "artwork:youtubemusic:track:active_inv")
            .unwrap()
            .unwrap();
        assert_eq!(entry.entry_state, ArtworkCacheState::Ready);
        assert_eq!(entry.blob_id, Some(hash.clone()));
        assert!(get_blob_by_hash(&db, &hash).unwrap().is_some());
        assert!(file_path.exists());
    }

    #[test]
    fn invalidate_entry_shared_blob_preserved() {
        let db = v8_db();
        let hash = content_hash(b"shared blob");
        insert_blob(
            &db,
            &NewArtworkBlob {
                content_hash: &hash,
                content_size: 200,
                mime_type: Some("image/webp"),
                file_path: &blob_path(&hash, "blobs"),
            },
        )
        .unwrap();
        // Two entries reference the same blob.
        for key in [
            "artwork:youtubemusic:track:shared1",
            "artwork:youtubemusic:track:shared2",
        ] {
            create_entry(
                &db,
                &NewArtworkEntry {
                    cache_key: key,
                    provider: "youtubemusic",
                    entity_type: "track",
                    entity_id: key.split(':').last().unwrap(),
                    source_url: Some("https://example.com/art.jpg"),
                    entry_state: ArtworkCacheState::Partial,
                },
            )
            .unwrap();
            link_entry_to_blob(&db, key, &hash).unwrap();
        }

        let root = temp_dir("inv_shared");
        let paths = resolve_paths(&root);
        fs::create_dir_all(&paths.blobs).unwrap();
        let shard = &hash[..2];
        let file_path = paths.blobs.join(shard).join(format!("{hash}-200.webp"));
        fs::create_dir_all(file_path.parent().unwrap()).unwrap();
        fs::write(&file_path, b"x").unwrap();
        db.with(|conn| {
            conn.execute(
                "UPDATE artwork_blobs SET file_path = ?1 WHERE content_hash = ?2",
                rusqlite::params![file_path.to_string_lossy(), &hash],
            )?;
            Ok(())
        })
        .unwrap();

        let registry = ArtworkActiveUseRegistry::new();
        let result = invalidate_entry(&db, &paths, &registry, "artwork:youtubemusic:track:shared1");
        assert!(result.is_ok());
        // Unlinking one entry from a shared blob frees no bytes.
        assert_eq!(result.unwrap(), InvalidationOutcome::Removed { bytes: 0 });

        // First entry is now failed/unlinked.
        let entry1 = get_entry_by_key(&db, "artwork:youtubemusic:track:shared1")
            .unwrap()
            .unwrap();
        assert_eq!(entry1.entry_state, ArtworkCacheState::Failed);
        assert_eq!(entry1.blob_id, None);

        // Second entry still references the blob.
        let entry2 = get_entry_by_key(&db, "artwork:youtubemusic:track:shared2")
            .unwrap()
            .unwrap();
        assert_eq!(entry2.entry_state, ArtworkCacheState::Ready);
        assert_eq!(entry2.blob_id, Some(hash.clone()));

        // Blob and file still exist.
        assert!(get_blob_by_hash(&db, &hash).unwrap().is_some());
        assert!(file_path.exists());
    }

    #[test]
    fn invalidate_entry_tombstone_recovery() {
        let db = v8_db();
        let hash = content_hash(b"tombstone blob");
        insert_blob(
            &db,
            &NewArtworkBlob {
                content_hash: &hash,
                content_size: 300,
                mime_type: Some("image/jpg"),
                file_path: &blob_path(&hash, "blobs"),
            },
        )
        .unwrap();
        create_entry(
            &db,
            &NewArtworkEntry {
                cache_key: "artwork:youtubemusic:track:tombstone1",
                provider: "youtubemusic",
                entity_type: "track",
                entity_id: "tombstone1",
                source_url: Some("https://example.com/art.jpg"),
                entry_state: ArtworkCacheState::Partial,
            },
        )
        .unwrap();
        link_entry_to_blob(&db, "artwork:youtubemusic:track:tombstone1", &hash).unwrap();

        let root = temp_dir("inv_tombstone");
        let paths = resolve_paths(&root);
        fs::create_dir_all(&paths.blobs).unwrap();
        let shard = &hash[..2];
        let file_path = paths.blobs.join(shard).join(format!("{hash}-300.jpg"));
        fs::create_dir_all(file_path.parent().unwrap()).unwrap();
        fs::write(&file_path, b"x").unwrap();
        db.with(|conn| {
            conn.execute(
                "UPDATE artwork_blobs SET file_path = ?1 WHERE content_hash = ?2",
                rusqlite::params![file_path.to_string_lossy(), &hash],
            )?;
            Ok(())
        })
        .unwrap();

        let registry = ArtworkActiveUseRegistry::new();
        let result = invalidate_entry(
            &db,
            &paths,
            &registry,
            "artwork:youtubemusic:track:tombstone1",
        );
        assert!(result.is_ok());
        assert_eq!(result.unwrap(), InvalidationOutcome::Removed { bytes: 300 });

        // Blob row deleted.
        assert!(get_blob_by_hash(&db, &hash).unwrap().is_none());

        // File removed.
        assert!(!file_path.exists());

        // Reconciliation is idempotent and does not error on missing tombstone.
        let report = reconcile_on_startup(&db, &paths, &registry).unwrap();
        assert_eq!(report.deleting_recovered, 0);
        assert_eq!(report.ready_missing_or_corrupt, 0);
        assert_eq!(report.orphan_files_logged, 0);
    }

    #[test]
    fn invalidate_entry_nonexistent_blob_protected() {
        let db = v8_db();
        // Entry exists but has no usable blob (entry_state = 'partial', blob_id = NULL).
        create_entry(
            &db,
            &NewArtworkEntry {
                cache_key: "artwork:youtubemusic:track:nonexistent_blob",
                provider: "youtubemusic",
                entity_type: "track",
                entity_id: "nonexistent_blob",
                source_url: Some("https://example.com/art.jpg"),
                entry_state: ArtworkCacheState::Partial,
            },
        )
        .unwrap();

        let root = temp_dir("inv_nonexistent_blob");
        let paths = resolve_paths(&root);
        fs::create_dir_all(&paths.blobs).unwrap();
        let registry = ArtworkActiveUseRegistry::new();

        let result = invalidate_entry(
            &db,
            &paths,
            &registry,
            "artwork:youtubemusic:track:nonexistent_blob",
        );
        assert!(result.is_ok());
        assert_eq!(result.unwrap(), InvalidationOutcome::Protected);
    }

    // ===========================================================================
    // Phase L: Provider, Entity, and URL Artwork Invalidation (Phase 5.4.7.6.2)
    // ===========================================================================

    #[test]
    fn invalidate_by_provider_multiple_entries() {
        let db = v8_db();
        let hash1 = content_hash(b"provider blob 1");
        let hash2 = content_hash(b"provider blob 2");
        let hash3 = content_hash(b"other provider blob");

        // Insert three blobs.
        for (hash, size, mime) in [
            (hash1.clone(), 100, "image/png"),
            (hash2.clone(), 200, "image/jpg"),
            (hash3.clone(), 300, "image/webp"),
        ] {
            insert_blob(
                &db,
                &NewArtworkBlob {
                    content_hash: &hash,
                    content_size: size,
                    mime_type: Some(mime),
                    file_path: &blob_path(&hash, "blobs"),
                },
            )
            .unwrap();
        }

        // Two entries for youtubemusic, one entry for soundcloud.
        for (key, provider, entity_type, entity_id, hash) in [
            (
                "artwork:youtubemusic:track:p1",
                "youtubemusic",
                "track",
                "p1",
                hash1.clone(),
            ),
            (
                "artwork:youtubemusic:album:a1",
                "youtubemusic",
                "album",
                "a1",
                hash2.clone(),
            ),
            (
                "artwork:soundcloud:track:s1",
                "soundcloud",
                "track",
                "s1",
                hash3.clone(),
            ),
        ] {
            create_entry(
                &db,
                &NewArtworkEntry {
                    cache_key: key,
                    provider,
                    entity_type,
                    entity_id,
                    source_url: Some("https://example.com/art.jpg"),
                    entry_state: ArtworkCacheState::Partial,
                },
            )
            .unwrap();
            link_entry_to_blob(&db, key, &hash).unwrap();
        }

        let root = temp_dir("inv_provider_multi");
        let paths = resolve_paths(&root);
        fs::create_dir_all(&paths.blobs).unwrap();
        for (hash, size, mime) in [
            (hash1.clone(), 100, "image/png"),
            (hash2.clone(), 200, "image/jpg"),
            (hash3.clone(), 300, "image/webp"),
        ] {
            let shard = &hash[..2];
            let file_path = paths
                .blobs
                .join(shard)
                .join(format!("{hash}-{size}.{}", mime.split('/').last().unwrap()));
            fs::create_dir_all(file_path.parent().unwrap()).unwrap();
            fs::write(&file_path, b"x").unwrap();
            db.with(|conn| {
                conn.execute(
                    "UPDATE artwork_blobs SET file_path = ?1 WHERE content_hash = ?2",
                    rusqlite::params![file_path.to_string_lossy(), &hash],
                )?;
                Ok(())
            })
            .unwrap();
        }

        let registry = ArtworkActiveUseRegistry::new();
        let summary = invalidate_by_provider(&db, &paths, &registry, "youtubemusic").unwrap();
        assert_eq!(summary.entries_invalidated, 2);
        assert_eq!(summary.entries_protected, 0);
        assert_eq!(summary.entries_failed, 0);
        assert_eq!(summary.bytes_freed, 300);

        // Both youtubemusic entries are now failed/unlinked.
        for key in [
            "artwork:youtubemusic:track:p1",
            "artwork:youtubemusic:album:a1",
        ] {
            let entry = get_entry_by_key(&db, key).unwrap().unwrap();
            assert_eq!(entry.entry_state, ArtworkCacheState::Failed);
            assert_eq!(entry.blob_id, None);
        }

        // Both youtubemusic blobs are gone.
        assert!(get_blob_by_hash(&db, &hash1).unwrap().is_none());
        assert!(get_blob_by_hash(&db, &hash2).unwrap().is_none());

        // soundcloud entry and blob are preserved.
        let entry = get_entry_by_key(&db, "artwork:soundcloud:track:s1")
            .unwrap()
            .unwrap();
        assert_eq!(entry.entry_state, ArtworkCacheState::Ready);
        assert_eq!(entry.blob_id, Some(hash3.clone()));
        assert!(get_blob_by_hash(&db, &hash3).unwrap().is_some());
    }

    #[test]
    fn invalidate_by_entity_matching() {
        let db = v8_db();
        let hash = content_hash(b"entity blob");
        insert_blob(
            &db,
            &NewArtworkBlob {
                content_hash: &hash,
                content_size: 150,
                mime_type: Some("image/png"),
                file_path: &blob_path(&hash, "blobs"),
            },
        )
        .unwrap();
        create_entry(
            &db,
            &NewArtworkEntry {
                cache_key: "artwork:youtubemusic:track:e1",
                provider: "youtubemusic",
                entity_type: "track",
                entity_id: "e1",
                source_url: Some("https://example.com/art.jpg"),
                entry_state: ArtworkCacheState::Partial,
            },
        )
        .unwrap();
        link_entry_to_blob(&db, "artwork:youtubemusic:track:e1", &hash).unwrap();

        let root = temp_dir("inv_entity");
        let paths = resolve_paths(&root);
        fs::create_dir_all(&paths.blobs).unwrap();
        let shard = &hash[..2];
        let file_path = paths.blobs.join(shard).join(format!("{hash}-150.png"));
        fs::create_dir_all(file_path.parent().unwrap()).unwrap();
        fs::write(&file_path, b"x").unwrap();
        db.with(|conn| {
            conn.execute(
                "UPDATE artwork_blobs SET file_path = ?1 WHERE content_hash = ?2",
                rusqlite::params![file_path.to_string_lossy(), &hash],
            )?;
            Ok(())
        })
        .unwrap();

        let registry = ArtworkActiveUseRegistry::new();
        let result = invalidate_by_entity(&db, &paths, &registry, "youtubemusic", "track", "e1");
        assert!(result.is_ok());
        assert_eq!(result.unwrap(), InvalidationOutcome::Removed { bytes: 150 });

        // Entry is now failed/unlinked.
        let entry = get_entry_by_key(&db, "artwork:youtubemusic:track:e1")
            .unwrap()
            .unwrap();
        assert_eq!(entry.entry_state, ArtworkCacheState::Failed);
        assert_eq!(entry.blob_id, None);

        // Blob is gone.
        assert!(get_blob_by_hash(&db, &hash).unwrap().is_none());
    }

    #[test]
    fn invalidate_by_entity_missing_entity_protected() {
        let db = v8_db();
        let paths = resolve_paths(&temp_dir("inv_entity_missing"));
        fs::create_dir_all(&paths.blobs).unwrap();
        let registry = ArtworkActiveUseRegistry::new();

        let result = invalidate_by_entity(
            &db,
            &paths,
            &registry,
            "youtubemusic",
            "track",
            "nonexistent",
        );
        assert!(result.is_ok());
        assert_eq!(result.unwrap(), InvalidationOutcome::Protected);
    }

    #[test]
    fn invalidate_by_provider_preserves_other_providers() {
        let db = v8_db();
        let hash_sc = content_hash(b"soundcloud blob");
        let hash_ytm = content_hash(b"youtubemusic blob");

        insert_blob(
            &db,
            &NewArtworkBlob {
                content_hash: &hash_sc,
                content_size: 100,
                mime_type: Some("image/png"),
                file_path: &blob_path(&hash_sc, "blobs"),
            },
        )
        .unwrap();
        insert_blob(
            &db,
            &NewArtworkBlob {
                content_hash: &hash_ytm,
                content_size: 200,
                mime_type: Some("image/jpg"),
                file_path: &blob_path(&hash_ytm, "blobs"),
            },
        )
        .unwrap();

        create_entry(
            &db,
            &NewArtworkEntry {
                cache_key: "artwork:soundcloud:track:s1",
                provider: "soundcloud",
                entity_type: "track",
                entity_id: "s1",
                source_url: Some("https://example.com/sc.jpg"),
                entry_state: ArtworkCacheState::Partial,
            },
        )
        .unwrap();
        link_entry_to_blob(&db, "artwork:soundcloud:track:s1", &hash_sc).unwrap();
        create_entry(
            &db,
            &NewArtworkEntry {
                cache_key: "artwork:youtubemusic:track:y1",
                provider: "youtubemusic",
                entity_type: "track",
                entity_id: "y1",
                source_url: Some("https://example.com/yt.jpg"),
                entry_state: ArtworkCacheState::Partial,
            },
        )
        .unwrap();
        link_entry_to_blob(&db, "artwork:youtubemusic:track:y1", &hash_ytm).unwrap();

        let root = temp_dir("inv_provider_preserve");
        let paths = resolve_paths(&root);
        fs::create_dir_all(&paths.blobs).unwrap();
        for (hash, size, mime) in [
            (hash_sc.clone(), 100, "image/png"),
            (hash_ytm.clone(), 200, "image/jpg"),
        ] {
            let shard = &hash[..2];
            let file_path = paths
                .blobs
                .join(shard)
                .join(format!("{hash}-{size}.{}", mime.split('/').last().unwrap()));
            fs::create_dir_all(file_path.parent().unwrap()).unwrap();
            fs::write(&file_path, b"x").unwrap();
            db.with(|conn| {
                conn.execute(
                    "UPDATE artwork_blobs SET file_path = ?1 WHERE content_hash = ?2",
                    rusqlite::params![file_path.to_string_lossy(), &hash],
                )?;
                Ok(())
            })
            .unwrap();
        }

        let registry = ArtworkActiveUseRegistry::new();
        let summary = invalidate_by_provider(&db, &paths, &registry, "youtubemusic").unwrap();
        assert_eq!(summary.entries_invalidated, 1);
        assert_eq!(summary.entries_protected, 0);
        assert_eq!(summary.entries_failed, 0);
        assert_eq!(summary.bytes_freed, 200);

        // youtubemusic entry is failed/unlinked, blob gone.
        let entry_ytm = get_entry_by_key(&db, "artwork:youtubemusic:track:y1")
            .unwrap()
            .unwrap();
        assert_eq!(entry_ytm.entry_state, ArtworkCacheState::Failed);
        assert_eq!(entry_ytm.blob_id, None);
        assert!(get_blob_by_hash(&db, &hash_ytm).unwrap().is_none());

        // soundcloud entry preserved.
        let entry_sc = get_entry_by_key(&db, "artwork:soundcloud:track:s1")
            .unwrap()
            .unwrap();
        assert_eq!(entry_sc.entry_state, ArtworkCacheState::Ready);
        assert_eq!(entry_sc.blob_id, Some(hash_sc.clone()));
        assert!(get_blob_by_hash(&db, &hash_sc).unwrap().is_some());
    }

    #[test]
    fn invalidate_by_url_matching() {
        let db = v8_db();
        let hash1 = content_hash(b"url blob 1");
        let hash2 = content_hash(b"url blob 2");

        insert_blob(
            &db,
            &NewArtworkBlob {
                content_hash: &hash1,
                content_size: 100,
                mime_type: Some("image/png"),
                file_path: &blob_path(&hash1, "blobs"),
            },
        )
        .unwrap();
        insert_blob(
            &db,
            &NewArtworkBlob {
                content_hash: &hash2,
                content_size: 200,
                mime_type: Some("image/jpg"),
                file_path: &blob_path(&hash2, "blobs"),
            },
        )
        .unwrap();

        // Two entries with the same URL, one with a different URL.
        for (key, provider, entity_type, entity_id, hash, url) in [
            (
                "artwork:youtubemusic:track:u1",
                "youtubemusic",
                "track",
                "u1",
                hash1.clone(),
                "https://example.com/same.jpg",
            ),
            (
                "artwork:youtubemusic:track:u2",
                "youtubemusic",
                "track",
                "u2",
                hash2.clone(),
                "https://example.com/same.jpg",
            ),
            (
                "artwork:youtubemusic:track:u3",
                "youtubemusic",
                "track",
                "u3",
                hash1.clone(),
                "https://example.com/other.jpg",
            ),
        ] {
            create_entry(
                &db,
                &NewArtworkEntry {
                    cache_key: key,
                    provider,
                    entity_type,
                    entity_id,
                    source_url: Some(url),
                    entry_state: ArtworkCacheState::Partial,
                },
            )
            .unwrap();
            link_entry_to_blob(&db, key, &hash).unwrap();
        }

        let root = temp_dir("inv_url_match");
        let paths = resolve_paths(&root);
        fs::create_dir_all(&paths.blobs).unwrap();
        for (hash, size, mime) in [
            (hash1.clone(), 100, "image/png"),
            (hash2.clone(), 200, "image/jpg"),
        ] {
            let shard = &hash[..2];
            let file_path = paths
                .blobs
                .join(shard)
                .join(format!("{hash}-{size}.{}", mime.split('/').last().unwrap()));
            fs::create_dir_all(file_path.parent().unwrap()).unwrap();
            fs::write(&file_path, b"x").unwrap();
            db.with(|conn| {
                conn.execute(
                    "UPDATE artwork_blobs SET file_path = ?1 WHERE content_hash = ?2",
                    rusqlite::params![file_path.to_string_lossy(), &hash],
                )?;
                Ok(())
            })
            .unwrap();
        }

        let registry = ArtworkActiveUseRegistry::new();
        let summary =
            invalidate_by_url(&db, &paths, &registry, "https://example.com/same.jpg").unwrap();
        assert_eq!(summary.entries_invalidated, 2);
        assert_eq!(summary.entries_protected, 0);
        assert_eq!(summary.entries_failed, 0);
        assert_eq!(summary.bytes_freed, 200);

        // Both u1 and u2 entries are now failed/unlinked.
        for key in [
            "artwork:youtubemusic:track:u1",
            "artwork:youtubemusic:track:u2",
        ] {
            let entry = get_entry_by_key(&db, key).unwrap().unwrap();
            assert_eq!(entry.entry_state, ArtworkCacheState::Failed);
            assert_eq!(entry.blob_id, None);
        }

        // hash2 blob (only referenced by u2) is gone.
        assert!(get_blob_by_hash(&db, &hash2).unwrap().is_none());

        // hash1 blob is still referenced by u3, so it's preserved.
        assert!(get_blob_by_hash(&db, &hash1).unwrap().is_some());

        // u3 entry (different URL) is preserved.
        let entry_u3 = get_entry_by_key(&db, "artwork:youtubemusic:track:u3")
            .unwrap()
            .unwrap();
        assert_eq!(entry_u3.entry_state, ArtworkCacheState::Ready);
        assert_eq!(entry_u3.blob_id, Some(hash1.clone()));
    }

    #[test]
    fn invalidate_by_provider_empty_matches_zero_counts() {
        let db = v8_db();
        let paths = resolve_paths(&temp_dir("inv_provider_empty"));
        fs::create_dir_all(&paths.blobs).unwrap();
        let registry = ArtworkActiveUseRegistry::new();

        let summary =
            invalidate_by_provider(&db, &paths, &registry, "nonexistent_provider").unwrap();
        assert_eq!(summary.entries_invalidated, 0);
        assert_eq!(summary.entries_protected, 0);
        assert_eq!(summary.entries_failed, 0);
        assert_eq!(summary.bytes_freed, 0);
    }

    #[test]
    fn invalidate_by_url_empty_matches_zero_counts() {
        let db = v8_db();
        let paths = resolve_paths(&temp_dir("inv_url_empty"));
        fs::create_dir_all(&paths.blobs).unwrap();
        let registry = ArtworkActiveUseRegistry::new();

        let summary = invalidate_by_url(
            &db,
            &paths,
            &registry,
            "https://example.com/nonexistent.jpg",
        )
        .unwrap();
        assert_eq!(summary.entries_invalidated, 0);
        assert_eq!(summary.entries_protected, 0);
        assert_eq!(summary.entries_failed, 0);
        assert_eq!(summary.bytes_freed, 0);
    }

    #[test]
    fn invalidate_by_provider_skips_protected_entries() {
        let db = v8_db();
        let hash1 = content_hash(b"protected blob 1");
        let hash2 = content_hash(b"protected blob 2");

        insert_blob(
            &db,
            &NewArtworkBlob {
                content_hash: &hash1,
                content_size: 100,
                mime_type: Some("image/png"),
                file_path: &blob_path(&hash1, "blobs"),
            },
        )
        .unwrap();
        insert_blob(
            &db,
            &NewArtworkBlob {
                content_hash: &hash2,
                content_size: 200,
                mime_type: Some("image/png"),
                file_path: &blob_path(&hash2, "blobs"),
            },
        )
        .unwrap();

        // One pinned entry, one unprotected entry, both for youtubemusic.
        create_entry(
            &db,
            &NewArtworkEntry {
                cache_key: "artwork:youtubemusic:track:pinned_inv2",
                provider: "youtubemusic",
                entity_type: "track",
                entity_id: "pinned_inv2",
                source_url: Some("https://example.com/art.jpg"),
                entry_state: ArtworkCacheState::Partial,
            },
        )
        .unwrap();
        link_entry_to_blob(&db, "artwork:youtubemusic:track:pinned_inv2", &hash1).unwrap();
        db.with(|conn| {
            conn.execute(
                "UPDATE artwork_entries SET pinned = 1 WHERE cache_key = ?1",
                ["artwork:youtubemusic:track:pinned_inv2"],
            )?;
            Ok(())
        })
        .unwrap();

        create_entry(
            &db,
            &NewArtworkEntry {
                cache_key: "artwork:youtubemusic:track:unpinned_inv2",
                provider: "youtubemusic",
                entity_type: "track",
                entity_id: "unpinned_inv2",
                source_url: Some("https://example.com/art.jpg"),
                entry_state: ArtworkCacheState::Partial,
            },
        )
        .unwrap();
        link_entry_to_blob(&db, "artwork:youtubemusic:track:unpinned_inv2", &hash2).unwrap();

        let root = temp_dir("inv_provider_skip");
        let paths = resolve_paths(&root);
        fs::create_dir_all(&paths.blobs).unwrap();
        for (hash, size, mime) in [
            (hash1.clone(), 100, "image/png"),
            (hash2.clone(), 200, "image/png"),
        ] {
            let shard = &hash[..2];
            let file_path = paths
                .blobs
                .join(shard)
                .join(format!("{hash}-{size}.{}", mime.split('/').last().unwrap()));
            fs::create_dir_all(file_path.parent().unwrap()).unwrap();
            fs::write(&file_path, b"x").unwrap();
            db.with(|conn| {
                conn.execute(
                    "UPDATE artwork_blobs SET file_path = ?1 WHERE content_hash = ?2",
                    rusqlite::params![file_path.to_string_lossy(), &hash],
                )?;
                Ok(())
            })
            .unwrap();
        }

        let registry = ArtworkActiveUseRegistry::new();
        let summary = invalidate_by_provider(&db, &paths, &registry, "youtubemusic").unwrap();
        assert_eq!(summary.entries_invalidated, 1);
        assert_eq!(summary.entries_protected, 1);
        assert_eq!(summary.entries_failed, 0);
        assert_eq!(summary.bytes_freed, 200);

        // Pinned entry preserved.
        let entry_pinned = get_entry_by_key(&db, "artwork:youtubemusic:track:pinned_inv2")
            .unwrap()
            .unwrap();
        assert_eq!(entry_pinned.entry_state, ArtworkCacheState::Ready);
        assert_eq!(entry_pinned.blob_id, Some(hash1.clone()));
        assert!(get_blob_by_hash(&db, &hash1).unwrap().is_some());

        // Unpinned entry invalidated.
        let entry_unpinned = get_entry_by_key(&db, "artwork:youtubemusic:track:unpinned_inv2")
            .unwrap()
            .unwrap();
        assert_eq!(entry_unpinned.entry_state, ArtworkCacheState::Failed);
        assert_eq!(entry_unpinned.blob_id, None);
        assert!(get_blob_by_hash(&db, &hash2).unwrap().is_none());
    }

    #[test]
    fn invalidate_by_provider_skips_active_use_entries() {
        let db = v8_db();
        let hash1 = content_hash(b"active use blob 1");
        let hash2 = content_hash(b"active use blob 2");

        insert_blob(
            &db,
            &NewArtworkBlob {
                content_hash: &hash1,
                content_size: 100,
                mime_type: Some("image/png"),
                file_path: &blob_path(&hash1, "blobs"),
            },
        )
        .unwrap();
        insert_blob(
            &db,
            &NewArtworkBlob {
                content_hash: &hash2,
                content_size: 200,
                mime_type: Some("image/png"),
                file_path: &blob_path(&hash2, "blobs"),
            },
        )
        .unwrap();

        create_entry(
            &db,
            &NewArtworkEntry {
                cache_key: "artwork:youtubemusic:track:active_inv2",
                provider: "youtubemusic",
                entity_type: "track",
                entity_id: "active_inv2",
                source_url: Some("https://example.com/art.jpg"),
                entry_state: ArtworkCacheState::Partial,
            },
        )
        .unwrap();
        link_entry_to_blob(&db, "artwork:youtubemusic:track:active_inv2", &hash1).unwrap();
        create_entry(
            &db,
            &NewArtworkEntry {
                cache_key: "artwork:youtubemusic:track:unactive_inv2",
                provider: "youtubemusic",
                entity_type: "track",
                entity_id: "unactive_inv2",
                source_url: Some("https://example.com/art.jpg"),
                entry_state: ArtworkCacheState::Partial,
            },
        )
        .unwrap();
        link_entry_to_blob(&db, "artwork:youtubemusic:track:unactive_inv2", &hash2).unwrap();

        let root = temp_dir("inv_provider_active");
        let paths = resolve_paths(&root);
        fs::create_dir_all(&paths.blobs).unwrap();
        for (hash, size, mime) in [
            (hash1.clone(), 100, "image/png"),
            (hash2.clone(), 200, "image/png"),
        ] {
            let shard = &hash[..2];
            let file_path = paths
                .blobs
                .join(shard)
                .join(format!("{hash}-{size}.{}", mime.split('/').last().unwrap()));
            fs::create_dir_all(file_path.parent().unwrap()).unwrap();
            fs::write(&file_path, b"x").unwrap();
            db.with(|conn| {
                conn.execute(
                    "UPDATE artwork_blobs SET file_path = ?1 WHERE content_hash = ?2",
                    rusqlite::params![file_path.to_string_lossy(), &hash],
                )?;
                Ok(())
            })
            .unwrap();
        }

        let registry = ArtworkActiveUseRegistry::new();
        let _guard = registry.acquire(&hash1).unwrap();

        let summary = invalidate_by_provider(&db, &paths, &registry, "youtubemusic").unwrap();
        assert_eq!(summary.entries_invalidated, 1);
        assert_eq!(summary.entries_protected, 1);
        assert_eq!(summary.entries_failed, 0);
        assert_eq!(summary.bytes_freed, 200);

        // Active-use entry preserved.
        let entry_active = get_entry_by_key(&db, "artwork:youtubemusic:track:active_inv2")
            .unwrap()
            .unwrap();
        assert_eq!(entry_active.entry_state, ArtworkCacheState::Ready);
        assert_eq!(entry_active.blob_id, Some(hash1.clone()));
        assert!(get_blob_by_hash(&db, &hash1).unwrap().is_some());

        // Non-active entry invalidated.
        let entry_unactive = get_entry_by_key(&db, "artwork:youtubemusic:track:unactive_inv2")
            .unwrap()
            .unwrap();
        assert_eq!(entry_unactive.entry_state, ArtworkCacheState::Failed);
        assert_eq!(entry_unactive.blob_id, None);
        assert!(get_blob_by_hash(&db, &hash2).unwrap().is_none());
    }

    // ===========================================================================
    // Phase M: Resolver / Eviction Race Fix tests (Phase 5.4.10.4)
    // ===========================================================================

    #[test]
    fn resolver_exact_ref_count_after_successful_resolve() {
        let (db, paths, registry) = resolver_setup();
        let resolver = ArtworkCacheResolver::new(paths.clone(), db.clone(), registry.clone());

        let content = valid_png_bytes();
        let (hash, _file_path) = insert_ready_blob_with_file(&db, &paths, &content, "image/png");

        create_ready_entry(
            &db,
            "artwork:youtubemusic:track:ref1",
            "youtubemusic",
            "track",
            "ref1",
            &hash,
        );

        // Before resolve: no references.
        assert_eq!(registry.ref_count_for_test(&hash), 0);

        // Resolve: should acquire exactly 1 reference.
        let resolved = resolver.resolve(
            "artwork:youtubemusic:track:ref1",
            "youtubemusic",
            Some("https://example.com/art.jpg"),
        );
        assert!(matches!(resolved.artwork, ResolvedArtwork::Local { .. }));
        assert_eq!(registry.ref_count_for_test(&hash), 1);

        // Drop guard: reference released.
        drop(resolved);
        assert_eq!(registry.ref_count_for_test(&hash), 0);
    }

    #[test]
    fn resolver_releases_protection_on_validation_failure() {
        let (db, paths, registry) = resolver_setup();
        let resolver = ArtworkCacheResolver::new(paths.clone(), db.clone(), registry.clone());

        // Insert a blob row and entry, but write WRONG content to the file
        // so hash verification fails during resolution.
        let hash = content_hash(b"expected content");
        let shard = &hash[..2];
        let shard_dir = paths.blobs.join(shard);
        fs::create_dir_all(&shard_dir).unwrap();
        let file_path = shard_dir.join(format!("{hash}-100.png"));
        // Write different content than what the hash expects.
        fs::write(&file_path, b"wrong content that does not match hash").unwrap();

        insert_blob(
            &db,
            &NewArtworkBlob {
                content_hash: &hash,
                content_size: 100,
                mime_type: Some("image/png"),
                file_path: &file_path.to_string_lossy().to_string(),
            },
        )
        .unwrap();

        db.with(|conn| {
            conn.execute(
                "INSERT INTO artwork_entries (cache_key, provider, entity_type, entity_id, source_url, blob_id, entry_state, ref_count, pinned, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'ready', 0, 0, ?7, ?7)",
                rusqlite::params![
                    "artwork:youtubemusic:track:fail1",
                    "youtubemusic",
                    "track",
                    "fail1",
                    Some("https://example.com/art.jpg"),
                    &hash,
                    now_unix(),
                ],
            )?;
            Ok(())
        })
        .unwrap();

        // Before resolve: no references.
        assert_eq!(registry.ref_count_for_test(&hash), 0);

        // Resolve should fail validation (hash mismatch) and release any
        // protection it acquired.
        let resolved = resolver.resolve(
            "artwork:youtubemusic:track:fail1",
            "youtubemusic",
            Some("https://example.com/fallback.jpg"),
        );
        // Falls back to remote URL since hash verification failed.
        assert!(matches!(resolved.artwork, ResolvedArtwork::Remote { .. }));

        // No reference should be leaked.
        assert_eq!(registry.ref_count_for_test(&hash), 0);
    }

    #[test]
    fn resolver_lease_handoff_exact_ref_count() {
        let db = v8_db();
        let paths = resolve_paths(&temp_dir("lease_handoff_exact"));
        fs::create_dir_all(&paths.blobs).unwrap();
        let registry = ArtworkActiveUseRegistry::new();
        let resolver = ArtworkCacheResolver::new(paths.clone(), db.clone(), registry.clone());
        let lease_manager = ArtworkLeaseManager::new(registry.clone());

        let content = valid_png_bytes();
        let (hash, _file_path) = insert_ready_blob_with_file(&db, &paths, &content, "image/png");
        create_entry(
            &db,
            &NewArtworkEntry {
                cache_key: "artwork:youtubemusic:track:handoff",
                provider: "youtubemusic",
                entity_type: "track",
                entity_id: "handoff",
                source_url: Some("https://example.com/art.jpg"),
                entry_state: ArtworkCacheState::Partial,
            },
        )
        .unwrap();
        link_entry_to_blob(&db, "artwork:youtubemusic:track:handoff", &hash).unwrap();

        // Before: no references.
        assert_eq!(registry.ref_count_for_test(&hash), 0);

        // Resolve: +1 reference.
        let resolved = resolver.resolve(
            "artwork:youtubemusic:track:handoff",
            "youtubemusic",
            Some("https://example.com/art.jpg"),
        );
        assert!(matches!(resolved.artwork, ResolvedArtwork::Local { .. }));
        assert_eq!(registry.ref_count_for_test(&hash), 1);

        // Acquire lease: resolve() runs again inside acquire_lease -> +1 more = 2.
        let lease_result = lease_manager.acquire_lease(
            &db,
            &paths,
            "artwork:youtubemusic:track:handoff",
            "youtubemusic",
            Some("https://example.com/art.jpg"),
        );
        assert!(lease_result.is_ok());
        let lease_id = lease_result.unwrap().lease_id.unwrap();
        assert_eq!(registry.ref_count_for_test(&hash), 2);

        // Drop resolver's guard: -1 = 1 (lease holds the remaining reference).
        drop(resolved);
        assert_eq!(registry.ref_count_for_test(&hash), 1);

        // Release lease: -1 = 0.
        let release_result = lease_manager.release_lease(&lease_id).unwrap();
        assert!(release_result.released);
        assert_eq!(registry.ref_count_for_test(&hash), 0);
    }

    #[test]
    fn resolver_and_eviction_deterministic_protection() {
        let (db, paths, registry) = resolver_setup();
        let resolver = ArtworkCacheResolver::new(paths.clone(), db.clone(), registry.clone());

        let content = valid_png_bytes();
        let (hash, _file_path) = insert_ready_blob_with_file(&db, &paths, &content, "image/png");

        create_ready_entry(
            &db,
            "artwork:youtubemusic:track:race1",
            "youtubemusic",
            "track",
            "race1",
            &hash,
        );

        // Resolve first: acquires protection under eviction_gate -> inner.
        let resolved = resolver.resolve(
            "artwork:youtubemusic:track:race1",
            "youtubemusic",
            Some("https://example.com/art.jpg"),
        );
        assert!(matches!(resolved.artwork, ResolvedArtwork::Local { .. }));
        assert_eq!(registry.ref_count_for_test(&hash), 1);

        // Eviction should be blocked while resolve guard is held.
        // evict_entry holds eviction_gate + inner and checks is_active_locked.
        let result = evict_entry(&db, &paths, &registry, "artwork:youtubemusic:track:race1");
        assert_eq!(result.unwrap(), EvictionOutcome::Protected);
        assert!(get_blob_by_hash(&db, &hash).unwrap().is_some());

        // Drop guard: reference released.
        drop(resolved);
        assert_eq!(registry.ref_count_for_test(&hash), 0);

        // After guard release, eviction should succeed.
        let result = evict_entry(&db, &paths, &registry, "artwork:youtubemusic:track:race1");
        assert_eq!(
            result.unwrap(),
            EvictionOutcome::Removed {
                bytes: content.len() as u64
            }
        );
        assert!(get_blob_by_hash(&db, &hash).unwrap().is_none());
    }

    // ===========================================================================
    // Phase L: Artwork Lease Manager tests (Phase 5.4.8.2)
    // ===========================================================================

    #[test]
    fn lease_acquire_and_release() {
        let db = v8_db();
        let paths = resolve_paths(&temp_dir("lease_acquire_release"));
        fs::create_dir_all(&paths.blobs).unwrap();
        let registry = ArtworkActiveUseRegistry::new();
        let lease_manager = ArtworkLeaseManager::new(registry.clone());

        let content = valid_png_bytes();
        let (hash, _file_path) = insert_ready_blob_with_file(&db, &paths, &content, "image/png");
        create_entry(
            &db,
            &NewArtworkEntry {
                cache_key: "artwork:youtubemusic:track:lease1",
                provider: "youtubemusic",
                entity_type: "track",
                entity_id: "lease1",
                source_url: Some("https://example.com/art.jpg"),
                entry_state: ArtworkCacheState::Partial,
            },
        )
        .unwrap();
        link_entry_to_blob(&db, "artwork:youtubemusic:track:lease1", &hash).unwrap();

        let result = lease_manager.acquire_lease(
            &db,
            &paths,
            "artwork:youtubemusic:track:lease1",
            "youtubemusic",
            Some("https://example.com/art.jpg"),
        );
        assert!(result.is_ok());
        let lease_result = result.unwrap();
        assert!(matches!(lease_result.artwork.kind.as_str(), "Local"));
        assert!(lease_result.lease_id.is_some());
        let lease_id = lease_result.lease_id.unwrap();

        // Lease should make entry active
        assert!(registry.is_active(&hash));

        // Release the lease
        let release_result = lease_manager.release_lease(&lease_id).unwrap();
        assert!(release_result.released);

        // After release, entry should no longer be active
        assert!(!registry.is_active(&hash));
    }

    #[test]
    fn lease_duplicate_release_is_noop() {
        let db = v8_db();
        let paths = resolve_paths(&temp_dir("lease_duplicate_release"));
        fs::create_dir_all(&paths.blobs).unwrap();
        let registry = ArtworkActiveUseRegistry::new();
        let lease_manager = ArtworkLeaseManager::new(registry.clone());

        let content = valid_png_bytes();
        let (hash, _file_path) = insert_ready_blob_with_file(&db, &paths, &content, "image/png");
        create_entry(
            &db,
            &NewArtworkEntry {
                cache_key: "artwork:youtubemusic:track:lease_dup",
                provider: "youtubemusic",
                entity_type: "track",
                entity_id: "lease_dup",
                source_url: Some("https://example.com/art.jpg"),
                entry_state: ArtworkCacheState::Partial,
            },
        )
        .unwrap();
        link_entry_to_blob(&db, "artwork:youtubemusic:track:lease_dup", &hash).unwrap();

        let result = lease_manager.acquire_lease(
            &db,
            &paths,
            "artwork:youtubemusic:track:lease_dup",
            "youtubemusic",
            Some("https://example.com/art.jpg"),
        );
        assert!(result.is_ok());
        let lease_id = result.unwrap().lease_id.unwrap();

        // First release should succeed
        let result1 = lease_manager.release_lease(&lease_id).unwrap();
        assert!(result1.released);

        // Second release should be no-op
        let result2 = lease_manager.release_lease(&lease_id).unwrap();
        assert!(!result2.released);

        // Ref count should be 0 (not negative)
        assert!(!registry.is_active(&hash));
    }

    #[test]
    fn lease_invalid_lease_id() {
        let db = v8_db();
        let paths = resolve_paths(&temp_dir("lease_invalid_id"));
        fs::create_dir_all(&paths.blobs).unwrap();
        let registry = ArtworkActiveUseRegistry::new();
        let lease_manager = ArtworkLeaseManager::new(registry.clone());

        // Release with invalid UUID
        let result = lease_manager.release_lease("not-a-valid-uuid");
        assert!(result.is_err());

        // Heartbeat with invalid UUID
        let result = lease_manager.heartbeat_lease("not-a-valid-uuid");
        assert!(result.is_err());
    }

    #[test]
    fn lease_heartbeat_renewal() {
        let db = v8_db();
        let paths = resolve_paths(&temp_dir("lease_heartbeat"));
        fs::create_dir_all(&paths.blobs).unwrap();
        let registry = ArtworkActiveUseRegistry::new();
        let lease_manager = ArtworkLeaseManager::new(registry.clone());

        let content = valid_png_bytes();
        let (hash, _file_path) = insert_ready_blob_with_file(&db, &paths, &content, "image/png");
        create_entry(
            &db,
            &NewArtworkEntry {
                cache_key: "artwork:youtubemusic:track:heartbeat",
                provider: "youtubemusic",
                entity_type: "track",
                entity_id: "heartbeat",
                source_url: Some("https://example.com/art.jpg"),
                entry_state: ArtworkCacheState::Partial,
            },
        )
        .unwrap();
        link_entry_to_blob(&db, "artwork:youtubemusic:track:heartbeat", &hash).unwrap();

        let result = lease_manager.acquire_lease(
            &db,
            &paths,
            "artwork:youtubemusic:track:heartbeat",
            "youtubemusic",
            Some("https://example.com/art.jpg"),
        );
        assert!(result.is_ok());
        let lease_id = result.unwrap().lease_id.unwrap();

        // Heartbeat should succeed
        let result = lease_manager.heartbeat_lease(&lease_id).unwrap();
        assert!(result.ok);

        // Heartbeat with invalid lease ID should fail
        let result = lease_manager.heartbeat_lease("invalid-uuid");
        assert!(result.is_err());
    }

    #[test]
    fn lease_expired_after_ttl() {
        let db = v8_db();
        let paths = resolve_paths(&temp_dir("lease_expired"));
        fs::create_dir_all(&paths.blobs).unwrap();
        let registry = ArtworkActiveUseRegistry::new();
        let lease_manager = ArtworkLeaseManager::new(registry.clone());

        let content = valid_png_bytes();
        let (hash, _file_path) = insert_ready_blob_with_file(&db, &paths, &content, "image/png");
        create_entry(
            &db,
            &NewArtworkEntry {
                cache_key: "artwork:youtubemusic:track:expired",
                provider: "youtubemusic",
                entity_type: "track",
                entity_id: "expired",
                source_url: Some("https://example.com/art.jpg"),
                entry_state: ArtworkCacheState::Partial,
            },
        )
        .unwrap();
        link_entry_to_blob(&db, "artwork:youtubemusic:track:expired", &hash).unwrap();

        // Manually create an expired lease by directly inserting into the map
        // We access the internal lease map through the manager's expire_leases
        // after manually setting a stale heartbeat
        let lease_id = Uuid::new_v4();
        {
            let mut leases = lease_manager.leases.lock().unwrap();
            leases.insert(
                lease_id,
                LeaseEntry {
                    content_hash: hash.clone(),
                    last_heartbeat: Instant::now() - Duration::from_secs(LEASE_TTL_SECONDS + 1),
                },
            );
        }

        // The lease should be expired and cleaned up
        let expired = lease_manager.expire_leases().unwrap();
        assert_eq!(expired.len(), 1);
        assert_eq!(expired[0], lease_id.to_string());

        // The blob should no longer be active
        assert!(!registry.is_active(&hash));
    }

    #[test]
    fn lease_multiple_leases_same_blob() {
        let db = v8_db();
        let paths = resolve_paths(&temp_dir("lease_multiple"));
        fs::create_dir_all(&paths.blobs).unwrap();
        let registry = ArtworkActiveUseRegistry::new();
        let lease_manager = ArtworkLeaseManager::new(registry.clone());

        let content = valid_png_bytes();
        let (hash, _file_path) = insert_ready_blob_with_file(&db, &paths, &content, "image/png");
        create_entry(
            &db,
            &NewArtworkEntry {
                cache_key: "artwork:youtubemusic:track:multi1",
                provider: "youtubemusic",
                entity_type: "track",
                entity_id: "multi1",
                source_url: Some("https://example.com/art.jpg"),
                entry_state: ArtworkCacheState::Partial,
            },
        )
        .unwrap();
        link_entry_to_blob(&db, "artwork:youtubemusic:track:multi1", &hash).unwrap();
        create_entry(
            &db,
            &NewArtworkEntry {
                cache_key: "artwork:youtubemusic:track:multi2",
                provider: "youtubemusic",
                entity_type: "track",
                entity_id: "multi2",
                source_url: Some("https://example.com/art.jpg"),
                entry_state: ArtworkCacheState::Partial,
            },
        )
        .unwrap();
        link_entry_to_blob(&db, "artwork:youtubemusic:track:multi2", &hash).unwrap();

        let result1 = lease_manager.acquire_lease(
            &db,
            &paths,
            "artwork:youtubemusic:track:multi1",
            "youtubemusic",
            Some("https://example.com/art.jpg"),
        );
        assert!(result1.is_ok());
        let lease_id1 = result1.unwrap().lease_id.unwrap();

        let result2 = lease_manager.acquire_lease(
            &db,
            &paths,
            "artwork:youtubemusic:track:multi2",
            "youtubemusic",
            Some("https://example.com/art.jpg"),
        );
        assert!(result2.is_ok());
        let lease_id2 = result2.unwrap().lease_id.unwrap();

        // Blob should be active (2 references)
        assert!(registry.is_active(&hash));

        // Release one lease - blob should still be active
        let result = lease_manager.release_lease(&lease_id1).unwrap();
        assert!(result.released);
        assert!(registry.is_active(&hash));

        // Release second lease - blob should no longer be active
        let result = lease_manager.release_lease(&lease_id2).unwrap();
        assert!(result.released);
        assert!(!registry.is_active(&hash));
    }

    #[test]
    fn lease_eviction_blocked_by_active_lease() {
        let db = v8_db();
        let paths = resolve_paths(&temp_dir("lease_evict_block"));
        fs::create_dir_all(&paths.blobs).unwrap();
        let registry = ArtworkActiveUseRegistry::new();
        let lease_manager = ArtworkLeaseManager::new(registry.clone());

        let content = valid_png_bytes();
        let (hash, _file_path) = insert_ready_blob_with_file(&db, &paths, &content, "image/png");
        create_entry(
            &db,
            &NewArtworkEntry {
                cache_key: "artwork:youtubemusic:track:lease_evict",
                provider: "youtubemusic",
                entity_type: "track",
                entity_id: "lease_evict",
                source_url: Some("https://example.com/art.jpg"),
                entry_state: ArtworkCacheState::Partial,
            },
        )
        .unwrap();
        link_entry_to_blob(&db, "artwork:youtubemusic:track:lease_evict", &hash).unwrap();

        let result = lease_manager.acquire_lease(
            &db,
            &paths,
            "artwork:youtubemusic:track:lease_evict",
            "youtubemusic",
            Some("https://example.com/art.jpg"),
        );
        assert!(result.is_ok());

        // Eviction should be blocked while lease is active
        let result = evict_entry(
            &db,
            &paths,
            &registry,
            "artwork:youtubemusic:track:lease_evict",
        );
        assert!(result.is_ok());
        assert_eq!(result.unwrap(), EvictionOutcome::Protected);
        assert!(get_blob_by_hash(&db, &hash).unwrap().is_some());
    }

    #[test]
    fn lease_eviction_allowed_after_release() {
        let db = v8_db();
        let paths = resolve_paths(&temp_dir("lease_evict_release"));
        fs::create_dir_all(&paths.blobs).unwrap();
        let registry = ArtworkActiveUseRegistry::new();
        let lease_manager = ArtworkLeaseManager::new(registry.clone());

        let content = valid_png_bytes();
        let (hash, _file_path) = insert_ready_blob_with_file(&db, &paths, &content, "image/png");
        create_entry(
            &db,
            &NewArtworkEntry {
                cache_key: "artwork:youtubemusic:track:lease_evict2",
                provider: "youtubemusic",
                entity_type: "track",
                entity_id: "lease_evict2",
                source_url: Some("https://example.com/art.jpg"),
                entry_state: ArtworkCacheState::Partial,
            },
        )
        .unwrap();
        link_entry_to_blob(&db, "artwork:youtubemusic:track:lease_evict2", &hash).unwrap();

        let result = lease_manager.acquire_lease(
            &db,
            &paths,
            "artwork:youtubemusic:track:lease_evict2",
            "youtubemusic",
            Some("https://example.com/art.jpg"),
        );
        assert!(result.is_ok());
        let lease_id = result.unwrap().lease_id.unwrap();

        // Release the lease first
        let result = lease_manager.release_lease(&lease_id).unwrap();
        assert!(result.released);

        // Now eviction should succeed
        let result = evict_entry(
            &db,
            &paths,
            &registry,
            "artwork:youtubemusic:track:lease_evict2",
        );
        assert!(result.is_ok());
        assert_eq!(
            result.unwrap(),
            EvictionOutcome::Removed {
                bytes: content.len() as u64
            }
        );
        assert!(get_blob_by_hash(&db, &hash).unwrap().is_none());
    }

    #[test]
    fn lease_no_reference_count_underflow() {
        let db = v8_db();
        let paths = resolve_paths(&temp_dir("lease_no_underflow"));
        fs::create_dir_all(&paths.blobs).unwrap();
        let registry = ArtworkActiveUseRegistry::new();
        let lease_manager = ArtworkLeaseManager::new(registry.clone());

        let content = valid_png_bytes();
        let (hash, _file_path) = insert_ready_blob_with_file(&db, &paths, &content, "image/png");
        create_entry(
            &db,
            &NewArtworkEntry {
                cache_key: "artwork:youtubemusic:track:lease_underflow",
                provider: "youtubemusic",
                entity_type: "track",
                entity_id: "lease_underflow",
                source_url: Some("https://example.com/art.jpg"),
                entry_state: ArtworkCacheState::Partial,
            },
        )
        .unwrap();
        link_entry_to_blob(&db, "artwork:youtubemusic:track:lease_underflow", &hash).unwrap();

        let result = lease_manager.acquire_lease(
            &db,
            &paths,
            "artwork:youtubemusic:track:lease_underflow",
            "youtubemusic",
            Some("https://example.com/art.jpg"),
        );
        assert!(result.is_ok());
        let lease_id = result.unwrap().lease_id.unwrap();

        // Release once - ref count goes to 0
        let result = lease_manager.release_lease(&lease_id).unwrap();
        assert!(result.released);
        assert!(!registry.is_active(&hash));
    }

    #[test]
    fn lease_no_leaked_references_after_cleanup() {
        let db = v8_db();
        let paths = resolve_paths(&temp_dir("lease_no_leak"));
        fs::create_dir_all(&paths.blobs).unwrap();
        let registry = ArtworkActiveUseRegistry::new();
        let lease_manager = ArtworkLeaseManager::new(registry.clone());

        let content = valid_png_bytes();
        let (hash, _file_path) = insert_ready_blob_with_file(&db, &paths, &content, "image/png");
        create_entry(
            &db,
            &NewArtworkEntry {
                cache_key: "artwork:youtubemusic:track:lease_noleak",
                provider: "youtubemusic",
                entity_type: "track",
                entity_id: "lease_noleak",
                source_url: Some("https://example.com/art.jpg"),
                entry_state: ArtworkCacheState::Partial,
            },
        )
        .unwrap();
        link_entry_to_blob(&db, "artwork:youtubemusic:track:lease_noleak", &hash).unwrap();

        // Acquire and release lease
        let result = lease_manager.acquire_lease(
            &db,
            &paths,
            "artwork:youtubemusic:track:lease_noleak",
            "youtubemusic",
            Some("https://example.com/art.jpg"),
        );
        assert!(result.is_ok());
        let lease_id = result.unwrap().lease_id.unwrap();

        let result = lease_manager.release_lease(&lease_id).unwrap();
        assert!(result.released);

        // After release, no references should remain
        assert!(!registry.is_active(&hash));

        // After expire_leases, nothing should change
        let expired = lease_manager.expire_leases().unwrap();
        assert_eq!(expired.len(), 0);
        assert!(!registry.is_active(&hash));
    }

    // ===========================================================================
    // Phase 5.4.10.6: Concurrent Lease Manager tests
    // ===========================================================================

    #[test]
    fn concurrent_acquire_lease_same_hash() {
        let db = v8_db();
        let paths = resolve_paths(&temp_dir("concurrent_acquire_same_hash"));
        fs::create_dir_all(&paths.blobs).unwrap();
        let registry = ArtworkActiveUseRegistry::new();
        let lease_manager = ArtworkLeaseManager::new(registry.clone());

        let content = valid_png_bytes();
        let (hash, _file_path) = insert_ready_blob_with_file(&db, &paths, &content, "image/png");
        let cache_key = "artwork:youtubemusic:track:concurrent_acquire_same_hash";
        create_entry(
            &db,
            &NewArtworkEntry {
                cache_key,
                provider: "youtubemusic",
                entity_type: "track",
                entity_id: "concurrent_acquire_same_hash",
                source_url: Some("https://example.com/art.jpg"),
                entry_state: ArtworkCacheState::Partial,
            },
        )
        .unwrap();
        link_entry_to_blob(&db, cache_key, &hash).unwrap();

        let num_threads: usize = 8;
        let barrier = Arc::new(Barrier::new(num_threads));
        let mut handles = vec![];

        for _ in 0..num_threads {
            let db = db.clone();
            let paths = paths.clone();
            let lease_manager = lease_manager.clone();
            let barrier = barrier.clone();
            handles.push(thread::spawn(move || {
                barrier.wait();
                let result = lease_manager.acquire_lease(
                    &db,
                    &paths,
                    cache_key,
                    "youtubemusic",
                    Some("https://example.com/art.jpg"),
                );
                assert!(result.is_ok(), "acquire_lease failed");
                result.unwrap().lease_id.unwrap()
            }));
        }

        let lease_ids: Vec<String> = handles.into_iter().map(|h| h.join().unwrap()).collect();

        // Each lease contributes exactly one active-use reference.
        assert_eq!(
            registry.ref_count_for_test(&hash),
            num_threads,
            "ref count should equal number of active leases"
        );

        // Release all leases.
        for lease_id in &lease_ids {
            let result = lease_manager.release_lease(lease_id).unwrap();
            assert!(result.released, "lease {lease_id} should be released");
        }

        assert_eq!(
            registry.ref_count_for_test(&hash),
            0,
            "all references released"
        );
    }

    #[test]
    fn concurrent_release_and_expire_same_lease() {
        let db = v8_db();
        let paths = resolve_paths(&temp_dir("concurrent_release_expire"));
        fs::create_dir_all(&paths.blobs).unwrap();
        let registry = ArtworkActiveUseRegistry::new();
        let lease_manager = ArtworkLeaseManager::new(registry.clone());

        let content = valid_png_bytes();
        let (hash, _file_path) = insert_ready_blob_with_file(&db, &paths, &content, "image/png");
        let cache_key = "artwork:youtubemusic:track:concurrent_release_expire";
        create_entry(
            &db,
            &NewArtworkEntry {
                cache_key,
                provider: "youtubemusic",
                entity_type: "track",
                entity_id: "concurrent_release_expire",
                source_url: Some("https://example.com/art.jpg"),
                entry_state: ArtworkCacheState::Partial,
            },
        )
        .unwrap();
        link_entry_to_blob(&db, cache_key, &hash).unwrap();

        // Acquire a lease.
        let result = lease_manager.acquire_lease(
            &db,
            &paths,
            cache_key,
            "youtubemusic",
            Some("https://example.com/art.jpg"),
        );
        assert!(result.is_ok());
        let lease_id = result.unwrap().lease_id.unwrap();
        let lease_id_str = lease_id.to_string();
        assert_eq!(registry.ref_count_for_test(&hash), 1);

        // Make the lease expired so expire_leases() would also target it.
        let lease_id_uuid = Uuid::parse_str(&lease_id).unwrap();
        {
            let mut leases = lease_manager.leases.lock().unwrap();
            if let Some(entry) = leases.get_mut(&lease_id_uuid) {
                entry.last_heartbeat = Instant::now() - Duration::from_secs(LEASE_TTL_SECONDS + 1);
            }
        }

        let barrier = Arc::new(Barrier::new(2));
        let mut handles = vec![];

        // Thread 1: release the lease.
        let lease_id_for_release = lease_id.clone();
        let lease_manager_for_release = lease_manager.clone();
        let barrier_for_release = barrier.clone();
        handles.push(thread::spawn(move || {
            barrier_for_release.wait();
            lease_manager_for_release
                .release_lease(&lease_id_for_release)
                .unwrap()
                .released
        }));

        // Thread 2: expire leases.
        let barrier_for_expire = barrier;
        let lease_manager_for_expire = lease_manager.clone();
        let lease_id_uuid_for_expire = lease_id_uuid;
        handles.push(thread::spawn(move || {
            barrier_for_expire.wait();
            let expired = lease_manager_for_expire.expire_leases().unwrap();
            expired.iter().any(|id| *id == lease_id_uuid.to_string())
        }));

        let results: Vec<bool> = handles.into_iter().map(|h| h.join().unwrap()).collect();

        // Exactly one of the two operations should have released the reference.
        let release_count: usize = results.iter().filter(|&&r| r).count();
        assert_eq!(release_count, 1, "exactly one release should occur");

        // Ref count should be 0 (single release, no underflow, no leak).
        assert_eq!(registry.ref_count_for_test(&hash), 0);

        // Lease should be gone from the map regardless of which thread won.
        let leases = lease_manager.leases.lock().unwrap();
        assert!(!leases.contains_key(&lease_id_uuid));
    }

    #[test]
    fn concurrent_acquire_and_expire_lease_survives() {
        let db = v8_db();
        let paths = resolve_paths(&temp_dir("concurrent_acquire_expire"));
        fs::create_dir_all(&paths.blobs).unwrap();
        let registry = ArtworkActiveUseRegistry::new();
        let lease_manager = ArtworkLeaseManager::new(registry.clone());

        let content = valid_png_bytes();
        let (hash, _file_path) = insert_ready_blob_with_file(&db, &paths, &content, "image/png");

        // Create an entry for the initial lease.
        let cache_key_1 = "artwork:youtubemusic:track:concurrent_acquire_expire_1";
        create_entry(
            &db,
            &NewArtworkEntry {
                cache_key: cache_key_1,
                provider: "youtubemusic",
                entity_type: "track",
                entity_id: "concurrent_acquire_expire_1",
                source_url: Some("https://example.com/art.jpg"),
                entry_state: ArtworkCacheState::Partial,
            },
        )
        .unwrap();
        link_entry_to_blob(&db, cache_key_1, &hash).unwrap();

        // Acquire the first lease (ref count = 1).
        let result = lease_manager.acquire_lease(
            &db,
            &paths,
            cache_key_1,
            "youtubemusic",
            Some("https://example.com/art.jpg"),
        );
        assert!(result.is_ok());
        assert_eq!(registry.ref_count_for_test(&hash), 1);

        // Create a second entry pointing to the same blob (for the concurrent acquire).
        let cache_key_2 = "artwork:youtubemusic:track:concurrent_acquire_expire_2";
        create_entry(
            &db,
            &NewArtworkEntry {
                cache_key: cache_key_2,
                provider: "youtubemusic",
                entity_type: "track",
                entity_id: "concurrent_acquire_expire_2",
                source_url: Some("https://example.com/art.jpg"),
                entry_state: ArtworkCacheState::Partial,
            },
        )
        .unwrap();
        link_entry_to_blob(&db, cache_key_2, &hash).unwrap();

        let barrier = Arc::new(Barrier::new(2));

        // Thread 1: acquire a second lease for the same hash.
        let db_clone = db.clone();
        let paths_clone = paths.clone();
        let lease_manager_clone = lease_manager.clone();
        let barrier_clone = barrier.clone();
        let handle_acquire = thread::spawn(move || {
            barrier_clone.wait();
            let result = lease_manager_clone.acquire_lease(
                &db_clone,
                &paths_clone,
                cache_key_2,
                "youtubemusic",
                Some("https://example.com/art.jpg"),
            );
            assert!(result.is_ok(), "concurrent acquire_lease failed");
            result.unwrap().lease_id.unwrap()
        });

        // Thread 2: expire leases (the new lease has a fresh heartbeat, so it won't expire).
        let lease_manager_for_expire = lease_manager.clone();
        let barrier_expire = barrier;
        let handle_expire = thread::spawn(move || {
            barrier_expire.wait();
            lease_manager_for_expire.expire_leases().unwrap()
        });

        let _lease_id_2 = handle_acquire.join().unwrap();
        let _expired_ids = handle_expire.join().unwrap();

        // The newly acquired lease should still be active (not expired).
        // Ref count: 1 (original) + 1 (new lease) = 2.
        assert_eq!(
            registry.ref_count_for_test(&hash),
            2,
            "new lease should survive concurrent expire_leases"
        );
    }

    #[test]
    fn concurrent_expire_leases_no_duplicate_release() {
        let db = v8_db();
        let paths = resolve_paths(&temp_dir("concurrent_expire_leases"));
        fs::create_dir_all(&paths.blobs).unwrap();
        let registry = ArtworkActiveUseRegistry::new();
        let lease_manager = ArtworkLeaseManager::new(registry.clone());

        let content = valid_png_bytes();
        let (hash, _file_path) = insert_ready_blob_with_file(&db, &paths, &content, "image/png");
        let cache_key = "artwork:youtubemusic:track:concurrent_expire_leases";
        create_entry(
            &db,
            &NewArtworkEntry {
                cache_key,
                provider: "youtubemusic",
                entity_type: "track",
                entity_id: "concurrent_expire_leases",
                source_url: Some("https://example.com/art.jpg"),
                entry_state: ArtworkCacheState::Partial,
            },
        )
        .unwrap();
        link_entry_to_blob(&db, cache_key, &hash).unwrap();

        // Acquire a lease.
        let result = lease_manager.acquire_lease(
            &db,
            &paths,
            cache_key,
            "youtubemusic",
            Some("https://example.com/art.jpg"),
        );
        assert!(result.is_ok());
        let lease_id = result.unwrap().lease_id.unwrap();
        let lease_id_uuid = Uuid::parse_str(&lease_id).unwrap();
        assert_eq!(registry.ref_count_for_test(&hash), 1);

        // Make the lease expired.
        {
            let mut leases = lease_manager.leases.lock().unwrap();
            if let Some(entry) = leases.get_mut(&lease_id_uuid) {
                entry.last_heartbeat = Instant::now() - Duration::from_secs(LEASE_TTL_SECONDS + 1);
            }
        }

        let barrier = Arc::new(Barrier::new(4));
        let mut handles = vec![];

        for _ in 0..4 {
            let lease_manager_clone = lease_manager.clone();
            let barrier_clone = barrier.clone();
            handles.push(thread::spawn(move || {
                barrier_clone.wait();
                lease_manager_clone.expire_leases().unwrap()
            }));
        }

        for handle in handles {
            handle.join().unwrap();
        }

        // Only one release should have occurred.
        assert_eq!(registry.ref_count_for_test(&hash), 0);

        // Lease should be gone from the map.
        let leases = lease_manager.leases.lock().unwrap();
        assert!(!leases.contains_key(&lease_id_uuid));
    }

    #[test]
    fn heartbeat_lease_racing_with_expiry() {
        let db = v8_db();
        let paths = resolve_paths(&temp_dir("heartbeat_race_expiry"));
        fs::create_dir_all(&paths.blobs).unwrap();
        let registry = ArtworkActiveUseRegistry::new();
        let lease_manager = ArtworkLeaseManager::new(registry.clone());

        let content = valid_png_bytes();
        let (hash, _file_path) = insert_ready_blob_with_file(&db, &paths, &content, "image/png");
        let cache_key = "artwork:youtubemusic:track:heartbeat_race_expiry";
        create_entry(
            &db,
            &NewArtworkEntry {
                cache_key,
                provider: "youtubemusic",
                entity_type: "track",
                entity_id: "heartbeat_race_expiry",
                source_url: Some("https://example.com/art.jpg"),
                entry_state: ArtworkCacheState::Partial,
            },
        )
        .unwrap();
        link_entry_to_blob(&db, cache_key, &hash).unwrap();

        // Acquire a lease.
        let result = lease_manager.acquire_lease(
            &db,
            &paths,
            cache_key,
            "youtubemusic",
            Some("https://example.com/art.jpg"),
        );
        assert!(result.is_ok());
        let lease_id = result.unwrap().lease_id.unwrap();
        let lease_id_uuid = Uuid::parse_str(&lease_id).unwrap();
        assert_eq!(registry.ref_count_for_test(&hash), 1);

        // Set the heartbeat to just barely expired.
        {
            let mut leases = lease_manager.leases.lock().unwrap();
            if let Some(entry) = leases.get_mut(&lease_id_uuid) {
                entry.last_heartbeat = Instant::now() - Duration::from_secs(LEASE_TTL_SECONDS + 1);
            }
        }

        let barrier = Arc::new(Barrier::new(2));

        // Thread 1: heartbeat the lease (should renew it).
        let lease_id_for_heartbeat = lease_id.clone();
        let lease_manager_for_heartbeat = lease_manager.clone();
        let barrier_for_heartbeat = barrier.clone();
        let handle_heartbeat = thread::spawn(move || {
            barrier_for_heartbeat.wait();
            lease_manager_for_heartbeat
                .heartbeat_lease(&lease_id_for_heartbeat)
                .unwrap()
                .ok
        });

        // Thread 2: expire leases.
        let lease_manager_for_expire = lease_manager.clone();
        let barrier_for_expire = barrier;
        let handle_expire = thread::spawn(move || {
            barrier_for_expire.wait();
            lease_manager_for_expire.expire_leases().unwrap()
        });

        let heartbeat_ok = handle_heartbeat.join().unwrap();
        let _expired_ids = handle_expire.join().unwrap();

        // Depending on which thread won the lock:
        // - If heartbeat won: lease is renewed, not expired, ref count stays 1
        // - If expire won: lease is expired and released, ref count goes to 0
        let final_count = registry.ref_count_for_test(&hash);
        assert!(
            final_count == 0 || final_count == 1,
            "ref count should be 0 (expired) or 1 (heartbeat renewed), got {final_count}"
        );

        // Clean up any remaining lease.
        if final_count == 1 {
            let result = lease_manager.release_lease(&lease_id).unwrap();
            assert!(result.released);
            assert_eq!(registry.ref_count_for_test(&hash), 0);
        }
    }

    #[test]
    fn exact_reference_counts_after_concurrent_operations() {
        let db = v8_db();
        let paths = resolve_paths(&temp_dir("exact_ref_counts"));
        fs::create_dir_all(&paths.blobs).unwrap();
        let registry = ArtworkActiveUseRegistry::new();
        let lease_manager = ArtworkLeaseManager::new(registry.clone());

        let content = valid_png_bytes();
        let (hash, _file_path) = insert_ready_blob_with_file(&db, &paths, &content, "image/png");
        let cache_key = "artwork:youtubemusic:track:exact_ref_counts";
        create_entry(
            &db,
            &NewArtworkEntry {
                cache_key,
                provider: "youtubemusic",
                entity_type: "track",
                entity_id: "exact_ref_counts",
                source_url: Some("https://example.com/art.jpg"),
                entry_state: ArtworkCacheState::Partial,
            },
        )
        .unwrap();
        link_entry_to_blob(&db, cache_key, &hash).unwrap();

        // Start: 0 references.
        assert_eq!(registry.ref_count_for_test(&hash), 0);

        // Acquire 3 leases concurrently.
        let num_threads: usize = 3;
        let barrier = Arc::new(Barrier::new(num_threads));
        let mut handles = vec![];

        for _ in 0..num_threads {
            let db = db.clone();
            let paths = paths.clone();
            let lease_manager = lease_manager.clone();
            let barrier = barrier.clone();
            handles.push(thread::spawn(move || {
                barrier.wait();
                let result = lease_manager.acquire_lease(
                    &db,
                    &paths,
                    cache_key,
                    "youtubemusic",
                    Some("https://example.com/art.jpg"),
                );
                assert!(result.is_ok());
                result.unwrap().lease_id.unwrap()
            }));
        }

        let lease_ids: Vec<String> = handles.into_iter().map(|h| h.join().unwrap()).collect();

        // After 3 acquires: ref count should be exactly 3.
        assert_eq!(registry.ref_count_for_test(&hash), 3);

        // Release one lease.
        let first_lease = &lease_ids[0];
        let result = lease_manager.release_lease(first_lease).unwrap();
        assert!(result.released);
        assert_eq!(registry.ref_count_for_test(&hash), 2);

        // Expire leases (remaining 2 are not expired).
        let expired = lease_manager.expire_leases().unwrap();
        assert_eq!(expired.len(), 0);
        assert_eq!(registry.ref_count_for_test(&hash), 2);

        // Release remaining leases.
        for lease_id in &lease_ids[1..] {
            let result = lease_manager.release_lease(lease_id).unwrap();
            assert!(result.released);
        }

        // Final: 0 references.
        assert_eq!(registry.ref_count_for_test(&hash), 0);
    }
}
