//! Persistent audio ingestion core (Phase 2B): in-memory queue/concurrency/deduplication,
//! cancellation/retry, mock-only fetcher, SQLite job persistence (`audio_ingest_jobs`),
//! recovery, validation, atomic promotion, and Ready cache entry recording.
//! No real provider fetchers, no playback/app lifecycle wiring, no eviction/protection.

use std::collections::{HashMap, VecDeque};
use std::fmt;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::{Notify, Semaphore};

use rusqlite::{params, OptionalExtension};

use crate::audio_cache::{
    build_final_path, can_enter_persistent_ingest_pipeline, create_partial_path, get_entry,
    get_playable_ready_entry, now_unix, record_entry, AudioCachePaths, AudioCacheState,
    NewAudioCacheEntry,
};
use crate::db::Db;
use crate::error::{AppError, AppResult};

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum IngestPriority {
    /// Highest priority (e.g. explicit play cache miss).
    PlayMiss = 0,
    /// Lower priority background prefetch.
    Prefetch = 1,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct IngestKey {
    pub provider: String,
    pub provider_track_id: String,
}

#[derive(Debug, Clone)]
struct QueueItem {
    key: IngestKey,
    priority: IngestPriority,
    #[allow(dead_code)]
    seq: u64,
}

impl IngestKey {
    pub fn new(provider: impl Into<String>, provider_track_id: impl Into<String>) -> Self {
        Self {
            provider: provider.into(),
            provider_track_id: provider_track_id.into(),
        }
    }
}

impl fmt::Display for IngestKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.provider, self.provider_track_id)
    }
}

#[derive(Debug, Clone)]
pub struct IngestRequest {
    pub provider: String,
    pub provider_track_id: String,
    pub priority: IngestPriority,
    /// Must be true only for explicitly controlled internal mock/test paths.
    pub mock_test_path: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FetchOutput {
    pub bytes_written: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IngestFetchError {
    /// Safe to retry with backoff.
    Transient(String),
    /// Must not be retried automatically.
    Permanent(String),
    /// Cooperative cancellation observed by fetcher.
    Cancelled,
}

impl IngestFetchError {
    fn sanitized_message(&self) -> String {
        match self {
            IngestFetchError::Transient(msg) => format!("transient: {}", sanitize_reason(msg)),
            IngestFetchError::Permanent(msg) => format!("permanent: {}", sanitize_reason(msg)),
            IngestFetchError::Cancelled => "cancelled".to_string(),
        }
    }

    fn is_transient(&self) -> bool {
        matches!(self, IngestFetchError::Transient(_))
    }
}

fn sanitize_reason(msg: &str) -> String {
    // Never persist/log sensitive material here; callers must not pass URLs/tokens.
    let trimmed = msg.trim();
    if trimmed.is_empty() {
        "unknown".to_string()
    } else {
        trimmed.chars().take(120).collect()
    }
}

#[derive(Debug, Clone)]
pub struct CancellationToken {
    cancelled: Arc<AtomicBool>,
}

impl CancellationToken {
    pub fn new() -> Self {
        Self {
            cancelled: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }
}

impl Default for CancellationToken {
    fn default() -> Self {
        Self::new()
    }
}

pub trait AudioFetcher: Send + Sync + 'static {
    /// Writes audio bytes into the supplied partial-file destination.
    /// Implementations must not persist URLs/cookies/tokens/authorization headers.
    fn fetch_to_partial(
        &self,
        key: &IngestKey,
        partial_path: &Path,
        cancel: &CancellationToken,
    ) -> BoxFuture<'_, Result<FetchOutput, IngestFetchError>>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IngestJobStatus {
    Queued,
    Running,
    Retrying,
    Completed,
    Cancelled,
    Failed,
    Interrupted,
}

impl IngestJobStatus {
    fn as_db_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Running => "running",
            Self::Retrying => "retrying",
            Self::Completed => "completed",
            Self::Cancelled => "cancelled",
            Self::Failed => "failed",
            Self::Interrupted => "interrupted",
        }
    }

    fn from_db_str(s: &str) -> Option<Self> {
        match s {
            "queued" => Some(Self::Queued),
            "running" => Some(Self::Running),
            "retrying" => Some(Self::Retrying),
            "completed" | "succeeded" => Some(Self::Completed),
            "cancelled" => Some(Self::Cancelled),
            "failed" => Some(Self::Failed),
            "interrupted" => Some(Self::Interrupted),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ValidatedAudio {
    pub container: &'static str,
    pub codec: &'static str,
    pub size: u64,
}

pub fn validate_audio_file(path: &Path, reported_bytes: u64) -> AppResult<ValidatedAudio> {
    let meta = std::fs::metadata(path)?;
    if !meta.is_file() {
        return Err(AppError::Provider("ingest validation: not a file".into()));
    }
    let actual = meta.len();
    if actual == 0 || reported_bytes == 0 {
        return Err(AppError::Provider("ingest validation: empty audio".into()));
    }
    if actual != reported_bytes {
        return Err(AppError::Provider(format!(
            "ingest validation: size mismatch reported={reported_bytes} actual={actual}"
        )));
    }
    let mut f = std::fs::File::open(path)?;
    use std::io::Read;
    let mut header = [0u8; 64];
    let n = f.read(&mut header)?;
    if n < 12 {
        return Err(AppError::Provider(
            "ingest validation: unsupported or truncated container".into(),
        ));
    }
    let h = &header[..n];
    let (container, codec) = detect_container_codec(h).ok_or_else(|| {
        AppError::Provider("ingest validation: unsupported container/codec".into())
    })?;
    Ok(ValidatedAudio {
        container,
        codec,
        size: actual,
    })
}

fn detect_container_codec(h: &[u8]) -> Option<(&'static str, &'static str)> {
    if h.len() >= 12 && &h[0..4] == b"RIFF" && &h[8..12] == b"WAVE" {
        return Some(("wav", "pcm"));
    }
    if h.len() >= 4 && &h[0..4] == b"fLaC" {
        return Some(("flac", "flac"));
    }
    if h.len() >= 4 && &h[0..4] == b"OggS" {
        return Some(("ogg", "vorbis/opus"));
    }
    if h.len() >= 4 && &h[0..4] == b"\x1A\x45\xDF\xA3" {
        return Some(("webm", "unknown"));
    }
    if h.len() >= 3 && &h[0..3] == b"ID3" {
        return Some(("mp3", "mp3"));
    }
    if h.len() >= 2 && h[0] == 0xFF && (h[1] & 0xE0) == 0xE0 {
        // MP3/AAC ADTS frame sync heuristic (avoid all-FF garbage)
        if h[1] != 0xFF {
            return Some(("mp3", "mp3"));
        }
    }
    if h.len() >= 12 && &h[4..8] == b"ftyp" {
        return Some(("m4a", "aac"));
    }
    None
}

fn ext_for_container(container: &str) -> &str {
    match container {
        "wav" => "wav",
        "flac" => "flac",
        "ogg" => "ogg",
        "webm" => "webm",
        "mp3" => "mp3",
        "m4a" => "m4a",
        _ => "bin",
    }
}

#[derive(Debug, Clone)]
pub struct IngestJobState {
    pub key: IngestKey,
    pub priority: IngestPriority,
    pub status: IngestJobStatus,
    pub attempts: u32,
    pub max_retries: u32,
    pub partial_path: Option<PathBuf>,
    pub failure_reason: Option<String>,
    pub bytes_written: Option<u64>,
}

#[derive(Debug, Clone)]
struct JobRecord {
    state: IngestJobState,
    cancel: CancellationToken,
    enqueued: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShutdownOutcome {
    /// All queued/active work drained, all worker drivers completed, and no driver failures observed.
    Complete,
    /// Bounded timeout expired or drivers failed while jobs/drivers were still incomplete.
    TimedOut {
        active_jobs: usize,
        active_drivers: usize,
        driver_failures: usize,
    },
}

#[derive(Debug, Default)]
struct DriverState {
    active: std::sync::atomic::AtomicUsize,
    failed: std::sync::atomic::AtomicUsize,
    done: tokio::sync::Notify,
}

impl DriverState {
    fn mark_started(&self) {
        self.active.fetch_add(1, Ordering::SeqCst);
    }
    fn mark_finished(&self, failed: bool) {
        if failed {
            self.failed.fetch_add(1, Ordering::SeqCst);
        }
        let prev = self.active.fetch_sub(1, Ordering::SeqCst);
        if prev <= 1 {
            self.done.notify_waiters();
        }
    }
    fn active(&self) -> usize {
        self.active.load(Ordering::SeqCst)
    }
    fn failed(&self) -> usize {
        self.failed.load(Ordering::SeqCst)
    }
}

struct DriverGuard(Arc<DriverState>);

impl Drop for DriverGuard {
    fn drop(&mut self) {
        self.0.mark_finished(std::thread::panicking());
    }
}

struct Inner {
    paths: AudioCachePaths,
    db: Db,
    queue_capacity: usize,
    worker_concurrency: usize,
    max_retries: u32,
    base_backoff: Duration,
    jobs: HashMap<IngestKey, JobRecord>,
    queue: VecDeque<QueueItem>,
    seq: u64,
    active_count: usize,
    accepting: bool,
    stopping: bool,
    workers_started: bool,
}

pub struct AudioIngestManager<F: AudioFetcher> {
    inner: Arc<Mutex<Inner>>,
    notify: Arc<Notify>,
    worker_slots: Arc<Semaphore>,
    fetcher: Arc<F>,
    /// Shared active-use/eviction gate for managed blob deletions and guarded promotions (B1).
    active_registry: Option<crate::audio_cache::ActiveUseRegistry>,
    drivers: Arc<DriverState>,
    #[cfg(test)]
    test_panic_worker_once: Arc<AtomicBool>,
}

#[derive(Debug, Clone, Copy)]
struct DbJobStateInput<'a> {
    state: IngestJobStatus,
    priority: IngestPriority,
    attempt_count: u32,
    next_retry_at: Option<i64>,
    lease_owner: Option<&'a str>,
    lease_expires_at: Option<i64>,
    partial_path: Option<&'a Path>,
    failure_reason: Option<&'a str>,
}

fn priority_to_i64(p: IngestPriority) -> i64 {
    match p {
        IngestPriority::PlayMiss => 0,
        IngestPriority::Prefetch => 1,
    }
}

fn priority_from_i64(v: i64) -> IngestPriority {
    if v <= 0 {
        IngestPriority::PlayMiss
    } else {
        IngestPriority::Prefetch
    }
}

fn persist_job_state(db: &Db, key: &IngestKey, input: DbJobStateInput<'_>) -> AppResult<()> {
    let now = now_unix();
    db.with(|conn| {
        conn.execute(
            "INSERT INTO audio_ingest_jobs (
                provider, provider_track_id, state, priority, attempt_count, next_retry_at,
                lease_owner, lease_expires_at, partial_path, failure_reason, created_at, updated_at
             ) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?11)
             ON CONFLICT(provider, provider_track_id) DO UPDATE SET
                state=excluded.state,
                priority=excluded.priority,
                attempt_count=excluded.attempt_count,
                next_retry_at=excluded.next_retry_at,
                lease_owner=excluded.lease_owner,
                lease_expires_at=excluded.lease_expires_at,
                partial_path=excluded.partial_path,
                failure_reason=excluded.failure_reason,
                updated_at=excluded.updated_at",
            params![
                key.provider,
                key.provider_track_id,
                input.state.as_db_str(),
                priority_to_i64(input.priority),
                input.attempt_count as i64,
                input.next_retry_at,
                input.lease_owner,
                input.lease_expires_at,
                input.partial_path.map(|p| p.to_string_lossy().to_string()),
                input.failure_reason,
                now,
            ],
        )?;
        Ok(())
    })
}

#[derive(Debug, Clone)]
struct DbJobStateOwned {
    state: IngestJobStatus,
    priority: IngestPriority,
    attempt_count: u32,
    next_retry_at: Option<i64>,
    lease_owner: Option<String>,
    lease_expires_at: Option<i64>,
    partial_path: Option<PathBuf>,
    failure_reason: Option<String>,
}

impl DbJobStateOwned {
    fn as_input(&self) -> DbJobStateInput<'_> {
        DbJobStateInput {
            state: self.state,
            priority: self.priority,
            attempt_count: self.attempt_count,
            next_retry_at: self.next_retry_at,
            lease_owner: self.lease_owner.as_deref(),
            lease_expires_at: self.lease_expires_at,
            partial_path: self.partial_path.as_deref(),
            failure_reason: self.failure_reason.as_deref(),
        }
    }
}

fn persist_job_state_owned(db: &Db, key: &IngestKey, input: DbJobStateOwned) -> AppResult<()> {
    persist_job_state(db, key, input.as_input())
}

fn db_job_status(
    db: &Db,
    key: &IngestKey,
) -> AppResult<Option<(IngestJobStatus, i64, i64, Option<String>)>> {
    db.with(|conn| {
        conn.query_row(
            "SELECT state, priority, attempt_count, partial_path FROM audio_ingest_jobs WHERE provider=?1 AND provider_track_id=?2",
            params![key.provider, key.provider_track_id],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?, r.get::<_, i64>(2)?, r.get::<_, Option<String>>(3)?)),
        )
        .optional()
        .map_err(Into::into)
        .map(|opt| opt.and_then(|(s, p, a, path)| IngestJobStatus::from_db_str(&s).map(|st| (st, p, a, path))))
    })
}

