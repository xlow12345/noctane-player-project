//! Stream URL verification (compatibility re-export).
//!
//! The canonical implementation lives in `noctane-music-core`. This module keeps the
//! existing `crate::catalog::verify` path stable for the Tauri app.
pub use noctane_music_core::catalog::verify::{check_audio_url, check_many};
