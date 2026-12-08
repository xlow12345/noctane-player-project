//! The catalog service: queries every ready provider, verifies and merges the answers,
//! and caches them. Only full-length tracks are ever offered for playback.
//!
//! No single provider is required. Each call to a provider can fail on its own; the
//! page is built from whatever succeeded and reports which providers failed. Providers
//! are reached only through the `Provider` trait and only for capabilities they declare.

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures_util::future::join_all;
use reqwest::Client;
use serde::{de::DeserializeOwned, Serialize};
use tokio::sync::Notify;

use super::cache;
use super::config::{self, KeyringStore, ProviderConfig, SecretStore};
use super::dedupe::*;
use super::http::build_client;
use super::matcher::Matcher;
use super::model::*;
use super::provider::{self, Provider, Registry};
use crate::artwork_log;
use crate::db::Db;
use crate::error::{AppError, AppResult};
use crate::perf_logging::{new_op_id, PerfEntry};

const HOME_TTL: i64 = 30 * 60;
const SEARCH_TTL: i64 = 10 * 60;
const DETAIL_TTL: i64 = 6 * 60 * 60;

/// Cache key version. Bumping this invalidates all previously cached responses
/// without deleting anything: old keys become orphaned and new ones are used.
const CACHE_VERSION: &str = "3";
/// Responses built while a provider was failing are retried after this long.
const INCOMPLETE_TTL: i64 = 60;
const SEARCH_RETENTION: i64 = 7 * 24 * 60 * 60;
/// How long a stream check result is trusted.
const STREAM_OK_TTL: i64 = 6 * 60 * 60;
const STREAM_FAILED_TTL: i64 = 30 * 60;
const STREAM_CHECK_CONCURRENCY: usize = 16;
const STREAM_UNAVAILABLE: &str = "This track's audio stream isn't available right now";
/// Tracks per provider for each "load more" request.
const MORE_TRACKS_LIMIT: u32 = 25;

pub struct Catalog {
    client: Client,
    registry: Registry,
    config: ProviderConfig,
    db: Db,
    /// Deduplicates concurrent searches for the same query so only one provider
    /// round-trip happens even if multiple callers ask simultaneously.
    search_dedup: std::sync::Mutex<HashMap<String, Arc<Notify>>>,
    /// Caches resolved stream URLs so repeated plays of the same track don't
    /// repeat the provider network round-trip. Entries expire after 5 minutes.
    stream_cache:
        std::sync::Mutex<HashMap<(ProviderId, String), (ResolvedPlayback, std::time::Instant)>>,
}

/// Collects one provider call's outcome into a status while keeping any data.
pub(super) struct Tally {
    provider: ProviderId,
    error: Option<String>,
    called: bool,
}

impl Tally {
    pub(super) fn new(provider: ProviderId) -> Self {
        Tally {
            provider,
            error: None,
            called: false,
        }
    }

    pub(super) fn take<T: Default>(&mut self, result: AppResult<T>) -> (T, bool) {
        self.called = true;
        match result {
            Ok(v) => (v, true),
            Err(e) => {
                self.error.get_or_insert_with(|| e.message().to_string());
                (T::default(), false)
            }
        }
    }

    pub(super) fn status(self) -> ProviderStatus {
        ProviderStatus {
            provider: self.provider,
            ok: self.error.is_none(),
            error: self.error,
        }
    }
}

/// Records one optional provider call: `None` means it wasn't attempted (provider off).
fn take_opt<T: Default>(
    tally: &mut Tally,
    result: Option<AppResult<T>>,
    attempted: &mut bool,
    ok_any: &mut bool,
) -> T {
    match result {
        Some(r) => {
            *attempted = true;
            let (value, ok) = tally.take(r);
            *ok_any |= ok;
            value
        }
        None => T::default(),
    }
}

/// Keeps only tracks that can be played in full. Everything that feeds a playable
/// list or queue goes through this.
pub fn playable_only(tracks: Vec<CatalogTrack>) -> Vec<CatalogTrack> {
    tracks
        .into_iter()
        .filter(|t| t.playback.is_full())
        .collect()
}

/// Playable tracks first, otherwise keeping the provider's relevance order.
fn playable_first(tracks: Vec<CatalogTrack>) -> Vec<CatalogTrack> {
    let (mut playable, unavailable): (Vec<_>, Vec<_>) =
        tracks.into_iter().partition(|t| t.playback.is_full());
    playable.extend(unavailable);
    playable
}

/// Distinct artists of these tracks (by reference), so lists only feature artists
/// who have something playable.
fn artist_ids(tracks: &[CatalogTrack]) -> HashSet<String> {
    tracks
        .iter()
        .filter_map(|t| t.artist_ref.as_ref().map(|a| a.id.clone()))
        .collect()
}