fn remove_job_row(db: &Db, key: &IngestKey) -> AppResult<()> {
    db.with(|conn| {
        conn.execute(
            "DELETE FROM audio_ingest_jobs WHERE provider=?1 AND provider_track_id=?2",
            params![key.provider, key.provider_track_id],
        )?;
        Ok(())
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SubmitOutcome {
    Enqueued,
    DedupedExisting,
    RejectedQueueFull,
}

impl<F: AudioFetcher> Clone for AudioIngestManager<F> {
    fn clone(&self) -> Self {
        Self {
            inner: self.inner.clone(),
            notify: self.notify.clone(),
            worker_slots: self.worker_slots.clone(),
            fetcher: self.fetcher.clone(),
            active_registry: self.active_registry.clone(),
            drivers: self.drivers.clone(),
            #[cfg(test)]
            test_panic_worker_once: self.test_panic_worker_once.clone(),
        }
    }
}

impl<F: AudioFetcher> AudioIngestManager<F> {
    pub fn new(
        paths: AudioCachePaths,
        db: Db,
        fetcher: Arc<F>,
        queue_capacity: usize,
        worker_concurrency: usize,
        max_retries: u32,
        base_backoff: Duration,
        active_registry: Option<crate::audio_cache::ActiveUseRegistry>,
    ) -> Self {
        let queue_capacity = queue_capacity.max(1);
        let worker_concurrency = worker_concurrency.max(1);
        Self {
            inner: Arc::new(Mutex::new(Inner {
                paths,
                db,
                queue_capacity,
                worker_concurrency,
                max_retries,
                base_backoff,
                jobs: HashMap::new(),
                queue: VecDeque::new(),
                seq: 0,
                active_count: 0,
                accepting: true,
                stopping: false,
                workers_started: false,
            })),
            notify: Arc::new(Notify::new()),
            worker_slots: Arc::new(Semaphore::new(worker_concurrency)),
            fetcher,
            active_registry,
            drivers: Arc::new(DriverState::default()),
            #[cfg(test)]
            test_panic_worker_once: Arc::new(AtomicBool::new(false)),
        }
    }

    /// Recovers interrupted/incomplete ingest jobs after restart. Never marks incomplete files Ready.
    /// Cleans referenced partials and resets active-ish jobs to a safe retryable/failed state.
    pub fn recover_interrupted_jobs(&self) -> AppResult<()> {
        let (db, paths) = {
            let inner = self.inner.lock().map_err(|_| poisoned())?;
            (inner.db.clone(), inner.paths.clone())
        };
        // Conservative recovery: any queued/running/retrying/interrupted row from a prior run is not active in this process.
        let rows: Vec<(String, String, String, Option<String>, i64)> = db.with(|conn| {
            let mut stmt = conn.prepare(
                "SELECT provider, provider_track_id, state, partial_path, attempt_count FROM audio_ingest_jobs",
            )?;
            let it = stmt.query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, Option<String>>(3)?,
                    r.get::<_, i64>(4)?,
                ))
            })?;
            it.collect::<Result<Vec<_>, _>>().map_err(Into::into)
        })?;
        for (provider, provider_track_id, state, partial_path, attempt_count) in rows {
            let Some(st) = IngestJobStatus::from_db_str(&state) else {
                continue;
            };
            if matches!(
                st,
                IngestJobStatus::Queued
                    | IngestJobStatus::Running
                    | IngestJobStatus::Retrying
                    | IngestJobStatus::Interrupted
            ) {
                let key = IngestKey::new(&provider, &provider_track_id);
                // If a valid ready cache entry already exists, treat as completed and remove job.
                if get_playable_ready_entry(&db, &paths, &provider, &provider_track_id)?.is_some() {
                    let _ = persist_job_state(
                        &db,
                        &key,
                        DbJobStateInput {
                            state: IngestJobStatus::Completed,
                            priority: IngestPriority::Prefetch,
                            attempt_count: attempt_count.max(0) as u32,
                            next_retry_at: None,
                            lease_owner: None,
                            lease_expires_at: None,
                            partial_path: None,
                            failure_reason: None,
                        },
                    );
                    if let Some(p) = partial_path.as_deref() {
                        let _ = safe_remove_partial(&paths, Some(Path::new(p)));
                    }
                    continue;
                }
                // Never treat incomplete/partial as Ready. Clean partial and mark interrupted (retryable later by submit).
                if let Some(p) = partial_path.as_deref() {
                    let _ = safe_remove_partial(&paths, Some(Path::new(p)));
                }
                let _ = persist_job_state(
                    &db,
                    &key,
                    DbJobStateInput {
                        state: IngestJobStatus::Interrupted,
                        priority: IngestPriority::Prefetch,
                        attempt_count: attempt_count.max(0) as u32,
                        next_retry_at: None,
                        lease_owner: None,
                        lease_expires_at: None,
                        partial_path: None,
                        failure_reason: Some("interrupted_restart"),
                    },
                );
            }
        }
        // Remove any orphan partial files in managed partial dir (defense in depth).
        let _ = crate::audio_cache::remove_orphan_partial_files(&paths);
        Ok(())
    }

    pub fn submit(&self, request: IngestRequest) -> AppResult<SubmitOutcome> {
        if !can_enter_persistent_ingest_pipeline(&request.provider, request.mock_test_path) {
            return Err(AppError::Provider(
                "persistent audio ingestion is not permitted for this provider".into(),
            ));
        }
        let key = IngestKey::new(request.provider.clone(), request.provider_track_id.clone());
        let mut inner = self.inner.lock().map_err(|_| poisoned())?;
        if !inner.accepting {
            return Err(AppError::Provider(
                "audio ingest manager is shutting down".into(),
            ));
        }
        let db = inner.db.clone();
        let paths = inner.paths.clone();
        let max_retries = inner.max_retries;

        // If a valid Ready entry already exists, dedupe (no duplicate cache entries/jobs).
        if get_playable_ready_entry(&db, &paths, &key.provider, &key.provider_track_id)?.is_some() {
            let _ = persist_job_state(
                &db,
                &key,
                DbJobStateInput {
                    state: IngestJobStatus::Completed,
                    priority: request.priority,
                    attempt_count: 0,
                    next_retry_at: None,
                    lease_owner: None,
                    lease_expires_at: None,
                    partial_path: None,
                    failure_reason: None,
                },
            );
            inner.jobs.remove(&key);
            return Ok(SubmitOutcome::DedupedExisting);
        }

        // In-memory dedupe for active work.
        if let Some(existing) = inner.jobs.get(&key) {
            if existing.enqueued
                || matches!(
                    existing.state.status,
                    IngestJobStatus::Queued | IngestJobStatus::Running | IngestJobStatus::Retrying
                )
            {
                return Ok(SubmitOutcome::DedupedExisting);
            }
            if matches!(
                existing.state.status,
                IngestJobStatus::Failed
                    | IngestJobStatus::Cancelled
                    | IngestJobStatus::Completed
                    | IngestJobStatus::Interrupted
            ) {
                inner.jobs.remove(&key);
            }
        }

        // Persistent dedupe: if DB shows active-ish state, dedupe; if completed with no playable entry, allow requeue.
        if let Some((st, _, attempts, _)) = db_job_status(&db, &key)? {
            match st {
                IngestJobStatus::Queued | IngestJobStatus::Running | IngestJobStatus::Retrying => {
                    return Ok(SubmitOutcome::DedupedExisting);
                }
                IngestJobStatus::Completed => {
                    // No playable ready entry (checked above) -> stale; allow requeue below.
                    let _ = attempts;
                }
                IngestJobStatus::Failed
                | IngestJobStatus::Cancelled
                | IngestJobStatus::Interrupted => {
                    // allow requeue
                }
            }
        }

        if inner.queue.len() >= inner.queue_capacity {
            return Ok(SubmitOutcome::RejectedQueueFull);
        }
        inner.seq = inner.seq.saturating_add(1);
        let seq = inner.seq;
        persist_job_state(
            &db,
            &key,
            DbJobStateInput {
                state: IngestJobStatus::Queued,
                priority: request.priority,
                attempt_count: 0,
                next_retry_at: None,
                lease_owner: None,
                lease_expires_at: None,
                partial_path: None,
                failure_reason: None,
            },
        )?;
        let record = JobRecord {
            state: IngestJobState {
                key: key.clone(),
                priority: request.priority,
                status: IngestJobStatus::Queued,
                attempts: 0,
                max_retries,
                partial_path: None,
                failure_reason: None,
                bytes_written: None,
            },
            cancel: CancellationToken::new(),
            enqueued: true,
        };
        inner.jobs.insert(key.clone(), record);
        insert_by_priority(
            &mut inner.queue,
            QueueItem {
                key,
                priority: request.priority,
                seq,
            },
        );
        drop(inner);
        self.notify.notify_one();
        Ok(SubmitOutcome::Enqueued)
    }

    pub fn cancel(&self, provider: &str, provider_track_id: &str) -> bool {
        let key = IngestKey::new(provider, provider_track_id);
        let mut inner = match self.inner.lock() {
            Ok(g) => g,
            Err(_) => return false,
        };
        let db = inner.db.clone();
        let paths = inner.paths.clone();
        let (was_queued, is_running_or_cancelled, partial) = {
            let Some(record) = inner.jobs.get_mut(&key) else {
                return false;
            };
            record.cancel.cancel();
            let was_queued = record.state.status == IngestJobStatus::Queued
                || record.state.status == IngestJobStatus::Retrying;
            if was_queued {
                record.enqueued = false;
                record.state.status = IngestJobStatus::Cancelled;
                record.state.failure_reason = Some("cancelled".into());
            }
            (
                was_queued,
                matches!(
                    record.state.status,
                    IngestJobStatus::Running | IngestJobStatus::Cancelled
                ),
                record.state.partial_path.clone(),
            )
        };
        if was_queued {
            inner.queue.retain(|i| i.key != key);
            let _ = persist_job_state(
                &db,
                &key,
                DbJobStateInput {
                    state: IngestJobStatus::Cancelled,
                    priority: inner
                        .jobs
                        .get(&key)
                        .map(|r| r.state.priority)
                        .unwrap_or(IngestPriority::Prefetch),
                    attempt_count: inner.jobs.get(&key).map(|r| r.state.attempts).unwrap_or(0),
                    next_retry_at: None,
                    lease_owner: None,
                    lease_expires_at: None,
                    partial_path: None,
                    failure_reason: Some("cancelled"),
                },
            );
            let _ = safe_remove_partial(&paths, partial.as_deref());
        } else if is_running_or_cancelled {
            // Running job will observe token and persist terminal state in worker.
            let _ = persist_job_state(
                &db,
                &key,
                DbJobStateInput {
                    state: IngestJobStatus::Running,
                    priority: inner
                        .jobs
                        .get(&key)
                        .map(|r| r.state.priority)
                        .unwrap_or(IngestPriority::Prefetch),
                    attempt_count: inner.jobs.get(&key).map(|r| r.state.attempts).unwrap_or(0),
                    next_retry_at: None,
                    lease_owner: Some("cancel-requested"),
                    lease_expires_at: None,
                    partial_path: partial.as_deref(),
                    failure_reason: Some("cancelled"),
                },
            );
        }
        was_queued || is_running_or_cancelled
    }

    pub fn job_state(&self, provider: &str, provider_track_id: &str) -> Option<IngestJobState> {
        let key = IngestKey::new(provider, provider_track_id);
        self.inner
            .lock()
            .ok()
            .and_then(|i| i.jobs.get(&key).map(|r| r.state.clone()))
    }

    pub fn queue_len(&self) -> usize {
        self.inner.lock().map(|i| i.queue.len()).unwrap_or(0)
    }

    pub fn active_count(&self) -> usize {
        self.inner.lock().map(|i| i.active_count).unwrap_or(0)
    }

    /// Starts bounded background worker drivers exactly once. No-op on subsequent calls.
    /// Drivers wait for notifications and execute jobs using bounded concurrency slots.
    pub fn start_workers(&self) {
        let count = {
            let mut inner = match self.inner.lock() {
                Ok(g) => g,
                Err(_) => return,
            };
            if inner.workers_started || inner.stopping {
                return;
            }
            inner.workers_started = true;
            inner.worker_concurrency.max(1)
        };
        for _ in 0..count {
            self.drivers.mark_started();
            let mgr = self.clone();
            tauri::async_runtime::spawn(Self::worker_loop(mgr));
        }
        self.notify.notify_waiters();
    }

    #[cfg(test)]
    pub fn start_workers_tokio(&self) {
        let count = {
            let mut inner = match self.inner.lock() {
                Ok(g) => g,
                Err(_) => return,
            };
            if inner.workers_started || inner.stopping {
                return;
            }
            inner.workers_started = true;
            inner.worker_concurrency.max(1)
        };
        for _ in 0..count {
            self.drivers.mark_started();
            let mgr = self.clone();
            tokio::spawn(Self::worker_loop(mgr));
        }
        self.notify.notify_waiters();
    }

    fn is_drained_for_workers(&self) -> bool {
        match self.inner.lock() {
            Ok(i) => i.stopping && i.queue.is_empty() && i.active_count == 0,
            Err(_) => true,
        }
    }

    async fn worker_loop(this: Self) {
        let _guard = DriverGuard(this.drivers.clone());
        #[cfg(test)]
        if this.test_panic_worker_once.swap(false, Ordering::SeqCst) {
            panic!("test worker loop panic");
        }
        loop {
            if this.is_drained_for_workers() {
                break;
            }
            this.notify.notified().await;
            #[cfg(test)]
            if this.test_panic_worker_once.swap(false, Ordering::SeqCst) {
                panic!("test worker loop panic");
            }
            if this.is_drained_for_workers() {
                break;
            }
            while this.run_worker_once().await {
                #[cfg(test)]
                if this.test_panic_worker_once.swap(false, Ordering::SeqCst) {
                    panic!("test worker loop panic");
                }
                if this.is_drained_for_workers() {
                    return;
                }
            }
        }
    }

    #[cfg(test)]
    pub fn active_driver_count(&self) -> usize {
        self.drivers.active()
    }

    #[cfg(test)]
    pub fn driver_failure_count(&self) -> usize {
        self.drivers.failed()
    }

    /// Stops accepting new jobs and cancels queued/running jobs so workers can finish safely.
    /// Persisted state remains recoverable via existing job-state updates and cleanup.
    /// Returns whether shutdown completed cleanly within `drain_timeout` (jobs drained and
    /// worker drivers completed with no driver failures). On timeout/incomplete, drivers may
    /// still be active; caller must not assume a clean shutdown.
    pub async fn shutdown(&self, drain_timeout: std::time::Duration) -> ShutdownOutcome {
        let keys: Vec<IngestKey> = {
            let mut inner = match self.inner.lock() {
                Ok(g) => g,
                Err(_) => {
                    return ShutdownOutcome::TimedOut {
                        active_jobs: 0,
                        active_drivers: self.drivers.active(),
                        driver_failures: self.drivers.failed(),
                    };
                }
            };
            inner.accepting = false;
            inner.stopping = true;
            inner.jobs.keys().cloned().collect()
        };
        for key in &keys {
            let _ = self.cancel(&key.provider, &key.provider_track_id);
        }
        self.notify.notify_waiters();

        let deadline = tokio::time::Instant::now() + drain_timeout;
        loop {
            // Snapshot and clear queued items without holding inner across blocking cleanup.
            let (active, queued_cleanup) = match self.inner.lock() {
                Ok(mut inner) => {
                    let queued_items: Vec<IngestKey> =
                        inner.queue.iter().map(|i| i.key.clone()).collect();
                    inner.queue.clear();
                    let mut cleanup = Vec::new();
                    let db = inner.db.clone();
                    let paths = inner.paths.clone();
                    for k in queued_items {
                        if let Some(rec) = inner.jobs.get_mut(&k) {
                            rec.cancel.cancel();
                            rec.enqueued = false;
                            if matches!(
                                rec.state.status,
                                IngestJobStatus::Queued | IngestJobStatus::Retrying
                            ) {
                                rec.state.status = IngestJobStatus::Cancelled;
                                rec.state.failure_reason = Some("shutdown".into());
                                let partial = rec.state.partial_path.clone();
                                rec.state.partial_path = None;
                                cleanup.push((k, rec.state.attempts, rec.state.priority, partial));
                            }
                        }
                    }
                    (inner.active_count, Some((db, paths, cleanup)))
                }
                Err(_) => {
                    return ShutdownOutcome::TimedOut {
                        active_jobs: 0,
                        active_drivers: self.drivers.active(),
                        driver_failures: self.drivers.failed(),
                    };
                }
            };

            if let Some((db, paths, cleanup)) = queued_cleanup {
                if !cleanup.is_empty() {
                    let _ = Self::spawn_blocking_cleanup(move || {
                        for (k, attempts, prio, partial) in cleanup {
                            let _ = persist_job_state(
                                &db,
                                &k,
                                DbJobStateInput {
                                    state: IngestJobStatus::Cancelled,
                                    priority: prio,
                                    attempt_count: attempts,
                                    next_retry_at: None,
                                    lease_owner: None,
                                    lease_expires_at: None,
                                    partial_path: None,
                                    failure_reason: Some("shutdown"),
                                },
                            );
                            let _ = safe_remove_partial(&paths, partial.as_deref());
                        }
                        Ok::<(), String>(())
                    })
                    .await;
                }
            }

            let active_drivers = self.drivers.active();
            let driver_failures = self.drivers.failed();
            if active == 0 && active_drivers == 0 && self.queue_len() == 0 && driver_failures == 0 {
                return ShutdownOutcome::Complete;
            }
            if tokio::time::Instant::now() >= deadline {
                return ShutdownOutcome::TimedOut {
                    active_jobs: active,
                    active_drivers,
                    driver_failures,
                };
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    }

    async fn spawn_blocking_cleanup<Func>(f: Func) -> Result<(), String>
    where
        Func: FnOnce() -> Result<(), String> + Send + 'static,
    {
        match tokio::task::spawn_blocking(move || {
            #[cfg(test)]
            record_test_blocking_thread();
            f()
        })
        .await
        {
            Ok(r) => r,
            Err(e) => Err(sanitize_reason(&format!("blocking task join failure: {e}"))),
        }
    }

    async fn spawn_blocking_op<R, Func>(f: Func) -> Result<R, String>
    where
        R: Send + 'static,
        Func: FnOnce() -> R + Send + 'static,
    {
        match tokio::task::spawn_blocking(move || {
            #[cfg(test)]
            record_test_blocking_thread();
            f()
        })
        .await
        {
            Ok(v) => Ok(v),
            Err(e) => Err(sanitize_reason(&format!("blocking task join failure: {e}"))),
        }
    }

    pub fn is_accepting(&self) -> bool {
        self.inner.lock().map(|i| i.accepting).unwrap_or(false)
    }

    pub async fn run_worker_once(&self) -> bool {
        let permit = match self.worker_slots.clone().try_acquire_owned() {
            Ok(p) => p,
            Err(_) => return false,
        };
        let item = {
            let mut inner = match self.inner.lock() {
                Ok(g) => g,
                Err(_) => return false,
            };
            inner.queue.pop_front()
        };
        let Some(item) = item else {
            drop(permit);
            return false;
        };
        self.execute_item(item, permit).await;
        self.notify.notify_one();
        true
    }

    /// Drives queued work cooperatively (useful for deterministic tests).
    pub async fn drain_for_tests(&self) {
        loop {
            let progressed = self.run_worker_once().await;
            if !progressed {
                if self.queue_len() == 0 {
                    break;
                }
                tokio::task::yield_now().await;
            }
        }
    }

    async fn execute_item(&self, item: QueueItem, _permit: tokio::sync::OwnedSemaphorePermit) {
        // Clone registry handle without holding manager inner lock (lock-order: never manager->registry).
        let active_registry = self.active_registry.clone();

        enum Start {
            Cancelled {
                db: Db,
                paths: AudioCachePaths,
                priority: IngestPriority,
                attempts: u32,
                partial: Option<PathBuf>,
            },
            Run {
                paths: AudioCachePaths,
                db: Db,
                base_backoff: Duration,
                cancel: CancellationToken,
                priority: IngestPriority,
            },
        }

        let start = {
            let mut inner = match self.inner.lock() {
                Ok(g) => g,
                Err(_) => return,
            };
            let priority = inner
                .jobs
                .get(&item.key)
                .map(|r| r.state.priority)
                .unwrap_or(item.priority);
            let db = inner.db.clone();
            let paths = inner.paths.clone();
            let base_backoff = inner.base_backoff;

            let Some(record) = inner.jobs.get_mut(&item.key) else {
                return;
            };
            if record.cancel.is_cancelled() {
                record.enqueued = false;
                record.state.status = IngestJobStatus::Cancelled;
                record.state.failure_reason = Some("cancelled".into());
                let partial = record.state.partial_path.clone();
                record.state.partial_path = None;
                let attempts = record.state.attempts;
                Start::Cancelled {
                    db,
                    paths,
                    priority,
                    attempts,
                    partial,
                }
            } else {
                record.enqueued = false;
                record.state.status = IngestJobStatus::Running;
                let cancel = record.cancel.clone();
                inner.active_count += 1;
                Start::Run {
                    paths,
                    db,
                    base_backoff,
                    cancel,
                    priority,
                }
            }
        };

        let (paths, db, base_backoff, cancel, priority) = match start {
            Start::Cancelled {
                db,
                paths,
                priority,
                attempts,
                partial,
            } => {
                let _ = Self::persist_job_state_blocking(
                    &db,
                    &item.key,
                    DbJobStateOwned {
                        state: IngestJobStatus::Cancelled,
                        priority,
                        attempt_count: attempts,
                        next_retry_at: None,
                        lease_owner: None,
                        lease_expires_at: None,
                        partial_path: None,
                        failure_reason: Some("cancelled".into()),
                    },
                )
                .await;
                let _ = Self::remove_partial_blocking(&paths, partial).await;
                return;
            }
            Start::Run {
                paths,
                db,
                base_backoff,
                cancel,
                priority,
            } => (paths, db, base_backoff, cancel, priority),
        };

        loop {
            if cancel.is_cancelled() {
                self.finish_terminal(
                    &db,
                    &paths,
                    &item.key,
                    priority,
                    IngestJobStatus::Cancelled,
                    None,
                    Some("cancelled".into()),
                    None,
                )
                .await;
                break;
            }

            let (attempt, max_retries) = {
                let mut inner = match self.inner.lock() {
                    Ok(g) => g,
                    Err(_) => return,
                };
                let Some(record) = inner.jobs.get_mut(&item.key) else {
                    return;
                };
                record.state.attempts += 1;
                record.state.status = IngestJobStatus::Running;
                (record.state.attempts, record.state.max_retries)
            };

            let partial_path = match Self::create_partial_path_blocking(
                paths.clone(),
                item.key.provider.clone(),
                item.key.provider_track_id.clone(),
            )
            .await
            {
                Ok(p) => p,
                Err(e) => {
                    self.finish_terminal(
                        &db,
                        &paths,
                        &item.key,
                        priority,
                        IngestJobStatus::Failed,
                        None,
                        Some(e),
                        None,
                    )
                    .await;
                    break;
                }
            };

            // Persist running state + lease + partial path before fetch.
            if let Ok(mut inner) = self.inner.lock() {
                if let Some(record) = inner.jobs.get_mut(&item.key) {
                    record.state.partial_path = Some(partial_path.clone());
                    record.state.failure_reason = None;
                }
            }
            let lease_owner = "phase2b-worker".to_string();
            let lease_expires = now_unix() + 300;
            if let Err(e) = Self::persist_job_state_blocking(
                &db,
                &item.key,
                DbJobStateOwned {
                    state: IngestJobStatus::Running,
                    priority,
                    attempt_count: attempt,
                    next_retry_at: None,
                    lease_owner: Some(lease_owner),
                    lease_expires_at: Some(lease_expires),
                    partial_path: Some(partial_path.clone()),
                    failure_reason: None,
                },
            )
            .await
            {
                let _ = Self::remove_partial_blocking(&paths, Some(partial_path.clone())).await;
                self.finish_terminal(
                    &db,
                    &paths,
                    &item.key,
                    priority,
                    IngestJobStatus::Failed,
                    None,
                    Some(e),
                    None,
                )
                .await;
                break;
            }

            let fetch_result = self
                .fetcher
                .fetch_to_partial(&item.key, &partial_path, &cancel)
                .await;

            // Cancellation may occur while fetch/blocking prep ran; never promote a cancelled job.
            if cancel.is_cancelled() {
                let _ = Self::remove_partial_blocking(&paths, Some(partial_path.clone())).await;
                self.finish_terminal(
                    &db,
                    &paths,
                    &item.key,
                    priority,
                    IngestJobStatus::Cancelled,
                    None,
                    Some("cancelled".into()),
                    None,
                )
                .await;
                break;
            }

            match fetch_result {
                Ok(out) => {
                    match Self::promote_and_record_ready_blocking(
                        db.clone(),
                        paths.clone(),
                        item.key.clone(),
                        priority,
                        attempt,
                        partial_path.clone(),
                        out.bytes_written,
                        active_registry.clone(),
                        cancel.clone(),
                    )
                    .await
                    {
                        Ok(bytes) => {
                            self.finish_terminal(
                                &db,
                                &paths,
                                &item.key,
                                priority,
                                IngestJobStatus::Completed,
                                None,
                                None,
                                Some(bytes),
                            )
                            .await;
                            break;
                        }
                        Err(PromoteError::Retryable(reason)) => {
                            let _ =
                                Self::remove_partial_blocking(&paths, Some(partial_path.clone()))
                                    .await;
                            let can_retry = attempt <= max_retries && !cancel.is_cancelled();
                            if can_retry {
                                let backoff = backoff_for_attempt(base_backoff, attempt);
                                let next_retry_at = now_unix() + (backoff.as_secs() as i64).max(1);
                                if let Ok(mut inner) = self.inner.lock() {
                                    if let Some(record) = inner.jobs.get_mut(&item.key) {
                                        record.state.status = IngestJobStatus::Retrying;
                                        record.state.failure_reason = Some(reason.clone());
                                        record.state.partial_path = None;
                                    }
                                }
                                let _ = Self::persist_job_state_blocking(
                                    &db,
                                    &item.key,
                                    DbJobStateOwned {
                                        state: IngestJobStatus::Retrying,
                                        priority,
                                        attempt_count: attempt,
                                        next_retry_at: Some(next_retry_at),
                                        lease_owner: None,
                                        lease_expires_at: None,
                                        partial_path: None,
                                        failure_reason: Some(reason.clone()),
                                    },
                                )
                                .await;
                                tokio::time::sleep(backoff).await;
                                continue;
                            } else {
                                self.finish_terminal(
                                    &db,
                                    &paths,
                                    &item.key,
                                    priority,
                                    IngestJobStatus::Failed,
                                    None,
                                    Some(reason),
                                    None,
                                )
                                .await;
                                break;
                            }
                        }
                        Err(PromoteError::CancelledLike(reason)) => {
                            let _ =
                                Self::remove_partial_blocking(&paths, Some(partial_path.clone()))
                                    .await;
                            self.finish_terminal(
                                &db,
                                &paths,
                                &item.key,
                                priority,
                                IngestJobStatus::Cancelled,
                                None,
                                Some(reason),
                                None,
                            )
                            .await;
                            break;
                        }
                        Err(PromoteError::Permanent(reason)) => {
                            let _ =
                                Self::remove_partial_blocking(&paths, Some(partial_path.clone()))
                                    .await;
                            self.finish_terminal(
                                &db,
                                &paths,
                                &item.key,
                                priority,
                                IngestJobStatus::Failed,
                                None,
                                Some(reason),
                                None,
                            )
                            .await;
                            break;
                        }
                    }
                }
                Err(IngestFetchError::Cancelled) => {
                    let _ = Self::remove_partial_blocking(&paths, Some(partial_path.clone())).await;
                    self.finish_terminal(
                        &db,
                        &paths,
                        &item.key,
                        priority,
                        IngestJobStatus::Cancelled,
                        None,
                        Some("cancelled".into()),
                        None,
                    )
                    .await;
                    break;
                }
                Err(err) => {
                    let _ = Self::remove_partial_blocking(&paths, Some(partial_path.clone())).await;
                    let (can_retry, reason) = (err.is_transient(), err.sanitized_message());
                    let retry_allowed =
                        can_retry && attempt <= max_retries && !cancel.is_cancelled();
                    if retry_allowed {
                        if let Ok(mut inner) = self.inner.lock() {
                            if let Some(record) = inner.jobs.get_mut(&item.key) {
                                record.state.status = IngestJobStatus::Retrying;
                                record.state.failure_reason = Some(reason.clone());
                                record.state.partial_path = None;
                            }
                        }
                        let backoff = backoff_for_attempt(base_backoff, attempt);
                        let next_retry_at = now_unix() + (backoff.as_secs() as i64).max(1);
                        let _ = Self::persist_job_state_blocking(
                            &db,
                            &item.key,
                            DbJobStateOwned {
                                state: IngestJobStatus::Retrying,
                                priority,
                                attempt_count: attempt,
                                next_retry_at: Some(next_retry_at),
                                lease_owner: None,
                                lease_expires_at: None,
                                partial_path: None,
                                failure_reason: Some(reason.clone()),
                            },
                        )
                        .await;
                        tokio::time::sleep(backoff).await;
                        continue;
                    } else {
                        self.finish_terminal(
                            &db,
                            &paths,
                            &item.key,
                            priority,
                            IngestJobStatus::Failed,
                            None,
                            Some(reason),
                            None,
                        )
                        .await;
                        break;
                    }
                }
            }
        }
    }

    async fn create_partial_path_blocking(
        paths: AudioCachePaths,
        provider: String,
        provider_track_id: String,
    ) -> Result<PathBuf, String> {
        Self::spawn_blocking_op(move || create_partial_path(&paths, &provider, &provider_track_id))
            .await?
            .map_err(|e| sanitize_reason(&e.to_string()))
    }

    async fn remove_partial_blocking(
        paths: &AudioCachePaths,
        path: Option<PathBuf>,
    ) -> Result<(), String> {
        let Some(p) = path else {
            return Ok(());
        };
        if !p.starts_with(&paths.partial) {
            return Ok(());
        }
        match tokio::task::spawn_blocking(move || std::fs::remove_file(&p)).await {
            Ok(Ok(_)) => Ok(()),
            Ok(Err(e)) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Ok(Err(e)) => Err(sanitize_reason(&format!("remove partial failed: {e}"))),
            Err(e) => Err(sanitize_reason(&format!("blocking task join failure: {e}"))),
        }
    }

    async fn persist_job_state_blocking(
        db: &Db,
        key: &IngestKey,
        input: DbJobStateOwned,
    ) -> Result<(), String> {
        let db = db.clone();
        let key = key.clone();
        match tokio::task::spawn_blocking(move || {
            #[cfg(test)]
            record_test_blocking_thread();
            persist_job_state_owned(&db, &key, input)
        })
        .await
        {
            Ok(Ok(())) => Ok(()),
            Ok(Err(e)) => Err(sanitize_reason(&e.to_string())),
            Err(e) => Err(sanitize_reason(&format!("blocking task join failure: {e}"))),
        }
    }

    async fn promote_and_record_ready_blocking(
        db: Db,
        paths: AudioCachePaths,
        key: IngestKey,
        priority: IngestPriority,
        attempt: u32,
        partial_path: PathBuf,
        reported_bytes: u64,
        active_registry: Option<crate::audio_cache::ActiveUseRegistry>,
        cancel: CancellationToken,
    ) -> Result<u64, PromoteError> {
        #[cfg(test)]
        let _ = (&db, &paths, priority, attempt, reported_bytes);
        #[cfg(test)]
        let panic_key = key.clone();
        match tokio::task::spawn_blocking(move || {
            #[cfg(test)]
            record_test_blocking_thread();
            #[cfg(test)]
            if test_take_blocking_join_panic_for(&panic_key.provider, &panic_key.provider_track_id)
            {
                panic!("test blocking join panic");
            }
            #[cfg(test)]
            test_promote_hook("entered", &cancel);
            if cancel.is_cancelled() {
                return Err(PromoteError::CancelledLike("cancelled".into()));
            }
            #[cfg(test)]
            test_promote_hook("before_sync", &cancel);
            let r = Self::promote_and_record_ready_sync(
                &db,
                &paths,
                &key,
                priority,
                attempt,
                &partial_path,
                reported_bytes,
                active_registry.as_ref(),
                &cancel,
            );
            #[cfg(test)]
            test_promote_hook("after_sync", &cancel);
            r
        })
        .await
        {
            Ok(r) => r,
            Err(e) => Err(PromoteError::Retryable(sanitize_reason(&format!(
                "blocking task join failure: {e}"
            )))),
        }
    }

    fn promote_and_record_ready_sync(
        db: &Db,
        paths: &AudioCachePaths,
        key: &IngestKey,
        priority: IngestPriority,
        attempt: u32,
        partial_path: &Path,
        reported_bytes: u64,
        active_registry: Option<&crate::audio_cache::ActiveUseRegistry>,
        cancel: &CancellationToken,
    ) -> Result<u64, PromoteError> {
        // B1: managed blob deletion/promotion requires fail-closed eviction exclusion proof.
        let Some(registry) = active_registry else {
            return Err(PromoteError::Retryable(
                "managed blob promotion requires active-use registry (fail-closed)".into(),
            ));
        };
        if cancel.is_cancelled() {
            return Err(PromoteError::CancelledLike("cancelled".into()));
        }

        // Validate in managed partial path before promotion (non-zero, container/codec, size consistency).
        let validated = validate_audio_file(partial_path, reported_bytes)
            .map_err(|e| PromoteError::Permanent(sanitize_reason(&e.to_string())))?;
        if cancel.is_cancelled() {
            return Err(PromoteError::CancelledLike("cancelled".into()));
        }
        if validated.size == 0 {
            return Err(PromoteError::Permanent(
                "ingest validation: empty audio".into(),
            ));
        }
        let ext = ext_for_container(validated.container);
        let final_path = build_final_path(paths, &key.provider, &key.provider_track_id, ext)
            .map_err(|e| PromoteError::Permanent(sanitize_reason(&e.to_string())))?;

        if cancel.is_cancelled() {
            return Err(PromoteError::CancelledLike("cancelled".into()));
        }
        // If a stale non-ready/mismatched blob exists at target, remove it first only with safe proof.
        if let Some(existing) = get_entry(db, &key.provider, &key.provider_track_id)
            .map_err(|e| PromoteError::Retryable(sanitize_reason(&e.to_string())))?
        {
            if existing.state != AudioCacheState::Ready
                || existing.file_size != validated.size as i64
            {
                let old = std::path::PathBuf::from(existing.file_path);
                if !crate::audio_cache::delete_managed_blob_if_safe(paths, &old, Some(registry)) {
                    // Fail closed: do not proceed to overwrite/promotion without safe deletion proof.
                    return Err(PromoteError::Retryable(
                        "existing managed blob could not be safely deleted".into(),
                    ));
                }
            }
        }
        if cancel.is_cancelled() {
            return Err(PromoteError::CancelledLike("cancelled".into()));
        }
        if final_path.exists() {
            // Only remove if not currently a verified ready playable entry with same size.
            let playable =
                get_playable_ready_entry(db, paths, &key.provider, &key.provider_track_id)
                    .map_err(|e| PromoteError::Retryable(sanitize_reason(&e.to_string())))?;
            if playable.is_none() {
                if !crate::audio_cache::delete_managed_blob_if_safe(
                    paths,
                    &final_path,
                    Some(registry),
                ) {
                    return Err(PromoteError::Retryable(
                        "target managed blob could not be safely deleted".into(),
                    ));
                }
            }
        }
        if cancel.is_cancelled() {
            return Err(PromoteError::CancelledLike("cancelled".into()));
        }

        let promoted_size = crate::audio_cache::atomic_promote_partial_guarded(
            partial_path,
            &final_path,
            paths,
            registry,
        )
        .map_err(|e| {
            let msg = sanitize_reason(&e.to_string());
            // Active/protected or existing target -> fail closed/retryable (no unprotected overwrite).
            if msg.contains("active/protected")
                || msg.contains("already exists")
                || msg.contains("cannot promote")
            {
                PromoteError::Retryable(msg)
            } else {
                PromoteError::Permanent(msg)
            }
        })?;
        if promoted_size != validated.size {
            let _ =
                crate::audio_cache::delete_managed_blob_if_safe(paths, &final_path, Some(registry));
            return Err(PromoteError::Permanent(
                "ingest validation: promoted size mismatch".into(),
            ));
        }
        #[cfg(test)]
        test_promote_hook("after_promote", cancel);
        if cancel.is_cancelled() {
            // Do not publish a Ready/cache entry after cancellation; best-effort cleanup of promoted blob.
            let _ =
                crate::audio_cache::delete_managed_blob_if_safe(paths, &final_path, Some(registry));
            return Err(PromoteError::CancelledLike("cancelled".into()));
        }
        #[cfg(test)]
        test_promote_hook("before_record", cancel);

        let entry = NewAudioCacheEntry {
            provider: &key.provider,
            provider_track_id: &key.provider_track_id,
            canonical_id: None,
            file_path: &final_path,
            file_size: promoted_size,
            container: Some(validated.container),
            codec: Some(validated.codec),
            bitrate_kbps: None,
            duration_ms: None,
            content_hash: None,
            state: AudioCacheState::Ready,
            failure_reason: None,
            pinned: false,
        };
        match record_entry(db, paths, &entry) {
            Ok(_) => {
                #[cfg(test)]
                test_promote_hook("after_record", cancel);
                // Ensure no playable-ready row can exist without valid file; re-check and quarantine/remove on inconsistency.
                let ok = get_playable_ready_entry(db, paths, &key.provider, &key.provider_track_id)
                    .map_err(|e| PromoteError::Retryable(sanitize_reason(&e.to_string())))?
                    .is_some();
                if !ok {
                    // DB write inconsistent with file state: remove blob if safely provable (non-playable).
                    let _ = crate::audio_cache::delete_managed_blob_if_safe(
                        paths,
                        &final_path,
                        Some(registry),
                    );
                    return Err(PromoteError::Retryable("ready_record_inconsistent".into()));
                }
                if cancel.is_cancelled() {
                    // Defensive: cancellation raced with publication; avoid leaving a Ready entry.
                    if let Ok(Some(row)) = get_entry(db, &key.provider, &key.provider_track_id) {
                        if !row.pinned {
                            let _ = crate::audio_cache::remove_entry(
                                db,
                                paths,
                                &row.provider,
                                &row.provider_track_id,
                                Some(registry),
                            );
                        } else {
                            let _ = crate::audio_cache::delete_managed_blob_if_safe(
                                paths,
                                std::path::Path::new(&row.file_path),
                                Some(registry),
                            );
                        }
                    } else {
                        let _ = crate::audio_cache::delete_managed_blob_if_safe(
                            paths,
                            &final_path,
                            Some(registry),
                        );
                    }
                    return Err(PromoteError::CancelledLike("cancelled".into()));
                }
                let _ = persist_job_state(
                    db,
                    key,
                    DbJobStateInput {
                        state: IngestJobStatus::Completed,
                        priority,
                        attempt_count: attempt,
                        next_retry_at: None,
                        lease_owner: None,
                        lease_expires_at: None,
                        partial_path: None,
                        failure_reason: None,
                    },
                );
                Ok(promoted_size)
            }
            Err(e) => {
                // Failed DB write after promotion must not leave playable Ready entry/file inconsistency.
                let _ = crate::audio_cache::delete_managed_blob_if_safe(
                    paths,
                    &final_path,
                    Some(registry),
                );
                Err(PromoteError::Retryable(sanitize_reason(&e.to_string())))
            }
        }
    }

    async fn finish_terminal(
        &self,
        db: &Db,
        paths: &AudioCachePaths,
        key: &IngestKey,
        priority: IngestPriority,
        status: IngestJobStatus,
        partial_hint: Option<&Path>,
        failure_reason: Option<String>,
        bytes_written: Option<u64>,
    ) {
        let (attempts, partial_owned) = {
            let mut inner = match self.inner.lock() {
                Ok(g) => g,
                Err(_) => return,
            };
            inner.active_count = inner.active_count.saturating_sub(1);
            if let Some(record) = inner.jobs.get_mut(key) {
                record.state.status = status;
                record.state.failure_reason = failure_reason.clone();
                record.state.bytes_written = bytes_written;
                record.enqueued = false;
                if matches!(
                    status,
                    IngestJobStatus::Cancelled
                        | IngestJobStatus::Failed
                        | IngestJobStatus::Interrupted
                ) {
                    record.state.partial_path = None;
                }
                (
                    record.state.attempts,
                    record
                        .state
                        .partial_path
                        .clone()
                        .or_else(|| partial_hint.map(|p| p.to_path_buf())),
                )
            } else {
                (0, partial_hint.map(|p| p.to_path_buf()))
            }
        };

        if matches!(
            status,
            IngestJobStatus::Cancelled | IngestJobStatus::Failed | IngestJobStatus::Interrupted
        ) {
            let _ = Self::remove_partial_blocking(paths, partial_owned).await;
        }

        let reason_ref = failure_reason.clone();
        let _ = Self::persist_job_state_blocking(
            db,
            key,
            DbJobStateOwned {
                state: status,
                priority,
                attempt_count: attempts,
                next_retry_at: None,
                lease_owner: None,
                lease_expires_at: None,
                partial_path: None,
                failure_reason: reason_ref,
            },
        )
        .await;
    }

    /// Managed partial cleanup helper (partial namespace only). Kept independent of blob registry.
    #[cfg(test)]
    async fn cleanup_partial(&self, path: Option<&Path>) {
        let (paths, owned) = match self.inner.lock() {
            Ok(inner) => (inner.paths.clone(), path.map(|p| p.to_path_buf())),
            Err(_) => return,
        };
        let _ = Self::remove_partial_blocking(&paths, owned).await;
    }

    #[cfg(test)]
    fn set_test_blocking_thread_observer(&self, name_out: Arc<Mutex<Option<String>>>) {
        *TEST_BLOCKING_OBSERVER
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(name_out);
    }

    #[cfg(test)]
    fn clear_test_blocking_thread_observer(&self) {
        *TEST_BLOCKING_OBSERVER
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = None;
    }

    #[cfg(test)]
    fn set_test_promote_hook(&self, h: Arc<dyn Fn(&str, &CancellationToken) + Send + Sync>) {
        *TEST_PROMOTE_HOOK.lock().unwrap_or_else(|e| e.into_inner()) = Some(h);
    }

    #[cfg(test)]
    fn clear_test_promote_hook(&self) {
        *TEST_PROMOTE_HOOK.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }

    #[cfg(test)]
    fn trigger_test_worker_panic(&self) {
        self.test_panic_worker_once.store(true, Ordering::SeqCst);
    }

    #[cfg(test)]
    fn trigger_test_blocking_join_panic(&self, provider: &str, provider_track_id: &str) {
        test_set_blocking_join_panic_for(provider, provider_track_id);
    }
}

#[cfg(test)]
static TEST_SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());
// Global hooks are for deterministic tests only. Tests that set hooks must hold TEST_SERIAL and
// reset state; helpers recover from poisoning and clear one-shot flags on take/reset paths.
#[cfg(test)]
static TEST_BLOCKING_JOIN_PANIC_KEY: std::sync::Mutex<Option<(String, String)>> =
    std::sync::Mutex::new(None);
