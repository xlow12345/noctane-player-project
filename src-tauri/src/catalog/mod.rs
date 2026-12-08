//! Online music catalog: YouTube Music via the internal InnerTube API, normalized models,
//! stream verification, de-duplication and a SQLite-backed cache. Only full-length tracks
//! are ever exposed for playback.

mod cache;
pub mod commands;
pub mod config;
mod dedupe;
mod http;
mod massive;
mod matcher;
pub mod model;
mod provider;
pub mod service;
mod soundcloud;
mod verify;
mod youtubemusic;

#[cfg(test)]
mod live_tests;