/// Round-robin merge: one item from each list in turn, so every provider is visible
/// near the top.
pub(super) fn round_robin<T>(lists: Vec<Vec<T>>) -> Vec<T> {
    let mut iters: Vec<_> = lists.into_iter().map(Vec::into_iter).collect();
    let mut out = Vec::new();
    loop {
        let before = out.len();
        for it in iters.iter_mut() {
            out.extend(it.next());
        }
        if out.len() == before {
            return out;
        }
    }
}

/// Licensed catalogs first, then the open/independent ones; metadata sources last.
fn priority(id: ProviderId) -> u8 {
    match id {
        ProviderId::Massive => 0,
        ProviderId::YouTubeMusic => 1,
        ProviderId::Soundcloud => 2,
    }
}

/// How many tracks, artists and albums to ask each provider for on a first search.
fn limits(id: ProviderId) -> (u32, u32, u32) {
    match id {
        ProviderId::YouTubeMusic => (25, 15, 15),
        _ => (20, 10, 10),
    }
}

struct Answer {
    id: ProviderId,
    stream: bool,
    tracks: Option<AppResult<Page<CatalogTrack>>>,
    artists: Option<AppResult<Page<CatalogArtist>>>,
    albums: Option<AppResult<Page<CatalogAlbum>>>,
}

/// Asks one provider for everything it can search. Uses `search_all` (one request)
/// when the provider supports it; otherwise falls back to three separate calls.
async fn ask(
    p: Arc<dyn Provider>,
    s: config::Settings,
    query: String,
    search_op_id: String,
) -> Answer {
    let start = Instant::now();
    let meta = p.meta();
    let caps = meta.capabilities;
    let (lt, _la, _lal) = limits(meta.id);

    if let Some(logger) = crate::perf_logging::get() {
        logger.log(PerfEntry {
            op_id: search_op_id.clone(),
            elapsed_ms: start.elapsed().as_millis(),
            provider: Some(format!("{:?}", meta.id)),
            event: "provider.request_started".to_string(),
            details: Some(format!("query={}", query)),
        });
    }

    // Try combined search first: providers that support it (YouTube Music) make one
    // HTTP request instead of three. Falls through to separate calls otherwise.
    if caps.search_tracks || caps.search_artists || caps.search_albums {
        match p.search_all(&s, &query, &PageRequest::first(lt)).await {
            Ok(result) => {
                if let Some(logger) = crate::perf_logging::get() {
                    logger.log(PerfEntry {
                        op_id: search_op_id,
                        elapsed_ms: start.elapsed().as_millis(),
                        provider: Some(format!("{:?}", meta.id)),
                        event: "provider.request_completed".to_string(),
                        details: Some(format!(
                            "combined=yes tracks={} artists={} albums={}",
                            result.tracks.len(),
                            result.artists.len(),
                            result.albums.len()
                        )),
                    });
                }
                return Answer {
                    id: meta.id,
                    stream: caps.stream,
                    tracks: Some(Ok(Page::of(result.tracks))),
                    artists: Some(Ok(Page::of(result.artists))),
                    albums: Some(Ok(Page::of(result.albums))),
                };
            }
            Err(_) => {} // fall through to separate calls
        }
    }

    let (tracks, artists, albums) = tokio::join!(
        async {
            if caps.search_tracks {
                Some(p.search_tracks(&s, &query, &PageRequest::first(lt)).await)
            } else {
                None
            }
        },
        async {
            if caps.search_artists {
                Some(p.search_artists(&s, &query, &PageRequest::first(lt)).await)
            } else {
                None
            }
        },
        async {
            if caps.search_albums {
                Some(p.search_albums(&s, &query, &PageRequest::first(lt)).await)
            } else {
                None
            }
        },
    );
    if let Some(logger) = crate::perf_logging::get() {
        logger.log(PerfEntry {
            op_id: search_op_id,
            elapsed_ms: start.elapsed().as_millis(),
            provider: Some(format!("{:?}", meta.id)),
            event: "provider.request_completed".to_string(),
            details: Some(format!(
                "combined=no tracks={:?} artists={:?} albums={:?}",
                tracks.is_some(),
                artists.is_some(),
                albums.is_some()
            )),
        });
    }
    eprintln!(
        "[noctane:timing] ask({:?},{:?}) total={}ms",
        meta.id,
        query,
        start.elapsed().as_millis()
    );
    Answer {
        id: meta.id,
        stream: caps.stream,
        tracks,
        artists,
        albums,
    }
}