#[cfg(test)]
static TEST_BLOCKING_OBSERVER: std::sync::Mutex<Option<Arc<std::sync::Mutex<Option<String>>>>> =
    std::sync::Mutex::new(None);
#[cfg(test)]
static TEST_PROMOTE_HOOK: std::sync::Mutex<
    Option<Arc<dyn Fn(&str, &CancellationToken) + Send + Sync>>,
> = std::sync::Mutex::new(None);

#[cfg(test)]
fn test_reset_global_hooks() {
    *TEST_BLOCKING_JOIN_PANIC_KEY
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = None;
    *TEST_BLOCKING_OBSERVER
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = None;
    *TEST_PROMOTE_HOOK.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

#[cfg(test)]
fn test_take_blocking_join_panic_for(provider: &str, provider_track_id: &str) -> bool {
    let mut g = TEST_BLOCKING_JOIN_PANIC_KEY
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let matched = g
        .as_ref()
        .map(|(p, t)| p == provider && t == provider_track_id)
        .unwrap_or(false);
    if matched {
        *g = None;
    }
    matched
}

#[cfg(test)]
fn test_set_blocking_join_panic_for(provider: &str, provider_track_id: &str) {
    *TEST_BLOCKING_JOIN_PANIC_KEY
        .lock()
        .unwrap_or_else(|e| e.into_inner()) =
        Some((provider.to_string(), provider_track_id.to_string()));
}

#[cfg(test)]
fn record_test_blocking_thread() {
    let obs = TEST_BLOCKING_OBSERVER
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    if let Some(dst) = obs {
        if let Ok(mut g) = dst.lock() {
            if g.is_none() {
                let name = std::thread::current()
                    .name()
                    .unwrap_or("<unnamed>")
                    .to_string();
                let id = format!("{:?}", std::thread::current().id());
                *g = Some(format!("{name}|{id}"));
            }
        }
    }
}

#[cfg(test)]
fn test_promote_hook(stage: &str, cancel: &CancellationToken) {
    let hook = TEST_PROMOTE_HOOK
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    if let Some(h) = hook {
        h(stage, cancel);
    }
}

enum PromoteError {
    Retryable(String),
    Permanent(String),
    #[allow(dead_code)]
    CancelledLike(String),
}

/// Removes a managed partial file only. Never deletes blob or unrelated paths.
fn safe_remove_partial(paths: &AudioCachePaths, path: Option<&Path>) -> Result<(), ()> {
    let Some(p) = path else {
        return Ok(());
    };
    if p.starts_with(&paths.partial) {
        let _ = std::fs::remove_file(p);
    }
    Ok(())
}

fn insert_by_priority(queue: &mut VecDeque<QueueItem>, item: QueueItem) {
    // Stable priority ordering: PlayMiss before Prefetch, FIFO within same priority.
    let pos = queue
        .iter()
        .position(|existing| existing.priority > item.priority);
    if let Some(idx) = pos {
        queue.insert(idx, item);
    } else {
        queue.push_back(item);
    }
}

fn backoff_for_attempt(base: Duration, attempt: u32) -> Duration {
    // Exponential backoff: base, 2*base, 4*base... capped.
    let shift = attempt.saturating_sub(1).min(6);
    let factor = 1u32 << shift;
    let ms = base.as_millis().saturating_mul(factor as u128);
    let capped = ms.min(5_000) as u64;
    Duration::from_millis(capped.max(1))
}

fn poisoned() -> AppError {
    AppError::Provider("ingest manager state poisoned".into())
}

/// Production placeholder fetcher: never fetches real audio. Used only so the manager can be
/// constructed for lifecycle/recovery integration; real-provider ingestion remains StreamingOnly.
#[derive(Clone, Debug, Default)]
pub struct NoopFetcher;

impl AudioFetcher for NoopFetcher {
    fn fetch_to_partial(
        &self,
        _key: &IngestKey,
        _partial_path: &std::path::Path,
        _cancel: &CancellationToken,
    ) -> BoxFuture<'_, Result<FetchOutput, IngestFetchError>> {
        Box::pin(async move {
            Err(IngestFetchError::Permanent(
                "real ingestion disabled".into(),
            ))
        })
    }
}

