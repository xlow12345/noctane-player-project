//! Catalog deduplication (compatibility re-export).
//!
//! The canonical implementation lives in `noctane-music-core`. This module keeps the
//! existing `crate::catalog::dedupe` path stable for the Tauri app.
pub(super) use noctane_music_core::catalog::dedupe::same_recording;
pub use noctane_music_core::catalog::dedupe::{
    dedupe_albums, dedupe_artists, dedupe_tracks, interleave, normalize, title_key,
};