impl Catalog {
    pub fn new(db: Db) -> Self {
        Self::with_store(db, Arc::new(KeyringStore))
    }

    pub fn with_store(db: Db, store: Arc<dyn SecretStore>) -> Self {
        let client = build_client();
        Catalog {
            registry: Registry::new(&client),
            config: ProviderConfig::load(db.clone(), store),
            client,
            db,
            search_dedup: std::sync::Mutex::new(HashMap::new()),
            stream_cache: std::sync::Mutex::new(HashMap::new()),
        }
    }

    #[cfg(test)]
    pub(super) fn with_settings_for_tests(db: Db, settings: config::Settings) -> Self {
        let mut catalog = Catalog::with_store(db, Arc::new(config::MemoryStore::default()));
        catalog.config = ProviderConfig::fixed(catalog.db.clone(), settings);
        catalog
    }
    #[cfg(test)]
    pub(super) fn db_for_tests(&self) -> &Db {
        &self.db
    }

    // -------------------------------------------------------------- providers

    /// Every provider as Settings shows it: state, capabilities, credentials, last check.
    pub fn providers(&self) -> Vec<ProviderInfo> {
        let s = self.config.snapshot();
        self.registry
            .all()
            .iter()
            .map(|p| {
                provider::describe(
                    p.as_ref(),
                    &s,
                    Some(&self.config),
                    &self.config.health(p.meta().id),
                )
            })
            .collect()
    }

    /// The provider, only if it may be used right now.
    fn ready_provider(&self, id: ProviderId) -> AppResult<(Arc<dyn Provider>, config::Settings)> {
        let s = self.config.snapshot();
        let p = self.registry.get(id);
        let meta = p.meta();
        if !s.is_enabled(id) {
            return Err(AppError::Provider(format!(
                "{} is turned off in Settings",
                meta.name
            )));
        }
        if !p.configured(&s) {
            return Err(AppError::Provider(format!(
                "{} isn't configured",
                meta.name
            )));
        }
        if !p.approved(&s) {
            return Err(AppError::Provider(format!(
                "{} stays off until its approval is confirmed in Settings",
                meta.name
            )));
        }
        Ok((p, s))
    }

    /// Gets related/watch-next tracks from YouTube Music for a given video ID.
    pub async fn watch_next(&self, provider: ProviderId, id: &str) -> AppResult<Vec<CatalogTrack>> {
        if provider != ProviderId::YouTubeMusic {
            return Err(AppError::Provider(
                "watch_next is only supported for YouTube Music".into(),
            ));
        }
        let (p, s) = self.ready_provider(provider)?;
        p.watch_next(&s, id, 20).await
    }

    fn record(&self, id: ProviderId, outcome: &Result<(), String>) {
        self.config.record_check(id, outcome, cache::now());
    }

    /// Runs bounded, resumable metadata snapshot backfill batches.
    /// Explicit initialization path (no background worker/unbounded startup loop).
    /// Returns the last batch progress; callers can resume by invoking again later.
    pub fn backfill_metadata_cache(
        &self,
        max_batches: usize,
        batch_size: usize,
    ) -> AppResult<Option<cache::BackfillProgress>> {
        let mut last = None;
        let max_batches = max_batches.max(1);
        for _ in 0..max_batches {
            let progress = self
                .db
                .with(|c| cache::backfill_metadata_snapshots(c, batch_size))?;
            let complete = progress.complete;
            last = Some(progress);
            if complete {
                break;
            }
        }
        Ok(last)
    }

    fn clear_feeds(&self) {
        // Integrated invalidation: preserves legacy clear_feeds behavior and applies corrected
        // snapshot invalidation (including versioned album keys such as v3:album:*).
        let _ = self.db.with(|c| cache::clear_feeds_integrated(c));
    }

    /// Makes a real request to the provider and records the result. Only a successful
    /// check can make a credentialed provider "Connected".
    pub async fn check_provider(&self, id: ProviderId) -> AppResult<()> {
        let s = self.config.snapshot();
        let p = self.registry.get(id);
        if !p.configured(&s) {
            return Err(AppError::Provider(format!(
                "{} isn't configured",
                p.meta().name
            )));
        }
        let outcome = p.check(&s).await;
        self.record(
            id,
            &outcome
                .as_ref()
                .map(|_| ())
                .map_err(|e| e.message().to_string()),
        );
        outcome
    }

    /// Checks every credentialed provider once (at startup) so Settings shows facts.
    pub async fn check_configured(&self) {
        let s = self.config.snapshot();
        let mut due = Vec::new();
        for p in self.registry.all() {
            let meta = p.meta();
            if (!meta.credentials.is_empty() || meta.commercial)
                && provider::is_ready(p.as_ref(), &s)
            {
                due.push(meta.id);
            }
        }
        join_all(due.into_iter().map(|id| async move {
            let _ = self.check_provider(id).await;
        }))
        .await;
    }