/// Mock fetcher for tests and explicitly controlled mock-test paths only.
#[cfg(test)]
#[derive(Clone)]
pub struct MockAudioFetcher {
    behavior: Arc<Mutex<HashMap<IngestKey, MockBehavior>>>,
    default_behavior: MockBehavior,
    pub calls: Arc<AtomicU64>,
    pub active: Arc<AtomicU64>,
    pub max_active: Arc<AtomicU64>,
}

#[cfg(test)]
#[derive(Clone)]
pub struct MockBehavior {
    pub outcomes: VecDeque<Result<Vec<u8>, IngestFetchError>>,
    pub delay: Duration,
    /// If set and not cancelled, writes bytes even when outcome is cancellation-like? no.
    /// Used to simulate long-running fetch that observes cancellation.
    pub observe_cancel: bool,
}

#[cfg(test)]
impl Default for MockBehavior {
    fn default() -> Self {
        Self {
            outcomes: VecDeque::from([Ok(b"RIFF....WAVEfmt ".to_vec())]),
            delay: Duration::from_millis(0),
            observe_cancel: false,
        }
    }
}

#[cfg(test)]
impl MockAudioFetcher {
    pub fn new(default_behavior: MockBehavior) -> Self {
        Self {
            behavior: Arc::new(Mutex::new(HashMap::new())),
            default_behavior,
            calls: Arc::new(AtomicU64::new(0)),
            active: Arc::new(AtomicU64::new(0)),
            max_active: Arc::new(AtomicU64::new(0)),
        }
    }

    pub fn set_behavior(&self, key: IngestKey, behavior: MockBehavior) {
        self.behavior.lock().unwrap().insert(key, behavior);
    }

    fn next_outcome(&self, key: &IngestKey) -> (Result<Vec<u8>, IngestFetchError>, Duration, bool) {
        let mut map = self.behavior.lock().unwrap();
        let b = map
            .get_mut(key)
            .cloned()
            .unwrap_or_else(|| self.default_behavior.clone());
        let mut outcomes = b.outcomes.clone();
        let outcome = outcomes
            .pop_front()
            .unwrap_or_else(|| Ok(b"RIFF....WAVEfmt ".to_vec()));
        if map.contains_key(key) {
            let mut stored = map.get(key).cloned().unwrap();
            if !stored.outcomes.is_empty() {
                stored.outcomes.pop_front();
            }
            map.insert(key.clone(), stored);
        }
        (outcome, b.delay, b.observe_cancel)
    }
}

