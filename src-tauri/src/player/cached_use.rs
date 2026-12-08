use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::audio_cache::{
    probe_managed_blob_release, ActiveUseRegistry, AudioCachePaths, ReleaseProbeResult,
};
use crate::error::AppError;

/// Stabilization delay before first probe while mpv session may still be alive (best-effort, point-in-time probe).
const STABILIZE_MS: u64 = 350;
const RETRY_BASE_MS: u64 = 200;
const RETRY_MAX_MS: u64 = 5_000;
const MAX_PROBE_ATTEMPTS: u32 = 40;

/// Upper bound for one automatic attempt cycle. When reached, the holder remains registered+pending (protected)
/// but the worker stops so a later explicit session-exit/shutdown retry can start a new bounded cycle.
const ATTEMPTS_PER_CYCLE: u32 = MAX_PROBE_ATTEMPTS;

type ProbeFn = Arc<dyn Fn(&AudioCachePaths, &Path) -> ReleaseProbeResult + Send + Sync>;

#[derive(Clone)]
struct ReleasePolicy {
    stabilize_ms: u64,
    post_exit_ms: u64,
    retry_base_ms: u64,
    retry_max_ms: u64,
    attempts_per_cycle: u32,
    probe: ProbeFn,
}

impl Default for ReleasePolicy {
    fn default() -> Self {
        Self {
            stabilize_ms: STABILIZE_MS,
            post_exit_ms: 50,
            retry_base_ms: RETRY_BASE_MS,
            retry_max_ms: RETRY_MAX_MS,
            attempts_per_cycle: ATTEMPTS_PER_CYCLE,
            probe: Arc::new(probe_managed_blob_release),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct HolderId(u64);

#[derive(Debug, Clone)]
struct Holder {
    path: PathBuf,
    generation: u64,
    /// Engine-supplied mpv session identifier/epoch. Stale session-exit notifications must not affect newer sessions.
    session_id: u64,
    registered: bool,
    pending_release: bool,
    /// Definitive playback disposition reached (stop/replacement/terminal/session-exit/shutdown).
    /// B4: registry ref must not be dropped without this; probe success alone is insufficient.
    logically_releasable: bool,
    worker_active: bool,
    /// Attempts within the current automatic cycle. Reset when a later explicit retry cycle is scheduled.
    attempts: u32,
}

#[derive(Debug, Default)]
struct Inner {
    active_generation: Option<u64>,
    holders: HashMap<HolderId, Holder>,
    by_generation: HashMap<u64, HolderId>,
    next_id: u64,
    shutting_down: bool,
}

/// Tracks active cached-blob playback ownership and best-effort pending release.
///
/// Safety/correctness contract:
/// - Registry refcounts are held while a holder is active or pending verified release.
/// - Registration failure is reported and never represented as a protected active holder.
/// - Release is idempotent and scoped to the specific holder/generation.
/// - Generation IDs are treated as unique per logical playback handoff; duplicates are rejected to avoid
///   orphaning/leaking an existing holder's registry protection.
/// - Session IDs must be supplied by the engine (mpv session/process epoch). This tracker does not invent
///   identity; stale session-exit notifications for an older session ID cannot release newer-session holders.
/// - Probe is a point-in-time best-effort signal (not an absolute guarantee). After a bounded cycle, a holder
///   remains protected and can be retried later by shutdown or a matching session-exit notification.
#[derive(Clone)]
pub struct CachedUseTracker {
    registry: ActiveUseRegistry,
    paths: AudioCachePaths,
    inner: Arc<Mutex<Inner>>,
    policy: ReleasePolicy,
    #[cfg(target_os = "linux")]
    confirmed_release_only: bool,
}

#[cfg(test)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HolderDebugState {
    pub generation: u64,
    pub session_id: u64,
    pub registered: bool,
    pub pending_release: bool,
    pub logically_releasable: bool,
    pub worker_active: bool,
    pub attempts: u32,
}

impl CachedUseTracker {
    pub fn new(registry: ActiveUseRegistry, paths: AudioCachePaths) -> Self {
        Self {
            #[cfg(target_os = "linux")]
            confirmed_release_only: true,
            ..Self::with_policy(registry, paths, ReleasePolicy::default())
        }
    }

    fn with_policy(
        registry: ActiveUseRegistry,
        paths: AudioCachePaths,
        policy: ReleasePolicy,
    ) -> Self {
        Self {
            registry,
            paths,
            inner: Arc::new(Mutex::new(Inner::default())),
            policy,
            #[cfg(target_os = "linux")]
            confirmed_release_only: false,
        }
    }

    pub fn registry(&self) -> &ActiveUseRegistry {
        &self.registry
    }

    /// Register a cache-hit blob handed to mpv for `generation` in engine session `session_id`.
    ///
    /// The engine must supply `session_id` from its own mpv session/process epoch so session-exit
    /// notifications can be correlated safely without releasing holders from a newer process/session.
    ///
    /// On success the blob is actively protected. On failure no holder/active state is retained and the caller
    /// must fail playback safely (do not play an unprotected cached blob that eviction may delete).
    ///
    /// Duplicate generations are rejected to avoid orphaning an existing holder's registry protection.
    pub fn on_play_cache_hit(
        &self,
        path: PathBuf,
        generation: u64,
        session_id: u64,
    ) -> Result<(), AppError> {
        // Register protection first; never create/retain tracker state for an unprotected blob.
        self.registry.register(&self.paths, &path)?;

        let (prev_to_schedule, rollback_path): (Option<HolderId>, Option<PathBuf>) = {
            let mut inner = self
                .inner
                .lock()
                .map_err(|_| AppError::Player("cached-use tracker lock poisoned".into()))?;

            if inner.by_generation.contains_key(&generation) {
                // Duplicate generations are not safe to represent; rollback refcount outside tracker lock.
                (None, Some(path.clone()))
            } else {
                let mut prev: Option<HolderId> = None;
                if let Some(active_gen) = inner.active_generation {
                    if active_gen != generation {
                        if let Some(hid) = inner.by_generation.get(&active_gen).copied() {
                            if let Some(h) = inner.holders.get_mut(&hid) {
                                if h.registered && !h.pending_release {
                                    h.pending_release = true;
                                    h.logically_releasable = true; // replacement: prior generation no longer needed
                                    prev = Some(hid);
                                } else if h.registered && h.pending_release && !h.worker_active {
                                    // Holder stalled after a bounded cycle; allow a new explicit cycle.
                                    h.attempts = 0;
                                    prev = Some(hid);
                                }
                            }
                        }
                    }
                }

                inner.next_id = inner.next_id.saturating_add(1);
                let id = HolderId(inner.next_id);
                inner.holders.insert(
                    id,
                    Holder {
                        path,
                        generation,
                        session_id,
                        registered: true,
                        pending_release: false,
                        logically_releasable: false,
                        worker_active: false,
                        attempts: 0,
                    },
                );
                inner.by_generation.insert(generation, id);
                inner.active_generation = Some(generation);
                (prev, None)
            }
        };
        if let Some(p) = rollback_path {
            let _ = self.registry.release(&self.paths, &p);
            return Err(AppError::Player(format!(
                "duplicate cached playback generation {generation} rejected"
            )));
        }

        if let Some(hid) = prev_to_schedule {
            self.schedule_release_worker(hid, false, true);
        }
        Ok(())
    }

    /// Explicit stop requested: mark current active as pending release.
    pub fn on_stop_requested(&self) {
        let hid = {
            let mut inner = match self.inner.lock() {
                Ok(g) => g,
                Err(_) => return,
            };
            let Some(gen) = inner.active_generation else {
                return;
            };
            let Some(hid) = inner.by_generation.get(&gen).copied() else {
                return;
            };
            let should_schedule = if let Some(h) = inner.holders.get_mut(&hid) {
                if h.registered {
                    h.pending_release = true;
                    h.logically_releasable = true; // explicit stop: definitive disposition
                    if !h.worker_active {
                        h.attempts = 0;
                    }
                    true
                } else {
                    false
                }
            } else {
                false
            };
            inner.active_generation = None;
            if should_schedule {
                Some(hid)
            } else {
                None
            }
        };
        if let Some(hid) = hid {
            self.schedule_release_worker(hid, false, true);
        }
    }

    /// Terminal signal for a specific generation. Stale generations are ignored.
    pub fn on_terminal_for_generation(&self, generation: u64) {
        let hid = {
            let mut inner = match self.inner.lock() {
                Ok(g) => g,
                Err(_) => return,
            };
            let Some(hid) = inner.by_generation.get(&generation).copied() else {
                return;
            };
            let should_schedule = if let Some(h) = inner.holders.get_mut(&hid) {
                if h.registered {
                    h.pending_release = true;
                    h.logically_releasable = true; // exact terminal attribution: definitive disposition
                    if !h.worker_active {
                        h.attempts = 0;
                    }
                    true
                } else {
                    false
                }
            } else {
                false
            };
            if inner.active_generation == Some(generation) {
                inner.active_generation = None;
            }
            if should_schedule {
                Some(hid)
            } else {
                None
            }
        };
        if let Some(hid) = hid {
            self.schedule_release_worker(hid, false, true);
        }
    }

    /// Playback submission/use outcome is ambiguous for this exact generation after the request may have reached
    /// mpv (e.g. write/reply timeout, IPC disconnect, or uncertain command result). Retain protection fail-closed:
    /// keep the holder registered and pending without definitive logical disposition so probe success cannot release
    /// it. A later definitive disposition (replacement with known-safe semantics, confirmed session process exit via
    /// engine authority, or shutdown) may release it.
    pub fn on_submission_ambiguous_for_generation(&self, generation: u64) {
        let hid = {
            let mut inner = match self.inner.lock() {
                Ok(g) => g,
                Err(_) => return,
            };
            let Some(hid) = inner.by_generation.get(&generation).copied() else {
                return;
            };
            if let Some(h) = inner.holders.get_mut(&hid) {
                if h.registered {
                    h.pending_release = true;
                    // Intentionally do not set logically_releasable: B4 fail-closed retention.
                    if !h.worker_active {
                        h.attempts = 0;
                    }
                }
            }
            if inner.active_generation == Some(generation) {
                inner.active_generation = None;
            }
            Some(hid)
        };
        if let Some(hid) = hid {
            // Worker may probe but cannot release without definitive disposition (B4).
            self.schedule_release_worker(hid, false, true);
        }
    }

    /// mpv process/session ended (pipe closed/crash or shutdown exit observed).
    ///
    /// `exited_session_id` must be the engine's session identifier for the process that actually exited.
    /// Holders from other sessions are left untouched so a stale exit cannot release a newer session's blob.
    pub fn on_session_process_exited(&self, exited_session_id: u64) {
        let targets = {
            let mut inner = match self.inner.lock() {
                Ok(g) => g,
                Err(_) => return,
            };
            let targets: Vec<HolderId> = inner
                .holders
                .iter()
                .filter_map(|(id, h)| {
                    if h.session_id == exited_session_id && h.registered {
                        Some(*id)
                    } else {
                        None
                    }
                })
                .collect();
            for hid in &targets {
                if let Some(h) = inner.holders.get_mut(hid) {
                    h.pending_release = true;
                    h.logically_releasable = true; // confirmed session/process exit: definitive disposition
                    if !h.worker_active {
                        h.attempts = 0;
                    }
                }
                if let Some(h) = inner.holders.get(hid) {
                    if inner.active_generation == Some(h.generation) {
                        inner.active_generation = None;
                    }
                }
            }
            targets
        };
        for hid in targets {
            #[cfg(target_os = "linux")]
            if self.confirmed_release_only {
                self.release_holder_ref(hid);
                continue;
            }
            self.schedule_release_worker(hid, true, true);
        }
    }

    /// mpv closed the exact playlist entry, or the file was never submitted to it.
    #[cfg(target_os = "linux")]
    pub(super) fn confirm_file_released(&self, generation: u64) {
        if self.confirmed_release_only {
            let id = self
                .inner
                .lock()
                .ok()
                .and_then(|inner| inner.by_generation.get(&generation).copied());
            if let Some(id) = id {
                self.release_holder_ref(id);
            }
        }
    }

    /// Graceful shutdown: mark holders pending and attempt bounded release.
    ///
    /// Session-associated holders must retain protection until the corresponding process exit is
    /// authoritatively confirmed (`on_session_process_exited`). Shutdown alone does not provide
    /// that confirmation, so shutdown must not grant a definitive release disposition to holders that
    /// are not already logically releasable. A generic file probe must not replace the established
    /// process-exit authority (B4 fail-closed). Holders that already have a definitive disposition
    /// (e.g. confirmed exit observed during engine shutdown) remain releasable.
    pub async fn shutdown(&self, timeout: Duration) {
        {
            if let Ok(mut inner) = self.inner.lock() {
                inner.shutting_down = true;
                inner.active_generation = None;
                let ids: Vec<HolderId> = inner.holders.keys().copied().collect();
                for id in ids {
                    if let Some(h) = inner.holders.get_mut(&id) {
                        if h.registered {
                            h.pending_release = true;
                            // Preserve existing definitive disposition; do not create one on shutdown.
                            if !h.worker_active {
                                h.attempts = 0;
                            }
                        }
                    }
                }
            }
        }
        let ids: Vec<HolderId> = self
            .inner
            .lock()
            .map(|i| i.holders.keys().copied().collect())
            .unwrap_or_default();
        for id in ids {
            // Fresh bounded cycle on shutdown; workers may probe but cannot release without
            // definitive disposition (session exit / explicit disposition paths).
            self.schedule_release_worker(id, false, true);
        }
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            let remaining = self
                .inner
                .lock()
                .map(|i| i.holders.values().any(|h| h.registered))
                .unwrap_or(false);
            if !remaining || tokio::time::Instant::now() >= deadline {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    /// Schedule a worker. If `reset_cycle` is true and no worker is active, attempts are reset for a new bounded cycle.
    fn schedule_release_worker(&self, id: HolderId, process_exited: bool, reset_cycle: bool) {
        #[cfg(target_os = "linux")]
        if self.confirmed_release_only {
            // Unix open/unlink semantics cannot prove that the child closed a file.
            return;
        }
        {
            let mut inner = match self.inner.lock() {
                Ok(g) => g,
                Err(_) => return,
            };
            let Some(h) = inner.holders.get_mut(&id) else {
                return;
            };
            if !h.registered || !h.pending_release || h.worker_active {
                return;
            }
            if reset_cycle {
                h.attempts = 0;
            }
            h.worker_active = true;
        }
        let this = self.clone();
        tokio::spawn(async move {
            this.release_worker(id, process_exited).await;
        });
    }

    async fn release_worker(&self, id: HolderId, process_exited: bool) {
        if !process_exited {
            tokio::time::sleep(Duration::from_millis(self.policy.stabilize_ms)).await;
        } else {
            tokio::time::sleep(Duration::from_millis(self.policy.post_exit_ms)).await;
        }
        loop {
            let (path, registered, pending, shutting_down) = {
                let inner = match self.inner.lock() {
                    Ok(g) => g,
                    Err(_) => return,
                };
                let Some(h) = inner.holders.get(&id) else {
                    return;
                };
                (
                    h.path.clone(),
                    h.registered,
                    h.pending_release,
                    inner.shutting_down,
                )
            };
            if !registered || !pending {
                if let Ok(mut inner) = self.inner.lock() {
                    if let Some(h) = inner.holders.get_mut(&id) {
                        h.worker_active = false;
                    }
                }
                return;
            }

            let paths = self.paths.clone();
            let probe_path = path.clone();
            let probe_fn = self.policy.probe.clone();
            let probe = tokio::task::spawn_blocking(move || (probe_fn)(&paths, &probe_path))
                .await
                .unwrap_or(ReleaseProbeResult::Unknown);

            match probe {
                ReleaseProbeResult::Releasable | ReleaseProbeResult::Missing => {
                    // B4: probe success alone cannot release protection without definitive disposition.
                    let (can_release, next_attempt) = {
                        let mut inner = match self.inner.lock() {
                            Ok(g) => g,
                            Err(_) => return,
                        };
                        let Some(h) = inner.holders.get_mut(&id) else {
                            return;
                        };
                        let releasable =
                            h.registered && h.pending_release && h.logically_releasable;
                        if releasable {
                            (true, h.attempts)
                        } else {
                            h.attempts = h.attempts.saturating_add(1);
                            (false, h.attempts)
                        }
                    };
                    if can_release {
                        self.release_holder_ref(id);
                        return;
                    }
                    // Disposition not definitive -> keep protected and back off (never unprotect on probe alone).
                    if !self
                        .backoff_or_stop_cycle(id, next_attempt, shutting_down)
                        .await
                    {
                        return;
                    }
                    continue;
                }
                ReleaseProbeResult::InUse | ReleaseProbeResult::Unknown => {
                    let next_attempt = {
                        let mut inner = match self.inner.lock() {
                            Ok(g) => g,
                            Err(_) => return,
                        };
                        let Some(h) = inner.holders.get_mut(&id) else {
                            return;
                        };
                        h.attempts = h.attempts.saturating_add(1);
                        h.attempts
                    };
                    if !self
                        .backoff_or_stop_cycle(id, next_attempt, shutting_down)
                        .await
                    {
                        return;
                    }
                    continue;
                }
            }
        }
    }

    /// Returns true if the worker should continue retrying in this cycle.
    async fn backoff_or_stop_cycle(
        &self,
        id: HolderId,
        next_attempt: u32,
        shutting_down: bool,
    ) -> bool {
        let stop_cycle = next_attempt >= self.policy.attempts_per_cycle && !shutting_down;
        if stop_cycle {
            if let Ok(mut inner) = self.inner.lock() {
                if let Some(h) = inner.holders.get_mut(&id) {
                    h.worker_active = false;
                }
            }
            return false;
        }
        if next_attempt >= self.policy.attempts_per_cycle && shutting_down {
            if let Ok(mut inner) = self.inner.lock() {
                if let Some(h) = inner.holders.get_mut(&id) {
                    h.attempts = 0;
                }
            }
            tokio::time::sleep(Duration::from_millis(self.policy.retry_base_ms.max(1))).await;
            return true;
        }
        tokio::time::sleep(Duration::from_millis(backoff_ms_with_policy(
            next_attempt,
            self.policy.retry_base_ms,
            self.policy.retry_max_ms,
        )))
        .await;
        true
    }

    fn release_holder_ref(&self, id: HolderId) {
        let (path, should_release) = {
            let mut inner = match self.inner.lock() {
                Ok(g) => g,
                Err(_) => return,
            };
            let Some(h) = inner.holders.get_mut(&id) else {
                return;
            };
            if !h.registered {
                return;
            }
            h.registered = false;
            h.worker_active = false;
            let path = h.path.clone();
            let gen = h.generation;
            inner.holders.remove(&id);
            inner.by_generation.remove(&gen);
            if inner.active_generation == Some(gen) {
                inner.active_generation = None;
            }
            (path, true)
        };
        if should_release {
            let _ = self.registry.release(&self.paths, &path);
        }
    }

    #[cfg(test)]
    pub(crate) fn holder_state(&self, generation: u64) -> Option<HolderDebugState> {
        let inner = self.inner.lock().ok()?;
        let hid = *inner.by_generation.get(&generation)?;
        let h = inner.holders.get(&hid)?;
        Some(HolderDebugState {
            generation: h.generation,
            session_id: h.session_id,
            registered: h.registered,
            pending_release: h.pending_release,
            logically_releasable: h.logically_releasable,
            worker_active: h.worker_active,
            attempts: h.attempts,
        })
    }

    #[cfg(test)]
    pub(crate) fn registered_count(&self) -> usize {
        self.inner
            .lock()
            .map(|i| i.holders.values().filter(|h| h.registered).count())
            .unwrap_or(0)
    }

    /// Test-only seam for B4: mark holder pending without definitive logical disposition and schedule probe.
    #[cfg(test)]
    pub(crate) fn force_pending_without_disposition_for_test(&self, generation: u64) {
        let hid = {
            let mut inner = match self.inner.lock() {
                Ok(g) => g,
                Err(_) => return,
            };
            let Some(hid) = inner.by_generation.get(&generation).copied() else {
                return;
            };
            if let Some(h) = inner.holders.get_mut(&hid) {
                if h.registered {
                    h.pending_release = true;
                    h.logically_releasable = false;
                    if !h.worker_active {
                        h.attempts = 0;
                    }
                }
            }
            if inner.active_generation == Some(generation) {
                inner.active_generation = None;
            }
            Some(hid)
        };
        if let Some(hid) = hid {
            self.schedule_release_worker(hid, false, true);
        }
    }

    /// Test-only: mark a pending holder as logically releasable and schedule a fresh probe cycle.
    /// Used by B4 tests to exercise "disposition becomes definitive after probe-only stall".
    #[cfg(test)]
    pub(crate) fn mark_logically_releasable_and_retry_for_test(&self, generation: u64) {
        let hid = {
            let mut inner = match self.inner.lock() {
                Ok(g) => g,
                Err(_) => return,
            };
            let Some(hid) = inner.by_generation.get(&generation).copied() else {
                return;
            };
            if let Some(h) = inner.holders.get_mut(&hid) {
                h.logically_releasable = true;
                h.worker_active = false;
                h.attempts = 0;
            }
            hid
        };
        self.schedule_release_worker(hid, false, true);
    }

    #[cfg(test)]
    pub(crate) fn new_for_tests_fast_releasable(
        registry: ActiveUseRegistry,
        paths: AudioCachePaths,
    ) -> Self {
        Self::with_policy(
            registry,
            paths,
            ReleasePolicy {
                stabilize_ms: 0,
                post_exit_ms: 0,
                retry_base_ms: 1,
                retry_max_ms: 1,
                attempts_per_cycle: 5,
                probe: Arc::new(|_, _| ReleaseProbeResult::Releasable),
            },
        )
    }

    #[cfg(test)]
    pub(crate) fn new_for_tests_with_probe(
        registry: ActiveUseRegistry,
        paths: AudioCachePaths,
        probe: ProbeFn,
    ) -> Self {
        Self::with_policy(
            registry,
            paths,
            ReleasePolicy {
                stabilize_ms: 0,
                post_exit_ms: 0,
                retry_base_ms: 1,
                retry_max_ms: 20,
                attempts_per_cycle: 20,
                probe,
            },
        )
    }
}

fn backoff_ms(attempt: u32) -> u64 {
    backoff_ms_with_policy(attempt, RETRY_BASE_MS, RETRY_MAX_MS)
}

fn backoff_ms_with_policy(attempt: u32, base_ms: u64, max_ms: u64) -> u64 {
    let shift = attempt.saturating_sub(1).min(6);
    let mult = 1u64 << shift;
    (base_ms.saturating_mul(mult)).min(max_ms).max(1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio_cache;
    use crate::db::Db;
    use rusqlite::{params, Connection};
    use std::fs;
    use std::sync::atomic::{AtomicU64, Ordering};

    static CTR: AtomicU64 = AtomicU64::new(0);

    fn temp_paths(label: &str) -> (AudioCachePaths, PathBuf) {
        let n = CTR.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!(
            "noctane-cached-use-{}-{}-{}",
            label,
            std::process::id(),
            n
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let paths = audio_cache::resolve_paths(&root);
        audio_cache::create_dirs(&paths).unwrap();
        (paths, root)
    }

    fn make_blob(paths: &AudioCachePaths, id: &str) -> PathBuf {
        let p = paths.blobs.join("yt").join("ab").join(format!("{id}.bin"));
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(&p, b"audio").unwrap();
        p
    }

    fn wait_untracked(tracker: &CachedUseTracker, generation: u64) {
        for _ in 0..300 {
            if tracker.holder_state(generation).is_none() {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("timeout waiting for gen={generation} to be untracked");
    }

    fn wait_untracked_and_path_inactive(
        tracker: &CachedUseTracker,
        generation: u64,
        reg: &ActiveUseRegistry,
        paths: &AudioCachePaths,
        path: &Path,
    ) {
        for _ in 0..300 {
            let untracked = tracker.holder_state(generation).is_none();
            let inactive = !reg.is_active_path(paths, path);
            if untracked && inactive {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!(
            "timeout waiting for gen={generation} to be untracked and path inactive: holder_state={:?}, path_active={}",
            tracker.holder_state(generation),
            reg.is_active_path(paths, path)
        );
    }

    fn fast_policy(probe: ProbeFn) -> ReleasePolicy {
        ReleasePolicy {
            stabilize_ms: 0,
            post_exit_ms: 0,
            retry_base_ms: 1,
            retry_max_ms: 1,
            attempts_per_cycle: 5,
            probe,
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn registry_registration_failure_is_rejected_without_unprotected_holder() {
        let (paths, root) = temp_paths("regfail");
        let reg = ActiveUseRegistry::new();
        let tracker = CachedUseTracker::new(reg.clone(), paths.clone());
        let outside = root.join("outside.bin");
        fs::write(&outside, b"x").unwrap();

        let err = tracker
            .on_play_cache_hit(outside.clone(), 1, 10)
            .unwrap_err();
        assert!(
            format!("{err}").contains("active-use")
                || format!("{err}").contains("cache")
                || format!("{err}").contains("escapes")
                || format!("{err}").contains("blob")
        );
        assert_eq!(tracker.registered_count(), 0);
        assert!(tracker.holder_state(1).is_none());
        assert!(!reg.is_active_path(&paths, &outside));

        let _ = fs::remove_dir_all(root);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn duplicate_generation_rejected_without_orphaning_previous_holder() {
        let (paths, root) = temp_paths("dupgen");
        let reg = ActiveUseRegistry::new();
        let tracker = CachedUseTracker::with_policy(
            reg.clone(),
            paths.clone(),
            fast_policy(Arc::new(|_, _| ReleaseProbeResult::Releasable)),
        );
        let blob_a = make_blob(&paths, "a");
        let blob_b = make_blob(&paths, "b");

        tracker.on_play_cache_hit(blob_a.clone(), 42, 1).unwrap();
        assert!(reg.is_active_path(&paths, &blob_a));
        let err = tracker
            .on_play_cache_hit(blob_b.clone(), 42, 1)
            .unwrap_err();
        assert!(format!("{err}").contains("duplicate cached playback generation 42"));

        // Original holder remains protected/active and blob_b was never protected.
        let st = tracker.holder_state(42).expect("original holder");
        assert!(st.registered);
        assert_eq!(st.session_id, 1);
        assert!(!st.pending_release);
        assert!(reg.is_active_path(&paths, &blob_a));
        assert!(!reg.is_active_path(&paths, &blob_b));

        // Can still release original holder normally (no leak).
        tracker.on_stop_requested();
        wait_untracked_and_path_inactive(&tracker, 42, &reg, &paths, &blob_a);
        assert!(!reg.is_active_path(&paths, &blob_a));
        assert_eq!(tracker.registered_count(), 0);

        let _ = fs::remove_dir_all(root);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn retry_cap_leaves_holder_protected_and_later_retry_can_release() {
        let (paths, root) = temp_paths("retrycap");
        let reg = ActiveUseRegistry::new();
        let allow_release = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let allow_for_probe = allow_release.clone();
        let probe: ProbeFn = Arc::new(move |_, _| {
            if allow_for_probe.load(Ordering::SeqCst) {
                ReleaseProbeResult::Missing
            } else {
                ReleaseProbeResult::InUse
            }
        });
        let policy = ReleasePolicy {
            stabilize_ms: 0,
            post_exit_ms: 0,
            retry_base_ms: 1,
            retry_max_ms: 1,
            attempts_per_cycle: 4,
            probe,
        };
        let tracker = CachedUseTracker::with_policy(reg.clone(), paths.clone(), policy);
        let blob = make_blob(&paths, "cap");

        tracker.on_play_cache_hit(blob.clone(), 7, 100).unwrap();
        assert!(reg.is_active_path(&paths, &blob));
        tracker.on_stop_requested();

        // Bounded cycle should stop worker but keep holder registered+pending/protected.
        let mut stalled = None;
        for _ in 0..400 {
            if let Some(st) = tracker.holder_state(7) {
                if st.registered && st.pending_release && !st.worker_active && st.attempts >= 4 {
                    stalled = Some(st);
                    break;
                }
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let stalled = stalled.expect("expected stalled protected holder after retry cap");
        assert!(stalled.registered);
        assert!(stalled.pending_release);
        assert!(!stalled.worker_active);
        assert!(stalled.attempts >= 4);
        assert!(
            reg.is_active_path(&paths, &blob),
            "must remain protected after retry cap"
        );

        // Later explicit session-exit retry should reschedule a fresh bounded cycle and release.
        allow_release.store(true, Ordering::SeqCst);
        tracker.on_session_process_exited(100);
        wait_untracked(&tracker, 7);
        assert!(!reg.is_active_path(&paths, &blob));
        assert_eq!(tracker.registered_count(), 0);

        let _ = fs::remove_dir_all(root);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn stale_session_exit_cannot_release_newer_session_holder() {
        let (paths, root) = temp_paths("stalesession");
        let reg = ActiveUseRegistry::new();
        let tracker = CachedUseTracker::with_policy(
            reg.clone(),
            paths.clone(),
            ReleasePolicy {
                stabilize_ms: 30,
                post_exit_ms: 0,
                retry_base_ms: 5,
                retry_max_ms: 5,
                attempts_per_cycle: 20,
                probe: Arc::new(|_, _| ReleaseProbeResult::Releasable),
            },
        );
        let blob = make_blob(&paths, "newer");

        tracker.on_play_cache_hit(blob.clone(), 9, 200).unwrap();
        assert!(reg.is_active_path(&paths, &blob));
        tracker.on_stop_requested();

        // Stale exit for an older session must not schedule/release this newer-session holder.
        tracker.on_session_process_exited(199);
        tokio::time::sleep(Duration::from_millis(10)).await;
        let st = tracker.holder_state(9).expect("holder still tracked");
        assert!(
            st.registered,
            "newer-session holder must remain protected after stale exit"
        );
        assert_eq!(st.session_id, 200);
        assert!(reg.is_active_path(&paths, &blob));

        // Correct session exit releases it.
        tracker.on_session_process_exited(200);
        wait_untracked(&tracker, 9);
        assert!(!reg.is_active_path(&paths, &blob));

        let _ = fs::remove_dir_all(root);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn repeated_release_notifications_are_idempotent() {
        let (paths, root) = temp_paths("idempotent");
        let reg = ActiveUseRegistry::new();
        let tracker = CachedUseTracker::with_policy(
            reg.clone(),
            paths.clone(),
            fast_policy(Arc::new(|_, _| ReleaseProbeResult::Releasable)),
        );
        let blob = make_blob(&paths, "idem");

        tracker.on_play_cache_hit(blob.clone(), 11, 5).unwrap();
        assert!(reg.is_active_path(&paths, &blob));

        tracker.on_stop_requested();
        tracker.on_stop_requested();
        tracker.on_terminal_for_generation(11);
        tracker.on_terminal_for_generation(11);
        tracker.on_session_process_exited(5);
        tracker.on_session_process_exited(5);

        wait_untracked(&tracker, 11);
        assert!(!reg.is_active_path(&paths, &blob));
        assert_eq!(tracker.registered_count(), 0);
        // Extra stale/duplicate notifications must remain safe.
        tracker.on_terminal_for_generation(11);
        tracker.on_session_process_exited(5);
        tracker.on_stop_requested();
        tokio::time::sleep(Duration::from_millis(30)).await;
        assert_eq!(tracker.registered_count(), 0);

        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn production_defaults_unchanged() {
        let p = ReleasePolicy::default();
        assert_eq!(p.stabilize_ms, STABILIZE_MS);
        assert_eq!(p.post_exit_ms, 50);
        assert_eq!(p.retry_base_ms, RETRY_BASE_MS);
        assert_eq!(p.retry_max_ms, RETRY_MAX_MS);
        assert_eq!(p.attempts_per_cycle, ATTEMPTS_PER_CYCLE);
        assert_eq!(STABILIZE_MS, 350);
        assert_eq!(RETRY_BASE_MS, 200);
        assert_eq!(RETRY_MAX_MS, 5_000);
        assert_eq!(ATTEMPTS_PER_CYCLE, 40);
        assert_eq!(backoff_ms(1), 200);
        assert_eq!(backoff_ms(2), 400);
        assert_eq!(backoff_ms(3), 800);
        assert_eq!(backoff_ms(6), 5_000);
        assert_eq!(backoff_ms(40), 5_000);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn b4_releasable_or_missing_probe_without_definitive_disposition_does_not_release() {
        let (paths, root) = temp_paths("b4-nodisposition");
        let reg = ActiveUseRegistry::new();
        let blob = make_blob(&paths, "nd");
        for (label, probe_res) in [
            ("releasable", ReleaseProbeResult::Releasable),
            ("missing", ReleaseProbeResult::Missing),
        ] {
            let tracker = CachedUseTracker::with_policy(
                reg.clone(),
                paths.clone(),
                ReleasePolicy {
                    stabilize_ms: 0,
                    post_exit_ms: 0,
                    retry_base_ms: 1,
                    retry_max_ms: 1,
                    attempts_per_cycle: 3,
                    probe: Arc::new(move |_, _| probe_res),
                },
            );
            tracker.on_play_cache_hit(blob.clone(), 500, 50).unwrap();
            assert!(
                reg.is_active_path(&paths, &blob),
                "{label}: must be protected after registration"
            );
            tracker.force_pending_without_disposition_for_test(500);
            let mut stalled = None;
            for _ in 0..400 {
                if let Some(st) = tracker.holder_state(500) {
                    if st.registered
                        && st.pending_release
                        && !st.logically_releasable
                        && !st.worker_active
                        && st.attempts >= 3
                    {
                        stalled = Some(st);
                        break;
                    }
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            let st = stalled.unwrap_or_else(|| {
                panic!("{label}: expected stalled protected holder without disposition")
            });
            assert!(st.registered);
            assert!(st.pending_release);
            assert!(!st.logically_releasable);
            assert!(
                reg.is_active_path(&paths, &blob),
                "{label}: must remain protected"
            );
            // Definitive disposition permits release on explicit retry cycle.
            tracker.mark_logically_releasable_and_retry_for_test(500);
            wait_untracked(&tracker, 500);
            assert!(
                !reg.is_active_path(&paths, &blob),
                "{label}: must release only after definitive disposition"
            );
        }
        let _ = std::fs::remove_dir_all(root);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn b4_disposed_holder_releases_under_permitted_conditions_only() {
        let (paths, root) = temp_paths("b4-permitted");
        let reg = ActiveUseRegistry::new();
        let probe_ok: ProbeFn = Arc::new(|_, _| ReleaseProbeResult::Releasable);

        let blob = make_blob(&paths, "inuse");
        let tracker = CachedUseTracker::with_policy(
            reg.clone(),
            paths.clone(),
            ReleasePolicy {
                stabilize_ms: 0,
                post_exit_ms: 0,
                retry_base_ms: 1,
                retry_max_ms: 1,
                attempts_per_cycle: 4,
                probe: Arc::new(|_, _| ReleaseProbeResult::InUse),
            },
        );
        tracker.on_play_cache_hit(blob.clone(), 601, 1).unwrap();
        tracker.on_stop_requested();
        let mut stalled = None;
        for _ in 0..400 {
            if let Some(st) = tracker.holder_state(601) {
                if st.registered
                    && st.pending_release
                    && st.logically_releasable
                    && !st.worker_active
                    && st.attempts >= 4
                {
                    stalled = Some(st);
                    break;
                }
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert!(
            stalled.is_some(),
            "disposed holder must remain protected while probe is InUse"
        );
        assert!(reg.is_active_path(&paths, &blob));

        let blob2 = make_blob(&paths, "ok");
        let tracker2 = CachedUseTracker::with_policy(
            reg.clone(),
            paths.clone(),
            fast_policy(probe_ok.clone()),
        );
        tracker2.on_play_cache_hit(blob2.clone(), 602, 2).unwrap();
        tracker2.on_terminal_for_generation(602);
        wait_untracked(&tracker2, 602);
        assert!(!reg.is_active_path(&paths, &blob2));

        let blob3 = make_blob(&paths, "sess");
        let tracker3 =
            CachedUseTracker::with_policy(reg.clone(), paths.clone(), fast_policy(probe_ok));
        tracker3.on_play_cache_hit(blob3.clone(), 603, 77).unwrap();
        tracker3.on_session_process_exited(77);
        wait_untracked(&tracker3, 603);
        assert!(!reg.is_active_path(&paths, &blob3));

        let _ = std::fs::remove_dir_all(root);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn replacement_disposes_previous_holder_and_preserves_new_active_holder() {
        let (paths, root) = temp_paths("replacement");
        let reg = ActiveUseRegistry::new();
        let tracker = CachedUseTracker::with_policy(
            reg.clone(),
            paths.clone(),
            fast_policy(Arc::new(|_, _| ReleaseProbeResult::Releasable)),
        );
        let blob_old = make_blob(&paths, "old");
        let blob_new = make_blob(&paths, "new");

        tracker.on_play_cache_hit(blob_old.clone(), 1, 10).unwrap();
        assert!(reg.is_active_path(&paths, &blob_old));

        // Replacement of active generation by a different generation must dispose the old holder
        // (pending + logically releasable) and keep the new holder active/protected.
        tracker.on_play_cache_hit(blob_new.clone(), 2, 20).unwrap();

        let st_new = tracker.holder_state(2).expect("new holder must be tracked");
        assert!(st_new.registered);
        assert_eq!(st_new.session_id, 20);
        assert!(!st_new.pending_release);
        assert!(reg.is_active_path(&paths, &blob_new));

        wait_untracked_and_path_inactive(&tracker, 1, &reg, &paths, &blob_old);
        assert!(
            tracker.holder_state(2).is_some(),
            "new active holder must remain tracked"
        );
        assert!(reg.is_active_path(&paths, &blob_new));
        assert!(!reg.is_active_path(&paths, &blob_old));
        assert_eq!(tracker.registered_count(), 1);

        // Confirm replacement disposition remains idempotent/releasable via explicit stop of new gen.
        tracker.on_stop_requested();
        wait_untracked_and_path_inactive(&tracker, 2, &reg, &paths, &blob_new);
        assert_eq!(tracker.registered_count(), 0);

        let _ = fs::remove_dir_all(root);
    }

    // ========================================================================
    // Phase C1: Cached Playback Integration Tests (CachedUseTracker)
    // ========================================================================

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn c1_cached_use_tracker_registers_blob_on_playback_start() {
        let (paths, root) = temp_paths("c1-tracker-reg");
        let reg = ActiveUseRegistry::new();
        let tracker = CachedUseTracker::with_policy(
            reg.clone(),
            paths.clone(),
            fast_policy(Arc::new(|_, _| ReleaseProbeResult::Releasable)),
        );
        let blob = make_blob(&paths, "c1-track");
        tracker.on_play_cache_hit(blob.clone(), 1, 100).unwrap();
        let st = tracker.holder_state(1).expect("holder must be tracked");
        assert!(st.registered);
        assert_eq!(st.session_id, 100);
        assert!(!st.pending_release);
        assert!(!st.logically_releasable);
        assert!(
            reg.is_active_path(&paths, &blob),
            "blob must be protected in registry"
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn c1_cached_use_tracker_releases_blob_on_stop_requested() {
        let (paths, root) = temp_paths("c1-tracker-stop");
        let reg = ActiveUseRegistry::new();
        let tracker = CachedUseTracker::with_policy(
            reg.clone(),
            paths.clone(),
            fast_policy(Arc::new(|_, _| ReleaseProbeResult::Releasable)),
        );
        let blob = make_blob(&paths, "c1-stop");
        tracker.on_play_cache_hit(blob.clone(), 2, 200).unwrap();
        assert!(reg.is_active_path(&paths, &blob));
        tracker.on_stop_requested();
        wait_untracked_and_path_inactive(&tracker, 2, &reg, &paths, &blob);
        assert!(
            !reg.is_active_path(&paths, &blob),
            "blob must be released on stop"
        );
        assert_eq!(tracker.registered_count(), 0);
        let _ = std::fs::remove_dir_all(root);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn c1_cached_use_tracker_releases_blob_on_terminal_for_generation() {
        let (paths, root) = temp_paths("c1-tracker-terminal");
        let reg = ActiveUseRegistry::new();
        let tracker = CachedUseTracker::with_policy(
            reg.clone(),
            paths.clone(),
            fast_policy(Arc::new(|_, _| ReleaseProbeResult::Releasable)),
        );
        let blob = make_blob(&paths, "c1-terminal");
        tracker.on_play_cache_hit(blob.clone(), 3, 300).unwrap();
        assert!(reg.is_active_path(&paths, &blob));
        tracker.on_terminal_for_generation(3);
        wait_untracked_and_path_inactive(&tracker, 3, &reg, &paths, &blob);
        assert!(
            !reg.is_active_path(&paths, &blob),
            "blob must be released on terminal signal"
        );
        assert_eq!(tracker.registered_count(), 0);
        let _ = std::fs::remove_dir_all(root);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn c1_cached_use_tracker_protects_blob_from_eviction_while_active() {
        let (paths, root) = temp_paths("c1-tracker-evict");
        let reg = ActiveUseRegistry::new();
        let tracker = CachedUseTracker::with_policy(
            reg.clone(),
            paths.clone(),
            fast_policy(Arc::new(|_, _| ReleaseProbeResult::Releasable)),
        );
        let blob = make_blob(&paths, "c1-active");
        // Seed a ready DB entry so eviction would target this blob if unprotected.
        let db = crate::db::Db::new(rusqlite::Connection::open_in_memory().unwrap());
        db.with(|conn| {
            crate::db::migrate(conn)?;
            Ok(())
        })
        .unwrap();
        crate::audio_cache::record_entry(
            &db,
            &paths,
            &crate::audio_cache::NewAudioCacheEntry {
                provider: "yt",
                provider_track_id: "c1-active",
                canonical_id: None,
                file_path: &blob,
                file_size: 5,
                container: Some("webm"),
                codec: Some("opus"),
                bitrate_kbps: Some(160),
                duration_ms: Some(1000),
                content_hash: None,
                state: crate::audio_cache::AudioCacheState::Ready,
                failure_reason: None,
                pinned: false,
            },
        )
        .unwrap();
        tracker.on_play_cache_hit(blob.clone(), 4, 400).unwrap();
        assert!(reg.is_active_path(&paths, &blob));
        // Simulate eviction attempt - must not remove active blob
        let removed = crate::audio_cache::evict_ready_entries_to_target(
            &db,
            &paths,
            0,
            &std::collections::HashSet::new(),
            Some(&reg),
        )
        .unwrap();
        assert!(removed.is_empty(), "active blob must not be evicted");
        assert!(reg.is_active_path(&paths, &blob));
        tracker.on_stop_requested();
        wait_untracked_and_path_inactive(&tracker, 4, &reg, &paths, &blob);
        let _ = std::fs::remove_dir_all(root);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn c1_cached_use_tracker_registration_failure_leaves_no_holder() {
        let (paths, root) = temp_paths("c1-tracker-regfail");
        let reg = ActiveUseRegistry::new();
        let tracker = CachedUseTracker::with_policy(
            reg.clone(),
            paths.clone(),
            fast_policy(Arc::new(|_, _| ReleaseProbeResult::Releasable)),
        );
        let outside = root.join("outside.bin");
        fs::write(&outside, b"x").unwrap();
        let err = tracker.on_play_cache_hit(outside.clone(), 5, 500);
        assert!(err.is_err(), "registration outside cache must fail");
        assert_eq!(tracker.registered_count(), 0);
        assert!(tracker.holder_state(5).is_none());
        assert!(!reg.is_active_path(&paths, &outside));
        let _ = std::fs::remove_dir_all(root);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn c1_cached_use_tracker_duplicate_generation_rejected() {
        let (paths, root) = temp_paths("c1-tracker-dupgen");
        let reg = ActiveUseRegistry::new();
        let tracker = CachedUseTracker::with_policy(
            reg.clone(),
            paths.clone(),
            fast_policy(Arc::new(|_, _| ReleaseProbeResult::Releasable)),
        );
        let blob_a = make_blob(&paths, "a");
        let blob_b = make_blob(&paths, "b");
        tracker.on_play_cache_hit(blob_a.clone(), 42, 1).unwrap();
        assert!(reg.is_active_path(&paths, &blob_a));
        let err = tracker.on_play_cache_hit(blob_b.clone(), 42, 1);
        assert!(err.is_err(), "duplicate generation must be rejected");
        // Original holder remains protected
        let st = tracker.holder_state(42).expect("original holder");
        assert!(st.registered);
        assert_eq!(st.session_id, 1);
        assert!(!st.pending_release);
        assert!(reg.is_active_path(&paths, &blob_a));
        assert!(!reg.is_active_path(&paths, &blob_b));
        tracker.on_stop_requested();
        wait_untracked_and_path_inactive(&tracker, 42, &reg, &paths, &blob_a);
        let _ = std::fs::remove_dir_all(root);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn c1_cached_use_tracker_replacement_disposes_previous_holder() {
        let (paths, root) = temp_paths("c1-tracker-replace");
        let reg = ActiveUseRegistry::new();
        let tracker = CachedUseTracker::with_policy(
            reg.clone(),
            paths.clone(),
            fast_policy(Arc::new(|_, _| ReleaseProbeResult::Releasable)),
        );
        let blob_old = make_blob(&paths, "old");
        let blob_new = make_blob(&paths, "new");
        tracker.on_play_cache_hit(blob_old.clone(), 1, 10).unwrap();
        assert!(reg.is_active_path(&paths, &blob_old));
        // Replacement: new generation disposes old holder
        tracker.on_play_cache_hit(blob_new.clone(), 2, 20).unwrap();
        let st_new = tracker.holder_state(2).expect("new holder");
        assert!(st_new.registered);
        assert_eq!(st_new.session_id, 20);
        assert!(!st_new.pending_release);
        assert!(reg.is_active_path(&paths, &blob_new));
        // Old holder should be disposed
        wait_untracked_and_path_inactive(&tracker, 1, &reg, &paths, &blob_old);
        assert!(!reg.is_active_path(&paths, &blob_old));
        assert!(reg.is_active_path(&paths, &blob_new));
        assert_eq!(tracker.registered_count(), 1);
        tracker.on_stop_requested();
        wait_untracked_and_path_inactive(&tracker, 2, &reg, &paths, &blob_new);
        let _ = std::fs::remove_dir_all(root);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn c1_cached_use_tracker_multiple_references_require_all_releases() {
        let (paths, root) = temp_paths("c1-tracker-refcount");
        let reg = ActiveUseRegistry::new();
        let tracker = CachedUseTracker::with_policy(
            reg.clone(),
            paths.clone(),
            fast_policy(Arc::new(|_, _| ReleaseProbeResult::Releasable)),
        );
        let blob = make_blob(&paths, "rc");
        tracker.on_play_cache_hit(blob.clone(), 10, 1000).unwrap();
        // Register twice directly via registry (simulating multiple trackers or engine refs)
        reg.register(&paths, &blob).unwrap();
        reg.register(&paths, &blob).unwrap();
        reg.release(&paths, &blob).unwrap();
        assert!(
            reg.is_active_path(&paths, &blob),
            "must remain active after one release"
        );
        reg.release(&paths, &blob).unwrap();
        assert!(
            reg.is_active_path(&paths, &blob),
            "must remain active after second release (tracker still holds)"
        );
        tracker.on_stop_requested();
        wait_untracked_and_path_inactive(&tracker, 10, &reg, &paths, &blob);
        assert!(!reg.is_active_path(&paths, &blob));
        let _ = std::fs::remove_dir_all(root);
    }

    // ========================================================================
    // Phase C2: Concurrent Playback and Eviction Tests
    // ========================================================================

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn c2_concurrent_registration_and_eviction_race() {
        let (paths, root) = temp_paths("c2-reg-evict-race");
        let db = crate::db::Db::new(rusqlite::Connection::open_in_memory().unwrap());
        db.with(|conn| {
            crate::db::migrate(conn)?;
            Ok(())
        })
        .unwrap();
        // Seed a ready entry
        let final_path = paths.blobs.join("yt").join("ab").join("race.bin");
        std::fs::create_dir_all(final_path.parent().unwrap()).unwrap();
        std::fs::write(&final_path, vec![0u8; 100]).unwrap();
        crate::audio_cache::record_entry(
            &db,
            &paths,
            &crate::audio_cache::NewAudioCacheEntry {
                provider: "yt",
                provider_track_id: "race",
                canonical_id: None,
                file_path: &final_path,
                file_size: 100,
                container: Some("webm"),
                codec: Some("opus"),
                bitrate_kbps: Some(160),
                duration_ms: Some(1000),
                content_hash: None,
                state: crate::audio_cache::AudioCacheState::Ready,
                failure_reason: None,
                pinned: false,
            },
        )
        .unwrap();

        let reg = ActiveUseRegistry::new();
        let reg1 = reg.clone();
        let paths1 = paths.clone();
        let p1 = final_path.clone();
        // Thread 1: rapidly register/release
        let t1 = std::thread::spawn(move || {
            for _ in 0..500 {
                let _ = reg1.register(&paths1, &p1);
                let _ = reg1.release(&paths1, &p1);
            }
        });
        // Thread 2: attempt eviction
        let reg2 = reg.clone();
        let paths2 = paths.clone();
        let db2 = db.clone();
        let t2 = std::thread::spawn(move || {
            for _ in 0..100 {
                let _ = crate::audio_cache::evict_ready_entries_to_target(
                    &db2,
                    &paths2,
                    0,
                    &std::collections::HashSet::new(),
                    Some(&reg2),
                );
            }
        });
        t1.join().unwrap();
        t2.join().unwrap();
        // After the race, ensure consistency: if still registered by initial balance, it's protected
        // (Note: initial register in thread 1 balanced by releases, but we don't know final state)
        // The key assertion: no panic/corruption, and if path is active it's protected
        if reg.is_active_path(&paths, &final_path) {
            assert!(final_path.exists());
            assert!(crate::audio_cache::get_entry(&db, "yt", "race")
                .unwrap()
                .is_some());
        }
        let _ = std::fs::remove_dir_all(root);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn c2_multiple_active_references_same_blob() {
        let (paths, root) = temp_paths("c2-multi-ref");
        let reg = ActiveUseRegistry::new();
        let blob = make_blob(&paths, "multi");
        // Register multiple times (simulating multiple concurrent playbacks of same track)
        for _ in 0..5 {
            reg.register(&paths, &blob).unwrap();
        }
        assert!(reg.is_active_path(&paths, &blob));
        // Release 4 times
        for _ in 0..4 {
            reg.release(&paths, &blob).unwrap();
        }
        assert!(
            reg.is_active_path(&paths, &blob),
            "must remain active with 1 ref left"
        );
        // Final release
        reg.release(&paths, &blob).unwrap();
        assert!(
            !reg.is_active_path(&paths, &blob),
            "must be inactive after all releases"
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn c2_release_one_reference_while_another_remains() {
        let (paths, root) = temp_paths("c2-release-one");
        let reg = ActiveUseRegistry::new();
        let blob = make_blob(&paths, "release-one");
        // Seed a ready DB entry so eviction would target this blob if unprotected.
        let db = crate::db::Db::new(rusqlite::Connection::open_in_memory().unwrap());
        db.with(|conn| {
            crate::db::migrate(conn)?;
            Ok(())
        })
        .unwrap();
        crate::audio_cache::record_entry(
            &db,
            &paths,
            &crate::audio_cache::NewAudioCacheEntry {
                provider: "yt",
                provider_track_id: "release-one",
                canonical_id: None,
                file_path: &blob,
                file_size: 5,
                container: Some("webm"),
                codec: Some("opus"),
                bitrate_kbps: Some(160),
                duration_ms: Some(1000),
                content_hash: None,
                state: crate::audio_cache::AudioCacheState::Ready,
                failure_reason: None,
                pinned: false,
            },
        )
        .unwrap();
        reg.register(&paths, &blob).unwrap();
        reg.register(&paths, &blob).unwrap();
        // Release one reference
        reg.release(&paths, &blob).unwrap();
        assert!(reg.is_active_path(&paths, &blob), "must remain active");
        // Eviction attempt must fail while still protected
        let removed = crate::audio_cache::evict_ready_entries_to_target(
            &db,
            &paths,
            0,
            &std::collections::HashSet::new(),
            Some(&reg),
        )
        .unwrap();
        assert!(removed.is_empty());
        // Release the last reference
        reg.release(&paths, &blob).unwrap();
        assert!(!reg.is_active_path(&paths, &blob));
        let _ = std::fs::remove_dir_all(root);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn c2_eviction_after_final_reference_released() {
        let (paths, root) = temp_paths("c2-evict-final");
        let db = crate::db::Db::new(rusqlite::Connection::open_in_memory().unwrap());
        db.with(|conn| {
            crate::db::migrate(conn)?;
            Ok(())
        })
        .unwrap();
        let final_path = paths.blobs.join("yt").join("ab").join("final.bin");
        std::fs::create_dir_all(final_path.parent().unwrap()).unwrap();
        std::fs::write(&final_path, vec![0u8; 100]).unwrap();
        crate::audio_cache::record_entry(
            &db,
            &paths,
            &crate::audio_cache::NewAudioCacheEntry {
                provider: "yt",
                provider_track_id: "final",
                canonical_id: None,
                file_path: &final_path,
                file_size: 100,
                container: Some("webm"),
                codec: Some("opus"),
                bitrate_kbps: Some(160),
                duration_ms: Some(1000),
                content_hash: None,
                state: crate::audio_cache::AudioCacheState::Ready,
                failure_reason: None,
                pinned: false,
            },
        )
        .unwrap();

        let reg = ActiveUseRegistry::new();
        reg.register(&paths, &final_path).unwrap();
        reg.release(&paths, &final_path).unwrap();
        // Now eviction should succeed
        let removed = crate::audio_cache::evict_ready_entries_to_target(
            &db,
            &paths,
            0,
            &std::collections::HashSet::new(),
            Some(&reg),
        )
        .unwrap();
        assert!(removed.iter().any(|(_, id)| id == "final"));
        assert!(!final_path.exists());
        assert!(crate::audio_cache::get_entry(&db, "yt", "final")
            .unwrap()
            .is_none());
        let _ = std::fs::remove_dir_all(root);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn c2_concurrent_cache_limit_enforcement() {
        let (paths, root) = temp_paths("c2-concurrent-enforce");
        let db = crate::db::Db::new(rusqlite::Connection::open_in_memory().unwrap());
        db.with(|conn| {
            crate::db::migrate(conn)?;
            Ok(())
        })
        .unwrap();
        // Create multiple ready entries
        for i in 0..10 {
            let p = paths
                .blobs
                .join("yt")
                .join("ab")
                .join(format!("c{}", i) + ".bin");
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(&p, vec![0u8; 100]).unwrap();
            crate::audio_cache::record_entry(
                &db,
                &paths,
                &crate::audio_cache::NewAudioCacheEntry {
                    provider: "yt",
                    provider_track_id: &format!("c{}", i),
                    canonical_id: None,
                    file_path: &p,
                    file_size: 100,
                    container: Some("webm"),
                    codec: Some("opus"),
                    bitrate_kbps: Some(160),
                    duration_ms: Some(1000),
                    content_hash: None,
                    state: crate::audio_cache::AudioCacheState::Ready,
                    failure_reason: None,
                    pinned: false,
                },
            )
            .unwrap();
        }
        crate::audio_cache::set_cache_limit_bytes(&db, 500).unwrap();

        let reg = ActiveUseRegistry::new();
        let reg1 = reg.clone();
        let paths1 = paths.clone();
        let db1 = db.clone();

        // Register c0 and keep it protected throughout enforcement.
        let protect_path = paths.blobs.join("yt").join("ab").join("c0.bin");
        reg.register(&paths, &protect_path).unwrap();

        // Thread 1: enforce limit repeatedly while c0 is protected.
        let t1 = std::thread::spawn(move || {
            for _ in 0..50 {
                let _ = crate::audio_cache::enforce_cache_limit_with_stats(&db1, &paths1, &reg1);
            }
        });
        // Thread 2: register/release a different entry (c1) concurrently.
        let reg2 = reg.clone();
        let paths2 = paths.clone();
        let other_path = paths.blobs.join("yt").join("ab").join("c1.bin");
        let t2 = std::thread::spawn(move || {
            for _ in 0..20 {
                let _ = reg2.register(&paths2, &other_path);
                let _ = reg2.release(&paths2, &other_path);
            }
        });
        t1.join().unwrap();
        t2.join().unwrap();

        // c0 must survive: it was always protected during enforcement.
        assert!(protect_path.exists(), "always-protected entry must survive");
        assert!(
            crate::audio_cache::get_entry(&db, "yt", "c0")
                .unwrap()
                .is_some(),
            "always-protected DB entry must survive"
        );
        // Enforcement must have evicted some entries (1000 bytes -> 500 bytes limit).
        let remaining = crate::audio_cache::count_ready_cached_tracks(&db).unwrap();
        assert!(
            remaining < 10,
            "enforcement should have evicted some entries"
        );
        assert!(remaining >= 1, "at least the protected entry should remain");

        reg.release(&paths, &protect_path).unwrap();
        let _ = std::fs::remove_dir_all(root);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn c2_pinned_and_inflight_entries_remain_protected_concurrently() {
        let (paths, root) = temp_paths("c2-pinned-inflight");
        let db = crate::db::Db::new(rusqlite::Connection::open_in_memory().unwrap());
        db.with(|conn| {
            crate::db::migrate(conn)?;
            Ok(())
        })
        .unwrap();
        // Pinned entry
        let p_pinned = paths.blobs.join("yt").join("ab").join("pinned.bin");
        std::fs::create_dir_all(p_pinned.parent().unwrap()).unwrap();
        std::fs::write(&p_pinned, vec![0u8; 100]).unwrap();
        crate::audio_cache::record_entry(
            &db,
            &paths,
            &crate::audio_cache::NewAudioCacheEntry {
                provider: "yt",
                provider_track_id: "pinned",
                canonical_id: None,
                file_path: &p_pinned,
                file_size: 100,
                container: Some("webm"),
                codec: Some("opus"),
                bitrate_kbps: Some(160),
                duration_ms: Some(1000),
                content_hash: None,
                state: crate::audio_cache::AudioCacheState::Ready,
                failure_reason: None,
                pinned: true,
            },
        )
        .unwrap();
        // Inflight ingest entry
        let p_inflight = paths.blobs.join("yt").join("ab").join("inflight.bin");
        std::fs::create_dir_all(p_inflight.parent().unwrap()).unwrap();
        std::fs::write(&p_inflight, vec![0u8; 100]).unwrap();
        crate::audio_cache::record_entry(
            &db,
            &paths,
            &crate::audio_cache::NewAudioCacheEntry {
                provider: "mock_audio_ingest_test",
                provider_track_id: "inflight",
                canonical_id: None,
                file_path: &p_inflight,
                file_size: 100,
                container: Some("webm"),
                codec: Some("opus"),
                bitrate_kbps: Some(160),
                duration_ms: Some(1000),
                content_hash: None,
                state: crate::audio_cache::AudioCacheState::Ready,
                failure_reason: None,
                pinned: false,
            },
        )
        .unwrap();
        db.with(|conn| {
            conn.execute(
                "INSERT INTO audio_ingest_jobs (provider, provider_track_id, state, priority, attempt_count, created_at, updated_at)
                 VALUES (?1, ?2, 'running', 0, 1, 1, 1)",
                params!["mock_audio_ingest_test", "inflight"],
            )?;
            Ok(())
        }).unwrap();

        crate::audio_cache::set_cache_limit_bytes(&db, 0).unwrap(); // force eviction attempt
        let reg = ActiveUseRegistry::new();
        let reg1 = reg.clone();
        let paths1 = paths.clone();
        let db1 = db.clone();
        // Concurrent enforcement while pinned/inflight exist
        let t1 = std::thread::spawn(move || {
            for _ in 0..30 {
                let _ = crate::audio_cache::enforce_cache_limit_with_stats(&db1, &paths1, &reg1);
            }
        });
        t1.join().unwrap();
        // Both pinned and inflight must remain
        assert!(p_pinned.exists(), "pinned must remain");
        assert!(p_inflight.exists(), "inflight must remain");
        assert!(crate::audio_cache::get_entry(&db, "yt", "pinned")
            .unwrap()
            .is_some());
        assert!(
            crate::audio_cache::get_entry(&db, "mock_audio_ingest_test", "inflight")
                .unwrap()
                .is_some()
        );
        let _ = std::fs::remove_dir_all(root);
    }

    // ========================================================================
    // Phase C3: Cache Limit Transition Tests
    // ========================================================================

    #[test]
    fn c3_limited_to_unlimited_transition() {
        let (paths, root) = temp_paths("c3-limited-unlimited");
        let db = crate::db::Db::new(rusqlite::Connection::open_in_memory().unwrap());
        db.with(|conn| {
            crate::db::migrate(conn)?;
            Ok(())
        })
        .unwrap();
        // Create entries
        for i in 0..5 {
            let p = paths
                .blobs
                .join("yt")
                .join("ab")
                .join(format!("t{}", i) + ".bin");
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(&p, vec![0u8; 100]).unwrap();
            crate::audio_cache::record_entry(
                &db,
                &paths,
                &crate::audio_cache::NewAudioCacheEntry {
                    provider: "yt",
                    provider_track_id: &format!("t{}", i),
                    canonical_id: None,
                    file_path: &p,
                    file_size: 100,
                    container: Some("webm"),
                    codec: Some("opus"),
                    bitrate_kbps: Some(160),
                    duration_ms: Some(1000),
                    content_hash: None,
                    state: crate::audio_cache::AudioCacheState::Ready,
                    failure_reason: None,
                    pinned: false,
                },
            )
            .unwrap();
        }
        crate::audio_cache::set_cache_limit_bytes(&db, 200).unwrap();
        let reg = ActiveUseRegistry::new();
        let removed =
            crate::audio_cache::enforce_cache_limit_with_stats(&db, &paths, &reg).unwrap();
        assert_eq!(removed.entries_evicted, 3); // 500 - 200 = 300 -> 3 entries
        assert_eq!(removed.usage_bytes_after, 200);
        // Switch to unlimited
        crate::audio_cache::set_cache_limit(&db, crate::audio_cache::CacheLimitSetting::Unlimited)
            .unwrap();
        let removed2 =
            crate::audio_cache::enforce_cache_limit_with_stats(&db, &paths, &reg).unwrap();
        assert!(removed2.unlimited);
        assert_eq!(removed2.entries_evicted, 0, "unlimited must not evict");
        assert_eq!(removed2.usage_bytes_after, 200);
        // Verify all remaining entries still exist
        for i in 3..5 {
            let p = paths
                .blobs
                .join("yt")
                .join("ab")
                .join(format!("t{}", i) + ".bin");
            assert!(p.exists());
        }
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn c3_unlimited_to_limited_transition() {
        let (paths, root) = temp_paths("c3-unlimited-limited");
        let db = crate::db::Db::new(rusqlite::Connection::open_in_memory().unwrap());
        db.with(|conn| {
            crate::db::migrate(conn)?;
            Ok(())
        })
        .unwrap();
        // Create entries with unlimited
        crate::audio_cache::set_cache_limit(&db, crate::audio_cache::CacheLimitSetting::Unlimited)
            .unwrap();
        for i in 0..5 {
            let p = paths
                .blobs
                .join("yt")
                .join("ab")
                .join(format!("u{}", i) + ".bin");
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(&p, vec![0u8; 100]).unwrap();
            crate::audio_cache::record_entry(
                &db,
                &paths,
                &crate::audio_cache::NewAudioCacheEntry {
                    provider: "yt",
                    provider_track_id: &format!("u{}", i),
                    canonical_id: None,
                    file_path: &p,
                    file_size: 100,
                    container: Some("webm"),
                    codec: Some("opus"),
                    bitrate_kbps: Some(160),
                    duration_ms: Some(1000),
                    content_hash: None,
                    state: crate::audio_cache::AudioCacheState::Ready,
                    failure_reason: None,
                    pinned: false,
                },
            )
            .unwrap();
        }
        // Switch to limited (300 bytes = 3 entries)
        crate::audio_cache::set_cache_limit_bytes(&db, 300).unwrap();
        let reg = ActiveUseRegistry::new();
        let removed =
            crate::audio_cache::enforce_cache_limit_with_stats(&db, &paths, &reg).unwrap();
        assert!(!removed.unlimited);
        assert_eq!(removed.entries_evicted, 2); // 500 -> 300 = 2 evicted
        assert_eq!(removed.usage_bytes_after, 300);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn c3_reducing_limit_below_current_usage() {
        let (paths, root) = temp_paths("c3-reduce-limit");
        let db = crate::db::Db::new(rusqlite::Connection::open_in_memory().unwrap());
        db.with(|conn| {
            crate::db::migrate(conn)?;
            Ok(())
        })
        .unwrap();
        // Create entries totaling 500 bytes
        for i in 0..5 {
            let p = paths
                .blobs
                .join("yt")
                .join("ab")
                .join(format!("r{}", i) + ".bin");
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(&p, vec![0u8; 100]).unwrap();
            crate::audio_cache::record_entry(
                &db,
                &paths,
                &crate::audio_cache::NewAudioCacheEntry {
                    provider: "yt",
                    provider_track_id: &format!("r{}", i),
                    canonical_id: None,
                    file_path: &p,
                    file_size: 100,
                    container: Some("webm"),
                    codec: Some("opus"),
                    bitrate_kbps: Some(160),
                    duration_ms: Some(1000),
                    content_hash: None,
                    state: crate::audio_cache::AudioCacheState::Ready,
                    failure_reason: None,
                    pinned: false,
                },
            )
            .unwrap();
        }
        crate::audio_cache::set_cache_limit_bytes(&db, 1000).unwrap(); // initially above usage
                                                                       // Reduce limit to 150 (below current 500)
        crate::audio_cache::set_cache_limit_bytes(&db, 150).unwrap();
        let reg = ActiveUseRegistry::new();
        let removed =
            crate::audio_cache::enforce_cache_limit_with_stats(&db, &paths, &reg).unwrap();
        assert!(!removed.unlimited);
        assert_eq!(removed.limit_bytes, Some(150));
        assert_eq!(removed.usage_bytes_before, 500);
        assert_eq!(removed.usage_bytes_after, 100); // LRU keeps 1 entry (100 bytes)
        assert_eq!(removed.entries_evicted, 4);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn c3_cache_enforcement_with_active_ingestion_jobs() {
        let (paths, root) = temp_paths("c3-enforce-ingest");
        let db = crate::db::Db::new(rusqlite::Connection::open_in_memory().unwrap());
        db.with(|conn| {
            crate::db::migrate(conn)?;
            Ok(())
        })
        .unwrap();
        // Create a ready entry from mock ingest
        let p_ingest = paths
            .blobs
            .join("mock_audio_ingest_test")
            .join("ab")
            .join("ingest.bin");
        std::fs::create_dir_all(p_ingest.parent().unwrap()).unwrap();
        std::fs::write(&p_ingest, vec![0u8; 100]).unwrap();
        crate::audio_cache::record_entry(
            &db,
            &paths,
            &crate::audio_cache::NewAudioCacheEntry {
                provider: "mock_audio_ingest_test",
                provider_track_id: "ingest",
                canonical_id: None,
                file_path: &p_ingest,
                file_size: 100,
                container: Some("webm"),
                codec: Some("opus"),
                bitrate_kbps: Some(160),
                duration_ms: Some(1000),
                content_hash: None,
                state: crate::audio_cache::AudioCacheState::Ready,
                failure_reason: None,
                pinned: false,
            },
        )
        .unwrap();
        // Add inflight ingest job for same track
        db.with(|conn| {
            conn.execute(
                "INSERT INTO audio_ingest_jobs (provider, provider_track_id, state, priority, attempt_count, created_at, updated_at)
                 VALUES (?1, ?2, 'running', 0, 1, 1, 1)",
                params!["mock_audio_ingest_test", "ingest"],
            )?;
            Ok(())
        }).unwrap();
        crate::audio_cache::set_cache_limit_bytes(&db, 0).unwrap();
        let reg = ActiveUseRegistry::new();
        let removed =
            crate::audio_cache::enforce_cache_limit_with_stats(&db, &paths, &reg).unwrap();
        assert_eq!(
            removed.entries_evicted, 0,
            "inflight entry must be protected"
        );
        assert!(p_ingest.exists());
        assert!(
            crate::audio_cache::get_entry(&db, "mock_audio_ingest_test", "ingest")
                .unwrap()
                .is_some()
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn c3_cache_enforcement_with_active_playback_references() {
        let (paths, root) = temp_paths("c3-enforce-playback");
        let db = crate::db::Db::new(rusqlite::Connection::open_in_memory().unwrap());
        db.with(|conn| {
            crate::db::migrate(conn)?;
            Ok(())
        })
        .unwrap();
        // Create two entries
        let p1 = paths.blobs.join("yt").join("ab").join("active.bin");
        let p2 = paths.blobs.join("yt").join("ab").join("inactive.bin");
        for p in [&p1, &p2] {
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, vec![0u8; 100]).unwrap();
        }
        crate::audio_cache::record_entry(
            &db,
            &paths,
            &crate::audio_cache::NewAudioCacheEntry {
                provider: "yt",
                provider_track_id: "active",
                canonical_id: None,
                file_path: &p1,
                file_size: 100,
                container: Some("webm"),
                codec: Some("opus"),
                bitrate_kbps: Some(160),
                duration_ms: Some(1000),
                content_hash: None,
                state: crate::audio_cache::AudioCacheState::Ready,
                failure_reason: None,
                pinned: false,
            },
        )
        .unwrap();
        crate::audio_cache::record_entry(
            &db,
            &paths,
            &crate::audio_cache::NewAudioCacheEntry {
                provider: "yt",
                provider_track_id: "inactive",
                canonical_id: None,
                file_path: &p2,
                file_size: 100,
                container: Some("webm"),
                codec: Some("opus"),
                bitrate_kbps: Some(160),
                duration_ms: Some(1000),
                content_hash: None,
                state: crate::audio_cache::AudioCacheState::Ready,
                failure_reason: None,
                pinned: false,
            },
        )
        .unwrap();
        // Register active playback reference
        let reg = ActiveUseRegistry::new();
        reg.register(&paths, &p1).unwrap();
        crate::audio_cache::set_cache_limit_bytes(&db, 100).unwrap(); // only room for 1
        let removed =
            crate::audio_cache::enforce_cache_limit_with_stats(&db, &paths, &reg).unwrap();
        assert_eq!(removed.entries_evicted, 1);
        assert!(p1.exists(), "active reference must protect entry");
        assert!(!p2.exists(), "inactive entry must be evicted");
        assert!(crate::audio_cache::get_entry(&db, "yt", "active")
            .unwrap()
            .is_some());
        assert!(crate::audio_cache::get_entry(&db, "yt", "inactive")
            .unwrap()
            .is_none());
        reg.release(&paths, &p1).unwrap();
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn c3_cache_enforcement_never_deletes_protected_files() {
        let (paths, root) = temp_paths("c3-never-deletes-protected");
        let db = crate::db::Db::new(rusqlite::Connection::open_in_memory().unwrap());
        db.with(|conn| {
            crate::db::migrate(conn)?;
            Ok(())
        })
        .unwrap();
        // Create 3 entries: pinned, inflight, active
        let p_pinned = paths.blobs.join("yt").join("ab").join("pinned.bin");
        let p_inflight = paths
            .blobs
            .join("mock_audio_ingest_test")
            .join("ab")
            .join("inflight.bin");
        let p_active = paths.blobs.join("yt").join("ab").join("active.bin");
        for p in [&p_pinned, &p_inflight, &p_active] {
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, vec![0u8; 100]).unwrap();
        }
        // Pinned
        crate::audio_cache::record_entry(
            &db,
            &paths,
            &crate::audio_cache::NewAudioCacheEntry {
                provider: "yt",
                provider_track_id: "pinned",
                canonical_id: None,
                file_path: &p_pinned,
                file_size: 100,
                container: Some("webm"),
                codec: Some("opus"),
                bitrate_kbps: Some(160),
                duration_ms: Some(1000),
                content_hash: None,
                state: crate::audio_cache::AudioCacheState::Ready,
                failure_reason: None,
                pinned: true,
            },
        )
        .unwrap();
        // Inflight
        crate::audio_cache::record_entry(
            &db,
            &paths,
            &crate::audio_cache::NewAudioCacheEntry {
                provider: "mock_audio_ingest_test",
                provider_track_id: "inflight",
                canonical_id: None,
                file_path: &p_inflight,
                file_size: 100,
                container: Some("webm"),
                codec: Some("opus"),
                bitrate_kbps: Some(160),
                duration_ms: Some(1000),
                content_hash: None,
                state: crate::audio_cache::AudioCacheState::Ready,
                failure_reason: None,
                pinned: false,
            },
        )
        .unwrap();
        db.with(|conn| {
            conn.execute(
                "INSERT INTO audio_ingest_jobs (provider, provider_track_id, state, priority, attempt_count, created_at, updated_at)
                 VALUES (?1, ?2, 'queued', 0, 1, 1, 1)",
                params!["mock_audio_ingest_test", "inflight"],
            )?;
            Ok(())
        }).unwrap();
        // Active
        crate::audio_cache::record_entry(
            &db,
            &paths,
            &crate::audio_cache::NewAudioCacheEntry {
                provider: "yt",
                provider_track_id: "active",
                canonical_id: None,
                file_path: &p_active,
                file_size: 100,
                container: Some("webm"),
                codec: Some("opus"),
                bitrate_kbps: Some(160),
                duration_ms: Some(1000),
                content_hash: None,
                state: crate::audio_cache::AudioCacheState::Ready,
                failure_reason: None,
                pinned: false,
            },
        )
        .unwrap();
        let reg = ActiveUseRegistry::new();
        reg.register(&paths, &p_active).unwrap();
        crate::audio_cache::set_cache_limit_bytes(&db, 0).unwrap(); // force eviction
        let removed =
            crate::audio_cache::enforce_cache_limit_with_stats(&db, &paths, &reg).unwrap();
        assert_eq!(
            removed.entries_evicted, 0,
            "no protected files must be deleted"
        );
        assert!(p_pinned.exists());
        assert!(p_inflight.exists());
        assert!(p_active.exists());
        reg.release(&paths, &p_active).unwrap();
        let _ = std::fs::remove_dir_all(root);
    }

    // ========================================================================
    // Phase C5: Windows-Specific Behavior Tests
    // ========================================================================

    #[cfg(windows)]
    #[test]
    fn c5_windows_sharing_violation_detection() {
        use std::fs::OpenOptions;
        use std::os::windows::fs::OpenOptionsExt;
        let (paths, root) = temp_paths("c5-sharing-violation");
        let blob = make_blob(&paths, "share");
        // Open file with no sharing (deny all)
        let handle = OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&blob)
            .expect("must open file");
        // Probe should detect InUse
        let probe = crate::audio_cache::probe_managed_blob_release(&paths, &blob);
        assert_eq!(probe, crate::audio_cache::ReleaseProbeResult::InUse);
        drop(handle);
        // After close, should be Releasable or Missing
        let probe2 = crate::audio_cache::probe_managed_blob_release(&paths, &blob);
        assert!(matches!(
            probe2,
            crate::audio_cache::ReleaseProbeResult::Releasable
                | crate::audio_cache::ReleaseProbeResult::Missing
        ));
        let _ = std::fs::remove_dir_all(root);
    }

    #[cfg(windows)]
    #[test]
    fn c5_sharing_violation_during_eviction_treated_as_protected() {
        use std::fs::OpenOptions;
        use std::os::windows::fs::OpenOptionsExt;
        let (paths, root) = temp_paths("c5-evict-sharing");
        let db = crate::db::Db::new(rusqlite::Connection::open_in_memory().unwrap());
        db.with(|conn| {
            crate::db::migrate(conn)?;
            Ok(())
        })
        .unwrap();
        let blob = paths.blobs.join("yt").join("ab").join("share.bin");
        std::fs::create_dir_all(blob.parent().unwrap()).unwrap();
        std::fs::write(&blob, vec![0u8; 100]).unwrap();
        crate::audio_cache::record_entry(
            &db,
            &paths,
            &crate::audio_cache::NewAudioCacheEntry {
                provider: "yt",
                provider_track_id: "share",
                canonical_id: None,
                file_path: &blob,
                file_size: 100,
                container: Some("webm"),
                codec: Some("opus"),
                bitrate_kbps: Some(160),
                duration_ms: Some(1000),
                content_hash: None,
                state: crate::audio_cache::AudioCacheState::Ready,
                failure_reason: None,
                pinned: false,
            },
        )
        .unwrap();
        // Hold file open with no sharing
        let _handle = OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&blob)
            .expect("must open file");
        let reg = ActiveUseRegistry::new();
        let removed = crate::audio_cache::evict_ready_entries_to_target(
            &db,
            &paths,
            0,
            &std::collections::HashSet::new(),
            Some(&reg),
        )
        .unwrap();
        // Sharing violation must be treated as Protected (not removed)
        assert!(
            removed.is_empty(),
            "sharing violation must protect from eviction"
        );
        assert!(blob.exists());
        assert!(crate::audio_cache::get_entry(&db, "yt", "share")
            .unwrap()
            .is_some());
        let _ = std::fs::remove_dir_all(root);
    }

    #[cfg(windows)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn c5_cached_use_tracker_probe_inuse_keeps_holder_protected() {
        let (paths, root) = temp_paths("c5-tracker-inuse");
        let reg = ActiveUseRegistry::new();
        let probe_called = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let probe_called_clone = probe_called.clone();
        let tracker = CachedUseTracker::with_policy(
            reg.clone(),
            paths.clone(),
            ReleasePolicy {
                stabilize_ms: 0,
                post_exit_ms: 0,
                retry_base_ms: 1,
                retry_max_ms: 1,
                attempts_per_cycle: 3,
                probe: Arc::new(move |_, _| {
                    probe_called_clone.store(true, Ordering::SeqCst);
                    crate::audio_cache::ReleaseProbeResult::InUse
                }),
            },
        );
        let blob = make_blob(&paths, "inuse");
        tracker.on_play_cache_hit(blob.clone(), 100, 1000).unwrap();
        tracker.on_stop_requested();
        // Wait for bounded cycle to complete
        for _ in 0..200 {
            if let Some(st) = tracker.holder_state(100) {
                if st.registered && st.pending_release && !st.worker_active && st.attempts >= 3 {
                    break;
                }
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert!(probe_called.load(Ordering::SeqCst), "probe must be called");
        let st = tracker.holder_state(100).expect("holder must remain");
        assert!(st.registered);
        assert!(st.pending_release);
        assert!(!st.logically_releasable);
        assert!(!st.worker_active);
        assert!(st.attempts >= 3);
        assert!(reg.is_active_path(&paths, &blob), "must remain protected");
        let _ = std::fs::remove_dir_all(root);
    }

    #[cfg(not(windows))]
    #[test]
    fn c5_non_windows_probe_returns_unknown() {
        let (paths, root) = temp_paths("c5-nonwin-probe");
        let blob = make_blob(&paths, "nonwin");
        let probe = crate::audio_cache::probe_managed_blob_release(&paths, &blob);
        assert_eq!(probe, crate::audio_cache::ReleaseProbeResult::Unknown);
        let _ = std::fs::remove_dir_all(root);
    }

    #[cfg(not(windows))]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn c5_cached_use_tracker_unknown_probe_treated_as_inuse() {
        let (paths, root) = temp_paths("c5-tracker-unknown");
        let reg = ActiveUseRegistry::new();
        let tracker = CachedUseTracker::with_policy(
            reg.clone(),
            paths.clone(),
            ReleasePolicy {
                stabilize_ms: 0,
                post_exit_ms: 0,
                retry_base_ms: 1,
                retry_max_ms: 1,
                attempts_per_cycle: 3,
                probe: Arc::new(|_, _| crate::audio_cache::ReleaseProbeResult::Unknown),
            },
        );
        let blob = make_blob(&paths, "unknown");
        tracker.on_play_cache_hit(blob.clone(), 200, 2000).unwrap();
        tracker.on_stop_requested();
        // Wait for bounded cycle
        for _ in 0..200 {
            if let Some(st) = tracker.holder_state(200) {
                if st.registered && st.pending_release && !st.worker_active && st.attempts >= 3 {
                    break;
                }
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let st = tracker.holder_state(200).expect("holder must remain");
        assert!(st.registered);
        assert!(st.pending_release);
        assert!(!st.worker_active);
        assert!(st.attempts >= 3);
        assert!(
            reg.is_active_path(&paths, &blob),
            "unknown probe must be treated as in-use (protected)"
        );
        let _ = std::fs::remove_dir_all(root);
    }
}