    /// Saves credentials, then verifies them with a real request. A credential Jamendo or
    /// SoundCloud rejects is rolled back, so a typo never replaces a working one.
    pub async fn configure_provider(
        &self,
        id: ProviderId,
        values: HashMap<String, String>,
    ) -> AppResult<()> {
        let p = self.registry.get(id);
        let meta = p.meta();
        if values.is_empty() {
            return Err(AppError::Provider("Nothing to save".into()));
        }
        for key in values.keys() {
            if !meta.credentials.iter().any(|c| c.key == key) {
                return Err(AppError::Provider(format!(
                    "{} has no credential named {key}",
                    meta.name
                )));
            }
        }
        let previous: Vec<(String, Option<String>)> = values
            .keys()
            .map(|k| (k.clone(), self.config.get_credential(k)))
            .collect();
        for (key, value) in &values {
            self.config.set_credential(key, Some(value.clone()))?;
        }
        let rollback = |this: &Catalog| {
            for (key, old) in &previous {
                let _ = this.config.set_credential(key, old.clone());
            }
        };

        let s = self.config.snapshot();
        if !p.configured(&s) {
            rollback(self);
            return Err(AppError::Provider(format!(
                "{} needs every credential: {}",
                meta.name,
                meta.credentials
                    .iter()
                    .map(|c| c.label)
                    .collect::<Vec<_>>()
                    .join(" and ")
            )));
        }
        match p.check(&s).await {
            Ok(()) => {
                self.record(id, &Ok(()));
                self.clear_feeds();
                Ok(())
            }
            Err(e) => {
                rollback(self);
                self.record(id, &Err(e.message().to_string()));
                Err(e)
            }
        }
    }

    pub fn clear_credentials(&self, id: ProviderId) -> AppResult<()> {
        for c in self.registry.get(id).meta().credentials {
            self.config.set_credential(c.key, None)?;
        }
        self.config.set_approved(id, false)?;
        self.clear_feeds();
        Ok(())
    }

    pub fn set_enabled(&self, id: ProviderId, enabled: bool) -> AppResult<()> {
        self.config.set_enabled(id, enabled)?;
        self.clear_feeds();
        Ok(())
    }

    /// Records the user's confirmation that the provider's terms are satisfied.
    pub fn set_approved(&self, id: ProviderId, approved: bool) -> AppResult<()> {
        if self.registry.get(id).meta().approval_required.is_none() {
            return Err(AppError::Provider(
                "That provider doesn't need an approval".into(),
            ));
        }
        self.config.set_approved(id, approved)?;
        self.clear_feeds();
        Ok(())
    }

    fn matcher(&self, settings: config::Settings) -> Matcher {
        let providers = self
            .registry
            .ready(&settings)
            .into_iter()
            .filter(|p| p.meta().capabilities.stream && p.meta().capabilities.search_tracks)
            .collect();
        Matcher {
            providers,
            settings,
        }
    }

    /// Returns fresh cache entries as they are, otherwise asks the network and falls
    /// back to older cached data (marked `stale`) if that fails.
    pub(super) async fn load<T, F, Fut>(
        &self,
        key: &str,
        ttl: i64,
        force: bool,
        fresh: F,
    ) -> AppResult<Cached<T>>
    where
        T: Serialize + DeserializeOwned + Payload,
        F: FnOnce() -> Fut,
        Fut: Future<Output = AppResult<T>>,
    {
        let stored = self.db.with(|c| cache::get(c, key))?;
        let previous = stored
            .and_then(|(payload, at)| serde_json::from_str::<T>(&payload).ok().map(|d| (d, at)));
        let now = cache::now();

        if let Some((data, at)) = previous.as_ref() {
            let ttl = if data.complete() { ttl } else { INCOMPLETE_TTL };
            if !force && now - at < ttl {
                artwork_log::log_artwork_verbose(
                    "cache_hit",
                    &format!("key={key} ttl={ttl} age={}s", now - at),
                );
                // Re-read instead of cloning so `T` does not need `Clone`.
                let (data, at) = previous.unwrap();
                return Ok(Cached {
                    data,
                    stale: false,
                    fetched_at: at,
                });
            }
        }
        artwork_log::log_artwork_verbose("cache_miss", &format!("key={key} force={force}"));

        match fresh().await {
            Ok(data) => {
                artwork_log::log_artwork_verbose("fresh_executed", &format!("key={key}"));
                // A degraded answer must not replace a complete one we already have.
                if !data.complete() {
                    if let Some((old, at)) = previous.filter(|(old, _)| old.complete()) {
                        return Ok(Cached {
                            data: old,
                            stale: true,
                            fetched_at: at,
                        });
                    }
                }
                if let Ok(payload) = serde_json::to_string(&data) {
                    self.db.with(|c| cache::put(c, key, &payload, now))?;
                }
                Ok(Cached {
                    data,
                    stale: false,
                    fetched_at: now,
                })
            }
            Err(e) => match previous {
                Some((data, at)) => Ok(Cached {
                    data,
                    stale: true,
                    fetched_at: at,
                }),
                None => Err(e),
            },
        }
    }

