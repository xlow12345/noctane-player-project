//! Provider-independent catalog models (compatibility re-export).
//!
//! The canonical implementation lives in `noctane-music-core`. This module keeps the
//! existing `crate::catalog::model` path stable for the Tauri app.
pub use noctane_music_core::catalog::model::*;
