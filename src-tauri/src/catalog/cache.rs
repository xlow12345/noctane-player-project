use rusqlite::Connection;

use crate::error::AppResult;

pub fn now() -> i64 {
    noctane_music_core::catalog::cache::now()
}

/// Returns the stored JSON payload and when it was fetched (snapshot-aware dual-read).
pub fn get(conn: &Connection, key: &str) -> AppResult<Option<(String, i64)>> {
    noctane_music_core::catalog::cache::get(conn, key).map_err(Into::into)
}

/// Dual-write: persists matching payload and fetched_at to snapshot store (if present) and legacy catalog_cache.
pub fn put(conn: &Connection, key: &str, payload: &str, fetched_at: i64) -> AppResult<()> {
    noctane_music_core::catalog::cache::put(conn, key, payload, fetched_at).map_err(Into::into)
}

/// Keeps the cache from growing without bound: search results are only useful for a while.
/// Preserves legacy catalog_cache behavior and prunes snapshot search namespace when present.
pub fn prune_searches(conn: &Connection, older_than: i64) -> AppResult<()> {
    noctane_music_core::catalog::cache::prune_searches(conn, older_than).map_err(Into::into)
}

/// Legacy feed invalidation behavior (unchanged). Does not modify snapshot store.
pub fn clear_feeds(conn: &Connection) -> AppResult<()> {
    noctane_music_core::catalog::cache::clear_feeds(conn).map_err(Into::into)
}

/// Integrated invalidation: legacy clear_feeds behavior plus corrected snapshot invalidation
/// (including versioned album keys such as v3:album:*). Does not modify unrelated entries.
pub fn clear_feeds_integrated(conn: &Connection) -> AppResult<()> {
    noctane_music_core::catalog::cache::clear_feeds_integrated(conn).map_err(Into::into)
}

/// Bounded, resumable, idempotent metadata snapshot backfill from legacy catalog_cache.
/// Uses ON CONFLICT(cache_key) DO NOTHING so legacy rows never overwrite existing/newer snapshots.
pub fn backfill_metadata_snapshots(
    conn: &Connection,
    batch_size: usize,
) -> AppResult<noctane_music_core::catalog::cache::BackfillProgress> {
    noctane_music_core::catalog::cache::backfill_metadata_snapshots(conn, batch_size)
        .map_err(Into::into)
}

/// Low-level metadata snapshot primitives and types.
pub use noctane_music_core::catalog::cache::{
    derive_snapshot_metadata, get_metadata_snapshot, invalidate_metadata_snapshot_feeds,
    prune_metadata_snapshots, put_metadata_snapshot, BackfillProgress, BackfillStatus,
    DerivedSnapshotMetadata, MetadataSnapshot,
};