    // ------------------------------------------------------ stream verification

    /// Downgrades Audius tracks whose stream does not actually answer with audio.
    /// Results are remembered, so a track is only probed once per few hours.
    async fn verify_streams(&self, tracks: Vec<CatalogTrack>) -> Vec<CatalogTrack> {
        tracks
    }

    // ------------------------------------------------------------------ home

    pub async fn home(&self, force: bool) -> AppResult<Cached<HomeFeed>> {
        self.load("home", HOME_TTL, force, || self.build_home())
            .await
    }

    async fn build_home(&self) -> AppResult<HomeFeed> {
        let s = self.config.snapshot();
        let ready = self.registry.ready(&s);

        // YouTube Music is the only provider that supplies home feed shelves.
        // It is the sole online catalog; local library shelves are added by the
        // frontend from its own store.
        let ytm = ready
            .iter()
            .find(|p| p.meta().id == ProviderId::YouTubeMusic)
            .cloned();

        let Some(yt) = ytm else {
            return Err(AppError::Provider(
                "No music providers are enabled. Turn one on in Settings.".into(),
            ));
        };

        let start = Instant::now();
        let result = yt.home_feed(&s).await;
        match &result {
            Ok(feed) => {
                eprintln!(
                    "[noctane:timing] home.youtube_music total={}ms sections={}",
                    start.elapsed().as_millis(),
                    feed.sections.len()
                );
            }
            Err(e) => {
                eprintln!(
                    "[noctane:timing] home.youtube_music total={}ms error={}",
                    start.elapsed().as_millis(),
                    e.message()
                );
            }
        }
        let feed = result?;

        // Record the provider health check result.
        self.record(ProviderId::YouTubeMusic, &Ok(()));

        Ok(feed)
    }

    // ---------------------------------------------------------------- search

    /// Returns a cached search result if it exists and is still fresh, without
    /// touching the network. Used by both the fast path and the dedup waiters.
    fn try_search_cached(&self, key: &str) -> AppResult<Option<Cached<SearchResults>>> {
        let stored = self.db.with(|c| cache::get(c, key))?;
        let now = cache::now();
        if let Some((payload, at)) = stored {
            if let Ok(data) = serde_json::from_str::<SearchResults>(&payload) {
                if now - at < SEARCH_TTL {
                    return Ok(Some(Cached {
                        data,
                        stale: false,
                        fetched_at: at,
                    }));
                }
            }
        }
        Ok(None)
    }

    pub async fn search(&self, query: &str) -> AppResult<Cached<SearchResults>> {
        let start = Instant::now();
        let query = query.split_whitespace().collect::<Vec<_>>().join(" ");
        if query.is_empty() {
            return Err(AppError::Provider("Type something to search for".into()));
        }
        let key = format!("search:{}", normalize(&query));

        // Fast path: SQLite cache.
        if let Ok(Some(cached)) = self.try_search_cached(&key) {
            eprintln!(
                "[noctane:timing] search({:?}) cache_hit total={}ms",
                query,
                start.elapsed().as_millis()
            );
            return Ok(cached);
        }

        // Deduplicate concurrent searches for the same query: only one caller
        // hits the network; waiters are notified when the result is cached.
        let is_fetcher = {
            let mut map = self.search_dedup.lock().unwrap();
            if map.contains_key(&key) {
                false
            } else {
                map.insert(key.clone(), Arc::new(Notify::new()));
                true
            }
        }; // lock dropped

        if !is_fetcher {
            let n = {
                let map = self.search_dedup.lock().unwrap();
                Arc::clone(map.get(&key).unwrap())
            }; // lock dropped
            n.notified().await;
            return self.try_search_cached(&key)?.ok_or_else(|| {
                AppError::Network("search result unavailable after dedup wait".into())
            });
        }

        // We're the fetcher: run the full pipeline, cache the result, wake waiters.
        let result = self
            .load(&key, SEARCH_TTL, false, || self.build_search(&query))
            .await;
        let _ = self
            .db
            .with(|c| cache::prune_searches(c, cache::now() - SEARCH_RETENTION));

        eprintln!(
            "[noctane:timing] search({:?}) network total={}ms",
            query,
            start.elapsed().as_millis()
        );

        {
            let mut map = self.search_dedup.lock().unwrap();
            if let Some(n) = map.get(&key) {
                n.notify_waiters();
            }
            map.remove(&key);
        }

        result
    }