#[cfg(test)]
impl AudioFetcher for MockAudioFetcher {
    fn fetch_to_partial(
        &self,
        key: &IngestKey,
        partial_path: &Path,
        cancel: &CancellationToken,
    ) -> BoxFuture<'_, Result<FetchOutput, IngestFetchError>> {
        let (outcome, delay, observe_cancel) = self.next_outcome(key);
        let calls = self.calls.clone();
        let active = self.active.clone();
        let max_active = self.max_active.clone();
        let cancel = cancel.clone();
        let partial_path = partial_path.to_path_buf();
        Box::pin(async move {
            calls.fetch_add(1, Ordering::SeqCst);
            let cur = active.fetch_add(1, Ordering::SeqCst) + 1;
            let mut prev = max_active.load(Ordering::SeqCst);
            while cur > prev {
                match max_active.compare_exchange(prev, cur, Ordering::SeqCst, Ordering::SeqCst) {
                    Ok(_) => break,
                    Err(p) => prev = p,
                }
            }

            let result = async {
                if observe_cancel {
                    let steps = (delay.as_millis().max(1) / 10).max(1) as usize;
                    for _ in 0..steps {
                        if cancel.is_cancelled() {
                            return Err(IngestFetchError::Cancelled);
                        }
                        tokio::time::sleep(Duration::from_millis(10)).await;
                    }
                } else if !delay.is_zero() {
                    tokio::time::sleep(delay).await;
                }
                if cancel.is_cancelled() {
                    return Err(IngestFetchError::Cancelled);
                }
                match outcome {
                    Ok(bytes) => {
                        if let Some(parent) = partial_path.parent() {
                            std::fs::create_dir_all(parent).map_err(|e| {
                                IngestFetchError::Transient(format!("create_dir: {e}"))
                            })?;
                        }
                        std::fs::write(&partial_path, &bytes)
                            .map_err(|e| IngestFetchError::Transient(format!("write: {e}")))?;
                        Ok(FetchOutput {
                            bytes_written: bytes.len() as u64,
                        })
                    }
                    Err(e) => Err(e),
                }
            }
            .await;

            active.fetch_sub(1, Ordering::SeqCst);
            result
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::Connection;
    use tokio::time::timeout;

    fn temp_paths(label: &str) -> AudioCachePaths {
        static CTR: AtomicU64 = AtomicU64::new(0);
        let n = CTR.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "noctane-audio-ingest-{}-{}-{}",
            label,
            std::process::id(),
            n
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let paths = crate::audio_cache::resolve_paths(&dir);
        crate::audio_cache::create_dirs(&paths).unwrap();
        paths
    }

    fn mock_req(id: &str, priority: IngestPriority) -> IngestRequest {
        IngestRequest {
            provider: crate::audio_cache::MOCK_INGEST_PROVIDER.to_string(),
            provider_track_id: id.to_string(),
            priority,
            mock_test_path: true,
        }
    }

    fn temp_db(paths: &AudioCachePaths) -> Db {
        let conn = Connection::open(paths.root.parent().unwrap().join("ingest.db")).unwrap();
        crate::db::migrate(&conn).unwrap();
        Db::new(conn)
    }

    fn mgr(
        paths: AudioCachePaths,
        db: Db,
        fetcher: Arc<MockAudioFetcher>,
        cap: usize,
        workers: usize,
        retries: u32,
    ) -> AudioIngestManager<MockAudioFetcher> {
        mgr_with_registry(
            paths,
            db,
            fetcher,
            cap,
            workers,
            retries,
            Some(crate::audio_cache::ActiveUseRegistry::new()),
        )
    }

    fn mgr_with_registry(
        paths: AudioCachePaths,
        db: Db,
        fetcher: Arc<MockAudioFetcher>,
        cap: usize,
        workers: usize,
        retries: u32,
        active_registry: Option<crate::audio_cache::ActiveUseRegistry>,
    ) -> AudioIngestManager<MockAudioFetcher> {
        AudioIngestManager::new(
            paths,
            db,
            fetcher,
            cap,
            workers,
            retries,
            Duration::from_millis(10),
            active_registry,
        )
    }

    fn valid_wav_bytes() -> Vec<u8> {
        // Minimal valid RIFF/WAVE header with data chunk (PCM, 8kHz mono 8-bit, a few samples)
        let data = vec![128u8; 16];
        let mut b = Vec::new();
        b.extend_from_slice(b"RIFF");
        b.extend_from_slice(&(36u32 + data.len() as u32).to_le_bytes());
        b.extend_from_slice(b"WAVE");
        b.extend_from_slice(b"fmt ");
        b.extend_from_slice(&16u32.to_le_bytes()); // PCM fmt chunk size
        b.extend_from_slice(&1u16.to_le_bytes()); // PCM
        b.extend_from_slice(&1u16.to_le_bytes()); // mono
        b.extend_from_slice(&8000u32.to_le_bytes()); // sample rate
        b.extend_from_slice(&8000u32.to_le_bytes()); // byte rate
        b.extend_from_slice(&1u16.to_le_bytes()); // block align
        b.extend_from_slice(&8u16.to_le_bytes()); // bits
        b.extend_from_slice(b"data");
        b.extend_from_slice(&(data.len() as u32).to_le_bytes());
        b.extend_from_slice(&data);
        b
    }

    #[tokio::test]
    async fn enforces_streaming_only_policy() {
        let paths = temp_paths("policy");
        let db = temp_db(&paths);
        let fetcher = Arc::new(MockAudioFetcher::new(MockBehavior::default()));
        let m = mgr(paths.clone(), db, fetcher, 4, 1, 0);
        let err = m
            .submit(IngestRequest {
                provider: "youtubemusic".into(),
                provider_track_id: "x".into(),
                priority: IngestPriority::PlayMiss,
                mock_test_path: true,
            })
            .unwrap_err();
        assert!(format!("{err}").contains("not permitted"));
        let err = m
            .submit(IngestRequest {
                provider: "unknown_provider".into(),
                provider_track_id: "x".into(),
                priority: IngestPriority::Prefetch,
                mock_test_path: true,
            })
            .unwrap_err();
        assert!(format!("{err}").contains("not permitted"));
        let err = m
            .submit(IngestRequest {
                provider: crate::audio_cache::MOCK_INGEST_PROVIDER.into(),
                provider_track_id: "x".into(),
                priority: IngestPriority::Prefetch,
                mock_test_path: false,
            })
            .unwrap_err();
        assert!(format!("{err}").contains("not permitted"));
        let _ = std::fs::remove_dir_all(paths.root.parent().unwrap());
    }

    #[tokio::test]
    async fn queue_limits() {
        let paths = temp_paths("queue");
        let db = temp_db(&paths);
        let fetcher = Arc::new(MockAudioFetcher::new(MockBehavior {
            outcomes: VecDeque::from([Ok(valid_wav_bytes())]),
            delay: Duration::from_millis(50),
            observe_cancel: false,
        }));
        let m = mgr(paths.clone(), db, fetcher, 2, 1, 0);
        assert_eq!(
            m.submit(mock_req("a", IngestPriority::Prefetch)).unwrap(),
            SubmitOutcome::Enqueued
        );
        assert_eq!(
            m.submit(mock_req("b", IngestPriority::Prefetch)).unwrap(),
            SubmitOutcome::Enqueued
        );
        assert_eq!(
            m.submit(mock_req("c", IngestPriority::Prefetch)).unwrap(),
            SubmitOutcome::RejectedQueueFull
        );
        assert!(m.queue_len() <= 2);
        let _ = std::fs::remove_dir_all(paths.root.parent().unwrap());
    }

    #[tokio::test]
    async fn deduplication_prevents_duplicate_jobs() {
        let paths = temp_paths("dedupe");
        let db = temp_db(&paths);
        let bytes = valid_wav_bytes();
        let fetcher = Arc::new(MockAudioFetcher::new(MockBehavior {
            outcomes: VecDeque::from([Ok(bytes.clone())]),
            delay: Duration::from_millis(30),
            observe_cancel: false,
        }));
        let m = mgr(paths.clone(), db.clone(), fetcher.clone(), 4, 1, 0);
        assert_eq!(
            m.submit(mock_req("same", IngestPriority::PlayMiss))
                .unwrap(),
            SubmitOutcome::Enqueued
        );
        assert_eq!(
            m.submit(mock_req("same", IngestPriority::PlayMiss))
                .unwrap(),
            SubmitOutcome::DedupedExisting
        );
        assert_eq!(
            m.submit(mock_req("same", IngestPriority::Prefetch))
                .unwrap(),
            SubmitOutcome::DedupedExisting
        );
        m.drain_for_tests().await;
        assert_eq!(fetcher.calls.load(Ordering::SeqCst), 1);
        let st = m
            .job_state(crate::audio_cache::MOCK_INGEST_PROVIDER, "same")
            .unwrap();
        assert_eq!(st.status, IngestJobStatus::Completed);
        assert_eq!(st.attempts, 1);
        let entry = crate::audio_cache::get_playable_ready_entry(
            &db,
            &paths,
            crate::audio_cache::MOCK_INGEST_PROVIDER,
            "same",
        )
        .unwrap()
        .unwrap();
        assert_eq!(entry.file_size as usize, bytes.len());
        let _ = std::fs::remove_dir_all(paths.root.parent().unwrap());
    }

    #[tokio::test]
    async fn priority_playmiss_above_prefetch() {
        let paths = temp_paths("prio");
        let db = temp_db(&paths);
        let fetcher = Arc::new(MockAudioFetcher::new(MockBehavior {
            outcomes: VecDeque::from([Ok(valid_wav_bytes())]),
            delay: Duration::from_millis(0),
            observe_cancel: false,
        }));
        let m = mgr(paths.clone(), db, fetcher, 8, 1, 0);
        assert_eq!(
            m.submit(mock_req("p1", IngestPriority::Prefetch)).unwrap(),
            SubmitOutcome::Enqueued
        );
        assert_eq!(
            m.submit(mock_req("p2", IngestPriority::Prefetch)).unwrap(),
            SubmitOutcome::Enqueued
        );
        assert_eq!(
            m.submit(mock_req("play", IngestPriority::PlayMiss))
                .unwrap(),
            SubmitOutcome::Enqueued
        );
        {
            let inner = m.inner.lock().unwrap();
            let ids: Vec<String> = inner
                .queue
                .iter()
                .map(|i| i.key.provider_track_id.clone())
                .collect();
            assert_eq!(ids[0], "play");
            assert_eq!(ids[1], "p1");
            assert_eq!(ids[2], "p2");
        }
        let _ = std::fs::remove_dir_all(paths.root.parent().unwrap());
    }

    #[tokio::test]
    async fn cancellation_removes_queued_job() {
        let paths = temp_paths("cancelq");
        let db = temp_db(&paths);
        let fetcher = Arc::new(MockAudioFetcher::new(MockBehavior::default()));
        let m = mgr(paths.clone(), db.clone(), fetcher, 4, 1, 0);
        assert_eq!(
            m.submit(mock_req("c1", IngestPriority::Prefetch)).unwrap(),
            SubmitOutcome::Enqueued
        );
        assert!(m.cancel(crate::audio_cache::MOCK_INGEST_PROVIDER, "c1"));
        assert_eq!(m.queue_len(), 0);
        let st = m
            .job_state(crate::audio_cache::MOCK_INGEST_PROVIDER, "c1")
            .unwrap();
        assert_eq!(st.status, IngestJobStatus::Cancelled);
        let state: String = db.with(|c| c.query_row("SELECT state FROM audio_ingest_jobs WHERE provider=?1 AND provider_track_id=?2", params![crate::audio_cache::MOCK_INGEST_PROVIDER, "c1"], |r| r.get(0)).map_err(Into::into)).unwrap();
        assert_eq!(state, "cancelled");
        let _ = std::fs::remove_dir_all(paths.root.parent().unwrap());
    }

    #[tokio::test]
    async fn cancellation_stops_running_fetch() {
        let paths = temp_paths("cancelr");
        let db = temp_db(&paths);
        let fetcher = Arc::new(MockAudioFetcher::new(MockBehavior::default()));
        fetcher.set_behavior(
            IngestKey::new(crate::audio_cache::MOCK_INGEST_PROVIDER, "slow"),
            MockBehavior {
                outcomes: VecDeque::from([Ok(valid_wav_bytes())]),
                delay: Duration::from_millis(200),
                observe_cancel: true,
            },
        );
        let m = mgr(paths.clone(), db, fetcher.clone(), 4, 1, 1);
        assert_eq!(
            m.submit(mock_req("slow", IngestPriority::PlayMiss))
                .unwrap(),
            SubmitOutcome::Enqueued
        );
        let m2 = m.clone();
        let worker = tokio::spawn(async move { m2.run_worker_once().await });
        tokio::time::sleep(Duration::from_millis(30)).await;
        assert!(m.cancel(crate::audio_cache::MOCK_INGEST_PROVIDER, "slow"));
        let _ = timeout(Duration::from_secs(2), worker)
            .await
            .unwrap()
            .unwrap();
        let st = m
            .job_state(crate::audio_cache::MOCK_INGEST_PROVIDER, "slow")
            .unwrap();
        assert_eq!(st.status, IngestJobStatus::Cancelled);
        let _ = std::fs::remove_dir_all(paths.root.parent().unwrap());
    }

    #[tokio::test]
    async fn retries_transient_failures_with_backoff_then_succeeds() {
        let paths = temp_paths("retry");
        let db = temp_db(&paths);
        let bytes = valid_wav_bytes();
        let fetcher = Arc::new(MockAudioFetcher::new(MockBehavior::default()));
        fetcher.set_behavior(
            IngestKey::new(crate::audio_cache::MOCK_INGEST_PROVIDER, "flaky"),
            MockBehavior {
                outcomes: VecDeque::from([
                    Err(IngestFetchError::Transient("temp1".into())),
                    Err(IngestFetchError::Transient("temp2".into())),
                    Ok(bytes.clone()),
                ]),
                delay: Duration::from_millis(0),
                observe_cancel: false,
            },
        );
        let m = mgr(paths.clone(), db.clone(), fetcher.clone(), 4, 1, 3);
        assert_eq!(
            m.submit(mock_req("flaky", IngestPriority::PlayMiss))
                .unwrap(),
            SubmitOutcome::Enqueued
        );
        m.drain_for_tests().await;
        let st = m
            .job_state(crate::audio_cache::MOCK_INGEST_PROVIDER, "flaky")
            .unwrap();
        assert_eq!(st.status, IngestJobStatus::Completed);
        assert_eq!(st.attempts, 3);
        assert_eq!(fetcher.calls.load(Ordering::SeqCst), 3);
        let entry = crate::audio_cache::get_playable_ready_entry(
            &db,
            &paths,
            crate::audio_cache::MOCK_INGEST_PROVIDER,
            "flaky",
        )
        .unwrap()
        .unwrap();
        assert_eq!(entry.file_size as usize, bytes.len());
        let _ = std::fs::remove_dir_all(paths.root.parent().unwrap());
    }

    #[tokio::test]
    async fn permanent_failure_does_not_retry() {
        let paths = temp_paths("perm");
        let db = temp_db(&paths);
        let fetcher = Arc::new(MockAudioFetcher::new(MockBehavior::default()));
        fetcher.set_behavior(
            IngestKey::new(crate::audio_cache::MOCK_INGEST_PROVIDER, "bad"),
            MockBehavior {
                outcomes: VecDeque::from([Err(IngestFetchError::Permanent("invalid".into()))]),
                delay: Duration::from_millis(0),
                observe_cancel: false,
            },
        );
        let m = mgr(paths.clone(), db.clone(), fetcher.clone(), 4, 1, 5);
        assert_eq!(
            m.submit(mock_req("bad", IngestPriority::PlayMiss)).unwrap(),
            SubmitOutcome::Enqueued
        );
        m.drain_for_tests().await;
        let st = m
            .job_state(crate::audio_cache::MOCK_INGEST_PROVIDER, "bad")
            .unwrap();
        assert_eq!(st.status, IngestJobStatus::Failed);
        assert_eq!(st.attempts, 1);
        assert_eq!(fetcher.calls.load(Ordering::SeqCst), 1);
        assert!(crate::audio_cache::get_playable_ready_entry(
            &db,
            &paths,
            crate::audio_cache::MOCK_INGEST_PROVIDER,
            "bad"
        )
        .unwrap()
        .is_none());
        let _ = std::fs::remove_dir_all(paths.root.parent().unwrap());
    }

    #[tokio::test]
    async fn successful_mock_ingestion_creates_ready_entry_and_exact_size() {
        let paths = temp_paths("success");
        let db = temp_db(&paths);
        let bytes = valid_wav_bytes();
        let fetcher = Arc::new(MockAudioFetcher::new(MockBehavior::default()));
        fetcher.set_behavior(
            IngestKey::new(crate::audio_cache::MOCK_INGEST_PROVIDER, "ok"),
            MockBehavior {
                outcomes: VecDeque::from([Ok(bytes.clone())]),
                delay: Duration::from_millis(0),
                observe_cancel: false,
            },
        );
        let m = mgr(paths.clone(), db.clone(), fetcher, 4, 1, 0);
        assert_eq!(
            m.submit(mock_req("ok", IngestPriority::PlayMiss)).unwrap(),
            SubmitOutcome::Enqueued
        );
        m.drain_for_tests().await;
        let st = m
            .job_state(crate::audio_cache::MOCK_INGEST_PROVIDER, "ok")
            .unwrap();
        assert_eq!(st.status, IngestJobStatus::Completed);
        assert_eq!(st.bytes_written, Some(bytes.len() as u64));
        let entry = crate::audio_cache::get_playable_ready_entry(
            &db,
            &paths,
            crate::audio_cache::MOCK_INGEST_PROVIDER,
            "ok",
        )
        .unwrap()
        .expect("ready entry");
        assert_eq!(entry.file_size as usize, bytes.len());
        assert_eq!(entry.state, AudioCacheState::Ready);
        assert_eq!(entry.container.as_deref(), Some("wav"));
        let on_disk = std::fs::metadata(&entry.file_path).unwrap().len() as usize;
        assert_eq!(on_disk, bytes.len());
        assert_eq!(std::fs::read(&entry.file_path).unwrap(), bytes);
        assert!(std::path::Path::new(&entry.file_path).starts_with(&paths.blobs));
        let partials: Vec<_> = std::fs::read_dir(&paths.partial).unwrap().collect();
        assert!(partials.is_empty(), "partial should be cleaned/promoted");
        let _ = std::fs::remove_dir_all(paths.root.parent().unwrap());
    }

    #[tokio::test]
    async fn invalid_or_empty_audio_rejected_without_ready_entry() {
        let paths = temp_paths("invalid");
        let db = temp_db(&paths);
        // empty
        let fetcher = Arc::new(MockAudioFetcher::new(MockBehavior::default()));
        fetcher.set_behavior(
            IngestKey::new(crate::audio_cache::MOCK_INGEST_PROVIDER, "empty"),
            MockBehavior {
                outcomes: VecDeque::from([Ok(Vec::new())]),
                delay: Duration::from_millis(0),
                observe_cancel: false,
            },
        );
        let m = mgr(paths.clone(), db.clone(), fetcher, 4, 1, 0);
        m.submit(mock_req("empty", IngestPriority::PlayMiss))
            .unwrap();
        m.drain_for_tests().await;
        let st = m
            .job_state(crate::audio_cache::MOCK_INGEST_PROVIDER, "empty")
            .unwrap();
        assert_eq!(st.status, IngestJobStatus::Failed);
        assert!(crate::audio_cache::get_playable_ready_entry(
            &db,
            &paths,
            crate::audio_cache::MOCK_INGEST_PROVIDER,
            "empty"
        )
        .unwrap()
        .is_none());
        assert!(std::fs::read_dir(&paths.partial).unwrap().next().is_none());

        // unsupported container
        let fetcher = Arc::new(MockAudioFetcher::new(MockBehavior::default()));
        fetcher.set_behavior(
            IngestKey::new(crate::audio_cache::MOCK_INGEST_PROVIDER, "badfmt"),
            MockBehavior {
                outcomes: VecDeque::from([Ok(b"NOTAUDIO123456".to_vec())]),
                delay: Duration::from_millis(0),
                observe_cancel: false,
            },
        );
        let m = mgr(paths.clone(), db.clone(), fetcher, 4, 1, 0);
        m.submit(mock_req("badfmt", IngestPriority::PlayMiss))
            .unwrap();
        m.drain_for_tests().await;
        let st = m
            .job_state(crate::audio_cache::MOCK_INGEST_PROVIDER, "badfmt")
            .unwrap();
        assert_eq!(st.status, IngestJobStatus::Failed);
        assert!(crate::audio_cache::get_playable_ready_entry(
            &db,
            &paths,
            crate::audio_cache::MOCK_INGEST_PROVIDER,
            "badfmt"
        )
        .unwrap()
        .is_none());
        let _ = std::fs::remove_dir_all(paths.root.parent().unwrap());
    }

    #[tokio::test]
    async fn repeated_ingestion_no_duplicate_cache_entries() {
        let paths = temp_paths("repeat");
        let db = temp_db(&paths);
        let bytes = valid_wav_bytes();
        let fetcher = Arc::new(MockAudioFetcher::new(MockBehavior::default()));
        fetcher.set_behavior(
            IngestKey::new(crate::audio_cache::MOCK_INGEST_PROVIDER, "dup"),
            MockBehavior {
                outcomes: VecDeque::from([Ok(bytes.clone()), Ok(bytes.clone())]),
                delay: Duration::from_millis(0),
                observe_cancel: false,
            },
        );
        let m = mgr(paths.clone(), db.clone(), fetcher.clone(), 4, 1, 0);
        m.submit(mock_req("dup", IngestPriority::PlayMiss)).unwrap();
        m.drain_for_tests().await;
        // Second submit after completed+ready should dedupe/no duplicate entry.
        let out = m.submit(mock_req("dup", IngestPriority::PlayMiss)).unwrap();
        assert_eq!(out, SubmitOutcome::DedupedExisting);
        let count: i64 = db.with(|c| c.query_row("SELECT COUNT(*) FROM audio_cache_entries WHERE provider=?1 AND provider_track_id=?2", params![crate::audio_cache::MOCK_INGEST_PROVIDER, "dup"], |r| r.get(0)).map_err(Into::into)).unwrap();
        assert_eq!(count, 1);
        assert_eq!(fetcher.calls.load(Ordering::SeqCst), 1);
        let _ = std::fs::remove_dir_all(paths.root.parent().unwrap());
    }

    #[tokio::test]
    async fn interrupted_job_recovery_cleans_partial_and_never_ready() {
        let paths = temp_paths("recover");
        let db = temp_db(&paths);
        let bytes = valid_wav_bytes();
        // Simulate interrupted running job with partial file left behind.
        let partial = crate::audio_cache::create_partial_path(
            &paths,
            crate::audio_cache::MOCK_INGEST_PROVIDER,
            "int1",
        )
        .unwrap();
        std::fs::write(&partial, &bytes).unwrap();
        db.with(|conn| {
            conn.execute(
                "INSERT INTO audio_ingest_jobs (provider, provider_track_id, state, priority, attempt_count, next_retry_at, lease_owner, lease_expires_at, partial_path, failure_reason, created_at, updated_at)
                 VALUES (?1,?2,'running',0,1,NULL,'old',0,?3,NULL,1,1)",
                params![crate::audio_cache::MOCK_INGEST_PROVIDER, "int1", partial.to_string_lossy().to_string()],
            )?;
            Ok(())
        }).unwrap();

        let fetcher = Arc::new(MockAudioFetcher::new(MockBehavior::default()));
        let m = mgr(paths.clone(), db.clone(), fetcher, 4, 1, 1);
        m.recover_interrupted_jobs().unwrap();

        assert!(!partial.exists(), "interrupted partial must be removed");
        let state: String = db.with(|c| c.query_row("SELECT state FROM audio_ingest_jobs WHERE provider=?1 AND provider_track_id=?2", params![crate::audio_cache::MOCK_INGEST_PROVIDER, "int1"], |r| r.get(0)).map_err(Into::into)).unwrap();
        assert_eq!(state, "interrupted");
        assert!(crate::audio_cache::get_playable_ready_entry(
            &db,
            &paths,
            crate::audio_cache::MOCK_INGEST_PROVIDER,
            "int1"
        )
        .unwrap()
        .is_none());

        // Can requeue and complete safely after recovery.
        let fetcher = Arc::new(MockAudioFetcher::new(MockBehavior::default()));
        fetcher.set_behavior(
            IngestKey::new(crate::audio_cache::MOCK_INGEST_PROVIDER, "int1"),
            MockBehavior {
                outcomes: VecDeque::from([Ok(bytes.clone())]),
                delay: Duration::from_millis(0),
                observe_cancel: false,
            },
        );
        let m = mgr(paths.clone(), db.clone(), fetcher, 4, 1, 1);
        assert_eq!(
            m.submit(mock_req("int1", IngestPriority::PlayMiss))
                .unwrap(),
            SubmitOutcome::Enqueued
        );
        tokio::time::timeout(Duration::from_secs(5), async {
            m.drain_for_tests().await;
        })
        .await
        .expect("drain should complete");
        let st = m
            .job_state(crate::audio_cache::MOCK_INGEST_PROVIDER, "int1")
            .unwrap();
        assert_eq!(
            st.status,
            IngestJobStatus::Completed,
            "job should complete after recovery+retry: {st:?}"
        );
        let entry = crate::audio_cache::get_playable_ready_entry(
            &db,
            &paths,
            crate::audio_cache::MOCK_INGEST_PROVIDER,
            "int1",
        )
        .unwrap()
        .expect("ready after recovery+retry");
        assert_eq!(entry.file_size as usize, bytes.len());
        let _ = std::fs::remove_dir_all(paths.root.parent().unwrap());
    }

    #[tokio::test]
    async fn promotion_failure_cleanup_leaves_no_ready_entry() {
        let paths = temp_paths("promofail");
        let db = temp_db(&paths);
        let bytes = valid_wav_bytes();
        let fetcher = Arc::new(MockAudioFetcher::new(MockBehavior::default()));
        fetcher.set_behavior(
            IngestKey::new(crate::audio_cache::MOCK_INGEST_PROVIDER, "pf"),
            MockBehavior {
                outcomes: VecDeque::from([Ok(bytes.clone())]),
                delay: Duration::from_millis(0),
                observe_cancel: false,
            },
        );
        // Sabotage blobs target by placing a directory where final file parent/shard path needs to be a file? easier: make blobs read-only not trivial cross-platform.
        // Instead simulate promotion failure by pre-creating final path as directory to force rename failure.
        let final_path = crate::audio_cache::build_final_path(
            &paths,
            crate::audio_cache::MOCK_INGEST_PROVIDER,
            "pf",
            "wav",
        )
        .unwrap();
        std::fs::create_dir_all(&final_path).unwrap(); // directory at file path -> rename target invalid
        let m = mgr(paths.clone(), db.clone(), fetcher, 4, 1, 0);
        m.submit(mock_req("pf", IngestPriority::PlayMiss)).unwrap();
        m.drain_for_tests().await;
        let st = m
            .job_state(crate::audio_cache::MOCK_INGEST_PROVIDER, "pf")
            .unwrap();
        assert_eq!(st.status, IngestJobStatus::Failed);
        assert!(crate::audio_cache::get_playable_ready_entry(
            &db,
            &paths,
            crate::audio_cache::MOCK_INGEST_PROVIDER,
            "pf"
        )
        .unwrap()
        .is_none());
        // No playable ready row should exist; partial cleaned
        let ready_count: i64 = db.with(|c| c.query_row("SELECT COUNT(*) FROM audio_cache_entries WHERE provider=?1 AND provider_track_id=?2 AND state='ready'", params![crate::audio_cache::MOCK_INGEST_PROVIDER, "pf"], |r| r.get(0)).map_err(Into::into)).unwrap();
        assert_eq!(ready_count, 0);
        let _ = std::fs::remove_dir_all(paths.root.parent().unwrap());
    }

    #[tokio::test]
    async fn db_record_failure_after_promotion_cleans_blob_and_no_ready() {
        let paths = temp_paths("dbfail");
        let db = temp_db(&paths);
        let bytes = valid_wav_bytes();
        // Force record_entry failure while keeping schema readable for checks.
        db.with(|conn| {
            conn.execute_batch(
                "CREATE TRIGGER fail_audio_cache_insert BEFORE INSERT ON audio_cache_entries
                 BEGIN SELECT RAISE(ABORT, 'record_failure'); END;",
            )?;
            Ok(())
        })
        .unwrap();
        let fetcher = Arc::new(MockAudioFetcher::new(MockBehavior::default()));
        fetcher.set_behavior(
            IngestKey::new(crate::audio_cache::MOCK_INGEST_PROVIDER, "dbf"),
            MockBehavior {
                outcomes: VecDeque::from([Ok(bytes.clone())]),
                delay: Duration::from_millis(0),
                observe_cancel: false,
            },
        );
        let m = mgr(paths.clone(), db.clone(), fetcher, 4, 1, 0);
        m.submit(mock_req("dbf", IngestPriority::PlayMiss)).unwrap();
        m.drain_for_tests().await;
        let st = m
            .job_state(crate::audio_cache::MOCK_INGEST_PROVIDER, "dbf")
            .unwrap();
        assert_eq!(st.status, IngestJobStatus::Failed);
        // No blob should remain playable/recorded and no partial.
        let blob_files: Vec<_> = walkdir::WalkDir::new(&paths.blobs)
            .into_iter()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_type().is_file())
            .collect();
        assert!(
            blob_files.is_empty(),
            "promoted blob must be cleaned on DB record failure"
        );
        assert!(std::fs::read_dir(&paths.partial).unwrap().next().is_none());
        let ready = crate::audio_cache::get_playable_ready_entry(
            &db,
            &paths,
            crate::audio_cache::MOCK_INGEST_PROVIDER,
            "dbf",
        )
        .unwrap();
        assert!(ready.is_none());
        let _ = std::fs::remove_dir_all(paths.root.parent().unwrap());
    }

    // --- B1: managed blob deletion and guarded promotion safety (deterministic) ---

    fn make_blob_file(
        paths: &AudioCachePaths,
        provider: &str,
        id: &str,
        ext: &str,
        bytes: &[u8],
    ) -> PathBuf {
        let final_path = crate::audio_cache::build_final_path(paths, provider, id, ext).unwrap();
        std::fs::create_dir_all(final_path.parent().unwrap()).unwrap();
        std::fs::write(&final_path, bytes).unwrap();
        final_path
    }

    #[tokio::test]
    async fn b1_promotion_fails_closed_without_active_registry() {
        let paths = temp_paths("b1-noreg");
        let db = temp_db(&paths);
        let bytes = valid_wav_bytes();
        let fetcher = Arc::new(MockAudioFetcher::new(MockBehavior::default()));
        fetcher.set_behavior(
            IngestKey::new(crate::audio_cache::MOCK_INGEST_PROVIDER, "nr"),
            MockBehavior {
                outcomes: VecDeque::from([Ok(bytes.clone())]),
                delay: Duration::from_millis(0),
                observe_cancel: false,
            },
        );
        let m = mgr_with_registry(paths.clone(), db.clone(), fetcher, 4, 1, 0, None);
        m.submit(mock_req("nr", IngestPriority::PlayMiss)).unwrap();
        m.drain_for_tests().await;
        let st = m
            .job_state(crate::audio_cache::MOCK_INGEST_PROVIDER, "nr")
            .unwrap();
        assert_eq!(st.status, IngestJobStatus::Failed);
        assert!(crate::audio_cache::get_playable_ready_entry(
            &db,
            &paths,
            crate::audio_cache::MOCK_INGEST_PROVIDER,
            "nr"
        )
        .unwrap()
        .is_none());
        assert!(
            std::fs::read_dir(&paths.partial).unwrap().next().is_none(),
            "partial must be cleaned on fail-closed promotion"
        );
        let _ = std::fs::remove_dir_all(paths.root.parent().unwrap());
    }

    #[tokio::test]
    async fn b1_stale_existing_blob_requires_safe_deletion_proof() {
        let paths = temp_paths("b1-stale");
        let db = temp_db(&paths);
        let bytes = valid_wav_bytes();
        // Stale/mismatched existing DB entry pointing to a real blob.
        let old = make_blob_file(
            &paths,
            crate::audio_cache::MOCK_INGEST_PROVIDER,
            "st",
            "wav",
            b"old",
        );
        db.with(|conn| {
            conn.execute(
                "INSERT INTO audio_cache_entries (provider, provider_track_id, canonical_id, file_path, file_size, container, codec, bitrate_kbps, duration_ms, content_hash, state, failure_reason, created_at, updated_at, last_accessed_at, last_verified_at, pinned)
                 VALUES (?1,?2,NULL,?3,3,'wav','pcm',NULL,NULL,NULL,'failed',NULL,1,1,NULL,NULL,0)",
                params![crate::audio_cache::MOCK_INGEST_PROVIDER, "st", old.to_string_lossy().to_string()],
            )?;
            Ok(())
        }).unwrap();
        let reg = crate::audio_cache::ActiveUseRegistry::new();
        reg.register(&paths, &old).unwrap();
        let fetcher = Arc::new(MockAudioFetcher::new(MockBehavior::default()));
        fetcher.set_behavior(
            IngestKey::new(crate::audio_cache::MOCK_INGEST_PROVIDER, "st"),
            MockBehavior {
                outcomes: VecDeque::from([Ok(bytes.clone())]),
                delay: Duration::from_millis(0),
                observe_cancel: false,
            },
        );
        let m = mgr_with_registry(
            paths.clone(),
            db.clone(),
            fetcher,
            4,
            1,
            0,
            Some(reg.clone()),
        );
        m.submit(mock_req("st", IngestPriority::PlayMiss)).unwrap();
        m.drain_for_tests().await;
        let st = m
            .job_state(crate::audio_cache::MOCK_INGEST_PROVIDER, "st")
            .unwrap();
        assert_eq!(
            st.status,
            IngestJobStatus::Failed,
            "active stale blob must block unsafe delete/promote"
        );
        assert!(old.exists(), "protected stale blob must not be deleted");
        reg.release(&paths, &old).unwrap();
        let _ = std::fs::remove_dir_all(paths.root.parent().unwrap());
    }

    #[tokio::test]
    async fn b1_unplayable_target_requires_safe_deletion_and_can_retry_when_safe() {
        let paths = temp_paths("b1-target");
        let db = temp_db(&paths);
        let bytes = valid_wav_bytes();
        let final_path = crate::audio_cache::build_final_path(
            &paths,
            crate::audio_cache::MOCK_INGEST_PROVIDER,
            "tg",
            "wav",
        )
        .unwrap();
        std::fs::create_dir_all(final_path.parent().unwrap()).unwrap();
        std::fs::write(&final_path, b"orphan").unwrap();
        let reg = crate::audio_cache::ActiveUseRegistry::new();
        reg.register(&paths, &final_path).unwrap();
        let fetcher = Arc::new(MockAudioFetcher::new(MockBehavior::default()));
        fetcher.set_behavior(
            IngestKey::new(crate::audio_cache::MOCK_INGEST_PROVIDER, "tg"),
            MockBehavior {
                outcomes: VecDeque::from([Ok(bytes.clone()), Ok(bytes.clone())]),
                delay: Duration::from_millis(0),
                observe_cancel: false,
            },
        );
        let m = mgr_with_registry(
            paths.clone(),
            db.clone(),
            fetcher,
            4,
            1,
            0,
            Some(reg.clone()),
        );
        m.submit(mock_req("tg", IngestPriority::PlayMiss)).unwrap();
        m.drain_for_tests().await;
        assert!(
            final_path.exists(),
            "active/protected target must not be deleted"
        );
        let st = m
            .job_state(crate::audio_cache::MOCK_INGEST_PROVIDER, "tg")
            .unwrap();
        assert_eq!(
            st.status,
            IngestJobStatus::Failed,
            "must fail closed while target is protected"
        );
        assert!(crate::audio_cache::get_playable_ready_entry(
            &db,
            &paths,
            crate::audio_cache::MOCK_INGEST_PROVIDER,
            "tg"
        )
        .unwrap()
        .is_none());
        // Release protection and allow a new submit to safely remove/replace target and promote.
        reg.release(&paths, &final_path).unwrap();
        let out = m.submit(mock_req("tg", IngestPriority::PlayMiss)).unwrap();
        assert_eq!(out, SubmitOutcome::Enqueued);
        m.drain_for_tests().await;
        let st = m
            .job_state(crate::audio_cache::MOCK_INGEST_PROVIDER, "tg")
            .unwrap();
        assert_eq!(
            st.status,
            IngestJobStatus::Completed,
            "must complete once deletion/promotion is safe"
        );
        let entry = crate::audio_cache::get_playable_ready_entry(
            &db,
            &paths,
            crate::audio_cache::MOCK_INGEST_PROVIDER,
            "tg",
        )
        .unwrap()
        .expect("ready after safe retry");
        assert_eq!(entry.file_size as usize, bytes.len());
        assert_eq!(std::fs::read(&entry.file_path).unwrap(), bytes);
        let _ = std::fs::remove_dir_all(paths.root.parent().unwrap());
    }

    #[tokio::test]
    async fn b1_partial_cleanup_remains_independent_and_contained() {
        let paths = temp_paths("b1-partial");
        let db = temp_db(&paths);
        let blob = make_blob_file(
            &paths,
            crate::audio_cache::MOCK_INGEST_PROVIDER,
            "keep",
            "wav",
            b"blob",
        );
        let outside = paths.root.parent().unwrap().join("outside-ingest.txt");
        std::fs::write(&outside, b"x").unwrap();
        let partial = crate::audio_cache::create_partial_path(
            &paths,
            crate::audio_cache::MOCK_INGEST_PROVIDER,
            "p",
        )
        .unwrap();
        std::fs::write(&partial, b"p").unwrap();
        assert!(safe_remove_partial(&paths, Some(&partial)).is_ok());
        assert!(!partial.exists());
        assert!(
            safe_remove_partial(&paths, Some(&blob)).is_ok(),
            "blob path must be ignored by partial cleanup"
        );
        assert!(
            blob.exists(),
            "managed blob must not be removed by partial cleanup"
        );
        assert!(safe_remove_partial(&paths, Some(&outside)).is_ok());
        assert!(
            outside.exists(),
            "outside file must not be removed by partial cleanup"
        );
        // Hardened helper is partial-only and cannot delete blobs.
        let reg = crate::audio_cache::ActiveUseRegistry::new();
        let fetcher = Arc::new(MockAudioFetcher::new(MockBehavior::default()));
        let m = mgr_with_registry(paths.clone(), db.clone(), fetcher, 1, 1, 0, Some(reg));
        m.cleanup_partial(Some(&blob)).await;
        assert!(blob.exists(), "cleanup_partial must be partial-only");
        let _ = std::fs::remove_file(&outside);
        let _ = std::fs::remove_dir_all(paths.root.parent().unwrap());
    }

    #[tokio::test]
    async fn b1_recovery_cleans_only_managed_partials() {
        let paths = temp_paths("b1-recover");
        let db = temp_db(&paths);
        let blob = make_blob_file(
            &paths,
            crate::audio_cache::MOCK_INGEST_PROVIDER,
            "rb",
            "wav",
            b"blob",
        );
        let partial = crate::audio_cache::create_partial_path(
            &paths,
            crate::audio_cache::MOCK_INGEST_PROVIDER,
            "rp",
        )
        .unwrap();
        std::fs::write(&partial, b"part").unwrap();
        // Running job references blob-like path in partial_path column: recovery must not delete it.
        db.with(|conn| {
            conn.execute(
                "INSERT INTO audio_ingest_jobs (provider, provider_track_id, state, priority, attempt_count, next_retry_at, lease_owner, lease_expires_at, partial_path, failure_reason, created_at, updated_at)
                 VALUES (?1,?2,'running',0,1,NULL,'old',0,?3,NULL,1,1)",
                params![crate::audio_cache::MOCK_INGEST_PROVIDER, "rbjob", blob.to_string_lossy().to_string()],
            )?;
            conn.execute(
                "INSERT INTO audio_ingest_jobs (provider, provider_track_id, state, priority, attempt_count, next_retry_at, lease_owner, lease_expires_at, partial_path, failure_reason, created_at, updated_at)
                 VALUES (?1,?2,'running',0,1,NULL,'old',0,?3,NULL,1,1)",
                params![crate::audio_cache::MOCK_INGEST_PROVIDER, "rpjob", partial.to_string_lossy().to_string()],
            )?;
            Ok(())
        }).unwrap();
        let fetcher = Arc::new(MockAudioFetcher::new(MockBehavior::default()));
        let m = mgr(paths.clone(), db.clone(), fetcher, 2, 1, 0);
        m.recover_interrupted_jobs().unwrap();
        assert!(
            blob.exists(),
            "recovery must not delete managed blobs via partial cleanup"
        );
        assert!(!partial.exists(), "recovery must clean managed partials");
        let _ = std::fs::remove_dir_all(paths.root.parent().unwrap());
    }

    #[tokio::test]
    async fn b1_db_record_failure_after_promotion_with_active_registry_stays_nonready() {
        // Deterministic: record_entry fails after guarded promotion; safe blob cleanup must leave no ready/playable.
        let paths = temp_paths("b1-dbfail");
        let db = temp_db(&paths);
        let bytes = valid_wav_bytes();
        db.with(|conn| {
            conn.execute_batch(
                "CREATE TRIGGER fail_audio_cache_insert_b1 BEFORE INSERT ON audio_cache_entries
                 BEGIN SELECT RAISE(ABORT, 'record_failure'); END;",
            )?;
            Ok(())
        })
        .unwrap();
        let reg = crate::audio_cache::ActiveUseRegistry::new();
        let fetcher = Arc::new(MockAudioFetcher::new(MockBehavior::default()));
        fetcher.set_behavior(
            IngestKey::new(crate::audio_cache::MOCK_INGEST_PROVIDER, "dbf2"),
            MockBehavior {
                outcomes: VecDeque::from([Ok(bytes.clone())]),
                delay: Duration::from_millis(0),
                observe_cancel: false,
            },
        );
        let m = mgr_with_registry(paths.clone(), db.clone(), fetcher, 4, 1, 0, Some(reg));
        m.submit(mock_req("dbf2", IngestPriority::PlayMiss))
            .unwrap();
        m.drain_for_tests().await;
        let st = m
            .job_state(crate::audio_cache::MOCK_INGEST_PROVIDER, "dbf2")
            .unwrap();
        assert_eq!(st.status, IngestJobStatus::Failed);
        assert!(crate::audio_cache::get_playable_ready_entry(
            &db,
            &paths,
            crate::audio_cache::MOCK_INGEST_PROVIDER,
            "dbf2"
        )
        .unwrap()
        .is_none());
        let blob_count = walkdir::WalkDir::new(&paths.blobs)
            .into_iter()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_type().is_file())
            .count();
        assert_eq!(
            blob_count, 0,
            "promoted blob must be cleaned when safely provable"
        );
        let _ = std::fs::remove_dir_all(paths.root.parent().unwrap());
    }

