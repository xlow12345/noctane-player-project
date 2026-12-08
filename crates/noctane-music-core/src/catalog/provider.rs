//! Shared provider contract for catalog sources.
//!
//! This module defines the core, object-safe `CatalogProvider` trait and related
//! types. It is intentionally independent of the desktop `Provider` trait:
//! no `Settings`, no `AppResult`/desktop error types, no Tauri/SQLite/keyring/
//! frontend dependencies. Runtime resources (HTTP clients, identity, logger,
//! provider-specific state) and typed credentials are owned by each concrete
//! provider instance (constructors added in later stages).

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use crate::catalog::model::{
    AlbumDetail, ArtistDetail, Capabilities, CatalogAlbum, CatalogArtist, CatalogTrack, HomeFeed,
    Page, PageRequest, ProviderId, ResolvedPlayback,
};
use crate::error::{CatalogError, CatalogResult};

/// Result of a combined search that returns tracks, artists and albums from a
/// single request. Providers that can't do a combined search keep the default
/// implementation, which reports unsupported.
#[derive(Debug, Clone)]
pub struct SearchAllResult {
    pub tracks: Vec<CatalogTrack>,
    pub artists: Vec<CatalogArtist>,
    pub albums: Vec<CatalogAlbum>,
}

/// Stable identity of a provider instance.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProviderIdentity {
    pub id: ProviderId,
    pub name: &'static str,
}

/// Optional diagnostics sink for provider implementations.
/// Core never depends on desktop logging globals.
pub trait CatalogLogger: Send + Sync {
    fn event(&self, provider: ProviderId, event: &'static str, details: Option<&str>);
}

/// Default no-op logger.
#[derive(Debug, Default, Clone, Copy)]
pub struct NoopLogger;

impl CatalogLogger for NoopLogger {
    fn event(&self, _provider: ProviderId, _event: &'static str, _details: Option<&str>) {}
}

type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = CatalogResult<T>> + Send + 'a>>;

/// Shared, object-safe provider contract.
pub trait CatalogProvider: Send + Sync {
    /// Stable identity of this provider.
    fn identity(&self) -> ProviderIdentity;

    /// Capabilities this provider genuinely supports.
    fn capabilities(&self) -> Capabilities;

    fn search_tracks(
        &self,
        _query: &str,
        _page: &PageRequest,
    ) -> BoxFuture<'_, Page<CatalogTrack>> {
        let name = self.identity().name;
        Box::pin(async move { Err(CatalogError::unsupported(name, "track search")) })
    }

    fn search_artists(
        &self,
        _query: &str,
        _page: &PageRequest,
    ) -> BoxFuture<'_, Page<CatalogArtist>> {
        let name = self.identity().name;
        Box::pin(async move { Err(CatalogError::unsupported(name, "artist search")) })
    }

    fn search_albums(
        &self,
        _query: &str,
        _page: &PageRequest,
    ) -> BoxFuture<'_, Page<CatalogAlbum>> {
        let name = self.identity().name;
        Box::pin(async move { Err(CatalogError::unsupported(name, "album search")) })
    }

    fn search_all(&self, _query: &str, _page: &PageRequest) -> BoxFuture<'_, SearchAllResult> {
        let name = self.identity().name;
        Box::pin(async move { Err(CatalogError::unsupported(name, "combined search")) })
    }

    fn popular_tracks(&self, _limit: u32) -> BoxFuture<'_, Vec<CatalogTrack>> {
        let name = self.identity().name;
        Box::pin(async move { Err(CatalogError::unsupported(name, "popular tracks")) })
    }

    fn artist(&self, _id: &str, _albums: &PageRequest) -> BoxFuture<'_, ArtistDetail> {
        let name = self.identity().name;
        Box::pin(async move { Err(CatalogError::unsupported(name, "artist pages")) })
    }

    fn artist_albums(&self, _id: &str, _page: &PageRequest) -> BoxFuture<'_, Page<CatalogAlbum>> {
        let name = self.identity().name;
        Box::pin(async move { Err(CatalogError::unsupported(name, "paged discographies")) })
    }

    fn album(&self, _id: &str) -> BoxFuture<'_, AlbumDetail> {
        let name = self.identity().name;
        Box::pin(async move { Err(CatalogError::unsupported(name, "album pages")) })
    }

    fn home_feed(&self) -> BoxFuture<'_, HomeFeed> {
        let name = self.identity().name;
        Box::pin(async move { Err(CatalogError::unsupported(name, "home feed")) })
    }

    fn watch_next(&self, _id: &str, _limit: u32) -> BoxFuture<'_, Vec<CatalogTrack>> {
        let name = self.identity().name;
        Box::pin(async move {
            Err(CatalogError::unsupported(
                name,
                "watch next / related tracks",
            ))
        })
    }

    fn resolve_stream(&self, _id: &str) -> BoxFuture<'_, ResolvedPlayback> {
        let name = self.identity().name;
        Box::pin(async move { Err(CatalogError::unsupported(name, "audio playback")) })
    }

    fn report_play(
        &self,
        _track: &str,
        _release: &str,
        _seconds: u32,
        _reason: &str,
    ) -> BoxFuture<'_, ()> {
        Box::pin(async move { Ok(()) })
    }

    fn check(&self) -> BoxFuture<'_, ()> {
        let name = self.identity().name;
        Box::pin(async move { Err(CatalogError::unsupported(name, "connection check")) })
    }
}

/// Marker helper to assert object safety at compile time.
#[allow(dead_code)]
fn _assert_object_safe(_: &Arc<dyn CatalogProvider>) {}