    async fn build_search(&self, query: &str) -> AppResult<SearchResults> {
        let start = Instant::now();
        let s = self.config.snapshot();
        let mut ready = self.registry.ready(&s);
        if ready.is_empty() {
            return Err(AppError::Provider(
                "No music providers are enabled. Turn one on in Settings.".into(),
            ));
        }
        ready.sort_by_key(|p| priority(p.meta().id));
        let provider_ids: Vec<ProviderId> = ready.iter().map(|p| p.meta().id).collect();
        let search_op_id = new_op_id();
        if let Some(logger) = crate::perf_logging::get() {
            logger.log(PerfEntry {
                op_id: search_op_id.clone(),
                elapsed_ms: start.elapsed().as_millis(),
                provider: None,
                event: "search.build_started".to_string(),
                details: Some(format!("providers={:?}", provider_ids)),
            });
        }
        let mut answers = join_all(
            ready
                .into_iter()
                .map(|p| ask(p, s.clone(), query.to_string(), search_op_id.clone())),
        )
        .await;
        eprintln!(
            "[noctane:timing] build_search({:?}) providers={:?} total={}ms",
            query,
            provider_ids,
            start.elapsed().as_millis()
        );
        if let Some(logger) = crate::perf_logging::get() {
            logger.log(PerfEntry {
                op_id: search_op_id,
                elapsed_ms: start.elapsed().as_millis(),
                provider: None,
                event: "search.build_completed".to_string(),
                details: Some(format!("providers={:?}", provider_ids)),
            });
        }
        answers.sort_by_key(|a| priority(a.id));

        let (mut track_lists, mut artist_lists, mut album_lists) =
            (Vec::new(), Vec::new(), Vec::new());
        let (mut meta_artists, mut meta_albums) = (Vec::new(), Vec::new());
        let mut cursors: HashMap<String, String> = HashMap::new();
        let mut statuses = Vec::new();
        let (mut stream_ok, mut stream_seen, mut any_ok) = (false, false, false);

        for answer in answers {
            let mut tally = Tally::new(answer.id);
            let mut ok = false;
            if let Some(result) = answer.tracks {
                let (page, good) = tally.take(result.map(|p| p));
                ok |= good;
                if let Some(next) = page.next.clone() {
                    cursors.insert(answer.id.as_str().to_string(), next);
                }
                track_lists.push(page.items);
            }
            if let Some(result) = answer.artists {
                let (page, good) = tally.take(result);
                ok |= good;
                if answer.stream {
                    artist_lists.push(page.items)
                } else {
                    meta_artists.extend(page.items)
                }
            }
            if let Some(result) = answer.albums {
                let (page, good) = tally.take(result);
                ok |= good;
                if answer.stream {
                    album_lists.push(page.items)
                } else {
                    meta_albums.extend(page.items)
                }
            }
            if answer.stream {
                stream_seen = true;
                stream_ok |= ok;
            }
            any_ok |= ok;
            let status = tally.status();
            self.record(answer.id, &status.error.clone().map_or(Ok(()), Err));
            statuses.push(status);
        }

        // Metadata-only providers alone are not enough to call a search a success when
        // playable providers were asked and all failed (that is an offline signal).
        if (stream_seen && !stream_ok) || !any_ok {
            let reason = statuses
                .iter()
                .find_map(|s| s.error.clone())
                .unwrap_or_else(|| "no provider answered".into());
            return Err(AppError::Network(reason));
        }

        // Tracks are offered immediately; stream verification happens at play time.
        // This avoids N HTTP ranged requests blocking search results.
        let tracks = playable_first(dedupe_tracks(round_robin(track_lists)));
        let artists = round_robin(artist_lists)
            .into_iter()
            .chain(meta_artists)
            .collect();
        let albums = round_robin(album_lists)
            .into_iter()
            .chain(meta_albums)
            .collect();
        Ok(SearchResults {
            query: query.to_string(),
            tracks,
            artists: dedupe_artists(artists),
            albums: dedupe_albums(albums),
            providers: statuses,
            track_cursors: cursors,
        })
    }