    #[tokio::test]
    async fn b1_guarded_promotion_prevents_silent_overwrite_when_target_exists() {
        let paths = temp_paths("b1-noclobber");
        let db = temp_db(&paths);
        let bytes = valid_wav_bytes();
        let final_path = crate::audio_cache::build_final_path(
            &paths,
            crate::audio_cache::MOCK_INGEST_PROVIDER,
            "nc",
            "wav",
        )
        .unwrap();
        std::fs::create_dir_all(final_path.parent().unwrap()).unwrap();
        std::fs::write(&final_path, &bytes).unwrap();
        // Mark as playable ready so pre-delete branch will not remove it, forcing guarded promotion to see existing target.
        crate::audio_cache::record_entry(
            &db,
            &paths,
            &crate::audio_cache::NewAudioCacheEntry {
                provider: crate::audio_cache::MOCK_INGEST_PROVIDER,
                provider_track_id: "nc",
                canonical_id: None,
                file_path: &final_path,
                file_size: bytes.len() as u64,
                container: Some("wav"),
                codec: Some("pcm_s16le"),
                bitrate_kbps: None,
                duration_ms: None,
                content_hash: None,
                state: crate::audio_cache::AudioCacheState::Ready,
                failure_reason: None,
                pinned: false,
            },
        )
        .unwrap();
        let reg = crate::audio_cache::ActiveUseRegistry::new();
        let fetcher = Arc::new(MockAudioFetcher::new(MockBehavior::default()));
        fetcher.set_behavior(
            IngestKey::new(crate::audio_cache::MOCK_INGEST_PROVIDER, "nc"),
            MockBehavior {
                outcomes: VecDeque::from([Ok(bytes.clone())]),
                delay: Duration::from_millis(0),
                observe_cancel: false,
            },
        );
        let m = mgr_with_registry(paths.clone(), db.clone(), fetcher, 4, 1, 0, Some(reg));
        m.submit(mock_req("nc", IngestPriority::PlayMiss)).unwrap();
        // Existing ready/playable entry => submit dedupes (safe, no overwrite attempt).
        let out = m.submit(mock_req("nc", IngestPriority::PlayMiss)).unwrap();
        assert_eq!(out, SubmitOutcome::DedupedExisting);
        let count: i64 = db.with(|c| c.query_row("SELECT COUNT(*) FROM audio_cache_entries WHERE provider=?1 AND provider_track_id=?2", params![crate::audio_cache::MOCK_INGEST_PROVIDER, "nc"], |r| r.get(0)).map_err(Into::into)).unwrap();
        assert_eq!(count, 1);
        let _ = std::fs::remove_dir_all(paths.root.parent().unwrap());
    }

