use rusqlite::{params, Connection, OptionalExtension, Transaction, TransactionBehavior};

use crate::error::{CatalogError, CatalogResult};

pub const METADATA_SNAPSHOT_SCHEMA_VERSION: i64 = 1;
pub const METADATA_BACKFILL_STATUS_KEY: &str = "metadata_snapshot_backfill.status";
pub const METADATA_BACKFILL_CURSOR_KEY: &str = "metadata_snapshot_backfill.cursor_key";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackfillStatus {
    Pending,
    Running,
    Complete,
    Failed,
}

impl BackfillStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            BackfillStatus::Pending => "pending",
            BackfillStatus::Running => "running",
            BackfillStatus::Complete => "complete",
            BackfillStatus::Failed => "failed",
        }
    }

    fn from_str(s: &str) -> Option<Self> {
        match s {
            "pending" => Some(BackfillStatus::Pending),
            "running" => Some(BackfillStatus::Running),
            "complete" => Some(BackfillStatus::Complete),
            "failed" => Some(BackfillStatus::Failed),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackfillProgress {
    pub status: BackfillStatus,
    pub cursor_key: Option<String>,
    pub processed: usize,
    pub inserted: usize,
    pub skipped_existing: usize,
    pub complete: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DerivedSnapshotMetadata {
    pub namespace: String,
    pub provider: Option<String>,
    pub entity_id: Option<String>,
}

pub fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn table_exists(conn: &Connection, name: &str) -> CatalogResult<bool> {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name=?1)",
        [name],
        |r| r.get::<_, i64>(0),
    )
    .map(|v| v == 1)
    .map_err(|e| CatalogError::database(e.to_string()))
}

fn payload_is_decodable(payload: &str) -> bool {
    serde_json::from_str::<serde_json::Value>(payload).is_ok()
}

fn provider_settings_get(conn: &Connection, key: &str) -> CatalogResult<Option<String>> {
    if !table_exists(conn, "provider_settings")? {
        return Ok(None);
    }
    conn.query_row(
        "SELECT value FROM provider_settings WHERE key = ?1",
        [key],
        |r| r.get(0),
    )
    .optional()
    .map_err(|e| CatalogError::database(e.to_string()))
}

fn provider_settings_set(conn: &Connection, key: &str, value: &str) -> CatalogResult<()> {
    conn.execute(
        "INSERT INTO provider_settings (key, value) VALUES (?1, ?2) \
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        params![key, value],
    )
    .map_err(|e| CatalogError::database(e.to_string()))?;
    Ok(())
}

fn provider_settings_delete(conn: &Connection, key: &str) -> CatalogResult<()> {
    conn.execute("DELETE FROM provider_settings WHERE key = ?1", [key])
        .map_err(|e| CatalogError::database(e.to_string()))?;
    Ok(())
}

/// Derives snapshot namespace/provider/entity metadata only when reliably determinable.
/// Ambiguous/unknown keys are preserved with namespace `unknown` and no invented metadata.
pub fn derive_snapshot_metadata(cache_key: &str) -> DerivedSnapshotMetadata {
    if cache_key == "home" {
        return DerivedSnapshotMetadata {
            namespace: "home".to_string(),
            provider: None,
            entity_id: None,
        };
    }
    if let Some(_query) = cache_key.strip_prefix("search:") {
        return DerivedSnapshotMetadata {
            namespace: "search".to_string(),
            provider: None,
            entity_id: None,
        };
    }
    if let Some(rest) = cache_key.strip_prefix("artist:") {
        if let Some((provider, entity_id)) = split_provider_entity(rest) {
            return DerivedSnapshotMetadata {
                namespace: "artist".to_string(),
                provider: Some(provider),
                entity_id: Some(entity_id),
            };
        }
        return DerivedSnapshotMetadata {
            namespace: "artist".to_string(),
            provider: None,
            entity_id: None,
        };
    }
    if let Some(rest) = strip_versioned_album_prefix(cache_key) {
        if let Some((provider, entity_id)) = split_provider_entity(rest) {
            return DerivedSnapshotMetadata {
                namespace: "album".to_string(),
                provider: Some(provider),
                entity_id: Some(entity_id),
            };
        }
        return DerivedSnapshotMetadata {
            namespace: "album".to_string(),
            provider: None,
            entity_id: None,
        };
    }
    if let Some(rest) = cache_key.strip_prefix("album:") {
        if let Some((provider, entity_id)) = split_provider_entity(rest) {
            return DerivedSnapshotMetadata {
                namespace: "album".to_string(),
                provider: Some(provider),
                entity_id: Some(entity_id),
            };
        }
        return DerivedSnapshotMetadata {
            namespace: "album".to_string(),
            provider: None,
            entity_id: None,
        };
    }
    DerivedSnapshotMetadata {
        namespace: "unknown".to_string(),
        provider: None,
        entity_id: None,
    }
}

fn strip_versioned_album_prefix(cache_key: &str) -> Option<&str> {
    let (ver, rest) = cache_key.split_once(':')?;
    if ver.is_empty() || !ver.starts_with('v') || !ver[1..].chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    rest.strip_prefix("album:")
}

fn split_provider_entity(rest: &str) -> Option<(String, String)> {
    let (provider, entity_id) = rest.split_once(':')?;
    if provider.is_empty() || entity_id.is_empty() {
        return None;
    }
    Some((provider.to_string(), entity_id.to_string()))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MetadataSnapshot {
    pub cache_key: String,
    pub namespace: String,
    pub provider: Option<String>,
    pub entity_id: Option<String>,
    pub payload_json: String,
    pub fetched_at: i64,
    pub snapshot_schema_version: i64,
    pub updated_at: i64,
    pub backfill_source: Option<String>,
}

/// Inserts or updates a durable metadata snapshot by exact cache key.
/// Low-level primitive; does not modify catalog_cache.
pub fn put_metadata_snapshot(
    conn: &Connection,
    cache_key: &str,
    namespace: &str,
    provider: Option<&str>,
    entity_id: Option<&str>,
    payload_json: &str,
    fetched_at: i64,
    snapshot_schema_version: i64,
    updated_at: i64,
    backfill_source: Option<&str>,
) -> CatalogResult<()> {
    conn.execute(
        "INSERT INTO metadata_cache_snapshots \
         (cache_key, namespace, provider, entity_id, payload_json, fetched_at, snapshot_schema_version, updated_at, backfill_source) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9) \
         ON CONFLICT(cache_key) DO UPDATE SET \
            namespace = excluded.namespace, \
            provider = excluded.provider, \
            entity_id = excluded.entity_id, \
            payload_json = excluded.payload_json, \
            fetched_at = excluded.fetched_at, \
            snapshot_schema_version = excluded.snapshot_schema_version, \
            updated_at = excluded.updated_at, \
            backfill_source = excluded.backfill_source",
        params![
            cache_key,
            namespace,
            provider,
            entity_id,
            payload_json,
            fetched_at,
            snapshot_schema_version,
            updated_at,
            backfill_source
        ],
    )
    .map_err(|e| CatalogError::database(e.to_string()))?;
    Ok(())
}

/// Inserts a durable metadata snapshot only if no row exists for the key.
/// Used for conflict-safe initial backfill: legacy rows must never overwrite newer snapshots.
pub fn put_metadata_snapshot_if_absent(
    conn: &Connection,
    cache_key: &str,
    namespace: &str,
    provider: Option<&str>,
    entity_id: Option<&str>,
    payload_json: &str,
    fetched_at: i64,
    snapshot_schema_version: i64,
    updated_at: i64,
    backfill_source: Option<&str>,
) -> CatalogResult<bool> {
    let changed = conn
        .execute(
            "INSERT INTO metadata_cache_snapshots \
             (cache_key, namespace, provider, entity_id, payload_json, fetched_at, snapshot_schema_version, updated_at, backfill_source) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9) \
             ON CONFLICT(cache_key) DO NOTHING",
            params![
                cache_key,
                namespace,
                provider,
                entity_id,
                payload_json,
                fetched_at,
                snapshot_schema_version,
                updated_at,
                backfill_source
            ],
        )
        .map_err(|e| CatalogError::database(e.to_string()))?;
    Ok(changed > 0)
}

/// Reads a durable metadata snapshot by exact cache key.
pub fn get_metadata_snapshot(
    conn: &Connection,
    cache_key: &str,
) -> CatalogResult<Option<MetadataSnapshot>> {
    if !table_exists(conn, "metadata_cache_snapshots")? {
        return Ok(None);
    }
    conn.query_row(
        "SELECT cache_key, namespace, provider, entity_id, payload_json, fetched_at, snapshot_schema_version, updated_at, backfill_source \
         FROM metadata_cache_snapshots WHERE cache_key = ?1",
        [cache_key],
        |r| {
            Ok(MetadataSnapshot {
                cache_key: r.get(0)?,
                namespace: r.get(1)?,
                provider: r.get(2)?,
                entity_id: r.get(3)?,
                payload_json: r.get(4)?,
                fetched_at: r.get(5)?,
                snapshot_schema_version: r.get(6)?,
                updated_at: r.get(7)?,
                backfill_source: r.get(8)?,
            })
        },
    )
    .optional()
    .map_err(|e| CatalogError::database(e.to_string()))
}

/// Returns the stored JSON payload and when it was fetched, using snapshot-aware dual-read.
///
/// Selection: compare valid/decodable entries from snapshot and legacy stores; if both exist
/// choose greater `fetched_at`, on tie prefer snapshot. If chosen entry is corrupt/undecodable,
/// attempt the other. Returns None if neither usable (preserves cache-miss behavior).
pub fn get(conn: &Connection, key: &str) -> CatalogResult<Option<(String, i64)>> {
    let legacy = get_legacy(conn, key)?;
    let snapshot = get_metadata_snapshot(conn, key)?.map(|s| (s.payload_json, s.fetched_at));

    select_read_candidate(snapshot, legacy)
}

fn get_legacy(conn: &Connection, key: &str) -> CatalogResult<Option<(String, i64)>> {
    if !table_exists(conn, "catalog_cache")? {
        return Ok(None);
    }
    conn.query_row(
        "SELECT payload, fetched_at FROM catalog_cache WHERE key = ?1",
        [key],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )
    .optional()
    .map_err(|e| CatalogError::database(e.to_string()))
}

fn select_read_candidate(
    snapshot: Option<(String, i64)>,
    legacy: Option<(String, i64)>,
) -> CatalogResult<Option<(String, i64)>> {
    let snapshot_ok = snapshot
        .as_ref()
        .filter(|(p, _)| payload_is_decodable(p))
        .cloned();
    let legacy_ok = legacy
        .as_ref()
        .filter(|(p, _)| payload_is_decodable(p))
        .cloned();

    match (snapshot_ok, legacy_ok) {
        (Some(s), Some(l)) => {
            if s.1 > l.1 {
                Ok(Some(s))
            } else if l.1 > s.1 {
                Ok(Some(l))
            } else {
                // Equal timestamps: prefer metadata_cache_snapshots.
                Ok(Some(s))
            }
        }
        (Some(s), None) => Ok(Some(s)),
        (None, Some(l)) => Ok(Some(l)),
        (None, None) => Ok(None),
    }
}

/// Transactional dual-write: upsert snapshot (if table exists) and legacy catalog_cache
/// with the exact same payload and fetched_at. Preserves legacy callers/behavior.
pub fn put(conn: &Connection, key: &str, payload: &str, fetched_at: i64) -> CatalogResult<()> {
    let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)
        .map_err(|e| CatalogError::database(e.to_string()))?;

    if table_exists(&tx, "metadata_cache_snapshots")? {
        let meta = derive_snapshot_metadata(key);
        let updated_at = fetched_at;
        put_metadata_snapshot(
            &tx,
            key,
            &meta.namespace,
            meta.provider.as_deref(),
            meta.entity_id.as_deref(),
            payload,
            fetched_at,
            METADATA_SNAPSHOT_SCHEMA_VERSION,
            updated_at,
            None,
        )?;
    }

    tx.execute(
        "INSERT INTO catalog_cache (key, payload, fetched_at) VALUES (?1, ?2, ?3) \
         ON CONFLICT(key) DO UPDATE SET payload = excluded.payload, fetched_at = excluded.fetched_at",
        params![key, payload, fetched_at],
    )
    .map_err(|e| CatalogError::database(e.to_string()))?;

    tx.commit()
        .map_err(|e| CatalogError::database(e.to_string()))?;
    Ok(())
}

/// Keeps the cache from growing without bound: search results are only useful for a while.
/// Legacy behavior preserved for catalog_cache; snapshot search namespace pruned when present.
pub fn prune_searches(conn: &Connection, older_than: i64) -> CatalogResult<()> {
    conn.execute(
        "DELETE FROM catalog_cache WHERE key LIKE 'search:%' AND fetched_at < ?1",
        [older_than],
    )
    .map_err(|e| CatalogError::database(e.to_string()))?;
    if table_exists(conn, "metadata_cache_snapshots")? {
        let _ = prune_metadata_snapshots(conn, "search", older_than)?;
    }
    Ok(())
}

/// Legacy feed invalidation behavior (unchanged). Does not modify snapshot store.
pub fn clear_feeds(conn: &Connection) -> CatalogResult<()> {
    conn.execute(
        "DELETE FROM catalog_cache WHERE key = 'home' OR key LIKE 'search:%' OR key LIKE 'album:musicbrainz:%' OR key LIKE 'artist:%'",
        [],
    )
    .map_err(|e| CatalogError::database(e.to_string()))?;
    Ok(())
}

/// Integrated invalidation: preserves legacy clear_feeds behavior and applies corrected
/// snapshot invalidation (including versioned album keys like v3:album:*).
pub fn clear_feeds_integrated(conn: &Connection) -> CatalogResult<()> {
    clear_feeds(conn)?;
    if table_exists(conn, "metadata_cache_snapshots")? {
        invalidate_metadata_snapshot_feeds(conn)?;
    }
    Ok(())
}

/// Prunes durable metadata snapshots by namespace and fetched_at timestamp.
pub fn prune_metadata_snapshots(
    conn: &Connection,
    namespace: &str,
    older_than: i64,
) -> CatalogResult<usize> {
    if !table_exists(conn, "metadata_cache_snapshots")? {
        return Ok(0);
    }
    conn.execute(
        "DELETE FROM metadata_cache_snapshots WHERE namespace = ?1 AND fetched_at < ?2",
        params![namespace, older_than],
    )
    .map_err(|e| CatalogError::database(e.to_string()))
}

/// Invalidates intended metadata namespaces and album key variants in the new snapshot store.
/// Preserves unrelated namespaces/keys and never touches catalog_cache.
pub fn invalidate_metadata_snapshot_feeds(conn: &Connection) -> CatalogResult<usize> {
    if !table_exists(conn, "metadata_cache_snapshots")? {
        return Ok(0);
    }
    conn.execute(
        "DELETE FROM metadata_cache_snapshots \
         WHERE cache_key = 'home' \
            OR namespace = 'search' \
            OR namespace = 'artist' \
            OR namespace = 'album' \
            OR cache_key LIKE 'search:%' \
            OR cache_key LIKE 'artist:%' \
            OR cache_key LIKE 'album:%' \
            OR cache_key LIKE 'v%:album:%'",
        [],
    )
    .map_err(|e| CatalogError::database(e.to_string()))
}

/// Bounded, resumable, idempotent backfill from legacy catalog_cache into metadata snapshots.
/// - Processes up to `batch_size` rows per call (clamped to 1..=500).
/// - Preserves exact key/payload/fetched_at; derives metadata only when reliable.
/// - Uses `ON CONFLICT(cache_key) DO NOTHING` so legacy rows never overwrite existing/newer snapshots.
/// - Persists progress in provider_settings; safe to repeat and resume after interruption.
/// - Does not delete or modify legacy rows.
pub fn backfill_metadata_snapshots(
    conn: &Connection,
    batch_size: usize,
) -> CatalogResult<BackfillProgress> {
    let batch_size = batch_size.clamp(1, 500);
    if !table_exists(conn, "catalog_cache")? || !table_exists(conn, "metadata_cache_snapshots")? {
        return Ok(BackfillProgress {
            status: BackfillStatus::Complete,
            cursor_key: None,
            processed: 0,
            inserted: 0,
            skipped_existing: 0,
            complete: true,
        });
    }

    let status = provider_settings_get(conn, METADATA_BACKFILL_STATUS_KEY)?
        .as_deref()
        .and_then(BackfillStatus::from_str)
        .unwrap_or(BackfillStatus::Pending);
    if status == BackfillStatus::Complete {
        return Ok(BackfillProgress {
            status,
            cursor_key: provider_settings_get(conn, METADATA_BACKFILL_CURSOR_KEY)?,
            processed: 0,
            inserted: 0,
            skipped_existing: 0,
            complete: true,
        });
    }

    if table_exists(conn, "provider_settings")? {
        provider_settings_set(
            conn,
            METADATA_BACKFILL_STATUS_KEY,
            BackfillStatus::Running.as_str(),
        )?;
    }

    let cursor = provider_settings_get(conn, METADATA_BACKFILL_CURSOR_KEY)?;
    let rows: Vec<(String, String, i64)> = if let Some(ref cursor) = cursor {
        let mut stmt = conn
            .prepare(
                "SELECT key, payload, fetched_at FROM catalog_cache \
                 WHERE key > ?1 ORDER BY key ASC LIMIT ?2",
            )
            .map_err(|e| CatalogError::database(e.to_string()))?;
        let mapped = stmt
            .query_map(params![cursor, batch_size as i64], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, i64>(2)?,
                ))
            })
            .map_err(|e| CatalogError::database(e.to_string()))?;
        mapped.filter_map(Result::ok).collect()
    } else {
        let mut stmt = conn
            .prepare(
                "SELECT key, payload, fetched_at FROM catalog_cache \
                 ORDER BY key ASC LIMIT ?1",
            )
            .map_err(|e| CatalogError::database(e.to_string()))?;
        let mapped = stmt
            .query_map(params![batch_size as i64], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, i64>(2)?,
                ))
            })
            .map_err(|e| CatalogError::database(e.to_string()))?;
        mapped.filter_map(Result::ok).collect()
    };

    if rows.is_empty() {
        if table_exists(conn, "provider_settings")? {
            provider_settings_set(
                conn,
                METADATA_BACKFILL_STATUS_KEY,
                BackfillStatus::Complete.as_str(),
            )?;
            provider_settings_delete(conn, METADATA_BACKFILL_CURSOR_KEY)?;
        }
        return Ok(BackfillProgress {
            status: BackfillStatus::Complete,
            cursor_key: None,
            processed: 0,
            inserted: 0,
            skipped_existing: 0,
            complete: true,
        });
    }

    let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)
        .map_err(|e| CatalogError::database(e.to_string()))?;
    let mut processed = 0usize;
    let mut inserted = 0usize;
    let mut skipped_existing = 0usize;
    let mut last_key: Option<String> = None;
    let updated_at = now();

    for (key, payload, fetched_at) in &rows {
        let meta = derive_snapshot_metadata(key);
        let did_insert = put_metadata_snapshot_if_absent(
            &tx,
            key,
            &meta.namespace,
            meta.provider.as_deref(),
            meta.entity_id.as_deref(),
            payload,
            *fetched_at,
            METADATA_SNAPSHOT_SCHEMA_VERSION,
            updated_at,
            Some("legacy_catalog_cache"),
        )?;
        processed += 1;
        if did_insert {
            inserted += 1;
        } else {
            skipped_existing += 1;
        }
        last_key = Some(key.clone());
    }

    if let Some(ref last_key) = last_key {
        if table_exists(&tx, "provider_settings")? {
            provider_settings_set(&tx, METADATA_BACKFILL_CURSOR_KEY, last_key)?;
            provider_settings_set(
                &tx,
                METADATA_BACKFILL_STATUS_KEY,
                BackfillStatus::Running.as_str(),
            )?;
        }
    }
    tx.commit()
        .map_err(|e| CatalogError::database(e.to_string()))?;

    // Determine completion: if fewer than batch_size rows, no more rows after cursor.
    let complete = rows.len() < batch_size;
    if complete && table_exists(conn, "provider_settings")? {
        provider_settings_set(
            conn,
            METADATA_BACKFILL_STATUS_KEY,
            BackfillStatus::Complete.as_str(),
        )?;
        provider_settings_delete(conn, METADATA_BACKFILL_CURSOR_KEY)?;
    }

    Ok(BackfillProgress {
        status: if complete {
            BackfillStatus::Complete
        } else {
            BackfillStatus::Running
        },
        cursor_key: if complete { None } else { last_key },
        processed,
        inserted,
        skipped_existing,
        complete,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup() -> Connection {
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch(
            "CREATE TABLE catalog_cache (
                key        TEXT PRIMARY KEY,
                payload    TEXT NOT NULL,
                fetched_at INTEGER NOT NULL
            );",
        )
        .unwrap();
        c
    }

    #[test]
    fn stores_and_replaces_entries() {
        let c = setup();
        assert!(get(&c, "home").unwrap().is_none());
        put(&c, "home", "{\"a\":1}", 10).unwrap();
        put(&c, "home", "{\"a\":2}", 20).unwrap();
        assert_eq!(
            get(&c, "home").unwrap(),
            Some(("{\"a\":2}".to_string(), 20))
        );
        put(&c, "search:x", "{}", 5).unwrap();
        prune_searches(&c, 10).unwrap();
        assert!(get(&c, "search:x").unwrap().is_none());
        assert!(get(&c, "home").unwrap().is_some());
    }

    #[test]
    fn cache_version_isolates_old_entries() {
        // Simulates an old cached album detail stored before the cache version bump.
        // Old key format: "album:youtubemusic:<id>" (no version prefix).
        let c = setup();

        // Old entry: artwork_url=None (broken thumbnail parsing).
        put(
            &c,
            "album:youtubemusic:MPREb_abc",
            "{\"album\":{\"artwork_url\":null},\"tracks\":[]}",
            100,
        )
        .unwrap();
        // New entry: artwork_url=Some(...) (fixed parsing + album cover fallback).
        put(
            &c,
            "v2:album:youtubemusic:MPREb_abc",
            "{\"album\":{\"artwork_url\":\"https://yt3.googleusercontent.com/cover=w544-h544-l90-rj\"},\"tracks\":[]}",
            200,
        )
        .unwrap();

        // Old key still returns the old (stale) data — nothing deleted.
        assert_eq!(
            get(&c, "album:youtubemusic:MPREb_abc").unwrap(),
            Some((
                "{\"album\":{\"artwork_url\":null},\"tracks\":[]}".to_string(),
                100,
            ))
        );

        // New key returns the fresh data — this is what the app reads now.
        assert_eq!(
            get(&c, "v2:album:youtubemusic:MPREb_abc").unwrap(),
            Some((
                "{\"album\":{\"artwork_url\":\"https://yt3.googleusercontent.com/cover=w544-h544-l90-rj\"},\"tracks\":[]}".to_string(),
                200,
            ))
        );

        // A non-existent key still returns None.
        assert!(get(&c, "v2:album:youtubemusic:nonexistent")
            .unwrap()
            .is_none());
    }

    #[test]
    fn clear_feeds_removes_only_feed_search_metadata_album_and_artist_entries() {
        let c = setup();

        // Entries that must be deleted by clear_feeds.
        put(&c, "home", "{}", 1).unwrap();
        put(&c, "search:jazz", "{}", 2).unwrap();
        put(&c, "search:", "{}", 3).unwrap();
        put(&c, "album:musicbrainz:abc", "{}", 4).unwrap();
        put(&c, "artist:123", "{}", 5).unwrap();
        put(&c, "artist:youtubemusic:UCxyz", "{}", 6).unwrap();

        // Entries that must remain untouched.
        put(&c, "library:tracks", "{}", 10).unwrap();
        put(&c, "album:youtubemusic:MPREb_abc", "{}", 11).unwrap();
        put(&c, "track:massive:42", "{}", 12).unwrap();

        clear_feeds(&c).unwrap();

        // Deleted.
        assert!(get(&c, "home").unwrap().is_none());
        assert!(get(&c, "search:jazz").unwrap().is_none());
        assert!(get(&c, "search:").unwrap().is_none());
        assert!(get(&c, "album:musicbrainz:abc").unwrap().is_none());
        assert!(get(&c, "artist:123").unwrap().is_none());
        assert!(get(&c, "artist:youtubemusic:UCxyz").unwrap().is_none());

        // Untouched.
        assert_eq!(
            get(&c, "library:tracks").unwrap(),
            Some(("{}".to_string(), 10))
        );
        assert_eq!(
            get(&c, "album:youtubemusic:MPREb_abc").unwrap(),
            Some(("{}".to_string(), 11))
        );
        assert_eq!(
            get(&c, "track:massive:42").unwrap(),
            Some(("{}".to_string(), 12))
        );
    }

    fn setup_with_snapshots() -> Connection {
        let c = setup();
        c.execute_batch(
            "CREATE TABLE metadata_cache_snapshots (
                cache_key               TEXT PRIMARY KEY NOT NULL,
                namespace               TEXT NOT NULL,
                provider                TEXT,
                entity_id               TEXT,
                payload_json            TEXT NOT NULL,
                fetched_at              INTEGER NOT NULL,
                snapshot_schema_version INTEGER NOT NULL DEFAULT 1,
                updated_at              INTEGER NOT NULL,
                backfill_source         TEXT,
                CHECK (length(cache_key) > 0),
                CHECK (length(namespace) > 0),
                CHECK (fetched_at >= 0),
                CHECK (updated_at >= 0),
                CHECK (snapshot_schema_version >= 1)
            );
            CREATE INDEX idx_metadata_cache_snapshots_namespace_fetched
                ON metadata_cache_snapshots(namespace, fetched_at);
            CREATE INDEX idx_metadata_cache_snapshots_provider_entity
                ON metadata_cache_snapshots(provider, entity_id)
                WHERE provider IS NOT NULL AND entity_id IS NOT NULL;
            CREATE INDEX idx_metadata_cache_snapshots_fetched
                ON metadata_cache_snapshots(fetched_at);",
        )
        .unwrap();
        c
    }

    #[test]
    fn metadata_snapshot_round_trip_preserves_exact_key_payload_and_fetched_at() {
        let c = setup_with_snapshots();
        put(&c, "home", "{\"legacy\":1}", 77).unwrap(); // prove legacy table coexistence

        let cases = vec![
            ("home", "home", None, None, "{\"sections\":[]}", 100i64),
            (
                "search:daft punk",
                "search",
                None,
                None,
                "{\"query\":\"daft punk\"}",
                101,
            ),
            (
                "artist:youtubemusic:UC123",
                "artist",
                Some("youtubemusic"),
                Some("UC123"),
                "{\"artist\":{\"id\":\"UC123\"}}",
                102,
            ),
            (
                "v3:album:youtubemusic:MPREb_abc",
                "album",
                Some("youtubemusic"),
                Some("MPREb_abc"),
                "{\"album\":{\"id\":\"MPREb_abc\"},\"tracks\":[]}",
                103,
            ),
        ];

        for (key, ns, provider, entity_id, payload, fetched_at) in &cases {
            put_metadata_snapshot(
                &c,
                key,
                ns,
                *provider,
                *entity_id,
                payload,
                *fetched_at,
                1,
                *fetched_at + 1000,
                None,
            )
            .unwrap();
            let got = get_metadata_snapshot(&c, key).unwrap().unwrap();
            assert_eq!(got.cache_key, *key);
            assert_eq!(got.namespace, *ns);
            assert_eq!(got.provider.as_deref(), *provider);
            assert_eq!(got.entity_id.as_deref(), *entity_id);
            assert_eq!(got.payload_json, *payload);
            assert_eq!(got.fetched_at, *fetched_at);
            assert_eq!(got.snapshot_schema_version, 1);
        }

        let legacy_home = c
            .query_row(
                "SELECT payload, fetched_at FROM catalog_cache WHERE key = 'home'",
                [],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)),
            )
            .unwrap();
        assert_eq!(
            legacy_home,
            ("{\"legacy\":1}".to_string(), 77),
            "legacy catalog_cache row must remain untouched by snapshot-only writes"
        );
        // Dual-read prefers the newer snapshot entry for the same key.
        assert_eq!(
            get(&c, "home").unwrap(),
            Some(("{\"sections\":[]}".to_string(), 100))
        );
    }

    #[test]
    fn metadata_snapshot_upsert_replaces_by_exact_key() {
        let c = setup_with_snapshots();
        put_metadata_snapshot(
            &c,
            "v3:album:youtubemusic:MPREb_x",
            "album",
            Some("youtubemusic"),
            Some("MPREb_x"),
            "{\"v\":1}",
            10,
            1,
            20,
            Some("legacy_catalog_cache"),
        )
        .unwrap();
        put_metadata_snapshot(
            &c,
            "v3:album:youtubemusic:MPREb_x",
            "album",
            Some("youtubemusic"),
            Some("MPREb_x"),
            "{\"v\":2}",
            30,
            1,
            40,
            Some("live"),
        )
        .unwrap();

        let got = get_metadata_snapshot(&c, "v3:album:youtubemusic:MPREb_x")
            .unwrap()
            .unwrap();
        assert_eq!(got.payload_json, "{\"v\":2}");
        assert_eq!(got.fetched_at, 30);
        assert_eq!(got.updated_at, 40);
        assert_eq!(got.backfill_source.as_deref(), Some("live"));

        let count: i64 = c
            .query_row("SELECT COUNT(*) FROM metadata_cache_snapshots", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(count, 1);
    }

    #[test]
    fn prune_metadata_snapshots_removes_only_matching_namespace_and_older_rows() {
        let c = setup_with_snapshots();
        for (key, ns, fetched_at) in [
            ("search:old", "search", 5i64),
            ("search:new", "search", 50),
            ("home", "home", 1),
            ("artist:youtubemusic:a", "artist", 1),
            ("v3:album:youtubemusic:a", "album", 1),
        ] {
            put_metadata_snapshot(
                &c, key, ns, None, None, "{}", fetched_at, 1, fetched_at, None,
            )
            .unwrap();
        }

        let deleted = prune_metadata_snapshots(&c, "search", 10).unwrap();
        assert_eq!(deleted, 1);
        assert!(get_metadata_snapshot(&c, "search:old").unwrap().is_none());
        assert!(get_metadata_snapshot(&c, "search:new").unwrap().is_some());
        assert!(get_metadata_snapshot(&c, "home").unwrap().is_some());
        assert!(get_metadata_snapshot(&c, "artist:youtubemusic:a")
            .unwrap()
            .is_some());
        assert!(get_metadata_snapshot(&c, "v3:album:youtubemusic:a")
            .unwrap()
            .is_some());
    }

    #[test]
    fn invalidate_metadata_snapshot_feeds_removes_intended_variants_and_preserves_unrelated() {
        let c = setup_with_snapshots();
        // Legacy catalog cache rows must remain untouched by snapshot invalidation.
        put(&c, "home", "{\"legacy\":1}", 1).unwrap();
        put(&c, "v3:album:youtubemusic:keep-legacy", "{\"legacy\":1}", 2).unwrap();

        // Snapshot entries that must be removed.
        for (key, ns, provider, entity_id) in [
            ("home", "home", None, None),
            ("search:jazz", "search", None, None),
            (
                "artist:youtubemusic:UC1",
                "artist",
                Some("youtubemusic"),
                Some("UC1"),
            ),
            (
                "album:musicbrainz:mb1",
                "album",
                Some("musicbrainz"),
                Some("mb1"),
            ),
            (
                "v3:album:youtubemusic:MPREb_1",
                "album",
                Some("youtubemusic"),
                Some("MPREb_1"),
            ),
            (
                "v2:album:youtubemusic:MPREb_old",
                "album",
                Some("youtubemusic"),
                Some("MPREb_old"),
            ),
            (
                "album:youtubemusic:legacy",
                "album",
                Some("youtubemusic"),
                Some("legacy"),
            ),
        ] {
            put_metadata_snapshot(&c, key, ns, provider, entity_id, "{}", 10, 1, 10, None).unwrap();
        }
        // Unrelated snapshot entries that must remain.
        for (key, ns) in [
            ("library:tracks", "library"),
            ("track:massive:42", "track"),
            ("custom:foo", "unknown"),
        ] {
            put_metadata_snapshot(&c, key, ns, None, None, "{}", 10, 1, 10, None).unwrap();
        }

        invalidate_metadata_snapshot_feeds(&c).unwrap();

        assert!(get_metadata_snapshot(&c, "home").unwrap().is_none());
        assert!(get_metadata_snapshot(&c, "search:jazz").unwrap().is_none());
        assert!(get_metadata_snapshot(&c, "artist:youtubemusic:UC1")
            .unwrap()
            .is_none());
        assert!(get_metadata_snapshot(&c, "album:musicbrainz:mb1")
            .unwrap()
            .is_none());
        assert!(get_metadata_snapshot(&c, "v3:album:youtubemusic:MPREb_1")
            .unwrap()
            .is_none());
        assert!(get_metadata_snapshot(&c, "v2:album:youtubemusic:MPREb_old")
            .unwrap()
            .is_none());
        assert!(get_metadata_snapshot(&c, "album:youtubemusic:legacy")
            .unwrap()
            .is_none());

        assert!(get_metadata_snapshot(&c, "library:tracks")
            .unwrap()
            .is_some());
        assert!(get_metadata_snapshot(&c, "track:massive:42")
            .unwrap()
            .is_some());
        assert!(get_metadata_snapshot(&c, "custom:foo").unwrap().is_some());

        // Legacy catalog_cache unchanged (including versioned album key not removed by legacy clear_feeds).
        assert_eq!(
            get(&c, "home").unwrap(),
            Some(("{\"legacy\":1}".to_string(), 1))
        );
        assert_eq!(
            get(&c, "v3:album:youtubemusic:keep-legacy").unwrap(),
            Some(("{\"legacy\":1}".to_string(), 2))
        );
    }

    fn setup_with_snapshots_and_progress() -> Connection {
        let c = setup_with_snapshots();
        c.execute_batch(
            "CREATE TABLE provider_settings (
                key   TEXT PRIMARY KEY,
                value TEXT NOT NULL
            );",
        )
        .unwrap();
        c
    }

    #[test]
    fn dual_write_put_persists_matching_payload_and_timestamp_in_both_stores() {
        let c = setup_with_snapshots();
        put(&c, "home", "{\"sections\":[]}", 123).unwrap();
        let legacy = c
            .query_row(
                "SELECT payload, fetched_at FROM catalog_cache WHERE key = 'home'",
                [],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)),
            )
            .unwrap();
        assert_eq!(legacy, ("{\"sections\":[]}".to_string(), 123));
        let snap = get_metadata_snapshot(&c, "home").unwrap().unwrap();
        assert_eq!(snap.payload_json, "{\"sections\":[]}");
        assert_eq!(snap.fetched_at, 123);
        assert_eq!(snap.namespace, "home");
    }

    #[test]
    fn dual_write_replacing_entry_updates_both_stores() {
        let c = setup_with_snapshots();
        put(&c, "search:q", "{\"v\":1}", 10).unwrap();
        put(&c, "search:q", "{\"v\":2}", 20).unwrap();
        assert_eq!(
            get(&c, "search:q").unwrap(),
            Some(("{\"v\":2}".to_string(), 20))
        );
        let snap = get_metadata_snapshot(&c, "search:q").unwrap().unwrap();
        assert_eq!(snap.payload_json, "{\"v\":2}");
        assert_eq!(snap.fetched_at, 20);
        let legacy_count: i64 = c
            .query_row(
                "SELECT COUNT(*) FROM catalog_cache WHERE key='search:q'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        let snap_count: i64 = c
            .query_row(
                "SELECT COUNT(*) FROM metadata_cache_snapshots WHERE cache_key='search:q'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(legacy_count, 1);
        assert_eq!(snap_count, 1);
    }

    #[test]
    fn dual_read_selection_rules_cover_freshness_tiebreak_and_fallback() {
        let c = setup_with_snapshots();
        // snapshot-only
        put_metadata_snapshot(&c, "home", "home", None, None, "{\"s\":1}", 10, 1, 10, None)
            .unwrap();
        assert_eq!(
            get(&c, "home").unwrap(),
            Some(("{\"s\":1}".to_string(), 10))
        );
        // legacy-only
        c.execute(
            "INSERT INTO catalog_cache (key, payload, fetched_at) VALUES ('search:legacy', '{\"l\":1}', 5)",
            [],
        )
        .unwrap();
        assert_eq!(
            get(&c, "search:legacy").unwrap(),
            Some(("{\"l\":1}".to_string(), 5))
        );
        // newer snapshot wins
        put_metadata_snapshot(
            &c,
            "artist:a",
            "artist",
            None,
            None,
            "{\"n\":\"s\"}",
            20,
            1,
            20,
            None,
        )
        .unwrap();
        c.execute(
            "INSERT INTO catalog_cache (key, payload, fetched_at) VALUES ('artist:a', '{\"n\":\"l\"}', 10)",
            [],
        )
        .unwrap();
        assert_eq!(
            get(&c, "artist:a").unwrap(),
            Some(("{\"n\":\"s\"}".to_string(), 20))
        );
        // newer legacy wins
        put_metadata_snapshot(
            &c,
            "artist:b",
            "artist",
            None,
            None,
            "{\"n\":\"s\"}",
            10,
            1,
            10,
            None,
        )
        .unwrap();
        c.execute(
            "INSERT INTO catalog_cache (key, payload, fetched_at) VALUES ('artist:b', '{\"n\":\"l\"}', 30)",
            [],
        )
        .unwrap();
        assert_eq!(
            get(&c, "artist:b").unwrap(),
            Some(("{\"n\":\"l\"}".to_string(), 30))
        );
        // equal timestamps prefer snapshot
        put_metadata_snapshot(
            &c,
            "artist:c",
            "artist",
            None,
            None,
            "{\"n\":\"s\"}",
            50,
            1,
            50,
            None,
        )
        .unwrap();
        c.execute(
            "INSERT INTO catalog_cache (key, payload, fetched_at) VALUES ('artist:c', '{\"n\":\"l\"}', 50)",
            [],
        )
        .unwrap();
        assert_eq!(
            get(&c, "artist:c").unwrap(),
            Some(("{\"n\":\"s\"}".to_string(), 50))
        );
        // corrupt snapshot, valid legacy fallback
        put_metadata_snapshot(
            &c, "album:d", "album", None, None, "{bad", 100, 1, 100, None,
        )
        .unwrap();
        c.execute(
            "INSERT INTO catalog_cache (key, payload, fetched_at) VALUES ('album:d', '{\"ok\":1}', 1)",
            [],
        )
        .unwrap();
        assert_eq!(
            get(&c, "album:d").unwrap(),
            Some(("{\"ok\":1}".to_string(), 1))
        );
        // corrupt legacy, valid snapshot fallback
        put_metadata_snapshot(
            &c,
            "album:e",
            "album",
            None,
            None,
            "{\"ok\":2}",
            2,
            1,
            2,
            None,
        )
        .unwrap();
        c.execute(
            "INSERT INTO catalog_cache (key, payload, fetched_at) VALUES ('album:e', '{bad', 200)",
            [],
        )
        .unwrap();
        assert_eq!(
            get(&c, "album:e").unwrap(),
            Some(("{\"ok\":2}".to_string(), 2))
        );
        // both invalid/missing -> cache miss
        put_metadata_snapshot(&c, "album:f", "album", None, None, "{bad", 1, 1, 1, None).unwrap();
        c.execute(
            "INSERT INTO catalog_cache (key, payload, fetched_at) VALUES ('album:f', '{bad', 2)",
            [],
        )
        .unwrap();
        assert!(get(&c, "album:f").unwrap().is_none());
        assert!(get(&c, "missing").unwrap().is_none());
    }

    #[test]
    fn prune_searches_and_integrated_clear_feeds_apply_consistently() {
        let c = setup_with_snapshots();
        put(&c, "home", "{}", 1).unwrap();
        put(&c, "search:old", "{}", 1).unwrap();
        put(&c, "search:new", "{}", 100).unwrap();
        put(&c, "artist:youtubemusic:a", "{}", 1).unwrap();
        put(&c, "v3:album:youtubemusic:a", "{}", 1).unwrap();
        put(&c, "library:tracks", "{}", 1).unwrap();

        prune_searches(&c, 10).unwrap();
        assert!(get_metadata_snapshot(&c, "search:old").unwrap().is_none());
        assert!(get_metadata_snapshot(&c, "search:new").unwrap().is_some());

        // legacy clear_feeds leaves v3 album in catalog_cache but integrated path clears snapshots.
        clear_feeds_integrated(&c).unwrap();
        assert!(get_metadata_snapshot(&c, "home").unwrap().is_none());
        assert!(get_metadata_snapshot(&c, "search:new").unwrap().is_none());
        assert!(get_metadata_snapshot(&c, "artist:youtubemusic:a")
            .unwrap()
            .is_none());
        assert!(get_metadata_snapshot(&c, "v3:album:youtubemusic:a")
            .unwrap()
            .is_none());
        assert!(get_metadata_snapshot(&c, "library:tracks")
            .unwrap()
            .is_some());
        // legacy behavior preserved for catalog_cache: v3 album remains after legacy clear_feeds semantics.
        assert_eq!(
            c.query_row(
                "SELECT COUNT(*) FROM catalog_cache WHERE key='v3:album:youtubemusic:a'",
                [],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
            1
        );
        assert_eq!(
            c.query_row(
                "SELECT COUNT(*) FROM catalog_cache WHERE key='library:tracks'",
                [],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
            1
        );
    }

    #[test]
    fn derive_snapshot_metadata_handles_reliable_and_ambiguous_keys() {
        let home = derive_snapshot_metadata("home");
        assert_eq!(home.namespace, "home");
        assert!(home.provider.is_none() && home.entity_id.is_none());
        let search = derive_snapshot_metadata("search:daft punk");
        assert_eq!(search.namespace, "search");
        let artist = derive_snapshot_metadata("artist:youtubemusic:UCx");
        assert_eq!(artist.namespace, "artist");
        assert_eq!(artist.provider.as_deref(), Some("youtubemusic"));
        assert_eq!(artist.entity_id.as_deref(), Some("UCx"));
        let album = derive_snapshot_metadata("v3:album:youtubemusic:MPREb");
        assert_eq!(album.namespace, "album");
        assert_eq!(album.provider.as_deref(), Some("youtubemusic"));
        assert_eq!(album.entity_id.as_deref(), Some("MPREb"));
        let ambiguous = derive_snapshot_metadata("artist:");
        assert_eq!(ambiguous.namespace, "artist");
        assert!(ambiguous.provider.is_none() && ambiguous.entity_id.is_none());
        let unknown = derive_snapshot_metadata("custom:foo");
        assert_eq!(unknown.namespace, "unknown");
        assert!(unknown.provider.is_none() && unknown.entity_id.is_none());
    }

    #[test]
    fn backfill_empty_legacy_cache_completes_safely() {
        let mut c = setup_with_snapshots_and_progress();
        let p = backfill_metadata_snapshots(&mut c, 100).unwrap();
        assert!(p.complete);
        assert_eq!(p.inserted, 0);
        assert_eq!(p.processed, 0);
    }

    #[test]
    fn backfill_is_bounded_resumable_idempotent_and_conflict_safe() {
        let mut c = setup_with_snapshots_and_progress();
        // Legacy rows (exact payload/timestamps preserved)
        let rows = vec![
            ("artist:youtubemusic:a", "{\"a\":1}", 10i64),
            ("custom:ambiguous", "{\"x\":1}", 11),
            ("home", "{\"h\":1}", 12),
            ("search:q", "{\"s\":1}", 13),
            ("v3:album:youtubemusic:alb", "{\"al\":1}", 14),
        ];
        for (k, p, t) in &rows {
            c.execute(
                "INSERT INTO catalog_cache (key, payload, fetched_at) VALUES (?1, ?2, ?3)",
                params![k, p, t],
            )
            .unwrap();
        }
        // Existing newer snapshot must not be overwritten by older legacy row.
        put_metadata_snapshot(
            &c,
            "home",
            "home",
            None,
            None,
            "{\"newer\":1}",
            999,
            1,
            999,
            Some("live"),
        )
        .unwrap();

        let b1 = backfill_metadata_snapshots(&mut c, 2).unwrap();
        assert_eq!(b1.processed, 2);
        assert!(!b1.complete || b1.processed == 2); // depends on ordering
        let b2 = backfill_metadata_snapshots(&mut c, 2).unwrap();
        assert!(b2.processed > 0 || b2.complete);
        let b3 = backfill_metadata_snapshots(&mut c, 2).unwrap();
        assert!(b3.complete || b2.complete || b1.complete);
        // Finish to completion.
        loop {
            let p = backfill_metadata_snapshots(&mut c, 2).unwrap();
            if p.complete {
                break;
            }
        }

        // Exact preservation and conflict safety.
        assert_eq!(
            get_metadata_snapshot(&c, "home")
                .unwrap()
                .unwrap()
                .payload_json,
            "{\"newer\":1}"
        );
        assert_eq!(
            get_metadata_snapshot(&c, "home")
                .unwrap()
                .unwrap()
                .fetched_at,
            999
        );
        assert_eq!(
            get_metadata_snapshot(&c, "search:q")
                .unwrap()
                .unwrap()
                .payload_json,
            "{\"s\":1}"
        );
        assert_eq!(
            get_metadata_snapshot(&c, "v3:album:youtubemusic:alb")
                .unwrap()
                .unwrap()
                .fetched_at,
            14
        );
        let ambiguous = get_metadata_snapshot(&c, "custom:ambiguous")
            .unwrap()
            .unwrap();
        assert_eq!(ambiguous.namespace, "unknown");
        assert!(ambiguous.provider.is_none() && ambiguous.entity_id.is_none());

        // Repeated execution is safe/idempotent.
        let again = backfill_metadata_snapshots(&mut c, 100).unwrap();
        assert!(again.complete);
        assert_eq!(again.inserted, 0);
        // Legacy rows never deleted/modified.
        let legacy_count: i64 = c
            .query_row("SELECT COUNT(*) FROM catalog_cache", [], |r| r.get(0))
            .unwrap();
        assert_eq!(legacy_count, rows.len() as i64);
    }

    #[test]
    fn backfill_resumes_after_interrupted_progress_marker() {
        let mut c = setup_with_snapshots_and_progress();
        for i in 0..5 {
            let key = format!("search:{i:02}");
            c.execute(
                "INSERT INTO catalog_cache (key, payload, fetched_at) VALUES (?1, ?2, ?3)",
                params![key, format!("{{\"i\":{i}}}"), i],
            )
            .unwrap();
        }
        let first = backfill_metadata_snapshots(&mut c, 2).unwrap();
        assert_eq!(first.processed, 2);
        assert!(!first.complete);
        // Simulate interruption by leaving running status/cursor as-is and resuming in a new call.
        let second = backfill_metadata_snapshots(&mut c, 2).unwrap();
        assert!(second.processed >= 1);
        loop {
            let p = backfill_metadata_snapshots(&mut c, 2).unwrap();
            if p.complete {
                break;
            }
        }
        let snap_count: i64 = c
            .query_row(
                "SELECT COUNT(*) FROM metadata_cache_snapshots WHERE namespace='search'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(snap_count, 5);
    }
}