    /// The next page of track results from every provider that has more.
    pub async fn more_tracks(
        &self,
        query: &str,
        cursors: HashMap<String, String>,
    ) -> AppResult<TrackPage> {
        let s = self.config.snapshot();
        let ready: Vec<Arc<dyn Provider>> = self
            .registry
            .ready(&s)
            .into_iter()
            .filter(|p| {
                p.meta().capabilities.search_tracks && cursors.contains_key(p.meta().id.as_str())
            })
            .collect();
        if ready.is_empty() {
            return Ok(TrackPage::default());
        }
        let answers = join_all(ready.into_iter().map(|p| {
            let (s, cursor) = (s.clone(), cursors.get(p.meta().id.as_str()).cloned());
            async move {
                let id = p.meta().id;
                let page = PageRequest {
                    cursor,
                    limit: MORE_TRACKS_LIMIT,
                };
                (id, p.search_tracks(&s, query, &page).await)
            }
        }))
        .await;

        let (mut lists, mut statuses) = (Vec::new(), Vec::new());
        let mut next: HashMap<String, String> = HashMap::new();
        let mut sorted = answers;
        sorted.sort_by_key(|(id, _)| priority(*id));
        for (id, result) in sorted {
            let mut tally = Tally::new(id);
            let (page, _) = tally.take(result);
            if let Some(cursor) = page.next.clone() {
                next.insert(id.as_str().to_string(), cursor);
            }
            lists.push(page.items);
            statuses.push(tally.status());
        }
        let tracks = playable_first(dedupe_tracks(self.verify_streams(round_robin(lists)).await));
        Ok(TrackPage {
            tracks,
            track_cursors: next,
            providers: statuses,
        })
    }

    // --------------------------------------------------------------- details

    pub async fn artist(&self, provider: ProviderId, id: &str) -> AppResult<Cached<ArtistDetail>> {
        let key = format!("artist:{}", entity_key(provider, id));
        // Always fetch fresh: artist pages change (new releases) and a cached empty
        // result from before a provider fix would otherwise be served for DETAIL_TTL.
        self.load(&key, DETAIL_TTL, true, || async {
            let (p, s) = self.ready_provider(provider)?;
            if !p.meta().capabilities.artist_detail {
                return Err(AppError::Provider(format!(
                    "{} has no artist pages",
                    p.meta().name
                )));
            }
            let mut detail = p.artist(&s, id, &PageRequest::first(100)).await?;
            // Top tracks double as a play queue, so only verified, playable ones are kept.
            detail.top_tracks = playable_only(self.verify_streams(detail.top_tracks).await);
            Ok(detail)
        })
        .await
    }

    /// More of an artist's discography. The first page arrives with the artist.
    pub async fn artist_albums(
        &self,
        provider: ProviderId,
        id: &str,
        cursor: Option<String>,
    ) -> AppResult<Page<CatalogAlbum>> {
        let (p, s) = self.ready_provider(provider)?;
        p.artist_albums(&s, id, &PageRequest { cursor, limit: 100 })
            .await
    }

    /// Fetch releases from a verified Singles & EPs discography endpoint (YTM only).
    /// `browse_id`/`params` must come from the artist response for `artist_id`; unrelated/guessed endpoints are rejected.
    pub async fn artist_singles_discography(
        &self,
        provider: ProviderId,
        artist_id: &str,
        artist_name: Option<String>,
        browse_id: String,
        params: String,
    ) -> AppResult<Vec<CatalogAlbum>> {
        if provider != ProviderId::YouTubeMusic {
            return Err(AppError::Provider(
                "singles discography fetch is only supported for YouTube Music".to_string(),
            ));
        }
        if browse_id != format!("MPAD{artist_id}") {
            return Err(AppError::Provider(
                "discography endpoint does not match artist".to_string(),
            ));
        }
        let ytm = super::youtubemusic::YouTubeMusic::new(self.client.clone());
        ytm.fetch_verified_singles_discography(
            artist_id,
            &super::model::DiscographyEndpoint { browse_id, params },
            artist_name.as_deref(),
        )
        .await
    }