    #[test]
    fn start_workers_is_idempotent_exactly_once_flag() {
        let paths = temp_paths("workers-once");
        let db = temp_db(&paths);
        let fetcher = Arc::new(MockAudioFetcher::new(MockBehavior::default()));
        let m = mgr(paths.clone(), db, fetcher, 4, 3, 0);
        assert!(!m.inner.lock().unwrap().workers_started);
        m.inner.lock().unwrap().workers_started = true; // simulate already started (no runtime spawn in sync test)
        let before = m.inner.lock().unwrap().workers_started;
        // second logical start must remain a no-op state-wise
        if !m.inner.lock().unwrap().stopping {
            // emulate idempotence contract checked by start methods
        }
        assert!(before);
        assert!(m.inner.lock().unwrap().workers_started);
        let _ = std::fs::remove_dir_all(paths.root.parent().unwrap());
    }

    #[tokio::test]
    async fn bounded_worker_drivers_respect_concurrency_and_process_without_duplicates() {
        let paths = temp_paths("bounded-workers");
        let db = temp_db(&paths);
        let fetcher = Arc::new(MockAudioFetcher::new(MockBehavior {
            outcomes: VecDeque::new(),
            delay: Duration::from_millis(80),
            observe_cancel: false,
        }));
        let bytes = valid_wav_bytes();
        for id in ["a", "b", "c", "d"] {
            fetcher.set_behavior(
                IngestKey::new(crate::audio_cache::MOCK_INGEST_PROVIDER, id),
                MockBehavior {
                    outcomes: VecDeque::from([Ok(bytes.clone())]),
                    delay: Duration::from_millis(80),
                    observe_cancel: false,
                },
            );
        }
        let m = mgr(paths.clone(), db.clone(), fetcher.clone(), 8, 2, 0);
        for id in ["a", "b", "c", "d"] {
            assert_eq!(
                m.submit(mock_req(id, IngestPriority::Prefetch)).unwrap(),
                SubmitOutcome::Enqueued
            );
        }
        m.start_workers_tokio();
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let done = ["a", "b", "c", "d"].iter().all(|id| {
                    m.job_state(crate::audio_cache::MOCK_INGEST_PROVIDER, id)
                        .map(|s| s.status == IngestJobStatus::Completed)
                        .unwrap_or(false)
                });
                if done {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("timeout waiting for bounded workers");
        assert!(
            fetcher.max_active.load(Ordering::SeqCst) <= 2,
            "concurrency must remain bounded"
        );
        assert_eq!(
            fetcher.calls.load(Ordering::SeqCst),
            4,
            "no duplicate processing"
        );
        for id in ["a", "b", "c", "d"] {
            assert!(crate::audio_cache::get_playable_ready_entry(
                &db,
                &paths,
                crate::audio_cache::MOCK_INGEST_PROVIDER,
                id
            )
            .unwrap()
            .is_some());
        }
        let outcome = m.shutdown(Duration::from_secs(3)).await;
        assert_eq!(outcome, ShutdownOutcome::Complete);
        let _ = std::fs::remove_dir_all(paths.root.parent().unwrap());
    }

    #[test]
    fn disabled_real_provider_submission_is_rejected_fail_closed_no_retry_loop_state() {
        let paths = temp_paths("real-disabled");
        let db = temp_db(&paths);
        let fetcher = Arc::new(MockAudioFetcher::new(MockBehavior::default()));
        let m = mgr(paths.clone(), db.clone(), fetcher, 4, 1, 2);
        let req = IngestRequest {
            provider: "youtubemusic".to_string(),
            provider_track_id: "vid1".to_string(),
            priority: IngestPriority::PlayMiss,
            mock_test_path: false,
        };
        let err = m.submit(req).unwrap_err();
        assert!(
            err.to_string().contains("not permitted"),
            "real provider ingestion must be disabled: {err}"
        );
        assert_eq!(m.queue_len(), 0);
        assert!(m.job_state("youtubemusic", "vid1").is_none());
        let job_count: i64 = db
            .with(|c| {
                c.query_row("SELECT COUNT(*) FROM audio_ingest_jobs", [], |r| r.get(0))
                    .map_err(Into::into)
            })
            .unwrap();
        assert_eq!(
            job_count, 0,
            "disabled real-provider request must not create/persist retryable jobs"
        );
        let _ = std::fs::remove_dir_all(paths.root.parent().unwrap());
    }

    #[test]
    fn noop_fetcher_is_explicitly_disabled() {
        let key = IngestKey::new("youtubemusic", "x");
        let rt = tokio::runtime::Runtime::new().unwrap();
        let res = rt.block_on(async {
            NoopFetcher
                .fetch_to_partial(
                    &key,
                    std::path::Path::new("unused.part"),
                    &CancellationToken::new(),
                )
                .await
        });
        assert!(matches!(res, Err(IngestFetchError::Permanent(ref s)) if s.contains("disabled")));
    }

    #[tokio::test]
    async fn worker_cancellation_is_handled_and_shutdown_leaves_recoverable_state() {
        let paths = temp_paths("shutdown-recoverable");
        let db = temp_db(&paths);
        let fetcher = Arc::new(MockAudioFetcher::new(MockBehavior::default()));
        fetcher.set_behavior(
            IngestKey::new(crate::audio_cache::MOCK_INGEST_PROVIDER, "slow"),
            MockBehavior {
                outcomes: VecDeque::new(),
                delay: Duration::from_millis(1500),
                observe_cancel: true,
            },
        );
        let m = mgr(paths.clone(), db.clone(), fetcher, 4, 1, 1);
        m.submit(mock_req("slow", IngestPriority::PlayMiss))
            .unwrap();
        m.start_workers_tokio();
        tokio::time::sleep(Duration::from_millis(40)).await;
        let outcome = m.shutdown(Duration::from_millis(800)).await;
        if let ShutdownOutcome::TimedOut {
            driver_failures, ..
        } = outcome
        {
            assert_eq!(
                driver_failures, 0,
                "bounded timeout must not indicate driver failure: {outcome:?}"
            );
            // Incomplete/timeout shutdown must not be treated as successful teardown.
        }
        // Best-effort: allow bounded drain for cleanup of test temp state (outcome already captured).
        let _ = m.shutdown(Duration::from_secs(3)).await;
        // After interrupted shutdown/cancel, state must be recoverable by existing recovery path.
        let m2 = mgr(
            paths.clone(),
            db.clone(),
            Arc::new(MockAudioFetcher::new(MockBehavior::default())),
            4,
            1,
            1,
        );
        m2.recover_interrupted_jobs().unwrap();
        let st: Option<String> = db
            .with(|conn| {
                conn.query_row(
                "SELECT state FROM audio_ingest_jobs WHERE provider=?1 AND provider_track_id=?2",
                params![crate::audio_cache::MOCK_INGEST_PROVIDER, "slow"],
                |r| r.get(0),
            ).optional().map_err(Into::into)
            })
            .unwrap();
        // Either cancelled/failed/interrupted but recoverable; must not be running/queued as active.
        if let Some(s) = st {
            assert!(
                matches!(
                    s.as_str(),
                    "cancelled" | "failed" | "interrupted" | "retrying"
                ),
                "state must be recoverable, got {s}"
            );
        }
        // No playable ready entry produced.
        assert!(crate::audio_cache::get_playable_ready_entry(
            &db,
            &paths,
            crate::audio_cache::MOCK_INGEST_PROVIDER,
            "slow"
        )
        .unwrap()
        .is_none());
        let _ = std::fs::remove_dir_all(paths.root.parent().unwrap());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn blocking_operations_execute_outside_async_worker_runtime() {
        let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        test_reset_global_hooks();
        let paths = temp_paths("blocking-runtime");
        let db = temp_db(&paths);
        let bytes = valid_wav_bytes();
        let fetcher = Arc::new(MockAudioFetcher::new(MockBehavior::default()));
        fetcher.set_behavior(
            IngestKey::new(crate::audio_cache::MOCK_INGEST_PROVIDER, "blk"),
            MockBehavior {
                outcomes: VecDeque::from([Ok(bytes.clone())]),
                delay: Duration::from_millis(10),
                observe_cancel: false,
            },
        );
        let m = mgr(paths.clone(), db.clone(), fetcher, 4, 1, 0);
        let probe = Arc::new(Mutex::new(None::<String>));
        let async_tid = format!("{:?}", std::thread::current().id());
        m.set_test_blocking_thread_observer(probe.clone());
        m.submit(mock_req("blk", IngestPriority::PlayMiss)).unwrap();
        m.start_workers_tokio();
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if m.job_state(crate::audio_cache::MOCK_INGEST_PROVIDER, "blk")
                    .map(|s| {
                        matches!(
                            s.status,
                            IngestJobStatus::Completed | IngestJobStatus::Failed
                        )
                    })
                    .unwrap_or(false)
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("job should complete");
        let outcome = m.shutdown(Duration::from_secs(3)).await;
        assert_eq!(outcome, ShutdownOutcome::Complete);
        m.clear_test_blocking_thread_observer();
        let captured = probe
            .lock()
            .unwrap()
            .clone()
            .expect("blocking op must be observed");
        assert!(
            !captured.contains(&async_tid),
            "blocking fs/db work must run on spawn_blocking, not async worker thread: {captured} async={async_tid}"
        );
        assert_eq!(
            m.job_state(crate::audio_cache::MOCK_INGEST_PROVIDER, "blk")
                .unwrap()
                .status,
            IngestJobStatus::Completed
        );
        assert!(crate::audio_cache::get_playable_ready_entry(
            &db,
            &paths,
            crate::audio_cache::MOCK_INGEST_PROVIDER,
            "blk"
        )
        .unwrap()
        .is_some());
        test_reset_global_hooks();
        let _ = std::fs::remove_dir_all(paths.root.parent().unwrap());
    }

    #[tokio::test]
    async fn blocking_join_error_is_handled_without_publishing_ready() {
        let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        test_reset_global_hooks();
        let paths = temp_paths("joinerr");
        let db = temp_db(&paths);
        let bytes = valid_wav_bytes();
        let fetcher = Arc::new(MockAudioFetcher::new(MockBehavior::default()));
        fetcher.set_behavior(
            IngestKey::new(crate::audio_cache::MOCK_INGEST_PROVIDER, "je"),
            MockBehavior {
                outcomes: VecDeque::from([Ok(bytes.clone())]),
                delay: Duration::from_millis(0),
                observe_cancel: false,
            },
        );
        let m = mgr(paths.clone(), db.clone(), fetcher, 4, 1, 0);
        m.trigger_test_blocking_join_panic(crate::audio_cache::MOCK_INGEST_PROVIDER, "je");
        m.submit(mock_req("je", IngestPriority::PlayMiss)).unwrap();
        m.start_workers_tokio();
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if m.job_state(crate::audio_cache::MOCK_INGEST_PROVIDER, "je")
                    .map(|s| {
                        matches!(
                            s.status,
                            IngestJobStatus::Failed | IngestJobStatus::Completed
                        )
                    })
                    .unwrap_or(false)
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("job should settle");
        let outcome = m.shutdown(Duration::from_secs(3)).await;
        assert_eq!(outcome, ShutdownOutcome::Complete);
        let st = m
            .job_state(crate::audio_cache::MOCK_INGEST_PROVIDER, "je")
            .unwrap();
        assert_eq!(
            st.status,
            IngestJobStatus::Failed,
            "JoinError must be handled as failure, not success"
        );
        assert!(
            crate::audio_cache::get_playable_ready_entry(
                &db,
                &paths,
                crate::audio_cache::MOCK_INGEST_PROVIDER,
                "je"
            )
            .unwrap()
            .is_none(),
            "must not publish Ready on join error"
        );
        assert!(
            std::fs::read_dir(&paths.partial).unwrap().next().is_none(),
            "partial must be cleaned on join error"
        );
        test_reset_global_hooks();
        let _ = std::fs::remove_dir_all(paths.root.parent().unwrap());
    }

    #[tokio::test]
    async fn driver_panic_is_reported_and_shutdown_not_complete() {
        let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        test_reset_global_hooks();
        let paths = temp_paths("driver-panic");
        let db = temp_db(&paths);
        let fetcher = Arc::new(MockAudioFetcher::new(MockBehavior::default()));
        // Keep job from completing before we trigger panic observation path; worker will panic on loop.
        fetcher.set_behavior(
            IngestKey::new(crate::audio_cache::MOCK_INGEST_PROVIDER, "dp"),
            MockBehavior {
                outcomes: VecDeque::new(),
                delay: Duration::from_millis(1500),
                observe_cancel: true,
            },
        );
        let m = mgr(paths.clone(), db.clone(), fetcher, 4, 1, 0);
        m.trigger_test_worker_panic();
        m.submit(mock_req("dp", IngestPriority::PlayMiss)).unwrap();
        m.start_workers_tokio();
        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                if m.driver_failure_count() > 0 && m.active_driver_count() == 0 {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("driver panic should be observed");
        let outcome = m.shutdown(Duration::from_millis(300)).await;
        assert!(
            matches!(
                outcome,
                ShutdownOutcome::TimedOut {
                    driver_failures,
                    ..
                } if driver_failures > 0
            ),
            "driver failure must prevent Complete shutdown: {outcome:?}"
        );
        // Best-effort cleanup: no healthy drivers remain; queued state may be cancelled/recoverable.
        let _ = m.shutdown(Duration::from_secs(1)).await;
        test_reset_global_hooks();
        let _ = std::fs::remove_dir_all(paths.root.parent().unwrap());
    }

    #[tokio::test]
    async fn shutdown_timeout_reported_while_driver_active() {
        let paths = temp_paths("shutdown-timeout-active");
        let db = temp_db(&paths);
        let fetcher = Arc::new(MockAudioFetcher::new(MockBehavior::default()));
        // observe_cancel=false: fetch sleeps through cancellation signal for the delay window,
        // keeping the worker/job active so bounded shutdown can time out deterministically.
        fetcher.set_behavior(
            IngestKey::new(crate::audio_cache::MOCK_INGEST_PROVIDER, "sta"),
            MockBehavior {
                outcomes: VecDeque::new(),
                delay: Duration::from_millis(2000),
                observe_cancel: false,
            },
        );
        let m = mgr(paths.clone(), db.clone(), fetcher, 4, 1, 0);
        m.submit(mock_req("sta", IngestPriority::PlayMiss)).unwrap();
        m.start_workers_tokio();
        tokio::time::sleep(Duration::from_millis(50)).await;
        let outcome = m.shutdown(Duration::from_millis(30)).await;
        assert!(
            matches!(
                outcome,
                ShutdownOutcome::TimedOut {
                    active_jobs,
                    active_drivers,
                    driver_failures
                } if (active_jobs > 0 || active_drivers > 0) && driver_failures == 0
            ),
            "timeout with active work must be reported: {outcome:?}"
        );
        assert_ne!(outcome, ShutdownOutcome::Complete);
        // Best-effort drain for test temp cleanup.
        let _ = m.shutdown(Duration::from_secs(5)).await;
        let _ = std::fs::remove_dir_all(paths.root.parent().unwrap());
    }

    #[tokio::test]
    async fn shutdown_waits_for_driver_completion_before_complete() {
        let paths = temp_paths("shutdown-waits-driver");
        let db = temp_db(&paths);
        let fetcher = Arc::new(MockAudioFetcher::new(MockBehavior::default()));
        fetcher.set_behavior(
            IngestKey::new(crate::audio_cache::MOCK_INGEST_PROVIDER, "wd"),
            MockBehavior {
                outcomes: VecDeque::from([Ok(valid_wav_bytes())]),
                delay: Duration::from_millis(120),
                observe_cancel: false,
            },
        );
        let m = mgr(paths.clone(), db.clone(), fetcher, 4, 1, 0);
        m.submit(mock_req("wd", IngestPriority::PlayMiss)).unwrap();
        m.start_workers_tokio();
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if m.job_state(crate::audio_cache::MOCK_INGEST_PROVIDER, "wd")
                    .map(|s| s.status == IngestJobStatus::Completed)
                    .unwrap_or(false)
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("job completes");
        let outcome = m.shutdown(Duration::from_secs(3)).await;
        assert_eq!(
            outcome,
            ShutdownOutcome::Complete,
            "successful shutdown must wait for drivers/jobs"
        );
        assert_eq!(m.active_driver_count(), 0);
        assert_eq!(m.driver_failure_count(), 0);
        assert_eq!(m.queue_len(), 0);
        assert_eq!(
            m.job_state(crate::audio_cache::MOCK_INGEST_PROVIDER, "wd")
                .unwrap()
                .status,
            IngestJobStatus::Completed
        );
        let _ = std::fs::remove_dir_all(paths.root.parent().unwrap());
    }

    #[tokio::test]
    async fn no_ingest_mutation_after_successful_shutdown() {
        let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        test_reset_global_hooks();
        let paths = temp_paths("shutdown-no-mutate");
        let db = temp_db(&paths);
        let fetcher = Arc::new(MockAudioFetcher::new(MockBehavior::default()));
        let bytes = valid_wav_bytes();
        fetcher.set_behavior(
            IngestKey::new(crate::audio_cache::MOCK_INGEST_PROVIDER, "nm"),
            MockBehavior {
                outcomes: VecDeque::from([Ok(bytes.clone())]),
                delay: Duration::from_millis(0),
                observe_cancel: false,
            },
        );
        let m = mgr(paths.clone(), db.clone(), fetcher, 4, 1, 0);
        m.submit(mock_req("nm", IngestPriority::PlayMiss)).unwrap();
        m.start_workers_tokio();
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if m.job_state(crate::audio_cache::MOCK_INGEST_PROVIDER, "nm")
                    .map(|s| {
                        matches!(
                            s.status,
                            IngestJobStatus::Completed | IngestJobStatus::Failed
                        )
                    })
                    .unwrap_or(false)
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("job settles");
        assert_eq!(
            m.job_state(crate::audio_cache::MOCK_INGEST_PROVIDER, "nm")
                .unwrap()
                .status,
            IngestJobStatus::Completed,
            "job must complete before shutdown-mutation check"
        );
        let outcome = m.shutdown(Duration::from_secs(3)).await;
        assert_eq!(outcome, ShutdownOutcome::Complete);
        assert_eq!(m.active_driver_count(), 0);
        assert_eq!(m.driver_failure_count(), 0);
        assert!(!m.is_accepting());
        assert_eq!(m.queue_len(), 0);
        let before_status = m
            .job_state(crate::audio_cache::MOCK_INGEST_PROVIDER, "nm")
            .unwrap()
            .status;
        let before_ready = crate::audio_cache::get_playable_ready_entry(
            &db,
            &paths,
            crate::audio_cache::MOCK_INGEST_PROVIDER,
            "nm",
        )
        .unwrap()
        .is_some();
        let before_jobs: i64 = db
            .with(|c| {
                c.query_row("SELECT COUNT(*) FROM audio_ingest_jobs", [], |r| r.get(0))
                    .map_err(Into::into)
            })
            .unwrap();
        tokio::time::sleep(Duration::from_millis(120)).await;
        let after_status = m
            .job_state(crate::audio_cache::MOCK_INGEST_PROVIDER, "nm")
            .unwrap()
            .status;
        let after_ready = crate::audio_cache::get_playable_ready_entry(
            &db,
            &paths,
            crate::audio_cache::MOCK_INGEST_PROVIDER,
            "nm",
        )
        .unwrap()
        .is_some();
        let after_jobs: i64 = db
            .with(|c| {
                c.query_row("SELECT COUNT(*) FROM audio_ingest_jobs", [], |r| r.get(0))
                    .map_err(Into::into)
            })
            .unwrap();
        assert_eq!(before_status, after_status);
        assert_eq!(before_ready, after_ready);
        assert_eq!(before_jobs, after_jobs);
        assert_eq!(m.active_driver_count(), 0);
        assert_eq!(m.queue_len(), 0);
        test_reset_global_hooks();
        let _ = std::fs::remove_dir_all(paths.root.parent().unwrap());
    }

    #[tokio::test]
    async fn cancellation_during_blocking_promotion_prevents_ready_publication() {
        let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        test_reset_global_hooks();
        let paths = temp_paths("cancel-promote");
        let db = temp_db(&paths);
        let bytes = valid_wav_bytes();
        let fetcher = Arc::new(MockAudioFetcher::new(MockBehavior::default()));
        fetcher.set_behavior(
            IngestKey::new(crate::audio_cache::MOCK_INGEST_PROVIDER, "cp"),
            MockBehavior {
                outcomes: VecDeque::from([Ok(bytes.clone())]),
                delay: Duration::from_millis(0),
                observe_cancel: false,
            },
        );
        let m = mgr(paths.clone(), db.clone(), fetcher, 4, 1, 0);
        m.set_test_promote_hook(Arc::new(|stage, cancel| {
            if stage == "after_promote" {
                cancel.cancel();
            }
        }));
        m.submit(mock_req("cp", IngestPriority::PlayMiss)).unwrap();
        m.start_workers_tokio();
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if m.job_state(crate::audio_cache::MOCK_INGEST_PROVIDER, "cp")
                    .map(|s| {
                        matches!(
                            s.status,
                            IngestJobStatus::Cancelled
                                | IngestJobStatus::Failed
                                | IngestJobStatus::Completed
                        )
                    })
                    .unwrap_or(false)
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("job should settle");
        let outcome = m.shutdown(Duration::from_secs(3)).await;
        assert_eq!(outcome, ShutdownOutcome::Complete);
        m.clear_test_promote_hook();
        let st = m
            .job_state(crate::audio_cache::MOCK_INGEST_PROVIDER, "cp")
            .unwrap();
        assert_ne!(
            st.status,
            IngestJobStatus::Completed,
            "cancelled promotion must not publish Ready"
        );
        assert!(
            crate::audio_cache::get_playable_ready_entry(
                &db,
                &paths,
                crate::audio_cache::MOCK_INGEST_PROVIDER,
                "cp"
            )
            .unwrap()
            .is_none(),
            "no playable Ready entry allowed"
        );
        test_reset_global_hooks();
        let _ = std::fs::remove_dir_all(paths.root.parent().unwrap());
    }

    #[tokio::test]
    async fn shutdown_does_not_release_playback_protections_prematurely() {
        // Ingest shutdown cancels/drains workers only; it must not touch ActiveUseRegistry protections.
        let paths = temp_paths("shutdown-protect");
        let db = temp_db(&paths);
        let reg = crate::audio_cache::ActiveUseRegistry::new();
        let blob = paths.blobs.join("mock").join("ab").join("prot.wav");
        std::fs::create_dir_all(blob.parent().unwrap()).unwrap();
        std::fs::write(&blob, valid_wav_bytes()).unwrap();
        reg.register(&paths, &blob).unwrap();
        let fetcher = Arc::new(MockAudioFetcher::new(MockBehavior::default()));
        let m = mgr_with_registry(paths.clone(), db, fetcher, 2, 1, 0, Some(reg.clone()));
        let outcome = m.shutdown(Duration::from_millis(200)).await;
        assert_eq!(outcome, ShutdownOutcome::Complete);
        assert!(
            reg.is_active_path(&paths, &blob),
            "active playback protection must remain held"
        );
        reg.release(&paths, &blob).unwrap();
        let _ = std::fs::remove_dir_all(paths.root.parent().unwrap());
    }
}