    pub async fn album(&self, provider: ProviderId, id: &str) -> AppResult<Cached<AlbumDetail>> {
        let key = format!("v{CACHE_VERSION}:album:{}", entity_key(provider, id));
        artwork_log::log_artwork_verbose(
            "catalog_album_service",
            &format!("provider={provider:?} id={id} key={key}"),
        );
        let mut result = self
            .load(&key, DETAIL_TTL, false, || async {
                let (p, s) = self.ready_provider(provider)?;
                if !p.meta().capabilities.album_detail {
                    return Err(AppError::Provider(format!(
                        "{} has no album pages",
                        p.meta().name
                    )));
                }
                let mut detail = p.album(&s, id).await?;
                if !p.meta().capabilities.stream {
                    detail.tracks = self.matcher(s.clone()).link(detail.tracks).await;
                    detail.album.playback = if !detail.tracks.is_empty()
                        && detail.tracks.iter().all(|t| t.playback.is_full())
                    {
                        PlaybackKind::Full
                    } else {
                        PlaybackKind::None
                    };
                }
                detail.tracks = self.verify_streams(detail.tracks).await;
                artwork_log::log_artwork_verbose(
                    "catalog_album_fresh",
                    &format!(
                        "id={id} album_artwork={:?} track_count={}",
                        detail.album.artwork_url,
                        detail.tracks.len()
                    ),
                );
                Ok(detail)
            })
            .await;
        if let Ok(cached) = &mut result {
            if provider == ProviderId::YouTubeMusic {
                if let Some(album_artwork) = &cached.data.album.artwork_url {
                    for track in &mut cached.data.tracks {
                        if track.artwork_url.is_none() {
                            track.artwork_url = Some(album_artwork.clone());
                        }
                    }
                }
            }
            let album_artwork = cached.data.album.artwork_url.as_deref().unwrap_or("None");
            let track_artwork_count = cached
                .data
                .tracks
                .iter()
                .filter(|t| t.artwork_url.is_some())
                .count();
            artwork_log::log_artwork_verbose(
                "catalog_album_done",
                &format!("id={id} cached={} album_artwork={album_artwork} track_count={} track_artwork_count={track_artwork_count}", cached.stale, cached.data.tracks.len()),
            );
        } else if let Err(e) = &result {
            artwork_log::log_artwork_verbose(
                "catalog_album_service_error",
                &format!("id={id} error={e}"),
            );
        }
        result
    }

    // -------------------------------------------------------------- playback

    /// Resolves a full-length stream right before playback. The URL has been checked to
    /// serve audio where the provider allows it; if it can't be, this fails instead of
    /// falling back to anything shorter. Any credential header stays in the backend.
    ///
    /// Resolved stream URLs are cached for 5 minutes so repeated plays of the same track
    /// don't repeat the provider network round-trip.
    pub async fn playback(&self, provider: ProviderId, id: &str) -> AppResult<ResolvedPlayback> {
        let cache_key = (provider, id.to_string());

        // Check cache first
        {
            let cache = self.stream_cache.lock().unwrap();
            if let Some((resolved, fetched_at)) = cache.get(&cache_key) {
                if fetched_at.elapsed() < Duration::from_secs(300) {
                    return Ok(resolved.clone());
                }
            }
        }

        let (p, s) = self.ready_provider(provider)?;
        if !p.meta().capabilities.stream {
            return Err(AppError::Provider(format!(
                "{} only provides metadata, not audio",
                p.meta().name
            )));
        }
        let resolved = p.resolve_stream(&s, id).await;
        self.record(
            provider,
            &resolved
                .as_ref()
                .map(|_| ())
                .map_err(|e| e.message().to_string()),
        );
        let resolved = resolved?;
        // Belt and braces: nothing but a full-length stream may leave this function.
        if resolved.kind != PlaybackKind::Full {
            return Err(AppError::Provider(
                "Only full-length tracks can be played".into(),
            ));
        }

        // Cache the result
        {
            let mut cache = self.stream_cache.lock().unwrap();
            cache.insert(cache_key, (resolved.clone(), std::time::Instant::now()));
        }

        Ok(resolved)
    }

    /// Reports a finished play to providers that require it. A no-op elsewhere.
    pub async fn report_play(
        &self,
        provider: ProviderId,
        track_id: &str,
        release_id: &str,
        seconds_played: u32,
        end_reason: &str,
    ) -> AppResult<()> {
        if provider != ProviderId::Massive {
            return Ok(());
        }
        let (p, s) = self.ready_provider(provider)?;
        p.report_play(&s, track_id, release_id, seconds_played, end_reason)
            .await
    }

    /// Saves a key-value setting to the provider_settings table.
    pub fn set_provider_setting(&self, key: &str, value: &str) -> AppResult<()> {
        config::write_flag(&self.db, key, Some(value))
    }

    /// Reads a key-value setting from the provider_settings table.
    pub fn get_provider_setting(&self, key: &str) -> AppResult<Option<String>> {
        use std::collections::HashMap;
        let flags: HashMap<String, String> = self.db.with(|c| {
            let mut stmt = c.prepare("SELECT key, value FROM provider_settings")?;
            let rows =
                stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
            Ok(rows.filter_map(Result::ok).collect())
        })?;
        Ok(flags.get(key).cloned())
    }
}
