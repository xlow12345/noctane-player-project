//! The native audio engine: a private mpv process driven over JSON IPC.
//! mpv does the decoding, buffering, seeking and output; Noctane keeps the
//! queue and the interface. Position, duration and status always come from mpv, never
//! from a timer.
//!
//! The architecture follows what Veluna and similar players do (a native player core
//! owned by the Rust backend, state pushed to the interface as events), implemented
//! independently: mpv runs as a separate process, so a codec crash can't take the app
//! down. The Windows job object and Linux parent-death signal tie it to the app.

use std::collections::HashMap;
use std::io;
#[cfg(windows)]
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::task::Poll;
use std::time::{Duration, Instant};

use serde::Serialize;
use serde_json::{json, Value};
use tauri::{AppHandle, Emitter};
#[cfg(windows)]
use tokio::io::WriteHalf;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
#[cfg(windows)]
use tokio::net::windows::named_pipe::{ClientOptions, NamedPipeClient};
use tokio::sync::{mpsc, oneshot, watch, Mutex, Notify, OwnedSemaphorePermit};

use super::cached_use::CachedUseTracker;
use super::protocol::*;
use super::stream::{ExtractedStream, ExtractionMode, Failure, ResolvedStream};
use super::{PlaybackSelection, PrefetchDisposition};
use crate::perf_logging::{new_op_id, PerfEntry};

#[cfg(target_os = "linux")]
mod ytdlp_worker;

/// Write a diagnostic entry to the persistent performance log.
/// When `op_id` is `Some`, that operation id is used for correlation (e.g. a playback op);
/// otherwise a fresh op_id is generated.
fn perf_log(event: &str, details: Option<&str>, op_id: Option<&str>) {
    if let Some(logger) = crate::perf_logging::get() {
        logger.log(PerfEntry {
            op_id: op_id.map(|s| s.to_string()).unwrap_or_else(new_op_id),
            elapsed_ms: 0,
            provider: None,
            event: event.to_string(),
            details: details.map(|d| d.to_string()),
        });
    }
}

fn log_stream_failure(
    stage: &str,
    failure: Failure,
    attempt: u8,
    generation: Option<u64>,
    op_id: Option<&str>,
) {
    perf_log(
        "playback.stream_failure",
        Some(
            &json!({
                "stage": stage,
                "category": failure.code(),
                "http_status": failure.http_status(),
                "attempt": attempt,
                "generation": generation,
            })
            .to_string(),
        ),
        op_id,
    );
}

fn extractor_failure(diagnostic: &str) -> Failure {
    diagnostic
        .lines()
        .rev()
        .find_map(Failure::from_diagnostic)
        .unwrap_or(Failure::Extraction)
}

const EVENT: &str = "player://event";
const PROGRESS_EVERY: Duration = Duration::from_millis(250);
#[cfg(not(test))]
const STREAM_START_TIMEOUT: Duration = Duration::from_secs(22);
#[cfg(test)]
const STREAM_START_TIMEOUT: Duration = Duration::from_secs(1);
#[cfg(not(test))]
const EXTRACTION_TIMEOUT: Duration = Duration::from_secs(18);
#[cfg(test)]
const EXTRACTION_TIMEOUT: Duration = Duration::from_secs(1);
const YT_DLP_SOCKET_TIMEOUT: Duration = Duration::from_secs(8);
#[cfg(not(test))]
const REPLY_TIMEOUT: Duration = Duration::from_secs(6);
#[cfg(test)]
const REPLY_TIMEOUT: Duration = Duration::from_millis(250);
#[cfg(windows)]
const CONNECT_ATTEMPTS: u32 = 60;
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const OBSERVED: [&str; 7] = [
    "time-pos",
    "duration",
    "pause",
    "core-idle",
    "paused-for-cache",
    "idle-active",
    "eof-reached",
];

/// What the interface receives on `player://event`.
#[derive(Debug, Clone, Serialize)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum PlayerEvent {
    Progress {
        position_ms: u64,
        duration_ms: u64,
        generation: u64,
    },
    State {
        status: Status,
        generation: u64,
    },
    /// The track reached its natural end.
    Ended {
        generation: u64,
    },
    Error {
        generation: u64,
        message: String,
    },
}

#[derive(Default)]
struct Props {
    idle_active: bool,
    pause: bool,
    core_idle: bool,
    buffering: bool,
    position: f64,
    duration: f64,
    status: Option<(u64, Status)>,
}

/// Explicit playback identity for session/playback-safe correlation (P4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
struct PlaybackId {
    generation: u64,
    session_id: u64,
}

#[derive(Debug, Clone, Default)]
struct ActivePlayback {
    id: PlaybackId,
    /// mpv playlist entry for the active playback in the active session; events for other
    /// entries/sessions/playbacks are ignored for terminal/state mutation.
    entry: Option<u64>,
    playback_op_id: Option<String>,
    /// Until mpv confirms audio startup, terminal failures belong to the play command.
    starting_stream: bool,
    startup: Option<watch::Sender<Option<Result<Instant, Failure>>>>,
}

struct Shared {
    /// Current playback generation (also reflected in `active.id.generation` when active).
    generation: AtomicU64,
    /// Active session/playback identity and entry correlation (P4).
    active: StdMutex<ActivePlayback>,
    playback_changed: Notify,
    props: StdMutex<Props>,
    /// Global liveness used by existing UI/general engine behavior (preserved).
    alive: AtomicBool,
    last_progress: StdMutex<Option<Instant>>,
}

impl Shared {
    fn active_playback_id(&self) -> PlaybackId {
        self.active.lock().unwrap().id
    }

    fn snapshot_active(&self) -> ActivePlayback {
        self.active.lock().unwrap().clone()
    }

    #[cfg(test)]
    fn set_active_playback(&self, id: PlaybackId, playback_op_id: Option<String>) {
        self.generation.store(id.generation, Ordering::SeqCst);
        *self.active.lock().unwrap() = ActivePlayback {
            id,
            playback_op_id,
            ..ActivePlayback::default()
        };
    }

    fn begin_playback(
        &self,
        generation: u64,
        session_id: u64,
        op_id: String,
        starting_stream: bool,
    ) -> Result<(PlaybackId, u64), Failure> {
        let mut active = self.active.lock().unwrap();
        if self.generation.load(Ordering::SeqCst) != generation {
            return Err(Failure::Replaced);
        }
        let previous = active.id.generation;
        let id = PlaybackId {
            generation,
            session_id,
        };
        *active = ActivePlayback {
            id,
            playback_op_id: Some(op_id),
            starting_stream,
            ..ActivePlayback::default()
        };
        Ok((id, previous))
    }

    fn reserve_playback(&self) -> u64 {
        let _active = self.active.lock().unwrap();
        let generation = self.generation.fetch_add(1, Ordering::SeqCst) + 1;
        self.playback_changed.notify_waiters();
        generation
    }

    fn stop_playback(&self) -> (u64, u64) {
        let mut active = self.active.lock().unwrap();
        let previous = active.id.generation;
        let generation = self.generation.fetch_add(1, Ordering::SeqCst) + 1;
        *active = ActivePlayback::default();
        self.playback_changed.notify_waiters();
        (previous, generation)
    }

    fn clear_active_playback(&self) {
        *self.active.lock().unwrap() = ActivePlayback::default();
        self.playback_changed.notify_waiters();
    }
}

#[derive(Debug)]
struct PendingRequest {
    tx: oneshot::Sender<(String, Value)>,
    playback: PlaybackId,
    is_load: bool,
}

type Pending = Arc<StdMutex<HashMap<u64, PendingRequest>>>;

enum SessionWriter {
    #[cfg(windows)]
    Pipe(WriteHalf<NamedPipeClient>),
    #[cfg(target_os = "linux")]
    Socket(tokio::net::unix::OwnedWriteHalf),
    #[cfg(test)]
    Test(tokio::io::WriteHalf<tokio::io::DuplexStream>),
}

impl SessionWriter {
    async fn write_all(&mut self, buf: &[u8]) -> io::Result<()> {
        match self {
            #[cfg(windows)]
            SessionWriter::Pipe(w) => w.write_all(buf).await,
            #[cfg(target_os = "linux")]
            SessionWriter::Socket(w) => tokio::time::timeout(REPLY_TIMEOUT, w.write_all(buf))
                .await
                .map_err(|_| io::Error::from(io::ErrorKind::TimedOut))?,
            #[cfg(test)]
            SessionWriter::Test(w) => w.write_all(buf).await,
        }
    }

    async fn write_loadfile(
        &mut self,
        buf: &[u8],
        shared: &Shared,
        playback: PlaybackId,
    ) -> io::Result<bool> {
        match self {
            #[cfg(windows)]
            SessionWriter::Pipe(w) => submit_loadfile(w, buf, shared, playback).await,
            #[cfg(target_os = "linux")]
            SessionWriter::Socket(w) => {
                tokio::time::timeout(REPLY_TIMEOUT, submit_loadfile(w, buf, shared, playback))
                    .await
                    .map_err(|_| io::Error::from(io::ErrorKind::TimedOut))?
            }
            #[cfg(test)]
            SessionWriter::Test(w) => submit_loadfile(w, buf, shared, playback).await,
        }
    }
}

async fn submit_loadfile(
    writer: &mut (impl AsyncWrite + Unpin),
    buf: &[u8],
    shared: &Shared,
    playback: PlaybackId,
) -> io::Result<bool> {
    let written = loop {
        let changed = shared.playback_changed.notified();
        let first_write = std::future::poll_fn(|cx| {
            // Replacement and stop take this same lock. Hold it for a single nonblocking poll.
            let active = shared.active.lock().unwrap();
            if active.id != playback
                || shared.generation.load(Ordering::SeqCst) != playback.generation
            {
                return Poll::Ready(Ok(None));
            }
            Pin::new(&mut *writer)
                .poll_write(cx, buf)
                .map(|result| result.map(Some))
        });
        tokio::select! {
            result = first_write => match result? {
                None => return Ok(false),
                Some(0) => return Err(io::ErrorKind::WriteZero.into()),
                Some(written) => break written,
            },
            _ = changed => {},
        }
    };

    // Once bytes are committed, finish the frame under the caller's session lock so a
    // replacement command cannot overtake it or be appended to an incomplete JSON line.
    if written < buf.len() {
        writer.write_all(&buf[written..]).await?;
    }
    Ok(true)
}

#[derive(Clone)]
struct SessionExitHandle {
    session_id: u64,
    force_tx: mpsc::UnboundedSender<()>,
    done: watch::Receiver<bool>,
    #[cfg(test)]
    test_ctl: Option<TestChildCtl>,
}

impl SessionExitHandle {
    fn request_force_kill(&self) {
        let _ = self.force_tx.send(());
    }

    async fn wait_finished(&mut self) {
        while !*self.done.borrow() {
            if self.done.changed().await.is_err() {
                break;
            }
        }
    }

    fn is_finished(&self) -> bool {
        *self.done.borrow()
    }
}

#[cfg(test)]
#[derive(Clone)]
struct TestChildCtl {
    wait_calls: Arc<AtomicU64>,
    kill_calls: Arc<AtomicU64>,
    complete: Arc<StdMutex<Option<oneshot::Sender<io::Result<()>>>>>,
    released: Arc<Notify>,
    killed: Arc<Notify>,
    wait_entered: Arc<Notify>,
}

#[cfg(test)]
impl TestChildCtl {
    fn new_manual() -> (Self, oneshot::Receiver<io::Result<()>>) {
        let (tx, rx) = oneshot::channel();
        (
            Self {
                wait_calls: Arc::new(AtomicU64::new(0)),
                kill_calls: Arc::new(AtomicU64::new(0)),
                complete: Arc::new(StdMutex::new(Some(tx))),
                released: Arc::new(Notify::new()),
                killed: Arc::new(Notify::new()),
                wait_entered: Arc::new(Notify::new()),
            },
            rx,
        )
    }

    fn complete_ok(&self) {
        if let Some(tx) = self.complete.lock().unwrap().take() {
            let _ = tx.send(Ok(()));
        }
    }

    fn complete_err(&self) {
        if let Some(tx) = self.complete.lock().unwrap().take() {
            let _ = tx.send(Err(io::Error::new(io::ErrorKind::Other, "wait failed")));
        }
    }

    fn release_wait(&self) {
        self.released.notify_one();
    }

    fn wait_calls(&self) -> u64 {
        self.wait_calls.load(Ordering::SeqCst)
    }

    fn kill_calls(&self) -> u64 {
        self.kill_calls.load(Ordering::SeqCst)
    }

    async fn wait_killed(&self) {
        self.killed.notified().await;
    }

    async fn wait_entered(&self) {
        self.wait_entered.notified().await;
    }
}

enum SessionChild {
    Real(tokio::process::Child),
    #[cfg(test)]
    Test {
        rx: oneshot::Receiver<io::Result<()>>,
        wait_calls: Arc<AtomicU64>,
        kill_calls: Arc<AtomicU64>,
        released: Arc<Notify>,
        killed: Arc<Notify>,
        wait_entered: Arc<Notify>,
    },
}

impl SessionChild {
    async fn wait(&mut self) -> io::Result<()> {
        match self {
            SessionChild::Real(child) => child.wait().await.map(|_| ()),
            #[cfg(test)]
            SessionChild::Test {
                rx,
                wait_calls,
                released,
                wait_entered,
                ..
            } => {
                wait_calls.fetch_add(1, Ordering::SeqCst);
                wait_entered.notify_one();
                released.notified().await;
                match rx.await {
                    Ok(res) => res,
                    Err(_) => Err(io::Error::new(
                        io::ErrorKind::BrokenPipe,
                        "test child closed",
                    )),
                }
            }
        }
    }

    fn start_kill(&mut self) -> io::Result<()> {
        match self {
            SessionChild::Real(child) => child.start_kill(),
            #[cfg(test)]
            SessionChild::Test {
                kill_calls, killed, ..
            } => {
                kill_calls.fetch_add(1, Ordering::SeqCst);
                killed.notify_one();
                Ok(())
            }
        }
    }
}

fn spawn_exit_authority(
    session_id: u64,
    mut child: SessionChild,
    tracker: Option<CachedUseTracker>,
    mut force_rx: mpsc::UnboundedReceiver<()>,
    done_tx: watch::Sender<bool>,
    #[cfg(test)] notify_count: Option<Arc<AtomicU64>>,
) {
    tokio::spawn(async move {
        let mut force_requested = false;
        loop {
            tokio::select! {
                biased;
                msg = force_rx.recv(), if !force_requested => {
                    if msg.is_some() {
                        force_requested = true;
                        let _ = child.start_kill();
                    } else {
                        // sender dropped; keep waiting for process exit
                        force_requested = true;
                    }
                }
                res = child.wait() => {
                    if res.is_ok() {
                        #[cfg(test)]
                        if let Some(c) = &notify_count {
                            c.fetch_add(1, Ordering::SeqCst);
                        }
                        if let Some(t) = tracker {
                            t.on_session_process_exited(session_id);
                        }
                    }
                    let _ = done_tx.send(true);
                    break;
                }
            }
        }
    });
}

fn make_exit_authority(
    session_id: u64,
    child: SessionChild,
    tracker: Option<CachedUseTracker>,
    #[cfg(test)] test_ctl: Option<TestChildCtl>,
    #[cfg(test)] notify_count: Option<Arc<AtomicU64>>,
) -> SessionExitHandle {
    let (force_tx, force_rx) = mpsc::unbounded_channel();
    let (done_tx, done_rx) = watch::channel(false);
    spawn_exit_authority(
        session_id,
        child,
        tracker,
        force_rx,
        done_tx,
        #[cfg(test)]
        notify_count,
    );
    SessionExitHandle {
        session_id,
        force_tx,
        done: done_rx,
        #[cfg(test)]
        test_ctl,
    }
}

struct Session {
    id: u64,
    alive: Arc<AtomicBool>,
    exit: SessionExitHandle,
    writer: SessionWriter,
    pending: Pending,
}

pub struct Engine {
    path: PathBuf,
    yt_dlp: Option<PathBuf>,
    yt_dlp_cache: Arc<YtDlpStreamCache>,
    playback_selection: StdMutex<PlaybackSelection>,
    app: AppEmitter,
    shared: Arc<Shared>,
    session: Mutex<Option<Session>>,
    next_id: AtomicU64,
    next_session_id: AtomicU64,
    shutting_down: AtomicBool,
    #[cfg(windows)]
    job: Option<Job>,
    /// Supplied by Player for future cached-playback lifecycle integration.
    cached_use: Option<CachedUseTracker>,
    #[cfg(test)]
    ensure_calls: Arc<AtomicU64>,
    #[cfg(test)]
    test_pinned_pre_send_error: StdMutex<Option<String>>,
}

type StreamResult = Result<Arc<ResolvedStream>, Failure>;

struct StreamResolution {
    stream: Arc<ResolvedStream>,
    disposition: PrefetchDisposition,
    lookup_us: u128,
}

#[derive(Clone)]
struct ExtractionFlight {
    mode: ExtractionMode,
    result: watch::Sender<Option<StreamResult>>,
}

impl ExtractionFlight {
    fn new(mode: ExtractionMode) -> Self {
        Self {
            mode,
            result: watch::channel(None).0,
        }
    }
}

#[cfg(test)]
type TestExtraction = Arc<dyn Fn(String, ExtractionMode) -> Result<String, String> + Send + Sync>;

/// Shares fresh media URLs and coalesces concurrent yt-dlp extractions by video.
struct YtDlpStreamCache {
    cache: StdMutex<HashMap<String, Arc<ResolvedStream>>>,
    ttl: Duration,
    in_flight: StdMutex<HashMap<String, ExtractionFlight>>,
    prefetch_sem: Arc<tokio::sync::Semaphore>,
    playback_sem: tokio::sync::Semaphore,
    #[cfg(target_os = "linux")]
    worker: Option<ytdlp_worker::Pool>,
    #[cfg(test)]
    test_extract: StdMutex<Option<TestExtraction>>,
}

impl YtDlpStreamCache {
    fn new(prefetch_permits: usize) -> Self {
        Self {
            cache: StdMutex::new(HashMap::new()),
            ttl: Duration::from_secs(600),
            in_flight: StdMutex::new(HashMap::new()),
            prefetch_sem: Arc::new(tokio::sync::Semaphore::new(prefetch_permits)),
            playback_sem: tokio::sync::Semaphore::new(1),
            #[cfg(target_os = "linux")]
            worker: None,
            #[cfg(test)]
            test_extract: StdMutex::new(None),
        }
    }

    #[cfg(target_os = "linux")]
    fn with_experimental_worker(mut self) -> Self {
        if std::env::var_os("NOCTANE_EXPERIMENTAL_YTDLP_WORKER").as_deref() == Some("1".as_ref()) {
            self.worker = Some(ytdlp_worker::Pool::new(
                self.prefetch_sem.available_permits(),
            ));
        }
        self
    }

    fn get(&self, video_id: &str) -> Option<Arc<ResolvedStream>> {
        let mut cache = self.cache.lock().unwrap();
        let stream = cache.get(video_id)?;
        if stream.is_fresh() {
            return Some(Arc::clone(stream));
        }
        cache.remove(video_id);
        log_stream_failure("cache", Failure::Expired, 0, None, None);
        None
    }

    fn invalidate(&self, video_id: &str, rejected: &Arc<ResolvedStream>) {
        let mut cache = self.cache.lock().unwrap();
        if cache
            .get(video_id)
            .is_some_and(|entry| Arc::ptr_eq(entry, rejected))
        {
            cache.remove(video_id);
        }
    }

    fn get_compatible(&self, video_id: &str, mode: ExtractionMode) -> Option<Arc<ResolvedStream>> {
        self.get(video_id)
            .filter(|stream| stream.extraction_mode.satisfies(mode))
    }

    #[cfg(test)]
    fn has_compatible_flight(&self, video_id: &str, mode: ExtractionMode) -> bool {
        self.in_flight
            .lock()
            .unwrap()
            .get(video_id)
            .is_some_and(|flight| flight.mode.satisfies(mode))
    }

    #[cfg(test)]
    fn set_test_extract(&self, f: Option<TestExtraction>) {
        *self.test_extract.lock().unwrap() = f;
    }

    async fn extract(
        &self,
        video_id: &str,
        yt_dlp_path: &std::path::Path,
        mode: ExtractionMode,
        retry: bool,
        background: bool,
    ) -> Result<ResolvedStream, Failure> {
        #[cfg(test)]
        {
            let hook = self.test_extract.lock().unwrap().clone();
            if let Some(f) = hook {
                let id = video_id.to_owned();
                let url = tokio::task::spawn_blocking(move || f(id, mode))
                    .await
                    .map_err(|_| Failure::Extraction)?
                    .map_err(|_| Failure::Extraction)?;
                return ResolvedStream::new(
                    ExtractedStream {
                        url,
                        http_headers: Default::default(),
                        available_at: None,
                    },
                    self.ttl,
                );
            }
        }

        if mode == ExtractionMode::Unchecked && !retry {
            let primary = self
                .extract_with_clients(video_id, yt_dlp_path, mode, true, background)
                .await;
            if matches!(
                primary,
                Ok(_) | Err(Failure::Executable | Failure::Replaced)
            ) {
                return primary;
            }
        }
        self.extract_with_clients(video_id, yt_dlp_path, mode, false, background)
            .await
    }

    async fn extract_with_clients(
        &self,
        video_id: &str,
        yt_dlp_path: &std::path::Path,
        mode: ExtractionMode,
        primary: bool,
        _background: bool,
    ) -> Result<ResolvedStream, Failure> {
        // Try direct VisionOS audio first. The combined fallback can still discover manifest-only audio.
        let (extractor_args, profile, timeout) = if primary {
            (
                "youtube:player_client=visionos;skip=hls,dash",
                "visionos_direct",
                YT_DLP_SOCKET_TIMEOUT.min(EXTRACTION_TIMEOUT),
            )
        } else {
            (
                "youtube:player_client=visionos,tv_samsung",
                "combined",
                EXTRACTION_TIMEOUT,
            )
        };
        let watch_url = format!("https://www.youtube.com/watch?v={video_id}");
        let socket_timeout = YT_DLP_SOCKET_TIMEOUT.as_secs().to_string();
        let mut args = vec![
            "--print",
            "%(.{url,http_headers,available_at})j",
            "--extractor-args",
            extractor_args,
            "--format=bestaudio",
            "--no-playlist",
            "--skip-download",
            "--no-warnings",
            "--socket-timeout",
            &socket_timeout,
            "--extractor-retries",
            "0",
        ];
        if mode == ExtractionMode::Checked {
            // Validate only after the CDN has rejected the original media URL.
            args.extend(["--check-formats", "--retries", "0"]);
        }
        args.extend(["--", &watch_url]);
        let started = Instant::now();
        let deadline = tokio::time::Instant::now() + timeout;
        #[cfg(target_os = "linux")]
        let mut backend = "cli";
        #[cfg(not(target_os = "linux"))]
        let backend = "cli";
        let result = async {
            #[cfg(target_os = "linux")]
            if let Some(worker) = self
                .worker
                .as_ref()
                .filter(|_| primary || mode == ExtractionMode::Checked)
            {
                match worker
                    .extract(
                        yt_dlp_path,
                        video_id,
                        &args,
                        _background,
                        !primary,
                        self.ttl,
                        deadline,
                    )
                    .await
                {
                    Ok(result) => {
                        backend = "worker";
                        return result;
                    }
                    Err(ytdlp_worker::Fault::Shutdown) => return Err(Failure::Replaced),
                    Err(ytdlp_worker::Fault::Prewarming) => backend = "cli_prewarming",
                    Err(ytdlp_worker::Fault::NotReady) => {}
                    Err(_) => backend = "cli_fallback",
                }
            }
            if tokio::time::Instant::now() >= deadline {
                return Err(Failure::Timeout);
            }
            let mut command = tokio::process::Command::new(yt_dlp_path);
            command.kill_on_drop(true).args(args);
            #[cfg(windows)]
            command.creation_flags(CREATE_NO_WINDOW);
            let output = tokio::time::timeout_at(deadline, command.output())
                .await
                .map_err(|_| Failure::Timeout)?
                .map_err(|_| Failure::Executable)?;
            if !output.status.success() {
                // stderr can contain signed URLs, cookies and tokens. Classify it in memory only.
                return Err(extractor_failure(&String::from_utf8_lossy(&output.stderr)));
            }
            let info = serde_json::from_slice::<ExtractedStream>(&output.stdout)
                .map_err(|_| Failure::InvalidUrl)?;
            ResolvedStream::new(info, self.ttl)
        }
        .await;
        perf_log(
            "yt-dlp extraction attempt",
            Some(&format!(
                "video_id={video_id} mode={mode:?} profile={profile} backend={backend} extract_ms={} failure={:?}",
                started.elapsed().as_millis(),
                result.as_ref().err()
            )),
            None,
        );
        result
    }

    fn finish_in_flight(&self, video_id: &str, flight: &ExtractionFlight, result: StreamResult) {
        let mut in_flight = self.in_flight.lock().unwrap();
        if in_flight
            .get(video_id)
            .is_some_and(|current| current.result.same_channel(&flight.result))
        {
            in_flight.remove(video_id);
        }
        flight.result.send_replace(Some(result));
    }

    fn remove_abandoned(
        &self,
        video_id: &str,
        flight: &ExtractionFlight,
        predecessor: Option<&ExtractionFlight>,
    ) -> bool {
        let mut in_flight = self.in_flight.lock().unwrap();
        if flight.result.receiver_count() != 0 {
            return false;
        }
        if in_flight
            .get(video_id)
            .is_some_and(|current| current.result.same_channel(&flight.result))
        {
            if let Some(previous) =
                predecessor.filter(|previous| previous.result.borrow().is_none())
            {
                in_flight.insert(video_id.to_owned(), previous.clone());
            } else {
                in_flight.remove(video_id);
            }
        }
        true
    }

    async fn run_leader(
        self: Arc<Self>,
        video_id: String,
        yt_dlp_path: PathBuf,
        prefetch_permit: Option<OwnedSemaphorePermit>,
        prefetch_correlation: Option<String>,
        flight: ExtractionFlight,
        predecessor: Option<(ExtractionFlight, watch::Receiver<Option<StreamResult>>)>,
    ) {
        struct LeaderGuard {
            cache: Arc<YtDlpStreamCache>,
            video_id: String,
            flight: ExtractionFlight,
            finished: bool,
        }
        impl LeaderGuard {
            fn finish(mut self, result: StreamResult) {
                self.cache
                    .finish_in_flight(&self.video_id, &self.flight, result);
                self.finished = true;
            }
        }
        impl Drop for LeaderGuard {
            fn drop(&mut self) {
                if !self.finished {
                    self.cache.finish_in_flight(
                        &self.video_id,
                        &self.flight,
                        Err(Failure::Extraction),
                    );
                }
            }
        }

        let guard = LeaderGuard {
            cache: Arc::clone(&self),
            video_id: video_id.clone(),
            flight,
            finished: false,
        };
        let mode = guard.flight.mode;
        if let Some((previous, mut result)) = predecessor {
            loop {
                tokio::select! {
                    biased;
                    _ = guard.flight.result.closed() => {
                        if self.remove_abandoned(&video_id, &guard.flight, Some(&previous)) {
                            return;
                        }
                    }
                    _ = result.wait_for(Option::is_some) => break,
                }
            }
        }

        if let Some(cached) = self.get_compatible(&video_id, mode) {
            if let Some(corr) = &prefetch_correlation {
                perf_log(
                    "prefetch completed",
                    Some(&format!("{corr} cache_hit=true")),
                    None,
                );
            }
            drop(prefetch_permit);
            guard.finish(Ok(cached));
            return;
        }

        let start = Instant::now();
        let background = prefetch_permit.is_some();
        let resolve = async {
            let _slot = if background {
                None
            } else {
                Some(
                    self.playback_sem
                        .acquire()
                        .await
                        .expect("playback semaphore is never closed"),
                )
            };
            let lane_wait_us = start.elapsed().as_micros();
            let mut result = self
                .extract(&video_id, &yt_dlp_path, mode, false, background)
                .await;
            if let Err(failure) = result {
                log_stream_failure("extract", failure, 1, None, None);
                if failure.transient() || failure == Failure::Expired {
                    result = self
                        .extract(&video_id, &yt_dlp_path, mode, true, background)
                        .await;
                    if let Err(failure) = result {
                        log_stream_failure("extract", failure, 2, None, None);
                    }
                }
            }
            (result, lane_wait_us)
        };
        tokio::pin!(resolve);
        let (result, lane_wait_us) = loop {
            tokio::select! {
                biased;
                _ = guard.flight.result.closed(), if !background => {
                    // A joiner can arrive after closed() wakes. Recheck under the flight lock.
                    if self.remove_abandoned(&video_id, &guard.flight, None) {
                        perf_log("yt-dlp extraction abandoned", Some(&format!("video_id={video_id} mode={mode:?}")), None);
                        return;
                    }
                }
                result = &mut resolve => break result,
            }
        };
        let result = result.map(|mut stream| {
            stream.extraction_mode = mode;
            Arc::new(stream)
        });
        if let Ok(stream) = &result {
            self.cache
                .lock()
                .unwrap()
                .insert(video_id.clone(), Arc::clone(stream));
        }
        let extract_event = if result.is_ok() {
            "yt-dlp extraction completed"
        } else {
            "yt-dlp extraction failed"
        };
        let checked = mode == ExtractionMode::Checked;
        perf_log(
            extract_event,
            Some(&format!(
                "video_id={video_id} checked={checked} lane_wait_us={lane_wait_us} resolve_ms={}",
                start.elapsed().as_millis()
            )),
            None,
        );

        if let Some(corr) = &prefetch_correlation {
            let event = if result.is_ok() {
                "prefetch completed"
            } else {
                "prefetch failed"
            };
            perf_log(event, Some(corr), None);
        }

        drop(prefetch_permit);
        guard.finish(result);
    }

    #[cfg(test)]
    async fn resolve_for_play(
        self: &Arc<Self>,
        video_id: &str,
        yt_dlp_path: PathBuf,
        mode: ExtractionMode,
    ) -> StreamResult {
        self.resolve_with_timing(video_id, yt_dlp_path, mode)
            .await
            .map(|resolved| resolved.stream)
    }

    /// Resolves through the cache, an existing flight, or a new playback-priority extraction.
    async fn resolve_with_timing(
        self: &Arc<Self>,
        video_id: &str,
        yt_dlp_path: PathBuf,
        mode: ExtractionMode,
    ) -> Result<StreamResolution, Failure> {
        let lookup = Instant::now();
        let cache_hit = |stream| StreamResolution {
            stream,
            disposition: PrefetchDisposition::Cached,
            lookup_us: lookup.elapsed().as_micros(),
        };
        if let Some(cached) = self.get_compatible(video_id, mode) {
            return Ok(cache_hit(cached));
        }

        let (mut rx, disposition) = {
            let mut inflight = self.in_flight.lock().unwrap();
            if let Some(cached) = self.get_compatible(video_id, mode) {
                return Ok(cache_hit(cached));
            }
            let existing = inflight.get(video_id);
            if let Some(flight) = existing.filter(|flight| flight.mode.satisfies(mode)) {
                (flight.result.subscribe(), PrefetchDisposition::InFlight)
            } else {
                // Reserve one checked successor. It waits for the unchecked extraction
                // to finish, and all other checked callers join the reservation.
                let predecessor =
                    existing.map(|flight| (flight.clone(), flight.result.subscribe()));
                let flight = ExtractionFlight::new(mode);
                let rx = flight.result.subscribe();
                inflight.insert(video_id.to_string(), flight.clone());
                let cache = Arc::clone(self);
                let vid = video_id.to_string();
                tokio::spawn(async move {
                    cache
                        .run_leader(vid, yt_dlp_path, None, None, flight, predecessor)
                        .await;
                });
                (rx, PrefetchDisposition::Started)
            }
        };
        let lookup_us = lookup.elapsed().as_micros();

        loop {
            if let Some(res) = rx.borrow().clone() {
                return res.and_then(|stream| {
                    if stream.is_fresh() {
                        Ok(StreamResolution {
                            stream,
                            disposition,
                            lookup_us,
                        })
                    } else {
                        Err(Failure::Expired)
                    }
                });
            }
            if rx.changed().await.is_err() {
                return Err(Failure::Extraction);
            }
        }
    }

    /// Attempts to start a bounded background prefetch extraction.
    /// Returns immediately; never queues behind prefetch capacity.
    fn try_start_prefetch(
        self: &Arc<Self>,
        video_id: &str,
        yt_dlp_path: PathBuf,
        correlation: String,
        reserve_for_intent: bool,
    ) -> PrefetchDisposition {
        if self.get(video_id).is_some() {
            return PrefetchDisposition::Cached;
        }

        let (flight, permit) = {
            let mut inflight = self.in_flight.lock().unwrap();
            if self.get(video_id).is_some() {
                return PrefetchDisposition::Cached;
            }
            if inflight.contains_key(video_id) {
                return PrefetchDisposition::InFlight;
            }
            // Serialize admission with the flight check so passive work cannot take the last slot.
            if reserve_for_intent && self.prefetch_sem.available_permits() <= 1 {
                return PrefetchDisposition::Busy;
            }
            let Ok(permit) = self.prefetch_sem.clone().try_acquire_owned() else {
                return PrefetchDisposition::Busy;
            };
            let flight = ExtractionFlight::new(ExtractionMode::Unchecked);
            inflight.insert(video_id.to_string(), flight.clone());
            (flight, permit)
        };

        perf_log("prefetch requested", Some(&correlation), None);
        perf_log(
            "prefetch semaphore acquired",
            Some(&format!("{correlation} wait_ms=0")),
            None,
        );

        let cache = Arc::clone(self);
        let vid = video_id.to_string();
        tokio::spawn(async move {
            cache
                .run_leader(
                    vid,
                    yt_dlp_path,
                    Some(permit),
                    Some(correlation),
                    flight,
                    None,
                )
                .await;
        });
        PrefetchDisposition::Started
    }
}

// -------------------------------------------------------------------- job object

/// Kills everything assigned to it when the last handle closes, i.e. when Noctane exits
/// for any reason (including being killed), so an orphaned mpv can't linger.
#[cfg(windows)]
struct Job(windows_sys::Win32::Foundation::HANDLE);

// The handle is only used to assign processes; the OS owns the object.
#[cfg(windows)]
unsafe impl Send for Job {}
#[cfg(windows)]
unsafe impl Sync for Job {}

#[cfg(windows)]
impl Job {
    fn new() -> Option<Job> {
        use std::mem::{size_of, zeroed};
        use windows_sys::Win32::System::JobObjects::*;
        unsafe {
            let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if job.is_null() {
                return None;
            }
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = zeroed();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let ok = SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                &info as *const _ as *const std::ffi::c_void,
                size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            );
            (ok != 0).then_some(Job(job))
        }
    }

    fn assign(&self, child: &tokio::process::Child) {
        if let Some(handle) = child.raw_handle() {
            unsafe {
                windows_sys::Win32::System::JobObjects::AssignProcessToJobObject(
                    self.0,
                    handle as _,
                );
            }
        }
    }
}

// ------------------------------------------------------------------------ engine

#[derive(Clone)]
enum AppEmitter {
    Real(AppHandle),
    #[cfg(test)]
    Disabled,
}

impl AppEmitter {
    fn emit_player(&self, event: &PlayerEvent, playback_request_id: Option<&str>) {
        match self {
            AppEmitter::Real(app) => {
                #[derive(Clone, Serialize)]
                #[serde(rename_all = "camelCase")]
                struct PlaybackEvent<'a> {
                    #[serde(flatten)]
                    event: &'a PlayerEvent,
                    playback_request_id: Option<&'a str>,
                }
                let _ = app.emit(
                    EVENT,
                    PlaybackEvent {
                        event,
                        playback_request_id,
                    },
                );
            }
            #[cfg(test)]
            AppEmitter::Disabled => {}
        }
    }

    fn real(&self) -> Option<AppHandle> {
        match self {
            AppEmitter::Real(app) => Some(app.clone()),
            #[cfg(test)]
            AppEmitter::Disabled => None,
        }
    }
}

fn emit(app: &AppEmitter, event: &PlayerEvent, playback_request_id: Option<&str>) {
    app.emit_player(event, playback_request_id);
}

impl Engine {
    pub fn new(app: AppHandle, path: PathBuf, cached_use: Option<CachedUseTracker>) -> Engine {
        #[cfg(windows)]
        let yt_dlp = path.parent().and_then(|p| {
            let yt_dlp_path = p.join("yt-dlp.exe");
            yt_dlp_path.is_file().then_some(yt_dlp_path)
        });
        #[cfg(target_os = "linux")]
        let yt_dlp = super::linux::find_executable("yt-dlp".as_ref());
        let yt_dlp_cache = YtDlpStreamCache::new(2);
        #[cfg(target_os = "linux")]
        let yt_dlp_cache = yt_dlp_cache.with_experimental_worker();
        let yt_dlp_cache = Arc::new(yt_dlp_cache);
        #[cfg(target_os = "linux")]
        if let Some(cli) = yt_dlp.clone().filter(|_| yt_dlp_cache.worker.is_some()) {
            let cache = Arc::clone(&yt_dlp_cache);
            tauri::async_runtime::spawn(async move {
                if let Some(worker) = &cache.worker {
                    worker.prewarm(&cli).await;
                }
            });
        }
        Engine {
            path,
            yt_dlp,
            yt_dlp_cache,
            playback_selection: StdMutex::default(),
            app: AppEmitter::Real(app),
            shared: Arc::new(Shared {
                generation: AtomicU64::new(0),
                active: StdMutex::new(ActivePlayback::default()),
                playback_changed: Notify::new(),
                props: StdMutex::new(Props {
                    idle_active: true,
                    ..Props::default()
                }),
                alive: AtomicBool::new(false),
                last_progress: StdMutex::new(None),
            }),
            session: Mutex::new(None),
            next_id: AtomicU64::new(1),
            next_session_id: AtomicU64::new(1),
            shutting_down: AtomicBool::new(false),
            #[cfg(windows)]
            job: Job::new(),
            cached_use,
            #[cfg(test)]
            ensure_calls: Arc::new(AtomicU64::new(0)),
            #[cfg(test)]
            test_pinned_pre_send_error: StdMutex::new(None),
        }
    }

    fn id(&self) -> u64 {
        self.next_id.fetch_add(1, Ordering::Relaxed)
    }

    fn next_session_id(&self) -> u64 {
        self.next_session_id.fetch_add(1, Ordering::Relaxed)
    }

    #[cfg(test)]
    fn ensure_call_count(&self) -> u64 {
        self.ensure_calls.load(Ordering::SeqCst)
    }

    #[cfg(test)]
    fn set_test_pinned_pre_send_error(&self, err: impl Into<String>) {
        *self.test_pinned_pre_send_error.lock().unwrap() = Some(err.into());
    }

    #[cfg(target_os = "linux")]
    pub(super) async fn check_ipc(&self) -> bool {
        match self.ensure_session_id().await {
            Ok(_) => true,
            Err(error) => {
                eprintln!("[noctane:player] Native mpv unavailable: {error}");
                false
            }
        }
    }

    /// Starts mpv and connects to its IPC endpoint unless a healthy session already exists.
    async fn ensure(&self, slot: &mut Option<Session>) -> Result<(), String> {
        #[cfg(test)]
        {
            self.ensure_calls.fetch_add(1, Ordering::SeqCst);
        }
        if self.shutting_down.load(Ordering::SeqCst) {
            return Err("the audio engine is shutting down".into());
        }
        if slot.as_ref().is_some_and(|s| {
            self.shared.alive.load(Ordering::SeqCst) && s.alive.load(Ordering::SeqCst)
        }) {
            return Ok(());
        }
        if let Some(old) = slot.take() {
            old.alive.store(false, Ordering::SeqCst);
            old.exit.request_force_kill();
            // Do not wait for process termination while holding the session mutex.
        }

        let ensure_start = Instant::now();
        let mpv_op_id = new_op_id();
        if let Some(logger) = crate::perf_logging::get() {
            logger.log(PerfEntry {
                op_id: mpv_op_id.clone(),
                elapsed_ms: ensure_start.elapsed().as_millis(),
                provider: None,
                event: "playback.mpv_init_started".to_string(),
                details: None,
            });
        }
        let mut command = tokio::process::Command::new(&self.path);
        // yt-dlp is bundled alongside mpv; make it discoverable via PATH so mpv's
        // ytdl hook can invoke it for YouTube/YouTube Music stream extraction.
        #[cfg(windows)]
        if let Some(ref yt_dlp) = self.yt_dlp {
            if let Some(dir) = yt_dlp.parent() {
                let path_var = std::env::var("PATH").unwrap_or_default();
                command.env(
                    "PATH",
                    format!("{}{}{}", dir.display(), std::path::MAIN_SEPARATOR, path_var),
                );
            }
        }
        command
            .args([
                "--idle=yes",
                "--no-video",
                "--no-terminal",
                "--force-window=no",
                "--no-config",
                "--load-scripts=no",
                "--ytdl=yes",
                "--ytdl-format=bestaudio",
                "--osc=no",
                "--input-default-bindings=no",
                "--audio-display=no",
                "--keep-open=no",
                "--cache=yes",
                "--cache-secs=5",
                "--demuxer-readahead-secs=0",
                "--network-timeout=20",
                "--tls-verify=yes",
                "--audio-client-name=Noctane",
                concat!("--user-agent=Noctane/", env!("CARGO_PKG_VERSION")),
            ])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .kill_on_drop(true);
        #[cfg(windows)]
        let (reader, writer, child, spawn_ms) = {
            let pipe = format!(r"\\.\pipe\noctane-mpv-{}-{}", std::process::id(), self.id());
            command
                .arg(format!("--input-ipc-server={pipe}"))
                .creation_flags(CREATE_NO_WINDOW);
            let spawn_start = Instant::now();
            let child = command
                .spawn()
                .map_err(|e| format!("couldn't start mpv: {e}"))?;
            let spawn_ms = spawn_start.elapsed().as_millis();
            if let Some(job) = &self.job {
                job.assign(&child);
            }
            let mut client = None;
            for _ in 0..CONNECT_ATTEMPTS {
                match ClientOptions::new().open(&pipe) {
                    Ok(c) => {
                        client = Some(c);
                        break;
                    }
                    Err(_) => tokio::time::sleep(Duration::from_millis(100)).await,
                }
            }
            let client =
                client.ok_or_else(|| "mpv didn't answer on its control pipe".to_string())?;
            let (reader, writer) = tokio::io::split(client);
            (reader, SessionWriter::Pipe(writer), child, spawn_ms)
        };
        #[cfg(target_os = "linux")]
        let (reader, writer, child, spawn_ms) = {
            let (client, child, spawn_ms) = super::linux::start_mpv(command)
                .await
                .map_err(|e| format!("couldn't start mpv: {e}"))?;
            let (reader, writer) = client.into_split();
            (reader, SessionWriter::Socket(writer), child, spawn_ms)
        };
        let connect_ms = ensure_start.elapsed().as_millis() - spawn_ms;

        let session_id = self.next_session_id();
        let session_alive = Arc::new(AtomicBool::new(true));
        let pending: Pending = Arc::default();
        self.shared.alive.store(true, Ordering::SeqCst);
        self.shared.clear_active_playback();
        *self.shared.props.lock().unwrap() = Props {
            idle_active: true,
            ..Props::default()
        };
        let exit = make_exit_authority(
            session_id,
            SessionChild::Real(child),
            self.cached_use.clone(),
            #[cfg(test)]
            None,
            #[cfg(test)]
            None,
        );
        tokio::spawn(read_loop(
            reader,
            self.shared.clone(),
            pending.clone(),
            session_alive.clone(),
            session_id,
            self.app.clone(),
            self.cached_use.clone(),
            #[cfg(target_os = "linux")]
            exit.clone(),
        ));
        let mut session = Session {
            id: session_id,
            alive: session_alive,
            exit,
            writer,
            pending,
        };
        let diagnostics = vec![json!("request_log_messages"), json!("warn")];
        let observations = OBSERVED.iter().enumerate().map(|(index, property)| {
            vec![json!("observe_property"), json!(index + 1), json!(property)]
        });
        for command in std::iter::once(diagnostics).chain(observations) {
            let line = command_line(self.id(), &command);
            if let Err(error) = session.writer.write_all(line.as_bytes()).await {
                session.alive.store(false, Ordering::SeqCst);
                self.shared.alive.store(false, Ordering::SeqCst);
                session.exit.request_force_kill();
                return Err(format!("mpv IPC: {error}"));
            }
        }
        *slot = Some(session);
        perf_log(
            "mpv ensure",
            Some(&format!(
                "total_ms={} spawn_ms={} connect_ms={}",
                ensure_start.elapsed().as_millis(),
                spawn_ms,
                connect_ms
            )),
            None,
        );
        if let Some(logger) = crate::perf_logging::get() {
            logger.log(PerfEntry {
                op_id: mpv_op_id,
                elapsed_ms: ensure_start.elapsed().as_millis(),
                provider: None,
                event: "playback.mpv_init_completed".to_string(),
                details: Some(format!("spawn_ms={} connect_ms={}", spawn_ms, connect_ms)),
            });
        }
        Ok(())
    }

    /// Sends one command and waits for mpv's answer.
    async fn request(&self, args: Vec<Value>) -> Result<Value, String> {
        let cmd_name = args
            .first()
            .and_then(|v| v.as_str())
            .unwrap_or("unknown")
            .to_string();
        let (id, pending_map, rx, write_ms) = {
            let mut guard = self.session.lock().await;
            self.ensure(&mut guard).await?;
            let session = guard.as_mut().expect("ensure created the session");
            let playback = PlaybackId {
                generation: self.shared.generation.load(Ordering::SeqCst),
                session_id: session.id,
            };
            let id = self.id();
            let (tx, rx) = oneshot::channel();
            session.pending.lock().unwrap().insert(
                id,
                PendingRequest {
                    tx,
                    playback,
                    is_load: false,
                },
            );
            let cmd_start = Instant::now();
            if let Err(e) = session
                .writer
                .write_all(command_line(id, &args).as_bytes())
                .await
            {
                let _ = session.pending.lock().unwrap().remove(&id);
                session.alive.store(false, Ordering::SeqCst);
                self.shared.alive.store(false, Ordering::SeqCst);
                self.shared.playback_changed.notify_waiters();
                #[cfg(target_os = "linux")]
                session.exit.request_force_kill();
                return Err(format!("mpv IPC: {e}"));
            }
            let write_ms = cmd_start.elapsed().as_millis();
            (id, session.pending.clone(), rx, write_ms)
        };
        let resp_start = Instant::now();
        if let Some(logger) = crate::perf_logging::get() {
            logger.log(PerfEntry {
                op_id: new_op_id(),
                elapsed_ms: 0,
                provider: None,
                event: format!("playback.mpv_command_started:{}", cmd_name),
                details: None,
            });
        }
        let outcome = match tokio::time::timeout(REPLY_TIMEOUT, rx).await {
            Ok(Ok((error, data))) if error == "success" => {
                let resp_ms = resp_start.elapsed().as_millis();
                if resp_ms > 500 {
                    perf_log(
                        "mpv request",
                        Some(&format!(
                            "cmd={cmd_name} write_ms={write_ms} resp_ms={resp_ms}"
                        )),
                        None,
                    );
                }
                if let Some(logger) = crate::perf_logging::get() {
                    logger.log(PerfEntry {
                        op_id: new_op_id(),
                        elapsed_ms: 0,
                        provider: None,
                        event: format!("playback.mpv_command_completed:{}", cmd_name),
                        details: Some(format!("write_ms={} resp_ms={}", write_ms, resp_ms)),
                    });
                }
                Ok(data)
            }
            Ok(Ok((error, _))) => Err(format!("mpv refused the command: {error}")),
            Ok(Err(_)) => Err("the audio engine stopped".into()),
            Err(_) => Err("the audio engine didn't answer in time".into()),
        };
        let _ = pending_map.lock().unwrap().remove(&id);
        outcome
    }

    /// Sends one command to the exact expected session and waits for mpv's answer.
    /// Never calls `ensure()` and never creates or switches sessions.
    async fn request_pinned(
        &self,
        expected_session_id: u64,
        args: Vec<Value>,
    ) -> Result<Value, String> {
        self.request_pinned_inner(expected_session_id, None, args)
            .await
    }

    /// Internal pinned request. Returns raw mpv/reply result or classified transport/validation error string.
    /// Callers needing cached-submission safety classification must use `classify_pinned_error`.
    async fn request_pinned_inner(
        &self,
        expected_session_id: u64,
        expected_generation: Option<u64>,
        args: Vec<Value>,
    ) -> Result<Value, String> {
        if self.shutting_down.load(Ordering::SeqCst) {
            return Err("the audio engine is shutting down".into());
        }
        let cmd_name = args
            .first()
            .and_then(|v| v.as_str())
            .unwrap_or("unknown")
            .to_string();
        let queued_at = Instant::now();
        let (id, pending_map, rx, write_time, queue_us, op_id) = {
            let mut guard = self.session.lock().await;
            let queue_us = queued_at.elapsed().as_micros();
            if self.shutting_down.load(Ordering::SeqCst) {
                return Err("the audio engine is shutting down".into());
            }
            let session = guard
                .as_mut()
                .ok_or_else(|| "the audio engine session is not available".to_string())?;
            if session.id != expected_session_id {
                return Err("the audio engine session was replaced".into());
            }
            if !session.alive.load(Ordering::SeqCst) {
                return Err("the audio engine session is no longer alive".into());
            }
            let generation = self.shared.generation.load(Ordering::SeqCst);
            if expected_generation.is_some_and(|expected| expected != generation) {
                return Err("a newer playback request replaced this one".into());
            }
            #[cfg(test)]
            if let Some(err) = self.test_pinned_pre_send_error.lock().unwrap().take() {
                return Err(format!("__test_pre_send__:{err}"));
            }
            let playback = PlaybackId {
                generation,
                session_id: session.id,
            };
            let id = self.id();
            let (tx, rx) = oneshot::channel();
            let is_load = cmd_name == "loadfile" && expected_generation.is_some();
            let op_id = if is_load {
                let active = self.shared.active.lock().unwrap();
                if active.id == playback {
                    active.playback_op_id.clone()
                } else {
                    None
                }
            } else {
                None
            };
            session.pending.lock().unwrap().insert(
                id,
                PendingRequest {
                    tx,
                    playback,
                    is_load,
                },
            );
            let cmd_start = Instant::now();
            let line = command_line(id, &args);
            let sent = if is_load {
                session
                    .writer
                    .write_loadfile(line.as_bytes(), &self.shared, playback)
                    .await
            } else {
                session
                    .writer
                    .write_all(line.as_bytes())
                    .await
                    .map(|()| true)
            };
            match sent {
                Ok(true) => {}
                Ok(false) => {
                    session.pending.lock().unwrap().remove(&id);
                    return Err("a newer playback request replaced this one".into());
                }
                Err(e) => {
                    session.pending.lock().unwrap().remove(&id);
                    session.alive.store(false, Ordering::SeqCst);
                    self.shared.alive.store(false, Ordering::SeqCst);
                    self.shared.playback_changed.notify_waiters();
                    #[cfg(target_os = "linux")]
                    session.exit.request_force_kill();
                    return Err(format!("mpv IPC: {e}"));
                }
            }
            (
                id,
                session.pending.clone(),
                rx,
                cmd_start.elapsed(),
                queue_us,
                op_id,
            )
        };
        let resp_start = Instant::now();
        if let Some(logger) = crate::perf_logging::get() {
            logger.log(PerfEntry {
                op_id: op_id.clone().unwrap_or_else(new_op_id),
                elapsed_ms: 0,
                provider: None,
                event: format!("playback.mpv_command_started:{}", cmd_name),
                details: Some(format!(
                    "request_id={id} queue_us={queue_us} write_us={}",
                    write_time.as_micros()
                )),
            });
        }
        let outcome = match tokio::time::timeout(REPLY_TIMEOUT, rx).await {
            Ok(Ok((error, data))) if error == "success" => {
                let reply_time = resp_start.elapsed();
                let resp_ms = reply_time.as_millis();
                let write_ms = write_time.as_millis();
                if resp_ms > 500 {
                    perf_log(
                        "mpv request",
                        Some(&format!(
                            "cmd={cmd_name} write_ms={write_ms} resp_ms={resp_ms}"
                        )),
                        None,
                    );
                }
                if let Some(logger) = crate::perf_logging::get() {
                    logger.log(PerfEntry {
                        op_id: op_id.unwrap_or_else(new_op_id),
                        elapsed_ms: 0,
                        provider: None,
                        event: format!("playback.mpv_command_completed:{}", cmd_name),
                        details: Some(format!(
                            "request_id={id} write_ms={write_ms} resp_ms={resp_ms} reply_us={}",
                            reply_time.as_micros()
                        )),
                    });
                }
                Ok(data)
            }
            Ok(Ok((error, _))) => Err(format!("mpv refused the command: {error}")),
            Ok(Err(_)) => Err("the audio engine stopped".into()),
            Err(_) => Err("the audio engine didn't answer in time".into()),
        };
        let _ = pending_map.lock().unwrap().remove(&id);
        outcome
    }

    /// Returns current live session id for pinned control/play routing (no ensure, no redirect).
    async fn current_live_session_id(&self) -> Option<u64> {
        let guard = self.session.lock().await;
        let s = guard.as_ref()?;
        if self.shutting_down.load(Ordering::SeqCst) {
            return None;
        }
        if !s.alive.load(Ordering::SeqCst) || !self.shared.alive.load(Ordering::SeqCst) {
            return None;
        }
        Some(s.id)
    }

    /// Ensure a session exists and return its id. May create/replace sessions only via ensure().
    async fn ensure_session_id(&self) -> Result<u64, String> {
        let mut guard = self.session.lock().await;
        self.ensure(&mut guard).await?;
        guard
            .as_ref()
            .map(|s| s.id)
            .ok_or_else(|| "the audio engine session is not available".to_string())
    }

    // ----------------------------------------------------------------- controls
    /// Replaces whatever is playing. Returns the generation that its events carry.
    ///
    /// The mpv session is kept alive between tracks (mpv runs with --idle=yes), so
    /// switching tracks only sends loadfile/replace instead of spawning a new process.
    ///
    /// For YouTube Music watch URLs, the stream is pre-resolved via yt-dlp before
    /// loadfile so mpv doesn't spawn yt-dlp internally (which adds 3-5 seconds).
    pub(super) fn reserve_playback(&self) -> u64 {
        self.shared.reserve_playback()
    }

    pub(super) fn register_playback_client(&self) -> u64 {
        let mut current = self.playback_selection.lock().unwrap();
        current.client_id += 1;
        current.sequence = 0;
        current.client_id
    }

    pub(super) fn reserve_selection(
        &self,
        selection: Option<PlaybackSelection>,
    ) -> Result<u64, Failure> {
        self.admit_selection(selection, || self.reserve_playback())
    }

    fn admit_selection<T>(
        &self,
        selection: Option<PlaybackSelection>,
        reserve: impl FnOnce() -> T,
    ) -> Result<T, Failure> {
        let Some(selection) = selection else {
            return Ok(reserve());
        };
        let mut current = self.playback_selection.lock().unwrap();
        if selection.client_id != current.client_id || selection.sequence <= current.sequence {
            return Err(Failure::Replaced);
        }
        // Keep the frontend order check and generation update atomic with respect to other selections.
        current.sequence = selection.sequence;
        Ok(reserve())
    }

    #[cfg(any(test, debug_assertions))]
    pub(super) async fn play(
        &self,
        target: Target,
        headers: &[(String, String)],
        volume: f64,
        playback_op_id: String,
        cached_blob_for_engine: Option<PathBuf>,
    ) -> Result<u64, String> {
        self.play_reserved(
            self.reserve_playback(),
            target,
            headers,
            volume,
            playback_op_id,
            cached_blob_for_engine,
        )
        .await
    }

    pub(super) async fn play_reserved(
        &self,
        generation: u64,
        target: Target,
        headers: &[(String, String)],
        volume: f64,
        playback_op_id: String,
        cached_blob_for_engine: Option<PathBuf>,
    ) -> Result<u64, String> {
        let start = Instant::now();
        if let Some(logger) = crate::perf_logging::get() {
            logger.log(PerfEntry {
                op_id: playback_op_id.clone(),
                elapsed_ms: start.elapsed().as_millis(),
                provider: None,
                event: "playback.play_started".to_string(),
                details: None,
            });
        }

        // Ensure target session exists (may start/replace mpv session; does not hold mutex across waits).
        if self.shared.generation.load(Ordering::SeqCst) != generation {
            return Err(Failure::Replaced.to_string());
        }
        let session_start = Instant::now();
        let session_id = self.ensure_session_id().await?;
        let session_us = session_start.elapsed().as_micros();

        let youtube_video = match &target {
            Target::Url(url) => url
                .strip_prefix("https://www.youtube.com/watch?v=")
                .and_then(|query| query.split('&').next()),
            Target::File(_) => None,
        };
        let activation_start = Instant::now();
        let (playback_id, prev_gen) = self
            .shared
            .begin_playback(
                generation,
                session_id,
                playback_op_id.clone(),
                youtube_video.is_some(),
            )
            .map_err(|failure| failure.to_string())?;
        let activation_us = activation_start.elapsed().as_micros();

        // Cached-use ownership lifecycle:
        // - Registration must succeed before cached playback submission and is associated with exact
        //   (generation, session_id). Cached blob never played unprotected.
        // - Engine owns registration before any request may reach mpv. Once a command may have reached
        //   mpv for this cached generation, do not release on ambiguous failure (write error, reply
        //   channel drop, timeout, uncertain state); retain protection fail-closed until definitive
        //   safe disposition or confirmed session process exit (P2 authority).
        // - Immediate safe release is permitted only for failures proving the request was definitely
        //   not submitted (pre-send validation/routing rejection) or for definitive non-ambiguous
        //   outcomes where the blob is known not in use for this generation.
        if let Some(blob) = cached_blob_for_engine.clone() {
            let tracker = self.cached_use.as_ref().ok_or_else(|| {
                "protected cached playback is unavailable (cached-use tracker missing)".to_string()
            })?;
            // Before submission: register fail-closed. On success, tracker holds protection for (gen,session).
            // For cached->cached replacement, tracker disposes previous active generation definitively.
            tracker
                .on_play_cache_hit(blob, generation, session_id)
                .map_err(|e| format!("{e}"))?;
        } else if let Some(tracker) = &self.cached_use {
            // Cached->uncached (or uncached->uncached, idempotent no-op) replacement: dispose previous exact generation.
            tracker.on_terminal_for_generation(prev_gen);
        }

        emit(
            &self.app,
            &PlayerEvent::State {
                status: Status::Loading,
                generation,
            },
            Some(&playback_op_id),
        );

        // Helper: classify cached submission failures for pinned commands to session_id.
        // Immediate safe release only when definitely not submitted or definitively rejected by mpv.
        // Ambiguous outcomes (write error, reply channel drop, timeout, uncertain) retain protection fail-closed.
        let not_submitted = |err: &str| {
            err.starts_with("__test_pre_send__:")
                || err.contains("the audio engine is shutting down")
                || err.contains("the audio engine session is not available")
                || err.contains("the audio engine session was replaced")
                || err.contains("the audio engine session is no longer alive")
                || err == "a newer playback request replaced this one"
                || err.starts_with("mpv refused the command:")
        };
        let fail_cached = |err: String, _file_never_submitted: bool| -> String {
            if let Some(t) = &self.cached_use {
                if cached_blob_for_engine.is_some() {
                    #[cfg(target_os = "linux")]
                    if _file_never_submitted {
                        t.confirm_file_released(generation);
                    }
                    if not_submitted(&err) {
                        t.on_terminal_for_generation(generation);
                    } else {
                        t.on_submission_ambiguous_for_generation(generation);
                    }
                }
            }
            err
        };

        // Phase 1: Set volume (pinned; no ensure/redirect)
        let volume_start = Instant::now();
        if let Err(e) = self
            .request_pinned_inner(
                session_id,
                Some(generation),
                vec![
                    json!("set_property"),
                    json!("volume"),
                    json!(mpv_volume(volume)),
                ],
            )
            .await
        {
            return Err(fail_cached(e, true));
        }
        let volume_ms = volume_start.elapsed().as_millis();

        let (yt_dlp_resolve_ms, loadfile_ms, pause_ms) = if let Some(video_id) = youtube_video {
            // Resolve and start through the same session/generation across recovery attempts.
            match self
                .play_youtube(playback_id, video_id, &target, &playback_op_id)
                .await
            {
                Ok(timing) => timing,
                Err(failure) => {
                    if failure != Failure::Replaced
                        && self.shared.active_playback_id() == playback_id
                    {
                        // Cancel a timed-out load or an older file left playing during extraction.
                        let _ = self
                            .request_pinned_inner(session_id, Some(generation), vec![json!("stop")])
                            .await;
                    }
                    let mut active = self.shared.active.lock().unwrap();
                    if active.id == playback_id {
                        *active = ActivePlayback::default();
                    }
                    return Err(failure.to_string());
                }
            }
        } else {
            let loadfile_start = Instant::now();
            if let Err(e) = self
                .request_pinned_inner(
                    session_id,
                    Some(generation),
                    loadfile_args(&target.as_arg(), headers, false),
                )
                .await
            {
                let file_never_submitted = not_submitted(&e);
                return Err(fail_cached(e, file_never_submitted));
            }
            let loadfile_ms = loadfile_start.elapsed().as_millis();
            let pause_start = Instant::now();
            if let Err(e) = self
                .request_pinned_inner(
                    session_id,
                    Some(generation),
                    vec![json!("set_property"), json!("pause"), json!(false)],
                )
                .await
            {
                return Err(fail_cached(e, false));
            }
            (0, loadfile_ms, pause_start.elapsed().as_millis())
        };

        let total_ms = start.elapsed().as_millis();

        perf_log(
            "play engine timing",
            Some(&format!(
                "engine_ms={total_ms} volume_ms={volume_ms} yt_dlp_resolve_ms={} loadfile_ms={loadfile_ms} pause_ms={pause_ms}",
                yt_dlp_resolve_ms
            )),
            Some(&playback_op_id),
        );

        if let Some(logger) = crate::perf_logging::get() {
            logger.log(PerfEntry {
                op_id: playback_op_id,
                elapsed_ms: total_ms,
                provider: None,
                event: "playback.play_completed".to_string(),
                details: Some(format!(
                    "session_us={session_us} activation_us={activation_us} volume_ms={volume_ms} yt_dlp_resolve_ms={yt_dlp_resolve_ms} loadfile_ms={loadfile_ms} pause_ms={pause_ms}"
                )),
            });
        }

        Ok(generation)
    }

    async fn play_youtube(
        &self,
        id: PlaybackId,
        video_id: &str,
        watch_target: &Target,
        op_id: &str,
    ) -> Result<(u128, u128, u128), Failure> {
        let mut stream = None;
        let mut resolve_ms = 0;
        let mut retried = false;
        let mut refreshed = false;
        let mut recovering_since = None;
        for attempt in 1..=3 {
            if self.shared.active_playback_id() != id {
                return Err(Failure::Replaced);
            }
            if stream.is_none() {
                if let Some(yt_dlp) = &self.yt_dlp {
                    let resolve_start = Instant::now();
                    let mode = if refreshed {
                        ExtractionMode::Checked
                    } else {
                        ExtractionMode::Unchecked
                    };
                    let resolve =
                        self.yt_dlp_cache
                            .resolve_with_timing(video_id, yt_dlp.clone(), mode);
                    let resolved = tokio::select! {
                        biased;
                        failure = self.wait_for_playback_change(id) => Err(failure),
                        result = resolve => result,
                    }
                    .inspect_err(|failure| {
                        log_stream_failure(
                            "resolve",
                            *failure,
                            attempt,
                            Some(id.generation),
                            Some(op_id),
                        )
                    })?;
                    let ms = resolve_start.elapsed().as_millis();
                    resolve_ms += ms;
                    let cache_hit = resolved.disposition == PrefetchDisposition::Cached;
                    let joined = resolved.disposition == PrefetchDisposition::InFlight;
                    let lookup_us = resolved.lookup_us;
                    let client = resolved.stream.client.unwrap_or("unknown");
                    let extraction_mode = resolved.stream.extraction_mode;
                    let available_at = resolved
                        .stream
                        .available_at
                        .and_then(|deadline| deadline.duration_since(std::time::UNIX_EPOCH).ok())
                        .map(|duration| duration.as_millis());
                    perf_log(
                        "play cache resolved",
                        Some(&format!("video_id={video_id} cache_hit={cache_hit} in_flight_join={joined} lookup_us={lookup_us} checked_recovery={refreshed} requested_mode={mode:?} extraction_mode={extraction_mode:?} resolve_ms={ms} client={client} available_at_ms={available_at:?}")),
                        Some(op_id),
                    );
                    stream = Some(resolved.stream);
                }
            }

            if let Some(deadline) = stream.as_ref().and_then(|stream| stream.ready_at) {
                if deadline > Instant::now() {
                    let wait_start = Instant::now();
                    self.wait_for_stream_readiness(id, deadline).await?;
                    perf_log(
                        "playback.stream_readiness",
                        Some(&format!(
                            "generation={} wait_ms={}",
                            id.generation,
                            wait_start.elapsed().as_millis()
                        )),
                        Some(op_id),
                    );
                }
            }

            let start = Instant::now();
            let result = match &stream {
                Some(stream) if stream.is_fresh() => {
                    self.start_stream(id, &stream.url, &stream.headers, true)
                        .await
                }
                Some(_) => Err(Failure::Expired),
                // On installations without an app-discovered executable, allow mpv's configured hook.
                None => {
                    self.start_stream(id, &watch_target.as_arg(), &[], false)
                        .await
                }
            };
            let failure = match result {
                Ok((load_ms, pause_ms, confirmed_at)) => {
                    perf_log(
                        "playback.mpv_stream_ready",
                        Some(&format!(
                            "generation={} attempt={attempt} media_start_ms={} recovery_ms={}",
                            id.generation,
                            confirmed_at.saturating_duration_since(start).as_millis(),
                            recovering_since.map_or(0, |since| confirmed_at
                                .saturating_duration_since(since)
                                .as_millis()),
                        )),
                        Some(op_id),
                    );
                    return Ok((resolve_ms, load_ms, pause_ms));
                }
                Err(failure) => failure,
            };
            log_stream_failure(
                "mpv_start",
                failure,
                attempt,
                Some(id.generation),
                Some(op_id),
            );

            let Some(rejected) = &stream else {
                return Err(failure);
            };
            recovering_since.get_or_insert_with(Instant::now);
            if !retried
                && !refreshed
                && rejected.is_fresh()
                && (failure == Failure::Http(403) || failure.transient())
            {
                // A fresh URL can get a one-off CDN 403. Retry it once before paying for extraction.
                retried = true;
                continue;
            }
            if matches!(failure, Failure::Http(403 | 404) | Failure::Expired) {
                self.yt_dlp_cache.invalidate(video_id, rejected);
                if !refreshed {
                    refreshed = true;
                    stream = None;
                    continue;
                }
            }
            return Err(failure);
        }
        unreachable!("one replay and one refresh exhaust the recovery budget");
    }

    async fn wait_for_playback_change(&self, id: PlaybackId) -> Failure {
        loop {
            let changed = self.shared.playback_changed.notified();
            if self.shared.generation.load(Ordering::SeqCst) != id.generation {
                return Failure::Replaced;
            }
            if self.shared.active_playback_id() != id || !self.shared.alive.load(Ordering::SeqCst) {
                return Failure::Ipc;
            }
            changed.await;
        }
    }

    async fn wait_for_stream_readiness(
        &self,
        id: PlaybackId,
        deadline: Instant,
    ) -> Result<(), Failure> {
        loop {
            let playback_changed = self.shared.playback_changed.notified();
            if self.shared.generation.load(Ordering::SeqCst) != id.generation {
                return Err(Failure::Replaced);
            }
            if self.shared.active_playback_id() != id
                || self.current_live_session_id().await != Some(id.session_id)
            {
                return Err(Failure::Ipc);
            }
            if Instant::now() >= deadline {
                return Ok(());
            }
            tokio::select! {
                _ = tokio::time::sleep_until(deadline.into()) => {},
                _ = playback_changed => {},
            }
        }
    }

    async fn start_stream(
        &self,
        id: PlaybackId,
        url: &str,
        headers: &[(String, String)],
        direct_stream: bool,
    ) -> Result<(u128, u128, Instant), Failure> {
        let (tx, mut rx) = watch::channel(None);
        {
            let mut active = self.shared.active.lock().unwrap();
            if active.id != id || self.shared.generation.load(Ordering::SeqCst) != id.generation {
                return Err(Failure::Replaced);
            }
            active.entry = None;
            active.starting_stream = true;
            active.startup = Some(tx);
        }
        let ipc_error = || {
            if self.shared.generation.load(Ordering::SeqCst) == id.generation {
                Failure::Ipc
            } else {
                Failure::Replaced
            }
        };
        let start = Instant::now();
        self.request_pinned_inner(
            id.session_id,
            Some(id.generation),
            loadfile_args(url, headers, direct_stream),
        )
        .await
        .map_err(|_| ipc_error())?;
        let load_ms = start.elapsed().as_millis();
        let start = Instant::now();
        self.request_pinned_inner(
            id.session_id,
            Some(id.generation),
            vec![json!("set_property"), json!("pause"), json!(false)],
        )
        .await
        .map_err(|_| ipc_error())?;
        let pause_ms = start.elapsed().as_millis();

        let outcome = tokio::select! {
            biased;
            failure = self.wait_for_playback_change(id) => Err(failure),
            result = tokio::time::timeout(STREAM_START_TIMEOUT, rx.wait_for(Option::is_some)) => match result {
                Ok(Ok(outcome)) => outcome.expect("matched a startup outcome"),
                Ok(Err(_)) => Err(ipc_error()),
                Err(_) => Err(Failure::Timeout),
            },
        };
        if self.shared.generation.load(Ordering::SeqCst) != id.generation {
            return Err(Failure::Replaced);
        }
        outcome.map(|confirmed_at| (load_ms, pause_ms, confirmed_at))
    }

    pub async fn pause(&self) -> Result<(), String> {
        let sid = self
            .current_live_session_id()
            .await
            .ok_or_else(|| "the audio engine session is not available".to_string())?;
        self.request_pinned(
            sid,
            vec![json!("set_property"), json!("pause"), json!(true)],
        )
        .await
        .map(|_| ())
    }

    pub async fn resume(&self) -> Result<(), String> {
        let sid = self
            .current_live_session_id()
            .await
            .ok_or_else(|| "the audio engine session is not available".to_string())?;
        self.request_pinned(
            sid,
            vec![json!("set_property"), json!("pause"), json!(false)],
        )
        .await
        .map(|_| ())
    }

    pub(super) async fn stop(&self, selection: Option<PlaybackSelection>) -> Result<(), String> {
        // Bump the generation so a late end-of-file from the old track is ignored.
        // Keep the mpv session alive (--idle=yes) so the next play() reuses it
        // instead of spawning a new process.
        let (stopped_generation, next_generation) = self
            .admit_selection(selection, || self.shared.stop_playback())
            .map_err(|failure| failure.to_string())?;
        // Dispose exact stopped generation (idempotent, no-op if uncached/unknown).
        if let Some(tracker) = &self.cached_use {
            if stopped_generation != 0 {
                tracker.on_terminal_for_generation(stopped_generation);
            }
        }
        if let Some(sid) = self.current_live_session_id().await {
            // Pinned to current live session: no ensure, no redirect to replacement session.
            let _ = self
                .request_pinned_inner(sid, Some(next_generation), vec![json!("stop")])
                .await;
        }
        Ok(())
    }

    /// Pre-resolves a YouTube Music stream URL via yt-dlp and caches it,
    /// so a future play() can use the direct URL instead of making mpv
    /// spawn yt-dlp internally.
    ///
    /// Background prefetch is bounded (separate budget) and never blocks the caller or queues
    /// indefinitely. If the URL is cached, already in-flight, or prefetch capacity is exhausted,
    /// no duplicate task is spawned. Extraction results are shared with playback via in-flight
    /// deduplication.
    pub async fn prefetch_yt_dlp(
        &self,
        video_id: &str,
        request_id: Option<String>,
        source: Option<String>,
    ) -> Result<PrefetchDisposition, String> {
        let request_id_log = request_id.as_deref().unwrap_or("-").to_string();
        let source_log = source.as_deref().unwrap_or("unknown").to_string();
        let correlation =
            format!("video_id={video_id} request_id={request_id_log} source={source_log}");

        // Already cached? Nothing to do.
        if self.yt_dlp_cache.get(video_id).is_some() {
            perf_log(
                "prefetch cache hit",
                Some(&format!("{correlation} cache_hit=true")),
                None,
            );
            return Ok(PrefetchDisposition::Cached);
        }

        let yt_dlp = match &self.yt_dlp {
            Some(p) => p.clone(),
            None => return Ok(PrefetchDisposition::Unavailable),
        };

        let reserve_for_intent = matches!(
            source.as_deref(),
            Some("visible_window" | "home_remaining" | "catalog_discovered")
        );
        let disposition = match self.yt_dlp_cache.try_start_prefetch(
            video_id,
            yt_dlp,
            correlation,
            reserve_for_intent,
        ) {
            PrefetchDisposition::Cached => {
                perf_log(
                    "prefetch cache hit",
                    Some(&format!(
                        "video_id={video_id} request_id={request_id_log} source={source_log} cache_hit=true"
                    )),
                    None,
                );
                PrefetchDisposition::Cached
            }
            PrefetchDisposition::InFlight => {
                perf_log(
                    "prefetch deduped in-flight",
                    Some(&format!(
                        "video_id={video_id} request_id={request_id_log} source={source_log}"
                    )),
                    None,
                );
                PrefetchDisposition::InFlight
            }
            PrefetchDisposition::Busy => {
                perf_log(
                    "prefetch skipped busy",
                    Some(&format!(
                        "video_id={video_id} request_id={request_id_log} source={source_log}"
                    )),
                    None,
                );
                PrefetchDisposition::Busy
            }
            PrefetchDisposition::Started => PrefetchDisposition::Started,
            PrefetchDisposition::Unavailable => PrefetchDisposition::Unavailable,
        };

        Ok(disposition)
    }

    pub async fn seek(&self, position_ms: u64) -> Result<(), String> {
        let sid = self
            .current_live_session_id()
            .await
            .ok_or_else(|| "the audio engine session is not available".to_string())?;
        self.request_pinned(
            sid,
            vec![
                json!("seek"),
                json!(seek_seconds(position_ms)),
                json!("absolute+exact"),
            ],
        )
        .await
        .map(|_| ())
    }

    pub async fn set_volume(&self, volume: f64) -> Result<(), String> {
        let sid = self
            .current_live_session_id()
            .await
            .ok_or_else(|| "the audio engine session is not available".to_string())?;
        self.request_pinned(
            sid,
            vec![
                json!("set_property"),
                json!("volume"),
                json!(mpv_volume(volume)),
            ],
        )
        .await
        .map(|_| ())
    }

    pub async fn set_muted(&self, muted: bool) -> Result<(), String> {
        let sid = self
            .current_live_session_id()
            .await
            .ok_or_else(|| "the audio engine session is not available".to_string())?;
        self.request_pinned(
            sid,
            vec![json!("set_property"), json!("mute"), json!(muted)],
        )
        .await
        .map(|_| ())
    }

    /// Ends the mpv process and waits for the exit authority to reap it.
    pub async fn shutdown(&self) {
        self.shutting_down.store(true, Ordering::SeqCst);
        // Prevent stale terminal/event handling from mutating post-shutdown state.
        self.shared.clear_active_playback();
        #[cfg(target_os = "linux")]
        if let Some(worker) = &self.yt_dlp_cache.worker {
            worker.shutdown().await;
        }
        let taken = {
            let mut slot = self.session.lock().await;
            slot.take()
        };
        if let Some(session) = taken {
            session.alive.store(false, Ordering::SeqCst);
            let mut writer = session.writer;
            let mut exit = session.exit;
            let line = command_line(self.id(), &[json!("quit")]);
            let _ = tokio::time::timeout(
                Duration::from_millis(200),
                writer.write_all(line.as_bytes()),
            )
            .await;
            if tokio::time::timeout(Duration::from_millis(800), exit.wait_finished())
                .await
                .is_err()
            {
                exit.request_force_kill();
                let _ =
                    tokio::time::timeout(Duration::from_millis(800), exit.wait_finished()).await;
            }
        }
        self.shared.alive.store(false, Ordering::SeqCst);
    }
}

// --------------------------------------------------------------------- event pump

async fn read_loop<R>(
    reader: R,
    shared: Arc<Shared>,
    pending: Pending,
    session_alive: Arc<AtomicBool>,
    session_id: u64,
    emitter: AppEmitter,
    cached_use: Option<CachedUseTracker>,
    #[cfg(target_os = "linux")] exit: SessionExitHandle,
) where
    R: AsyncRead + Unpin,
{
    let mut lines = BufReader::new(reader).lines();
    let mut entry_generations = HashMap::new();
    let mut current_entry = None;
    let mut diagnostic = None;
    while let Ok(Some(line)) = lines.next_line().await {
        if !session_alive.load(Ordering::SeqCst) {
            break;
        }
        match parse_line(&line) {
            Some(Incoming::Reply {
                request_id,
                error,
                data,
            }) => {
                // Session-local pending map + request-id correlation; fail closed if the
                // recorded playback/session identity is not valid for this session.
                if let Some(entry) = pending.lock().unwrap().remove(&request_id) {
                    if entry.playback.session_id == session_id {
                        if entry.is_load && error == "success" {
                            if let Some(id) = data.get("playlist_entry_id").and_then(Value::as_u64)
                            {
                                entry_generations.insert(id, entry.playback.generation);
                            }
                        }
                        let _ = entry.tx.send((error, data));
                    }
                }
            }
            Some(Incoming::Event(event)) => {
                let mut failure = None;
                match &event {
                    Event::StartFile { entry } => {
                        current_entry = *entry;
                        diagnostic = None;
                        let mut active = shared.active.lock().unwrap();
                        if active.id.session_id == session_id {
                            let owner = entry.and_then(|id| entry_generations.get(&id));
                            if owner == Some(&active.id.generation)
                                || (owner.is_none() && !active.starting_stream)
                            {
                                active.entry = *entry;
                            }
                        }
                        continue;
                    }
                    Event::LogMessage(message) => {
                        if current_entry.is_some() {
                            if let Some(problem) = Failure::from_diagnostic(message) {
                                if !matches!(diagnostic, Some(Failure::Http(_))) {
                                    diagnostic = Some(problem);
                                }
                            }
                        }
                    }
                    Event::PlaybackRestart => {
                        let mut active = shared.active.lock().unwrap();
                        if active.starting_stream
                            && active.id.session_id == session_id
                            && active.entry.is_some()
                            && active.entry == current_entry
                        {
                            active.starting_stream = false;
                            if let Some(tx) = active.startup.take() {
                                let _ = tx.send(Some(Ok(Instant::now())));
                            }
                            let ready = active.clone();
                            drop(active);
                            let mut props = shared.props.lock().unwrap();
                            if shared.active_playback_id() == ready.id {
                                emit_status(&mut props, &ready, &emitter);
                            }
                        }
                    }
                    Event::EndFile {
                        entry,
                        reason,
                        error,
                    } => {
                        if let Some(generation) = entry.and_then(|id| entry_generations.remove(&id))
                        {
                            #[cfg(target_os = "linux")]
                            if let Some(tracker) = &cached_use {
                                tracker.confirm_file_released(generation);
                            }
                            #[cfg(windows)]
                            let _ = generation;
                        }
                        if entry.is_some() && *entry == current_entry {
                            failure = diagnostic.take();
                            current_entry = None;
                        }
                        let mut active = shared.active.lock().unwrap();
                        if active.id.session_id == session_id
                            && entry.is_some()
                            && active.entry == *entry
                            && active.starting_stream
                        {
                            if matches!(reason.as_str(), "error" | "eof") {
                                let problem = failure
                                    .or_else(|| error.as_deref().and_then(Failure::from_diagnostic))
                                    .unwrap_or(Failure::Load);
                                if let Some(tx) = active.startup.take() {
                                    let _ = tx.send(Some(Err(problem)));
                                }
                            }
                            continue;
                        }
                    }
                    _ => {}
                }
                handle_event_inner(
                    event,
                    &shared,
                    &emitter,
                    cached_use.as_ref(),
                    session_id,
                    failure,
                );
            }
            None => {}
        }
    }
    // The pipe closed or session was retired: session-local cleanup only. Dropping pending
    // senders fails waiters closed; clear map so late bookkeeping cannot resurrect stale replies.
    #[cfg(target_os = "linux")]
    if session_alive.swap(false, Ordering::SeqCst) {
        exit.request_force_kill();
    }
    #[cfg(windows)]
    session_alive.store(false, Ordering::SeqCst);
    pending.lock().unwrap().clear();

    // User-visible/global state mutation is allowed only if this session still owns the active
    // playback identity. Do not stomp a replacement/newer session.
    let active = {
        let mut active = shared.active.lock().unwrap();
        if !shared.alive.load(Ordering::SeqCst) || active.id.session_id != session_id {
            return;
        }
        shared.alive.store(false, Ordering::SeqCst);
        let retired = std::mem::take(&mut *active);
        shared.playback_changed.notify_waiters();
        retired
    };
    let generation = active.id.generation;
    let was_active = !shared.props.lock().unwrap().idle_active;
    if active.starting_stream {
        log_stream_failure(
            "mpv_disconnect",
            Failure::Ipc,
            0,
            Some(generation),
            active.playback_op_id.as_deref(),
        );
        return;
    }
    if was_active {
        emit(
            &emitter,
            &PlayerEvent::Error {
                generation,
                message: "the audio engine stopped unexpectedly".into(),
            },
            active.playback_op_id.as_deref(),
        );
    }
    emit(
        &emitter,
        &PlayerEvent::State {
            status: Status::Idle,
            generation,
        },
        active.playback_op_id.as_deref(),
    );
}

#[cfg(test)]
async fn read_loop_no_emit<R>(
    reader: R,
    pending: Pending,
    session_alive: Arc<AtomicBool>,
    shared_alive: Arc<AtomicBool>,
) where
    R: AsyncRead + Unpin,
{
    let mut lines = BufReader::new(reader).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        if let Some(Incoming::Reply {
            request_id,
            error,
            data,
        }) = parse_line(&line)
        {
            if let Some(entry) = pending.lock().unwrap().remove(&request_id) {
                let _ = entry.tx.send((error, data));
            }
        }
    }
    session_alive.store(false, Ordering::SeqCst);
    shared_alive.store(false, Ordering::SeqCst);
    pending.lock().unwrap().clear();
}

fn loadfile_args(url: &str, headers: &[(String, String)], direct_stream: bool) -> Vec<Value> {
    let mut args = vec![json!("loadfile"), json!(url), json!("replace")];
    let mut options = serde_json::Map::new();
    if let Some(value) = header_value(headers) {
        options.insert("http-header-fields".into(), json!(value));
    }
    if direct_stream {
        // This URL is already resolved. Keep mpv's hook from launching its own extraction on error.
        options.insert("ytdl".into(), json!("no"));
    }
    if !options.is_empty() {
        args.extend([json!(-1), Value::Object(options)]);
    }
    args
}

fn number(v: &Value) -> Option<f64> {
    v.as_f64()
}

#[cfg(test)]
fn handle_event(
    event: Event,
    shared: &Shared,
    app: &AppEmitter,
    cached_use: Option<&CachedUseTracker>,
    session_id: u64,
) {
    handle_event_inner(event, shared, app, cached_use, session_id, None);
}

fn emit_status(props: &mut Props, active: &ActivePlayback, app: &AppEmitter) {
    let generation = active.id.generation;
    let status = derive_status(
        props.idle_active,
        props.pause,
        props.core_idle,
        props.buffering,
    );
    if props.status != Some((generation, status)) {
        props.status = Some((generation, status));
        emit(
            app,
            &PlayerEvent::State { status, generation },
            active.playback_op_id.as_deref(),
        );
        if status == Status::Playing {
            perf_log(
                "playback.mpv_playing",
                None,
                active.playback_op_id.as_deref(),
            );
        }
    }
}

fn handle_event_inner(
    event: Event,
    shared: &Shared,
    app: &AppEmitter,
    cached_use: Option<&CachedUseTracker>,
    session_id: u64,
    media_failure: Option<Failure>,
) {
    match event {
        Event::Property { name, data } => {
            let active = shared.snapshot_active();
            if active.id.session_id == 0
                || active.id.session_id != session_id
                || active.id.generation == 0
            {
                return;
            }
            let generation = active.id.generation;
            let mut props = shared.props.lock().unwrap();
            if shared.active_playback_id() != active.id {
                return;
            }
            let mut force_progress = false;
            match name.as_str() {
                "time-pos" => props.position = number(&data).unwrap_or(0.0).max(0.0),
                "duration" => {
                    props.duration = number(&data).unwrap_or(0.0).max(0.0);
                    force_progress = true;
                }
                "pause" => props.pause = data.as_bool().unwrap_or(false),
                "core-idle" => props.core_idle = data.as_bool().unwrap_or(false),
                "paused-for-cache" => props.buffering = data.as_bool().unwrap_or(false),
                "idle-active" => {
                    props.idle_active = data.as_bool().unwrap_or(true);
                    if props.idle_active {
                        props.position = 0.0;
                        props.duration = 0.0;
                        force_progress = true;
                    }
                }
                _ => return,
            }

            if active.starting_stream {
                return;
            }
            emit_status(&mut props, &active, app);

            let (position_ms, duration_ms) = (
                (props.position * 1000.0) as u64,
                (props.duration * 1000.0) as u64,
            );
            drop(props);
            if shared.active_playback_id() != active.id {
                return;
            }
            let mut last = shared.last_progress.lock().unwrap();
            let due = last.map_or(true, |t| t.elapsed() >= PROGRESS_EVERY);
            if name == "time-pos" || force_progress {
                if due || force_progress {
                    *last = Some(Instant::now());
                    emit(
                        app,
                        &PlayerEvent::Progress {
                            position_ms,
                            duration_ms,
                            generation,
                        },
                        active.playback_op_id.as_deref(),
                    );
                }
            }
        }
        Event::StartFile { entry } => {
            let mut active = shared.active.lock().unwrap();
            if active.id.session_id == 0
                || active.id.session_id != session_id
                || active.id.generation == 0
            {
                return;
            }
            active.entry = entry;
        }
        Event::EndFile {
            reason,
            entry,
            error,
        } => {
            // Only the exact active playback/session/entry may produce terminal mutation.
            let active = shared.snapshot_active();
            let (dispose_generation, should_emit) = {
                if active.id.session_id == 0
                    || active.id.session_id != session_id
                    || active.id.generation == 0
                {
                    return;
                }
                if entry.is_none() || active.entry != entry {
                    return;
                }
                match reason.as_str() {
                    "eof" | "error" => (active.id.generation, true),
                    _ => (0, false),
                }
            };
            if !should_emit {
                return;
            }
            if shared.active_playback_id().generation != dispose_generation
                || shared.active_playback_id().session_id != session_id
            {
                return;
            }
            match reason.as_str() {
                "eof" => {
                    if let Some(tracker) = cached_use {
                        tracker.on_terminal_for_generation(dispose_generation);
                    }
                    emit(
                        app,
                        &PlayerEvent::Ended {
                            generation: dispose_generation,
                        },
                        active.playback_op_id.as_deref(),
                    );
                }
                "error" => {
                    if let Some(tracker) = cached_use {
                        tracker.on_terminal_for_generation(dispose_generation);
                    }
                    let failure = media_failure
                        .or_else(|| error.as_deref().and_then(Failure::from_diagnostic));
                    log_stream_failure(
                        "mpv_playback",
                        failure.unwrap_or(Failure::Load),
                        0,
                        Some(dispose_generation),
                        active.playback_op_id.as_deref(),
                    );
                    emit(
                        app,
                        &PlayerEvent::Error {
                            generation: dispose_generation,
                            message: failure.map_or_else(
                                || describe_file_error(error.as_deref()),
                                |failure| failure.to_string(),
                            ),
                        },
                        active.playback_op_id.as_deref(),
                    );
                }
                _ => {}
            }
        }
        Event::PlaybackRestart | Event::LogMessage(_) | Event::Other(_) => {}
    }
}

#[cfg(all(test, target_os = "linux"))]
mod readiness_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::sync::Notify;

    #[tokio::test]
    async fn stale_selection_cannot_reserve_or_stop_after_a_newer_selection() {
        let engine = test_engine();
        let client_id = engine.register_playback_client();
        let order = |sequence| {
            Some(PlaybackSelection {
                client_id,
                sequence,
            })
        };
        let latest = engine.reserve_selection(order(2)).unwrap();

        assert_eq!(engine.reserve_selection(order(1)), Err(Failure::Replaced));
        assert_eq!(engine.reserve_selection(order(2)), Err(Failure::Replaced));
        assert_eq!(
            engine.stop(order(1)).await.unwrap_err(),
            Failure::Replaced.to_string()
        );
        assert_eq!(engine.shared.generation.load(Ordering::SeqCst), latest);

        engine.stop(order(3)).await.unwrap();
        assert_eq!(engine.reserve_selection(order(2)), Err(Failure::Replaced));
        let new_client_id = engine.register_playback_client();
        assert_eq!(engine.reserve_selection(order(4)), Err(Failure::Replaced));
        let generation = engine
            .reserve_selection(Some(PlaybackSelection {
                client_id: new_client_id,
                sequence: 1,
            }))
            .unwrap();
        assert_eq!(generation, latest + 2);
    }

    pub(super) fn test_engine() -> Engine {
        Engine {
            path: PathBuf::from("mpv"),
            yt_dlp: None,
            yt_dlp_cache: Arc::new(YtDlpStreamCache::new(2)),
            playback_selection: StdMutex::default(),
            app: AppEmitter::Disabled,
            shared: Arc::new(Shared {
                generation: AtomicU64::new(0),
                active: StdMutex::new(ActivePlayback::default()),
                playback_changed: Notify::new(),
                props: StdMutex::new(Props {
                    idle_active: true,
                    ..Props::default()
                }),
                alive: AtomicBool::new(false),
                last_progress: StdMutex::new(None),
            }),
            session: Mutex::new(None),
            next_id: AtomicU64::new(1),
            next_session_id: AtomicU64::new(1),
            shutting_down: AtomicBool::new(false),
            #[cfg(windows)]
            job: None,
            cached_use: None,
            #[cfg(test)]
            ensure_calls: Arc::new(AtomicU64::new(0)),
            #[cfg(test)]
            test_pinned_pre_send_error: StdMutex::new(None),
        }
    }

    fn test_session(
        id: u64,
        alive: bool,
    ) -> (Session, tokio::io::DuplexStream, Arc<AtomicBool>, Pending) {
        let (peer, engine_stream) = tokio::io::duplex(4096);
        let (engine_read, engine_write) = tokio::io::split(engine_stream);
        let alive_flag = Arc::new(AtomicBool::new(alive));
        let pending: Pending = Arc::default();
        let pending_for_loop = pending.clone();
        let session_id_for_loop = id;
        tokio::spawn(async move {
            let mut lines = BufReader::new(engine_read).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                if let Some(Incoming::Reply {
                    request_id,
                    error,
                    data,
                }) = parse_line(&line)
                {
                    if let Some(entry) = pending_for_loop.lock().unwrap().remove(&request_id) {
                        if entry.playback.session_id == session_id_for_loop {
                            let _ = entry.tx.send((error, data));
                        }
                    }
                }
            }
        });

        // Dummy exit authority for tests that don't exercise process-exit semantics.
        let (ctl, rx) = TestChildCtl::new_manual();
        ctl.complete_ok();
        ctl.release_wait();
        let exit = make_exit_authority(
            id,
            SessionChild::Test {
                rx,
                wait_calls: ctl.wait_calls.clone(),
                kill_calls: ctl.kill_calls.clone(),
                released: ctl.released.clone(),
                killed: ctl.killed.clone(),
                wait_entered: ctl.wait_entered.clone(),
            },
            None,
            Some(ctl),
            None,
        );
        let session = Session {
            id,
            alive: alive_flag.clone(),
            exit,
            writer: SessionWriter::Test(engine_write),
            pending: pending.clone(),
        };
        (session, peer, alive_flag, pending)
    }

    #[cfg(test)]
    fn test_session_with_exit(
        id: u64,
        alive: bool,
        ctl: TestChildCtl,
        rx: oneshot::Receiver<io::Result<()>>,
        tracker: Option<CachedUseTracker>,
        notify_count: Option<Arc<AtomicU64>>,
    ) -> (Session, tokio::io::DuplexStream, Arc<AtomicBool>, Pending) {
        let (peer, engine_stream) = tokio::io::duplex(4096);
        let (engine_read, engine_write) = tokio::io::split(engine_stream);
        let alive_flag = Arc::new(AtomicBool::new(alive));
        let pending: Pending = Arc::default();
        let pending_for_loop = pending.clone();
        let session_id_for_loop = id;
        tokio::spawn(async move {
            let mut lines = BufReader::new(engine_read).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                if let Some(Incoming::Reply {
                    request_id,
                    error,
                    data,
                }) = parse_line(&line)
                {
                    if let Some(entry) = pending_for_loop.lock().unwrap().remove(&request_id) {
                        if entry.playback.session_id == session_id_for_loop {
                            let _ = entry.tx.send((error, data));
                        }
                    }
                }
            }
        });

        let exit = make_exit_authority(
            id,
            SessionChild::Test {
                rx,
                wait_calls: ctl.wait_calls.clone(),
                kill_calls: ctl.kill_calls.clone(),
                released: ctl.released.clone(),
                killed: ctl.killed.clone(),
                wait_entered: ctl.wait_entered.clone(),
            },
            tracker,
            Some(ctl),
            notify_count,
        );
        let session = Session {
            id,
            alive: alive_flag.clone(),
            exit,
            writer: SessionWriter::Test(engine_write),
            pending: pending.clone(),
        };
        (session, peer, alive_flag, pending)
    }

    #[cfg(test)]
    fn temp_paths(label: &str) -> (crate::audio_cache::AudioCachePaths, std::path::PathBuf) {
        use std::sync::atomic::AtomicU64;
        static CTR: AtomicU64 = AtomicU64::new(0);
        let n = CTR.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!(
            "noctane-engine-p2-{}-{}-{}",
            label,
            std::process::id(),
            n
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let paths = crate::audio_cache::resolve_paths(&root);
        crate::audio_cache::create_dirs(&paths).unwrap();
        (paths, root)
    }

    #[cfg(test)]
    fn make_blob(paths: &crate::audio_cache::AudioCachePaths, id: &str) -> std::path::PathBuf {
        let p = paths.blobs.join("yt").join("ab").join(format!("{id}.bin"));
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, b"audio").unwrap();
        p
    }

    #[cfg(test)]
    async fn wait_tracker_untracked(tracker: &CachedUseTracker, generation: u64) {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
        loop {
            if tracker.holder_state(generation).is_none() {
                return;
            }
            if tokio::time::Instant::now() >= deadline {
                panic!("timeout waiting for tracker holder gen={generation} to be untracked");
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    #[tokio::test]
    async fn p2_confirmed_exit_notifies_tracker_exactly_once() {
        let (paths, root) = temp_paths("confirm-once");
        let reg = crate::audio_cache::ActiveUseRegistry::new();
        let tracker = CachedUseTracker::new_for_tests_fast_releasable(reg.clone(), paths.clone());
        let blob = make_blob(&paths, "once");
        tracker.on_play_cache_hit(blob.clone(), 101, 55).unwrap();
        assert!(tracker.holder_state(101).is_some());

        let (ctl, rx) = TestChildCtl::new_manual();
        let notify_count = Arc::new(AtomicU64::new(0));
        let mut exit = make_exit_authority(
            55,
            SessionChild::Test {
                rx,
                wait_calls: ctl.wait_calls.clone(),
                kill_calls: ctl.kill_calls.clone(),
                released: ctl.released.clone(),
                killed: ctl.killed.clone(),
                wait_entered: ctl.wait_entered.clone(),
            },
            Some(tracker.clone()),
            Some(ctl.clone()),
            Some(notify_count.clone()),
        );

        // Allow authority to observe confirmed wait result.
        ctl.complete_ok();
        ctl.release_wait();
        exit.wait_finished().await;

        assert_eq!(
            notify_count.load(Ordering::SeqCst),
            1,
            "confirmed exit must notify tracker exactly once"
        );
        wait_tracker_untracked(&tracker, 101).await;
        assert!(tracker.holder_state(101).is_none());
        tokio::task::yield_now().await;
        assert_eq!(
            notify_count.load(Ordering::SeqCst),
            1,
            "no duplicate notify after completion"
        );

        let _ = std::fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn p2_ipc_eof_alone_does_not_notify_tracker() {
        let (paths, root) = temp_paths("eof-no-notify");
        let reg = crate::audio_cache::ActiveUseRegistry::new();
        let tracker = CachedUseTracker::new_for_tests_fast_releasable(reg.clone(), paths.clone());
        let blob = make_blob(&paths, "eof");
        tracker.on_play_cache_hit(blob.clone(), 202, 77).unwrap();

        let (ctl, rx) = TestChildCtl::new_manual();
        let notify_count = Arc::new(AtomicU64::new(0));
        let _exit = make_exit_authority(
            77,
            SessionChild::Test {
                rx,
                wait_calls: ctl.wait_calls.clone(),
                kill_calls: ctl.kill_calls.clone(),
                released: ctl.released.clone(),
                killed: ctl.killed.clone(),
                wait_entered: ctl.wait_entered.clone(),
            },
            Some(tracker.clone()),
            Some(ctl.clone()),
            Some(notify_count.clone()),
        );

        let (peer, engine_stream) = tokio::io::duplex(256);
        let (engine_read, _engine_write) = tokio::io::split(engine_stream);
        let session_alive = Arc::new(AtomicBool::new(true));
        let shared_alive = Arc::new(AtomicBool::new(true));
        let pending: Pending = Arc::default();
        let handle = tokio::spawn(read_loop_no_emit(
            engine_read,
            pending,
            session_alive,
            shared_alive,
        ));
        drop(peer);
        handle.await.unwrap();

        assert_eq!(
            notify_count.load(Ordering::SeqCst),
            0,
            "IPC EOF/read-loop close must not notify tracker"
        );
        tokio::task::yield_now().await;
        let st = tracker
            .holder_state(202)
            .expect("holder must remain tracked without confirmed exit");
        assert!(st.registered);
        assert_eq!(st.session_id, 77);

        // Allow exit authority task to finish without producing a confirmed-exit notify.
        ctl.complete_err();
        ctl.release_wait();
        let _ = std::fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn p2_failed_or_unconfirmed_wait_does_not_notify_tracker() {
        let (paths, root) = temp_paths("wait-fail");
        let reg = crate::audio_cache::ActiveUseRegistry::new();
        let tracker = CachedUseTracker::new_for_tests_fast_releasable(reg.clone(), paths.clone());
        let blob = make_blob(&paths, "fail");
        tracker.on_play_cache_hit(blob.clone(), 303, 88).unwrap();

        let (ctl, rx) = TestChildCtl::new_manual();
        let notify_count = Arc::new(AtomicU64::new(0));
        let mut exit = make_exit_authority(
            88,
            SessionChild::Test {
                rx,
                wait_calls: ctl.wait_calls.clone(),
                kill_calls: ctl.kill_calls.clone(),
                released: ctl.released.clone(),
                killed: ctl.killed.clone(),
                wait_entered: ctl.wait_entered.clone(),
            },
            Some(tracker.clone()),
            Some(ctl.clone()),
            Some(notify_count.clone()),
        );

        ctl.complete_err();
        ctl.release_wait();
        exit.wait_finished().await;

        assert_eq!(
            notify_count.load(Ordering::SeqCst),
            0,
            "failed/unconfirmed wait must not notify tracker"
        );
        tokio::task::yield_now().await;
        let st = tracker
            .holder_state(303)
            .expect("holder must remain tracked after failed wait");
        assert!(st.registered);
        assert_eq!(st.session_id, 88);

        let _ = std::fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn p2_force_kill_routed_through_exit_authority() {
        let (ctl, rx) = TestChildCtl::new_manual();
        let exit = make_exit_authority(
            501,
            SessionChild::Test {
                rx,
                wait_calls: ctl.wait_calls.clone(),
                kill_calls: ctl.kill_calls.clone(),
                released: ctl.released.clone(),
                killed: ctl.killed.clone(),
                wait_entered: ctl.wait_entered.clone(),
            },
            None,
            Some(ctl.clone()),
            None,
        );

        exit.request_force_kill();
        ctl.wait_killed().await;
        assert_eq!(ctl.kill_calls(), 1);

        ctl.complete_ok();
        ctl.release_wait();
        let mut exit_done = exit;
        exit_done.wait_finished().await;
    }

    #[tokio::test]
    async fn p2_replacing_session_requests_retirement_without_waiting_while_holding_session_mutex()
    {
        let mut engine = test_engine();
        // ensure() will attempt to spawn/connect a real mpv process and fail in this test env;
        // use a guaranteed-missing executable so spawn fails fast. Retirement must still be
        // requested without awaiting old authority completion.
        engine.path = std::path::PathBuf::from(r"D:\__noctane_nonexistent_mpv_test__.exe");

        let (ctl, rx) = TestChildCtl::new_manual();
        // Block authority completion: child.wait() must remain gated after entry so if ensure
        // incorrectly awaited authority completion it could not return.
        let (session, _peer, old_alive, _pending) = test_session_with_exit(
            11,
            false, // unhealthy -> ensure takes old session and retires it
            ctl.clone(),
            rx,
            None,
            None,
        );
        let mut slot = engine.session.lock().await;
        *slot = Some(session);
        engine.shared.alive.store(true, Ordering::SeqCst);

        let err = engine.ensure(&mut slot).await.unwrap_err();
        assert!(err.contains("couldn't start mpv") || err.contains("mpv"));

        // ensure returned while old authority completion remained gated (not released/completed),
        // proving it did not wait for process termination/authority completion during retirement.
        assert!(
            !old_alive.load(Ordering::SeqCst),
            "old session must be marked dead"
        );
        assert!(
            slot.is_none(),
            "failed ensure must not install a replacement session"
        );

        // Retirement must request force-kill through the exit authority (deterministic signal).
        ctl.wait_killed().await;
        ctl.wait_entered().await;
        assert_eq!(
            ctl.kill_calls(),
            1,
            "retirement must request force-kill via exit authority"
        );
        assert_eq!(
            ctl.wait_calls(),
            1,
            "authority must have entered child.wait()"
        );

        // Now allow authority task to complete cleanly.
        ctl.complete_ok();
        ctl.release_wait();
    }

    #[tokio::test]
    async fn p2_old_session_exit_cannot_mutate_newer_active_session_tracker() {
        let (paths, root) = temp_paths("old-exit-newer");
        let reg = crate::audio_cache::ActiveUseRegistry::new();
        let tracker = CachedUseTracker::new_for_tests_fast_releasable(reg.clone(), paths.clone());
        let old_blob = make_blob(&paths, "old");
        let new_blob = make_blob(&paths, "new");
        tracker.on_play_cache_hit(old_blob, 401, 1).unwrap();
        tracker.on_play_cache_hit(new_blob, 402, 2).unwrap();
        // Replacement marked gen 401 pending/logically releasable for session 1; gen 402 is active for session 2.
        let st_new = tracker.holder_state(402).expect("newer holder must exist");
        assert!(st_new.registered);
        assert_eq!(st_new.session_id, 2);

        let (ctl, rx) = TestChildCtl::new_manual();
        let notify_count = Arc::new(AtomicU64::new(0));
        let mut old_exit = make_exit_authority(
            1,
            SessionChild::Test {
                rx,
                wait_calls: ctl.wait_calls.clone(),
                kill_calls: ctl.kill_calls.clone(),
                released: ctl.released.clone(),
                killed: ctl.killed.clone(),
                wait_entered: ctl.wait_entered.clone(),
            },
            Some(tracker.clone()),
            Some(ctl.clone()),
            Some(notify_count.clone()),
        );

        ctl.complete_ok();
        ctl.release_wait();
        old_exit.wait_finished().await;

        assert_eq!(
            notify_count.load(Ordering::SeqCst),
            1,
            "confirmed old exit must notify exactly once"
        );
        // Confirmed exit for session 1 must not mutate/release newer session 2 holder.
        // (Gen 401 may be released by replacement/session-exit flow; we only require session 2 intact.)
        let _ = tracker.holder_state(401);
        let st_new_after = tracker
            .holder_state(402)
            .expect("newer session holder must not be mutated by old exit");
        assert!(st_new_after.registered);
        assert_eq!(st_new_after.session_id, 2);

        let _ = std::fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn p2_shutdown_releases_session_mutex_before_awaiting_authority_completion() {
        let engine = Arc::new(test_engine());
        let (ctl, rx) = TestChildCtl::new_manual();
        let (session, mut peer, _alive, _pending) =
            test_session_with_exit(901, true, ctl.clone(), rx, None, None);
        {
            let mut slot = engine.session.lock().await;
            *slot = Some(session);
        }

        let engine_for_shutdown = Arc::clone(&engine);
        let shutdown = tokio::spawn(async move {
            engine_for_shutdown.shutdown().await;
        });

        // Authority is blocked in child.wait() (completion gated), so shutdown cannot finish
        // awaiting exit-authority completion yet. Wait for the graceful quit write to prove
        // shutdown progressed past session take/write, then require the session-slot mutex to be
        // available while shutdown is still awaiting authority completion.
        ctl.wait_entered().await;
        let quit_line = read_one_line(&mut peer).await;
        let quit: Value = serde_json::from_str(quit_line.trim()).unwrap();
        assert_eq!(quit["command"][0], "quit");

        let guard = match engine.session.try_lock() {
            Ok(g) => g,
            Err(_) => {
                // Avoid hanging under the broken behavior (mutex held across await).
                ctl.complete_ok();
                ctl.release_wait();
                let _ = shutdown.await;
                panic!("session-slot mutex must be available while shutdown awaits exit-authority completion");
            }
        };
        assert!(
            guard.is_none(),
            "shutdown must take session out before awaiting authority completion"
        );
        drop(guard);

        ctl.complete_ok();
        ctl.release_wait();
        shutdown.await.unwrap();
        assert!(engine.shutting_down.load(Ordering::SeqCst));
    }

    async fn read_one_line(stream: &mut tokio::io::DuplexStream) -> String {
        let mut buf = Vec::new();
        let mut byte = [0u8; 1];
        loop {
            let n = stream.read(&mut byte).await.unwrap();
            assert!(n > 0, "unexpected EOF");
            buf.push(byte[0]);
            if byte[0] == b'\n' {
                break;
            }
        }
        String::from_utf8(buf).unwrap()
    }

    async fn assert_loadfile_submission_order(unused_space: usize) {
        let engine = test_engine();
        let (mut session, mut peer, alive, pending) = test_session(7, true);
        let filler = vec![b' '; 4096 - unused_space];
        session.writer.write_all(&filler).await.unwrap();
        *engine.session.lock().await = Some(session);

        let (old, _) = engine
            .shared
            .begin_playback(engine.reserve_playback(), 7, "old".into(), true)
            .unwrap();
        let mut old_request = std::pin::pin!(engine.request_pinned_inner(
            7,
            Some(old.generation),
            vec![json!("loadfile"), json!("old")],
        ));
        // With no space the first write is pending. With eight bytes free, the same poll
        // writes the prefix of the frame and blocks on the remainder.
        assert!(futures_util::poll!(old_request.as_mut()).is_pending());
        assert_eq!(pending.lock().unwrap().len(), 1);

        let (new, _) = engine
            .shared
            .begin_playback(engine.reserve_playback(), 7, "new".into(), true)
            .unwrap();
        let mut new_request = std::pin::pin!(engine.request_pinned_inner(
            7,
            Some(new.generation),
            vec![json!("loadfile"), json!("new")],
        ));
        assert!(futures_util::poll!(new_request.as_mut()).is_pending());

        let committed = unused_space > 0;
        if !committed {
            let err = tokio::time::timeout(Duration::from_secs(2), old_request.as_mut())
                .await
                .expect("replacement should cancel the pending write before the peer reads")
                .unwrap_err();
            assert_eq!(err, "a newer playback request replaced this one");
            assert!(pending.lock().unwrap().is_empty());
        }

        let expected = if committed {
            &["old", "new"][..]
        } else {
            &["new"][..]
        };
        let peer_requests = async {
            let mut prefix = vec![0; filler.len()];
            peer.read_exact(&mut prefix).await.unwrap();
            assert_eq!(prefix, filler);
            for target in expected {
                let line = read_one_line(&mut peer).await;
                let request: Value = serde_json::from_str(&line).unwrap();
                assert_eq!(request["command"], json!(["loadfile", target]));
                let reply = json!({"request_id": request["request_id"], "error": "success"});
                peer.write_all(format!("{reply}\n").as_bytes())
                    .await
                    .unwrap();
            }
        };
        let finish_old = async {
            if committed {
                old_request.await.unwrap();
            }
        };
        let (_, new_reply, ()) = tokio::time::timeout(Duration::from_secs(2), async {
            tokio::join!(finish_old, new_request, peer_requests)
        })
        .await
        .expect("replacement should reach mpv after the canceled or committed loadfile");
        new_reply.unwrap();
        assert!(alive.load(Ordering::SeqCst));
        assert!(pending.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn loadfile_submission_cancels_replaced_request_before_first_byte() {
        assert_loadfile_submission_order(0).await;
    }

    #[tokio::test]
    async fn loadfile_submission_finishes_committed_frame_before_replacement() {
        assert_loadfile_submission_order(8).await;
    }

    #[tokio::test]
    async fn pinned_request_succeeds_on_expected_session() {
        let engine = test_engine();
        let (session, mut peer, _alive, _pending) = test_session(7, true);
        {
            let mut slot = engine.session.lock().await;
            *slot = Some(session);
        }

        let engine_ref = &engine;
        let req = async move {
            engine_ref
                .request_pinned(7, vec![json!("get_property"), json!("pause")])
                .await
        };
        let responder = async {
            let line = read_one_line(&mut peer).await;
            let v: Value = serde_json::from_str(line.trim()).unwrap();
            assert_eq!(v["command"][0], "get_property");
            assert_eq!(v["command"][1], "pause");
            let id = v["request_id"].as_u64().unwrap();
            let reply = format!(
                "{}\n",
                json!({"request_id": id, "error": "success", "data": false})
            );
            peer.write_all(reply.as_bytes()).await.unwrap();
        };
        let (res, _) = tokio::join!(req, responder);
        assert_eq!(res.unwrap(), json!(false));
        assert_eq!(engine.ensure_call_count(), 0);
    }

    #[tokio::test]
    async fn pinned_request_rejects_empty_slot_without_ensure() {
        let engine = test_engine();
        let err = engine
            .request_pinned(1, vec![json!("get_property"), json!("pause")])
            .await
            .unwrap_err();
        assert!(err.contains("not available"));
        assert_eq!(engine.ensure_call_count(), 0);
    }

    #[tokio::test]
    async fn pinned_request_rejects_replaced_session_without_writing_to_old_session() {
        let engine = test_engine();
        let (old_session, mut old_peer, _old_alive, _old_pending) = test_session(1, true);
        let (new_session, _new_peer, _new_alive, _new_pending) = test_session(2, true);
        {
            let mut slot = engine.session.lock().await;
            *slot = Some(new_session);
        }

        let err = engine
            .request_pinned(1, vec![json!("get_property"), json!("pause")])
            .await
            .unwrap_err();
        assert!(err.contains("replaced"));
        assert_eq!(engine.ensure_call_count(), 0);

        // No command should be observable on the old (not-installed) session's peer stream.
        let read = tokio::time::timeout(Duration::from_millis(50), async {
            let mut b = [0u8; 1];
            old_peer.read(&mut b).await
        })
        .await;
        assert!(read.is_err(), "expected no write to replaced/old session");
        drop(old_session);
    }

    #[tokio::test]
    async fn pinned_request_rejects_dead_expected_session() {
        let engine = test_engine();
        let (session, mut peer, _alive, _pending) = test_session(5, false);
        {
            let mut slot = engine.session.lock().await;
            *slot = Some(session);
        }

        let err = engine
            .request_pinned(5, vec![json!("get_property"), json!("pause")])
            .await
            .unwrap_err();
        assert!(err.contains("no longer alive"));
        assert_eq!(engine.ensure_call_count(), 0);

        let read = tokio::time::timeout(Duration::from_millis(50), async {
            let mut b = [0u8; 1];
            peer.read(&mut b).await
        })
        .await;
        assert!(read.is_err(), "expected no write to dead session");
    }

    #[tokio::test]
    async fn pinned_request_rejects_when_shutting_down() {
        let engine = test_engine();
        let (session, mut peer, _alive, _pending) = test_session(9, true);
        {
            let mut slot = engine.session.lock().await;
            *slot = Some(session);
        }
        engine.shutting_down.store(true, Ordering::SeqCst);

        let err = engine
            .request_pinned(9, vec![json!("get_property"), json!("pause")])
            .await
            .unwrap_err();
        assert!(err.contains("shutting down"));
        assert_eq!(engine.ensure_call_count(), 0);

        let read = tokio::time::timeout(Duration::from_millis(50), async {
            let mut b = [0u8; 1];
            peer.read(&mut b).await
        })
        .await;
        assert!(read.is_err(), "expected no write when shutting down");
    }

    async fn respond_ok_n(peer: &mut tokio::io::DuplexStream, n: usize) -> Vec<Value> {
        let mut cmds = Vec::new();
        for _ in 0..n {
            let line = read_one_line(peer).await;
            let v: Value = serde_json::from_str(line.trim()).unwrap();
            let id = v["request_id"].as_u64().unwrap();
            cmds.push(v);
            let reply = format!(
                "{}\n",
                json!({"request_id": id, "error": "success", "data": null})
            );
            peer.write_all(reply.as_bytes()).await.unwrap();
        }
        cmds
    }

    async fn respond_refuse_at(
        peer: &mut tokio::io::DuplexStream,
        refuse_index: usize,
        refuse_error: &str,
    ) -> Vec<Value> {
        let mut cmds = Vec::new();
        let mut idx = 0usize;
        loop {
            let line = read_one_line(peer).await;
            let v: Value = serde_json::from_str(line.trim()).unwrap();
            let id = v["request_id"].as_u64().unwrap();
            cmds.push(v.clone());
            if idx == refuse_index {
                let reply = format!(
                    "{}\n",
                    json!({"request_id": id, "error": refuse_error, "data": null})
                );
                peer.write_all(reply.as_bytes()).await.unwrap();
                break;
            } else {
                let reply = format!(
                    "{}\n",
                    json!({"request_id": id, "error": "success", "data": null})
                );
                peer.write_all(reply.as_bytes()).await.unwrap();
            }
            idx += 1;
        }
        cmds
    }

    #[tokio::test]
    async fn p3b_cached_play_registers_before_submission_and_succeeds_pinned() {
        let (paths, root) = temp_paths("p3b-cached-ok");
        let reg = crate::audio_cache::ActiveUseRegistry::new();
        let tracker = CachedUseTracker::new_for_tests_fast_releasable(reg.clone(), paths.clone());
        let blob = make_blob(&paths, "playok");
        let mut engine = test_engine();
        engine.cached_use = Some(tracker.clone());

        let (session, mut peer, _alive, _pending) = test_session(7, true);
        {
            let mut slot = engine.session.lock().await;
            *slot = Some(session);
        }
        engine.shared.alive.store(true, Ordering::SeqCst);
        let ensure_before = engine.ensure_call_count();

        let responder = respond_ok_n(&mut peer, 3);
        let play = engine.play(
            Target::File(blob.clone()),
            &[],
            1.0,
            "op-cached-ok".into(),
            Some(blob.clone()),
        );
        let (gen_res, cmds) = tokio::join!(play, responder);
        let generation = gen_res.expect("cached play must succeed");
        assert_eq!(generation, 1);
        assert_eq!(cmds.len(), 3);
        assert_eq!(cmds[0]["command"][0], "set_property");
        assert_eq!(cmds[0]["command"][1], "volume");
        assert_eq!(cmds[1]["command"][0], "loadfile");
        assert_eq!(cmds[1]["command"][1], blob.to_string_lossy().to_string());
        assert_eq!(cmds[2]["command"][0], "set_property");
        assert_eq!(cmds[2]["command"][1], "pause");

        let st = tracker
            .holder_state(1)
            .expect("holder must remain registered after successful submission");
        assert!(st.registered);
        assert_eq!(st.session_id, 7);
        assert!(!st.pending_release);
        assert!(!st.logically_releasable);
        assert!(reg.is_active_path(&paths, &blob));
        // ensure_session_id() invokes ensure() once; healthy session is reused (no spawn/redirect).
        assert_eq!(engine.ensure_call_count(), ensure_before + 1);

        let _ = std::fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn p3b_registration_failure_prevents_cached_playback_without_submission() {
        let (paths, root) = temp_paths("p3b-regfail");
        let reg = crate::audio_cache::ActiveUseRegistry::new();
        let tracker = CachedUseTracker::new_for_tests_fast_releasable(reg.clone(), paths.clone());
        // Managed blob path inside cache but missing file -> ActiveUseRegistry::register fails closed.
        let missing_blob = paths.blobs.join("yt").join("ab").join("missing.bin");
        std::fs::create_dir_all(missing_blob.parent().unwrap()).unwrap();
        let mut engine = test_engine();
        engine.cached_use = Some(tracker.clone());

        let (session, mut peer, _alive, _pending) = test_session(3, true);
        {
            let mut slot = engine.session.lock().await;
            *slot = Some(session);
        }
        engine.shared.alive.store(true, Ordering::SeqCst);

        let err = engine
            .play(
                Target::File(missing_blob.clone()),
                &[],
                1.0,
                "op-regfail".into(),
                Some(missing_blob.clone()),
            )
            .await
            .unwrap_err();
        assert!(
            err.contains("cached blob missing or invalid at registration")
                || err.contains("active-use")
                || err.contains("cache"),
            "unexpected error: {err}"
        );
        assert_eq!(tracker.registered_count(), 0);
        assert!(tracker.holder_state(1).is_none());
        assert!(!reg.is_active_path(&paths, &missing_blob));

        // No mpv commands must be sent on registration failure.
        let read = tokio::time::timeout(Duration::from_millis(80), async {
            let mut b = [0u8; 1];
            peer.read(&mut b).await
        })
        .await;
        assert!(
            read.is_err(),
            "registration failure must abort before any submission"
        );

        let _ = std::fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn p3b_cached_play_timeout_is_ambiguous_and_retains_protection_fail_closed() {
        let (paths, root) = temp_paths("p3b-timeout-ambig");
        let reg = crate::audio_cache::ActiveUseRegistry::new();
        let tracker = CachedUseTracker::new_for_tests_with_probe(
            reg.clone(),
            paths.clone(),
            Arc::new(|_, _| crate::audio_cache::ReleaseProbeResult::Releasable),
        );
        let blob = make_blob(&paths, "timeout");
        let mut engine = test_engine();
        engine.cached_use = Some(tracker.clone());

        let (session, mut peer, _alive, _pending) = test_session(9, true);
        {
            let mut slot = engine.session.lock().await;
            *slot = Some(session);
        }
        engine.shared.alive.store(true, Ordering::SeqCst);

        // Read first command but do not reply -> pinned request times out (ambiguous submission).
        let reader = tokio::spawn(async move {
            let line = read_one_line(&mut peer).await;
            let v: Value = serde_json::from_str(line.trim()).unwrap();
            v
        });
        let err = engine
            .play(
                Target::File(blob.clone()),
                &[],
                1.0,
                "op-timeout".into(),
                Some(blob.clone()),
            )
            .await
            .unwrap_err();
        assert!(
            err.contains("didn't answer in time"),
            "unexpected error: {err}"
        );
        let first_cmd = reader.await.unwrap();
        assert_eq!(first_cmd["command"][0], "set_property");
        assert_eq!(first_cmd["command"][1], "volume");

        // Ambiguous after possible submission: holder must remain protected and not be definitively releasable.
        tokio::task::yield_now().await;
        let st = tracker
            .holder_state(1)
            .expect("holder must remain tracked after ambiguous timeout");
        assert!(st.registered);
        assert!(st.pending_release);
        assert!(
            !st.logically_releasable,
            "timeout must not create definitive safe-release disposition"
        );
        assert!(
            reg.is_active_path(&paths, &blob),
            "blob must remain protected fail-closed"
        );

        // Confirmed session process exit (P2 authority path) provides definitive disposition and release.
        tracker.on_session_process_exited(9);
        wait_tracker_untracked(&tracker, 1).await;
        assert!(!reg.is_active_path(&paths, &blob));

        let _ = std::fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn p3b_cached_play_pre_send_rejection_releases_registration_immediately() {
        let (paths, root) = temp_paths("p3b-presend-release");
        let reg = crate::audio_cache::ActiveUseRegistry::new();
        let tracker = CachedUseTracker::new_for_tests_fast_releasable(reg.clone(), paths.clone());
        let blob = make_blob(&paths, "presend");
        let mut engine = test_engine();
        engine.cached_use = Some(tracker.clone());

        // Healthy installed session reused by ensure; deterministic pre-send rejection injected before write_all.
        let (session, mut peer, _alive, _pending) = test_session(5, true);
        {
            let mut slot = engine.session.lock().await;
            *slot = Some(session);
        }
        engine.shared.alive.store(true, Ordering::SeqCst);
        engine.set_test_pinned_pre_send_error("session rejected before submission");
        let ensure_before = engine.ensure_call_count();

        let err = engine
            .play(
                Target::File(blob.clone()),
                &[],
                1.0,
                "op-presend".into(),
                Some(blob.clone()),
            )
            .await
            .unwrap_err();
        assert!(err.contains("__test_pre_send__"), "unexpected error: {err}");
        assert_eq!(engine.ensure_call_count(), ensure_before + 1);

        wait_tracker_untracked(&tracker, 1).await;
        assert!(!reg.is_active_path(&paths, &blob));
        assert_eq!(tracker.registered_count(), 0);

        let read = tokio::time::timeout(Duration::from_millis(80), async {
            let mut b = [0u8; 1];
            peer.read(&mut b).await
        })
        .await;
        assert!(
            read.is_err(),
            "no command may be written for pre-send rejection"
        );

        let _ = std::fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn p3b_replacement_disposes_only_previous_cached_generation_and_uncached_replacement_clears_cached(
    ) {
        let (paths, root) = temp_paths("p3b-replace");
        let reg = crate::audio_cache::ActiveUseRegistry::new();
        let tracker = CachedUseTracker::new_for_tests_fast_releasable(reg.clone(), paths.clone());
        let blob1 = make_blob(&paths, "b1");
        let blob2 = make_blob(&paths, "b2");
        let mut engine = test_engine();
        engine.cached_use = Some(tracker.clone());

        let (session, mut peer, _alive, _pending) = test_session(11, true);
        {
            let mut slot = engine.session.lock().await;
            *slot = Some(session);
        }
        engine.shared.alive.store(true, Ordering::SeqCst);

        // Gen1 cached play succeeds.
        let responder1 = respond_ok_n(&mut peer, 3);
        let play1 = engine.play(
            Target::File(blob1.clone()),
            &[],
            1.0,
            "op1".into(),
            Some(blob1.clone()),
        );
        let (g1, _) = tokio::join!(play1, responder1);
        assert_eq!(g1.unwrap(), 1);
        assert!(reg.is_active_path(&paths, &blob1));

        // Gen2 cached replacement: tracker disposes gen1, keeps gen2 active.
        let responder2 = respond_ok_n(&mut peer, 3);
        let play2 = engine.play(
            Target::File(blob2.clone()),
            &[],
            1.0,
            "op2".into(),
            Some(blob2.clone()),
        );
        let (g2, _) = tokio::join!(play2, responder2);
        assert_eq!(g2.unwrap(), 2);
        wait_tracker_untracked(&tracker, 1).await;
        assert!(!reg.is_active_path(&paths, &blob1));
        assert!(tracker.holder_state(2).is_some());
        assert!(reg.is_active_path(&paths, &blob2));

        // Gen3 uncached replacement must dispose exact previous cached generation (gen2).
        let responder3 = respond_ok_n(&mut peer, 3);
        let uncached_target =
            Target::validate_file(&std::env::current_exe().unwrap().to_string_lossy()).unwrap();
        let play3 = engine.play(uncached_target, &[], 1.0, "op3".into(), None);
        let (g3, _) = tokio::join!(play3, responder3);
        assert_eq!(g3.unwrap(), 3);
        wait_tracker_untracked(&tracker, 2).await;
        assert!(!reg.is_active_path(&paths, &blob2));
        assert_eq!(tracker.registered_count(), 0);

        let _ = std::fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn p3b_stale_endfile_does_not_dispose_newer_cached_generation() {
        let (paths, root) = temp_paths("p3b-stale-end");
        let reg = crate::audio_cache::ActiveUseRegistry::new();
        let tracker = CachedUseTracker::new_for_tests_fast_releasable(reg.clone(), paths.clone());
        let blob = make_blob(&paths, "stale");
        tracker.on_play_cache_hit(blob.clone(), 10, 1).unwrap();

        let mut engine = test_engine();
        engine.cached_use = Some(tracker.clone());
        engine.shared.set_active_playback(
            PlaybackId {
                generation: 10,
                session_id: 1,
            },
            None,
        );
        engine.shared.alive.store(true, Ordering::SeqCst);
        engine.shared.active.lock().unwrap().entry = Some(20);

        let emitter = AppEmitter::Disabled;
        // Matching entry/generation/session end-file disposes exact current generation.
        handle_event(
            Event::EndFile {
                reason: "eof".into(),
                entry: Some(20),
                error: None,
            },
            &engine.shared,
            &emitter,
            engine.cached_use.as_ref(),
            1,
        );
        // Re-register another holder to test stale entry/session does not affect it.
        let blob2 = make_blob(&paths, "newer");
        tracker.on_play_cache_hit(blob2.clone(), 11, 2).unwrap();
        engine.shared.set_active_playback(
            PlaybackId {
                generation: 11,
                session_id: 2,
            },
            None,
        );
        engine.shared.active.lock().unwrap().entry = Some(21);

        // Stale end-file for old entry must be ignored and not dispose newer gen.
        handle_event(
            Event::EndFile {
                reason: "error".into(),
                entry: Some(20),
                error: Some("loading failed".into()),
            },
            &engine.shared,
            &emitter,
            engine.cached_use.as_ref(),
            1,
        );
        tokio::task::yield_now().await;
        let st = tracker
            .holder_state(11)
            .expect("newer generation holder must not be affected by stale end-file");
        assert!(st.registered);
        assert_eq!(st.session_id, 2);
        assert!(!st.pending_release);
        assert!(reg.is_active_path(&paths, &blob2));

        let _ = std::fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn p3b_stop_disposes_exact_stopped_cached_generation_and_is_pinned_no_redirect() {
        let (paths, root) = temp_paths("p3b-stop");
        let reg = crate::audio_cache::ActiveUseRegistry::new();
        let tracker = CachedUseTracker::new_for_tests_fast_releasable(reg.clone(), paths.clone());
        let blob = make_blob(&paths, "stop");
        tracker.on_play_cache_hit(blob.clone(), 1, 7).unwrap();

        let mut engine = test_engine();
        engine.cached_use = Some(tracker.clone());
        engine.shared.set_active_playback(
            PlaybackId {
                generation: 1,
                session_id: 7,
            },
            None,
        );
        // A newer command has been admitted, but its source is still being resolved.
        assert_eq!(engine.reserve_playback(), 2);
        engine.shared.alive.store(true, Ordering::SeqCst);

        let (session, mut peer, _alive, _pending) = test_session(7, true);
        {
            let mut slot = engine.session.lock().await;
            *slot = Some(session);
        }

        let responder = tokio::spawn(async move {
            let line = read_one_line(&mut peer).await;
            let v: Value = serde_json::from_str(line.trim()).unwrap();
            let id = v["request_id"].as_u64().unwrap();
            let reply = format!(
                "{}\n",
                json!({"request_id": id, "error": "success", "data": null})
            );
            peer.write_all(reply.as_bytes()).await.unwrap();
            v
        });
        engine.stop(None).await.unwrap();
        let cmd = responder.await.unwrap();
        assert_eq!(cmd["command"][0], "stop");
        assert_eq!(
            engine.shared.generation.load(Ordering::SeqCst),
            3,
            "stop must invalidate the reserved play and release the actual active generation"
        );
        wait_tracker_untracked(&tracker, 1).await;
        assert!(!reg.is_active_path(&paths, &blob));
        assert_eq!(
            engine.ensure_call_count(),
            0,
            "stop must not ensure/create/redirect session"
        );

        let _ = std::fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn p3b_cached_play_definitive_mpv_refusal_releases_registration() {
        let (paths, root) = temp_paths("p3b-refused");
        let reg = crate::audio_cache::ActiveUseRegistry::new();
        let tracker = CachedUseTracker::new_for_tests_fast_releasable(reg.clone(), paths.clone());
        let blob = make_blob(&paths, "refused");
        let mut engine = test_engine();
        engine.cached_use = Some(tracker.clone());

        let (session, mut peer, _alive, _pending) = test_session(12, true);
        {
            let mut slot = engine.session.lock().await;
            *slot = Some(session);
        }
        engine.shared.alive.store(true, Ordering::SeqCst);

        // Refuse loadfile (index 1) with definitive mpv protocol error reply.
        let responder = respond_refuse_at(&mut peer, 1, "invalid parameter");
        let play = engine.play(
            Target::File(blob.clone()),
            &[],
            1.0,
            "op-refused".into(),
            Some(blob.clone()),
        );
        let (res, cmds) = tokio::join!(play, responder);
        let err = res.unwrap_err();
        assert!(
            err.contains("mpv refused the command"),
            "unexpected error: {err}"
        );
        assert!(cmds.len() >= 2);

        wait_tracker_untracked(&tracker, 1).await;
        assert!(!reg.is_active_path(&paths, &blob));
        assert_eq!(tracker.registered_count(), 0);

        let _ = std::fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn p3b_controls_do_not_redirect_to_replacement_session() {
        let engine = test_engine();
        let (old_session, mut old_peer, _old_alive, _old_pending) = test_session(1, true);
        {
            let mut slot = engine.session.lock().await;
            *slot = Some(old_session);
        }
        engine.shared.alive.store(true, Ordering::SeqCst);

        // Replace installed session with another live session id.
        let (new_session, mut new_peer, _new_alive, _new_pending) = test_session(2, true);
        {
            let mut slot = engine.session.lock().await;
            *slot = Some(new_session);
        }

        // Pause is pinned to current live session snapshot at call time (id 2); if we instead simulate
        // stale pinned target by directly requesting old id, it must reject without redirect/write.
        let err = engine
            .request_pinned(1, vec![json!("set_property"), json!("pause"), json!(true)])
            .await
            .unwrap_err();
        assert!(err.contains("replaced"), "unexpected error: {err}");

        let old_read = tokio::time::timeout(Duration::from_millis(80), async {
            let mut b = [0u8; 1];
            old_peer.read(&mut b).await
        })
        .await;
        assert!(
            old_read.is_err(),
            "stale pinned request must not write to replaced session"
        );
        let new_read = tokio::time::timeout(Duration::from_millis(80), async {
            let mut b = [0u8; 1];
            new_peer.read(&mut b).await
        })
        .await;
        assert!(
            new_read.is_err(),
            "stale pinned request must not be redirected to replacement session"
        );
    }

    #[cfg(test)]
    fn test_yt_dlp_cache(prefetch_permits: usize) -> Arc<YtDlpStreamCache> {
        Arc::new(YtDlpStreamCache::new(prefetch_permits))
    }

    #[cfg(test)]
    async fn wait_in_flight_cleared(cache: &YtDlpStreamCache, video_id: &str) {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
        loop {
            if cache.in_flight.lock().unwrap().get(video_id).is_none() {
                return;
            }
            if tokio::time::Instant::now() >= deadline {
                panic!("timeout waiting for in-flight entry to clear for {video_id}");
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    #[cfg(test)]
    async fn wait_cache_value(cache: &YtDlpStreamCache, video_id: &str) {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
        loop {
            if cache.get(video_id).is_some() {
                return;
            }
            if tokio::time::Instant::now() >= deadline {
                panic!("timeout waiting for cached url for {video_id}");
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    #[cfg(test)]
    fn wait_gate_blocking(release_flag: &AtomicBool) {
        while !release_flag.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[tokio::test]
    async fn yt_dlp_expired_url_is_refreshed_and_reused() {
        let cache = test_yt_dlp_cache(2);
        let extractions = Arc::new(AtomicU64::new(0));
        let calls = extractions.clone();
        cache.set_test_extract(Some(Arc::new(move |_, _| {
            calls.fetch_add(1, Ordering::SeqCst);
            Ok("https://example.test/fresh".into())
        })));
        let old = ResolvedStream::new(
            ExtractedStream {
                url: "https://example.test/old".into(),
                http_headers: Default::default(),
                available_at: None,
            },
            cache.ttl,
        )
        .unwrap();
        let mut old = old;
        old.expire_for_test();
        cache
            .cache
            .lock()
            .unwrap()
            .insert("expired".into(), Arc::new(old));

        for _ in 0..2 {
            let url = cache
                .resolve_for_play(
                    "expired",
                    PathBuf::from("yt-dlp"),
                    ExtractionMode::Unchecked,
                )
                .await
                .unwrap();
            assert_eq!(url.url, "https://example.test/fresh");
        }
        assert_eq!(extractions.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn yt_dlp_late_rejection_does_not_evict_a_renewed_stream() {
        let cache = test_yt_dlp_cache(2);
        let stream = || {
            Arc::new(
                ResolvedStream::new(
                    ExtractedStream {
                        url: "https://example.test/stream".into(),
                        http_headers: Default::default(),
                        available_at: None,
                    },
                    cache.ttl,
                )
                .unwrap(),
            )
        };
        let rejected = stream();
        let renewed = stream();
        cache
            .cache
            .lock()
            .unwrap()
            .insert("video".into(), renewed.clone());
        cache.invalidate("video", &rejected);
        assert!(Arc::ptr_eq(&cache.get("video").unwrap(), &renewed));
        cache.invalidate("video", &renewed);
        assert!(cache.get("video").is_none());
    }

    #[test]
    fn playing_status_is_observed_again_for_the_new_generation() {
        let engine = test_engine();
        let mut props = engine.shared.props.lock().unwrap();
        props.idle_active = false;
        props.status = Some((1, Status::Playing));
        drop(props);
        engine.shared.set_active_playback(
            PlaybackId {
                generation: 2,
                session_id: 1,
            },
            None,
        );

        handle_event(
            Event::Property {
                name: "time-pos".into(),
                data: json!(0.5),
            },
            &engine.shared,
            &engine.app,
            None,
            1,
        );

        assert_eq!(
            engine.shared.props.lock().unwrap().status,
            Some((2, Status::Playing))
        );
    }

    #[tokio::test]
    async fn yt_dlp_dedup_same_video_executes_single_extraction() {
        let cache = test_yt_dlp_cache(2);
        let calls = Arc::new(AtomicU64::new(0));
        let started = Arc::new(Notify::new());
        let release = Arc::new(AtomicBool::new(false));
        let calls_f = calls.clone();
        let started_f = started.clone();
        let release_f = release.clone();
        cache.set_test_extract(Some(Arc::new(move |_, _| {
            calls_f.fetch_add(1, Ordering::SeqCst);
            started_f.notify_one();
            wait_gate_blocking(&release_f);
            Ok("https://example.test/stream".to_string())
        })));

        let c1 = cache.clone();
        let c2 = cache.clone();
        let h1 = tokio::spawn(async move {
            c1.resolve_for_play("v1", PathBuf::from("yt-dlp"), ExtractionMode::Unchecked)
                .await
        });
        started.notified().await;
        let h2 = tokio::spawn(async move {
            c2.resolve_for_play("v1", PathBuf::from("yt-dlp"), ExtractionMode::Unchecked)
                .await
        });
        tokio::time::sleep(Duration::from_millis(30)).await;
        assert_eq!(
            calls.load(Ordering::SeqCst),
            1,
            "second caller must join in-flight extraction"
        );
        release.store(true, Ordering::SeqCst);
        let r1 = h1.await.unwrap().unwrap();
        let r2 = h2.await.unwrap().unwrap();
        assert_eq!(r1.url, "https://example.test/stream");
        assert_eq!(r2.url, "https://example.test/stream");
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(
            cache.get("v1").as_ref().map(|stream| stream.url.as_str()),
            Some("https://example.test/stream")
        );
        wait_in_flight_cleared(&cache, "v1").await;
    }

    fn controlled_extractions(
        cache: &YtDlpStreamCache,
    ) -> mpsc::UnboundedReceiver<(ExtractionMode, oneshot::Sender<()>)> {
        let (started, calls) = mpsc::unbounded_channel();
        cache.set_test_extract(Some(Arc::new(move |_, mode| {
            let (release, proceed) = oneshot::channel();
            started
                .send((mode, release))
                .map_err(|_| "test ended".to_string())?;
            proceed
                .blocking_recv()
                .map_err(|_| "test ended".to_string())?;
            Ok(format!("https://example.test/{mode:?}"))
        })));
        calls
    }

    #[tokio::test]
    async fn yt_dlp_checked_recovery_reserves_one_successor_to_unchecked_prefetch() {
        use ExtractionMode::{Checked, Unchecked};
        let cache = Arc::new(YtDlpStreamCache::new(1));
        let path = PathBuf::from("yt-dlp");
        let mut calls = controlled_extractions(&cache);

        assert_eq!(
            cache.try_start_prefetch("video", path.clone(), "fixture".into(), false),
            PrefetchDisposition::Started
        );
        let (mode, release_prefetch) = tokio::time::timeout(Duration::from_secs(2), calls.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(mode, Unchecked);
        let mut ordinary = std::pin::pin!(cache.resolve_for_play("video", path.clone(), Unchecked));
        assert!(futures_util::poll!(ordinary.as_mut()).is_pending());
        let mut recovery = std::pin::pin!(cache.resolve_for_play("video", path.clone(), Checked));
        assert!(futures_util::poll!(recovery.as_mut()).is_pending());
        let mut other_recovery =
            std::pin::pin!(cache.resolve_for_play("video", path.clone(), Checked));
        assert!(futures_util::poll!(other_recovery.as_mut()).is_pending());
        assert!(cache.has_compatible_flight("video", Checked));

        release_prefetch.send(()).unwrap();
        let (mode, release_checked) = tokio::time::timeout(Duration::from_secs(2), calls.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(mode, Checked);
        assert_eq!(ordinary.await.unwrap().extraction_mode, Unchecked);
        assert_eq!(cache.get("video").unwrap().extraction_mode, Unchecked);
        assert_eq!(cache.prefetch_sem.available_permits(), 1);
        assert!(futures_util::poll!(recovery.as_mut()).is_pending());

        release_checked.send(()).unwrap();
        let (resolved, duplicate) = tokio::time::timeout(Duration::from_secs(2), async {
            tokio::join!(recovery, other_recovery)
        })
        .await
        .unwrap();
        let resolved = resolved.unwrap();
        assert_eq!(resolved.extraction_mode, Checked);
        assert!(Arc::ptr_eq(&resolved, &duplicate.unwrap()));
        assert!(Arc::ptr_eq(&resolved, &cache.get("video").unwrap()));
        assert!(calls.try_recv().is_err());
    }

    #[tokio::test]
    async fn yt_dlp_abandoned_checked_successor_releases_the_foreground_lane() {
        use ExtractionMode::{Checked, Unchecked};
        let cache = Arc::new(YtDlpStreamCache::new(1));
        let path = PathBuf::from("yt-dlp");
        let mut calls = controlled_extractions(&cache);

        let mut ordinary = Box::pin(cache.resolve_for_play("old", path.clone(), Unchecked));
        assert!(futures_util::poll!(ordinary.as_mut()).is_pending());
        let (mode, release_old) = tokio::time::timeout(Duration::from_secs(2), calls.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(mode, Unchecked);
        let mut checked = Box::pin(cache.resolve_for_play("old", path.clone(), Checked));
        assert!(futures_util::poll!(checked.as_mut()).is_pending());
        drop(ordinary);
        drop(checked);

        let mut latest = Box::pin(cache.resolve_for_play("latest", path, Unchecked));
        assert!(futures_util::poll!(latest.as_mut()).is_pending());
        let (mode, release_latest) = tokio::time::timeout(Duration::from_secs(2), calls.recv())
            .await
            .expect("abandoned predecessor still holds the foreground permit")
            .unwrap();
        assert_eq!(mode, Unchecked);
        assert!(!cache.in_flight.lock().unwrap().contains_key("old"));
        release_latest.send(()).unwrap();
        assert!(latest.await.is_ok());
        release_old.send(()).unwrap();
        assert!(cache.get("old").is_none());
    }

    #[tokio::test]
    async fn yt_dlp_passive_prefetch_leaves_capacity_for_intent_and_dedupes_at_capacity() {
        let cache = test_yt_dlp_cache(2);
        let path = PathBuf::from("yt-dlp");
        cache.set_test_extract(Some(Arc::new(|id, _| {
            Ok(format!("https://example.test/{id}"))
        })));

        assert_eq!(
            cache.try_start_prefetch("visible", path.clone(), "visible".into(), true),
            PrefetchDisposition::Started,
        );
        assert_eq!(
            cache.try_start_prefetch("overscan", path.clone(), "visible".into(), true),
            PrefetchDisposition::Busy,
        );
        assert_eq!(
            cache.try_start_prefetch("focus", path.clone(), "focus".into(), false),
            PrefetchDisposition::Started,
        );
        assert_eq!(
            cache.try_start_prefetch("focus", path.clone(), "queue_next".into(), false),
            PrefetchDisposition::InFlight,
        );
        assert_eq!(
            cache.try_start_prefetch("other", path.clone(), "hover".into(), false),
            PrefetchDisposition::Busy,
        );
        let resolved = cache
            .resolve_with_timing("focus", path, ExtractionMode::Unchecked)
            .await
            .unwrap();
        assert_eq!(resolved.disposition, PrefetchDisposition::InFlight);
        assert_eq!(resolved.stream.url, "https://example.test/focus");
    }

    #[tokio::test]
    async fn yt_dlp_prefetch_and_play_share_checked_recovery_when_it_starts_first() {
        use ExtractionMode::{Checked, Unchecked};
        let cache = Arc::new(YtDlpStreamCache::new(1));
        let path = PathBuf::from("yt-dlp");
        let mut calls = controlled_extractions(&cache);

        let mut recovery = std::pin::pin!(cache.resolve_for_play("video", path.clone(), Checked));
        assert!(futures_util::poll!(recovery.as_mut()).is_pending());
        let (mode, release_checked) = tokio::time::timeout(Duration::from_secs(2), calls.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(mode, Checked);
        assert_eq!(
            cache.try_start_prefetch("video", path.clone(), "fixture".into(), false),
            PrefetchDisposition::InFlight
        );
        assert_eq!(cache.prefetch_sem.available_permits(), 1);
        let mut ordinary = std::pin::pin!(cache.resolve_for_play("video", path.clone(), Unchecked));
        assert!(futures_util::poll!(ordinary.as_mut()).is_pending());
        let mut other_recovery = std::pin::pin!(cache.resolve_for_play("video", path, Checked));
        assert!(futures_util::poll!(other_recovery.as_mut()).is_pending());

        release_checked.send(()).unwrap();
        let (resolved, from_play, duplicate) =
            tokio::time::timeout(Duration::from_secs(2), async {
                tokio::join!(recovery, ordinary, other_recovery)
            })
            .await
            .unwrap();
        let resolved = resolved.unwrap();
        assert_eq!(resolved.extraction_mode, Checked);
        assert!(Arc::ptr_eq(&resolved, &from_play.unwrap()));
        assert!(Arc::ptr_eq(&resolved, &duplicate.unwrap()));
        assert!(calls.try_recv().is_err());
    }

    #[tokio::test]
    async fn yt_dlp_play_joins_running_prefetch() {
        let cache = test_yt_dlp_cache(2);
        let calls = Arc::new(AtomicU64::new(0));
        let started = Arc::new(Notify::new());
        let release = Arc::new(AtomicBool::new(false));
        let calls_f = calls.clone();
        let started_f = started.clone();
        let release_f = release.clone();
        cache.set_test_extract(Some(Arc::new(move |_, _| {
            calls_f.fetch_add(1, Ordering::SeqCst);
            started_f.notify_one();
            wait_gate_blocking(&release_f);
            Ok("https://example.test/prefetch".to_string())
        })));

        let start = cache.try_start_prefetch(
            "v2",
            PathBuf::from("yt-dlp"),
            "video_id=v2 request_id=r1 source=bg".into(),
            false,
        );
        assert_eq!(start, PrefetchDisposition::Started);
        started.notified().await;

        let c = cache.clone();
        let play = tokio::spawn(async move {
            c.resolve_for_play("v2", PathBuf::from("yt-dlp"), ExtractionMode::Unchecked)
                .await
        });
        tokio::time::sleep(Duration::from_millis(30)).await;
        assert_eq!(
            calls.load(Ordering::SeqCst),
            1,
            "play must join running prefetch extraction"
        );
        release.store(true, Ordering::SeqCst);
        assert_eq!(
            play.await.unwrap().unwrap().url,
            "https://example.test/prefetch"
        );
        wait_cache_value(&cache, "v2").await;
        wait_in_flight_cleared(&cache, "v2").await;
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn yt_dlp_prefetch_joins_running_play_extraction() {
        let cache = test_yt_dlp_cache(2);
        let calls = Arc::new(AtomicU64::new(0));
        let started = Arc::new(Notify::new());
        let release = Arc::new(AtomicBool::new(false));
        let calls_f = calls.clone();
        let started_f = started.clone();
        let release_f = release.clone();
        cache.set_test_extract(Some(Arc::new(move |_, _| {
            calls_f.fetch_add(1, Ordering::SeqCst);
            started_f.notify_one();
            wait_gate_blocking(&release_f);
            Ok("https://example.test/play".to_string())
        })));

        let c = cache.clone();
        let play = tokio::spawn(async move {
            c.resolve_for_play("v3", PathBuf::from("yt-dlp"), ExtractionMode::Unchecked)
                .await
        });
        started.notified().await;

        let start = cache.try_start_prefetch(
            "v3",
            PathBuf::from("yt-dlp"),
            "video_id=v3 request_id=r2 source=bg".into(),
            false,
        );
        assert_eq!(
            start,
            PrefetchDisposition::InFlight,
            "prefetch must join running play extraction, not spawn duplicate"
        );
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        release.store(true, Ordering::SeqCst);
        assert_eq!(
            play.await.unwrap().unwrap().url,
            "https://example.test/play"
        );
        wait_in_flight_cleared(&cache, "v3").await;
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn yt_dlp_failed_extraction_clears_in_flight_and_allows_retry() {
        let cache = test_yt_dlp_cache(2);
        let calls = Arc::new(AtomicU64::new(0));
        let calls_f = calls.clone();
        cache.set_test_extract(Some(Arc::new(move |_, _| {
            let n = calls_f.fetch_add(1, Ordering::SeqCst) + 1;
            if n == 1 {
                Err("boom".into())
            } else {
                Ok("https://example.test/retry".to_string())
            }
        })));

        let err = cache
            .resolve_for_play("v4", PathBuf::from("yt-dlp"), ExtractionMode::Unchecked)
            .await
            .unwrap_err();
        assert_eq!(err, Failure::Extraction);
        wait_in_flight_cleared(&cache, "v4").await;
        assert!(
            cache.get("v4").is_none(),
            "failed extraction must not be cached"
        );

        let ok = cache
            .resolve_for_play("v4", PathBuf::from("yt-dlp"), ExtractionMode::Unchecked)
            .await
            .unwrap();
        assert_eq!(ok.url, "https://example.test/retry");
        assert_eq!(
            calls.load(Ordering::SeqCst),
            2,
            "retry must start a new extraction"
        );
        assert_eq!(
            cache.get("v4").as_ref().map(|stream| stream.url.as_str()),
            Some("https://example.test/retry")
        );
    }

    #[tokio::test]
    async fn yt_dlp_prefetch_flood_cannot_starve_playback_capacity() {
        // Prefetch budget is 1 permit and saturated; playback must still resolve (no prefetch permit).
        let cache = test_yt_dlp_cache(1);
        let calls = Arc::new(AtomicU64::new(0));
        let prefetch_started = Arc::new(Notify::new());
        let release_prefetch = Arc::new(AtomicBool::new(false));
        let play_started = Arc::new(Notify::new());
        let calls_f = calls.clone();
        let prefetch_started_f = prefetch_started.clone();
        let release_prefetch_f = release_prefetch.clone();
        let play_started_f = play_started.clone();
        cache.set_test_extract(Some(Arc::new(move |id, _| {
            calls_f.fetch_add(1, Ordering::SeqCst);
            if id == "bg" {
                prefetch_started_f.notify_one();
                wait_gate_blocking(&release_prefetch_f);
                Ok("https://example.test/bg".to_string())
            } else {
                play_started_f.notify_one();
                Ok("https://example.test/play".to_string())
            }
        })));

        let started = cache.try_start_prefetch(
            "bg",
            PathBuf::from("yt-dlp"),
            "video_id=bg request_id=b source=bg".into(),
            false,
        );
        assert_eq!(started, PrefetchDisposition::Started);
        prefetch_started.notified().await;
        assert_eq!(
            cache.prefetch_sem.available_permits(),
            0,
            "prefetch budget must be exhausted by flood"
        );

        let c = cache.clone();
        let play = tokio::spawn(async move {
            c.resolve_for_play("play", PathBuf::from("yt-dlp"), ExtractionMode::Unchecked)
                .await
        });
        play_started.notified().await;
        assert_eq!(
            play.await.unwrap().unwrap().url,
            "https://example.test/play",
            "playback must not wait for prefetch permit"
        );

        release_prefetch.store(true, Ordering::SeqCst);
        wait_cache_value(&cache, "bg").await;
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn yt_dlp_repeated_prefetch_requests_do_not_create_duplicate_tasks() {
        let cache = test_yt_dlp_cache(2);
        let calls = Arc::new(AtomicU64::new(0));
        let started = Arc::new(Notify::new());
        let release = Arc::new(AtomicBool::new(false));
        let calls_f = calls.clone();
        let started_f = started.clone();
        let release_f = release.clone();
        cache.set_test_extract(Some(Arc::new(move |_, _| {
            calls_f.fetch_add(1, Ordering::SeqCst);
            started_f.notify_one();
            wait_gate_blocking(&release_f);
            Ok("https://example.test/dup".to_string())
        })));

        let s1 = cache.try_start_prefetch(
            "v5",
            PathBuf::from("yt-dlp"),
            "video_id=v5 request_id=r1 source=bg".into(),
            false,
        );
        assert_eq!(s1, PrefetchDisposition::Started);
        started.notified().await;
        let s2 = cache.try_start_prefetch(
            "v5",
            PathBuf::from("yt-dlp"),
            "video_id=v5 request_id=r2 source=bg".into(),
            false,
        );
        let s3 = cache.try_start_prefetch(
            "v5",
            PathBuf::from("yt-dlp"),
            "video_id=v5 request_id=r3 source=bg".into(),
            false,
        );
        assert!(matches!(
            s2,
            PrefetchDisposition::InFlight | PrefetchDisposition::Cached
        ));
        assert!(matches!(
            s3,
            PrefetchDisposition::InFlight | PrefetchDisposition::Cached
        ));
        assert_eq!(
            calls.load(Ordering::SeqCst),
            1,
            "repeated prefetch must not spawn duplicate extractions"
        );

        release.store(true, Ordering::SeqCst);
        wait_cache_value(&cache, "v5").await;
        let s4 = cache.try_start_prefetch(
            "v5",
            PathBuf::from("yt-dlp"),
            "video_id=v5 request_id=r4 source=bg".into(),
            false,
        );
        assert_eq!(s4, PrefetchDisposition::Cached);
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn yt_dlp_panic_during_extraction_clears_in_flight_and_allows_retry() {
        let cache = test_yt_dlp_cache(2);
        let calls = Arc::new(AtomicU64::new(0));
        let calls_f = calls.clone();
        cache.set_test_extract(Some(Arc::new(move |_, _| {
            let n = calls_f.fetch_add(1, Ordering::SeqCst) + 1;
            if n == 1 {
                panic!("extractor panic");
            } else {
                Ok("https://example.test/after-panic".to_string())
            }
        })));

        let err = cache
            .resolve_for_play("v6", PathBuf::from("yt-dlp"), ExtractionMode::Unchecked)
            .await
            .unwrap_err();
        assert_eq!(err, Failure::Extraction);
        wait_in_flight_cleared(&cache, "v6").await;
        assert!(
            cache.get("v6").is_none(),
            "panic must not poison cache with a result"
        );

        let ok = cache
            .resolve_for_play("v6", PathBuf::from("yt-dlp"), ExtractionMode::Unchecked)
            .await
            .unwrap();
        assert_eq!(ok.url, "https://example.test/after-panic");
        assert_eq!(
            calls.load(Ordering::SeqCst),
            2,
            "panic must not poison in-flight map"
        );
    }

    #[tokio::test]
    async fn yt_dlp_cancelled_waiter_does_not_cancel_another_waiter() {
        let cache = test_yt_dlp_cache(2);
        let calls = Arc::new(AtomicU64::new(0));
        let started = Arc::new(Notify::new());
        let release = Arc::new(AtomicBool::new(false));
        let calls_f = calls.clone();
        let started_f = started.clone();
        let release_f = release.clone();
        cache.set_test_extract(Some(Arc::new(move |_, _| {
            calls_f.fetch_add(1, Ordering::SeqCst);
            started_f.notify_one();
            wait_gate_blocking(&release_f);
            Ok("https://example.test/cancel".to_string())
        })));

        let c = cache.clone();
        let waiter = tokio::spawn(async move {
            c.resolve_for_play("v7", PathBuf::from("yt-dlp"), ExtractionMode::Unchecked)
                .await
        });
        started.notified().await;
        let mut remaining = std::pin::pin!(cache.resolve_for_play(
            "v7",
            PathBuf::from("yt-dlp"),
            ExtractionMode::Unchecked,
        ));
        assert!(futures_util::poll!(remaining.as_mut()).is_pending());
        waiter.abort();
        let _ = waiter.await;

        release.store(true, Ordering::SeqCst);
        let ok = remaining.await.unwrap();
        wait_in_flight_cleared(&cache, "v7").await;

        assert_eq!(ok.url, "https://example.test/cancel");
        assert_eq!(
            calls.load(Ordering::SeqCst),
            1,
            "cancelled waiter must not require or trigger duplicate extraction"
        );
    }

    #[tokio::test]
    async fn p4_pending_reply_cleaned_up_on_timeout() {
        let engine = test_engine();
        let (session, mut peer, _alive, pending) = test_session(9, true);
        {
            let mut slot = engine.session.lock().await;
            *slot = Some(session);
        }
        engine.shared.alive.store(true, Ordering::SeqCst);

        let reader = tokio::spawn(async move { read_one_line(&mut peer).await });
        let err = engine
            .request_pinned(9, vec![json!("get_property"), json!("pause")])
            .await
            .unwrap_err();
        assert!(
            err.contains("didn't answer in time"),
            "unexpected error: {err}"
        );
        let _ = reader.await.unwrap();
        assert!(
            pending.lock().unwrap().is_empty(),
            "timed-out pending IPC reply must be cleaned up"
        );
    }

    #[tokio::test]
    async fn p4_pending_reply_cleaned_up_on_definitive_refusal() {
        let engine = test_engine();
        let (session, mut peer, _alive, pending) = test_session(9, true);
        {
            let mut slot = engine.session.lock().await;
            *slot = Some(session);
        }
        engine.shared.alive.store(true, Ordering::SeqCst);

        let responder = tokio::spawn(async move {
            let line = read_one_line(&mut peer).await;
            let v: Value = serde_json::from_str(line.trim()).unwrap();
            let id = v["request_id"].as_u64().unwrap();
            let reply = format!(
                "{}\n",
                json!({"request_id": id, "error": "invalid parameter", "data": null})
            );
            peer.write_all(reply.as_bytes()).await.unwrap();
        });
        let err = engine
            .request_pinned(9, vec![json!("get_property"), json!("pause")])
            .await
            .unwrap_err();
        assert!(
            err.contains("mpv refused the command"),
            "unexpected error: {err}"
        );
        responder.await.unwrap();
        assert!(
            pending.lock().unwrap().is_empty(),
            "definitively refused pending IPC reply must be cleaned up"
        );
    }

    #[tokio::test]
    async fn p4_stale_endfile_from_wrong_session_does_not_dispose_active_cached_generation() {
        let (paths, root) = temp_paths("p4-stale-session-end");
        let reg = crate::audio_cache::ActiveUseRegistry::new();
        let tracker = CachedUseTracker::new_for_tests_fast_releasable(reg.clone(), paths.clone());
        let blob = make_blob(&paths, "active");
        tracker.on_play_cache_hit(blob.clone(), 11, 2).unwrap();

        let mut engine = test_engine();
        engine.cached_use = Some(tracker.clone());
        engine.shared.set_active_playback(
            PlaybackId {
                generation: 11,
                session_id: 2,
            },
            None,
        );
        engine.shared.active.lock().unwrap().entry = Some(21);
        engine.shared.alive.store(true, Ordering::SeqCst);

        let emitter = AppEmitter::Disabled;
        handle_event(
            Event::EndFile {
                reason: "eof".into(),
                entry: Some(21),
                error: None,
            },
            &engine.shared,
            &emitter,
            engine.cached_use.as_ref(),
            1, // stale/wrong session
        );
        tokio::task::yield_now().await;
        let st = tracker
            .holder_state(11)
            .expect("active holder must survive stale-session terminal event");
        assert!(st.registered);
        assert!(!st.pending_release);
        assert!(reg.is_active_path(&paths, &blob));

        let _ = std::fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn p4_stop_clears_active_playback_identity() {
        let engine = test_engine();
        engine.shared.set_active_playback(
            PlaybackId {
                generation: 5,
                session_id: 3,
            },
            Some("op".into()),
        );
        engine.shared.alive.store(true, Ordering::SeqCst);
        let (session, mut peer, _alive, _pending) = test_session(3, true);
        {
            let mut slot = engine.session.lock().await;
            *slot = Some(session);
        }
        let responder = respond_ok_n(&mut peer, 1);
        engine.stop(None).await.unwrap();
        let _ = responder.await;
        let active = engine.shared.snapshot_active();
        assert_eq!(
            active.id,
            PlaybackId::default(),
            "stop must clear active playback identity"
        );
        assert!(active.entry.is_none());
        assert_eq!(
            engine.shared.generation.load(Ordering::SeqCst),
            6,
            "stop must advance generation"
        );
    }

    #[tokio::test]
    async fn p4_shutdown_clears_active_playback_identity() {
        let engine = test_engine();
        engine.shared.set_active_playback(
            PlaybackId {
                generation: 2,
                session_id: 1,
            },
            Some("op".into()),
        );
        engine.shared.alive.store(true, Ordering::SeqCst);
        engine.shutdown().await;
        let active = engine.shared.snapshot_active();
        assert_eq!(
            active.id,
            PlaybackId::default(),
            "shutdown must clear active playback identity"
        );
        assert!(engine.shutting_down.load(Ordering::SeqCst));
        assert!(!engine.shared.alive.load(Ordering::SeqCst));
    }

    #[tokio::test]
    async fn p4_playback_identity_ties_generation_to_session() {
        let engine = test_engine();
        let (session, mut peer, _alive, _pending) = test_session(7, true);
        {
            let mut slot = engine.session.lock().await;
            *slot = Some(session);
        }
        engine.shared.alive.store(true, Ordering::SeqCst);
        let responder = respond_ok_n(&mut peer, 3);
        let target = Target::Url("https://example.test/audio.mp3".into());
        let play = engine.play(target, &[], 1.0, "op-ident".into(), None);
        let (gen_res, _) = tokio::join!(play, responder);
        let generation = gen_res.unwrap();
        assert_eq!(generation, 1);
        let active = engine.shared.snapshot_active();
        assert_eq!(
            active.id,
            PlaybackId {
                generation: 1,
                session_id: 7
            }
        );
        assert_eq!(active.playback_op_id.as_deref(), Some("op-ident"));
    }

    #[tokio::test]
    async fn p4_pending_reply_cleaned_up_on_successful_reply() {
        let engine = test_engine();
        let (session, mut peer, _alive, pending) = test_session(9, true);
        {
            let mut slot = engine.session.lock().await;
            *slot = Some(session);
        }
        engine.shared.alive.store(true, Ordering::SeqCst);

        let responder = tokio::spawn(async move {
            let line = read_one_line(&mut peer).await;
            let v: Value = serde_json::from_str(line.trim()).unwrap();
            let id = v["request_id"].as_u64().unwrap();
            let reply = format!(
                "{}\n",
                json!({"request_id": id, "error": "success", "data": false})
            );
            peer.write_all(reply.as_bytes()).await.unwrap();
        });
        let res = engine
            .request_pinned(9, vec![json!("get_property"), json!("pause")])
            .await;
        assert_eq!(res.unwrap(), json!(false));
        responder.await.unwrap();
        assert!(
            pending.lock().unwrap().is_empty(),
            "successful reply must clean up pending IPC entry"
        );
    }

    #[tokio::test]
    async fn p4_stale_ipc_response_after_cleanup_is_ignored() {
        let (peer, engine_stream) = tokio::io::duplex(256);
        let (engine_read, mut engine_write) = tokio::io::split(engine_stream);
        let session_alive = Arc::new(AtomicBool::new(true));
        let shared_alive = Arc::new(AtomicBool::new(true));
        let pending: Pending = Arc::default();

        let handle = tokio::spawn(read_loop_no_emit(
            engine_read,
            pending.clone(),
            session_alive,
            shared_alive,
        ));
        // Reply for request_id with no pending entry (e.g. already cleaned up on timeout/drop).
        engine_write
            .write_all(b"{\"request_id\":42,\"error\":\"success\",\"data\":null}\n")
            .await
            .unwrap();
        drop(engine_write);
        drop(peer);
        handle.await.unwrap();
        assert!(
            pending.lock().unwrap().is_empty(),
            "stale/late IPC response for cleaned-up request must be ignored"
        );
    }

    #[tokio::test]
    async fn p4_session_termination_cleans_pending_requests_and_fails_waiters() {
        let (peer, engine_stream) = tokio::io::duplex(256);
        let (engine_read, _engine_write) = tokio::io::split(engine_stream);
        let session_alive = Arc::new(AtomicBool::new(true));
        let shared_alive = Arc::new(AtomicBool::new(true));
        let pending: Pending = Arc::default();
        let (tx, rx) = oneshot::channel();
        pending.lock().unwrap().insert(
            77,
            PendingRequest {
                tx,
                playback: PlaybackId {
                    generation: 1,
                    session_id: 5,
                },
                is_load: false,
            },
        );

        let handle = tokio::spawn(read_loop_no_emit(
            engine_read,
            pending.clone(),
            session_alive,
            shared_alive,
        ));
        drop(peer); // EOF -> session termination path
        handle.await.unwrap();
        assert!(
            pending.lock().unwrap().is_empty(),
            "session termination must clean pending requests"
        );
        assert!(
            rx.await.is_err(),
            "terminated session must fail/drop pending waiter"
        );
    }

    #[tokio::test]
    async fn p4_duplicate_terminal_endfile_is_idempotent_for_cached_disposal() {
        let (paths, root) = temp_paths("p4-dup-term");
        let reg = crate::audio_cache::ActiveUseRegistry::new();
        let tracker = CachedUseTracker::new_for_tests_fast_releasable(reg.clone(), paths.clone());
        let blob = make_blob(&paths, "dup");
        tracker.on_play_cache_hit(blob.clone(), 10, 1).unwrap();

        let mut engine = test_engine();
        engine.cached_use = Some(tracker.clone());
        engine.shared.set_active_playback(
            PlaybackId {
                generation: 10,
                session_id: 1,
            },
            None,
        );
        engine.shared.active.lock().unwrap().entry = Some(20);
        engine.shared.alive.store(true, Ordering::SeqCst);

        let emitter = AppEmitter::Disabled;
        let ev = Event::EndFile {
            reason: "eof".into(),
            entry: Some(20),
            error: None,
        };
        handle_event(
            ev.clone(),
            &engine.shared,
            &emitter,
            engine.cached_use.as_ref(),
            1,
        );
        wait_tracker_untracked(&tracker, 10).await;
        assert!(!reg.is_active_path(&paths, &blob));

        // Duplicate terminal event must be safe/idempotent (no panic, no incorrect mutation).
        handle_event(ev, &engine.shared, &emitter, engine.cached_use.as_ref(), 1);
        tokio::task::yield_now().await;
        assert!(tracker.holder_state(10).is_none());
        assert!(!reg.is_active_path(&paths, &blob));

        let _ = std::fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn p4_shutdown_retains_cached_protection_until_confirmed_process_exit() {
        let (paths, root) = temp_paths("p4-shutdown-retain");
        let reg = crate::audio_cache::ActiveUseRegistry::new();
        // Ambiguous submission: pending but not logically releasable until confirmed session exit.
        let tracker = CachedUseTracker::new_for_tests_with_probe(
            reg.clone(),
            paths.clone(),
            Arc::new(|_, _| crate::audio_cache::ReleaseProbeResult::Releasable),
        );
        let blob = make_blob(&paths, "sd");
        tracker.on_play_cache_hit(blob.clone(), 1, 901).unwrap();
        tracker.on_submission_ambiguous_for_generation(1);
        tokio::task::yield_now().await;
        let st = tracker
            .holder_state(1)
            .expect("ambiguous holder must remain tracked");
        assert!(st.registered && st.pending_release && !st.logically_releasable);
        assert!(reg.is_active_path(&paths, &blob));

        let engine = Arc::new(test_engine());
        engine.shared.generation.store(1, Ordering::SeqCst);
        engine.shared.alive.store(true, Ordering::SeqCst);
        let (ctl, rx) = TestChildCtl::new_manual();
        let notify_count = Arc::new(AtomicU64::new(0));
        let (session, mut peer, _alive, _pending) = test_session_with_exit(
            901,
            true,
            ctl.clone(),
            rx,
            Some(tracker.clone()),
            Some(notify_count.clone()),
        );
        {
            let mut slot = engine.session.lock().await;
            *slot = Some(session);
        }

        let eng = Arc::clone(&engine);
        let shutdown = tokio::spawn(async move {
            eng.shutdown().await;
        });
        ctl.wait_entered().await;
        let _quit = read_one_line(&mut peer).await;

        // Exit authority completion gated: no confirmed process termination yet.
        assert_eq!(
            notify_count.load(Ordering::SeqCst),
            0,
            "no confirmed exit before authority completion"
        );
        assert!(
            reg.is_active_path(&paths, &blob),
            "cached protection must be retained until confirmed process termination"
        );

        ctl.complete_ok();
        ctl.release_wait();
        shutdown.await.unwrap();
        assert_eq!(notify_count.load(Ordering::SeqCst), 1);
        wait_tracker_untracked(&tracker, 1).await;
        assert!(!reg.is_active_path(&paths, &blob));

        let _ = std::fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn p4_late_reply_from_replaced_session_cannot_complete_new_session_request_or_mutate_state(
    ) {
        let engine = test_engine();

        // New (active/replaced-to) session and its in-flight request.
        let (new_session, mut new_peer, _new_alive, new_pending) = test_session(2, true);
        {
            let mut slot = engine.session.lock().await;
            *slot = Some(new_session);
        }
        engine.shared.alive.store(true, Ordering::SeqCst);
        engine.shared.set_active_playback(
            PlaybackId {
                generation: 10,
                session_id: 2,
            },
            Some("new-op".into()),
        );

        let (new_tx, mut new_rx) = oneshot::channel();
        let req_id_new: u64 = 4242;
        new_pending.lock().unwrap().insert(
            req_id_new,
            PendingRequest {
                tx: new_tx,
                playback: PlaybackId {
                    generation: 10,
                    session_id: 2,
                },
                is_load: false,
            },
        );

        // Old/replaced session with explicit read-loop processing signal (deterministic sync).
        let (old_peer, old_engine_stream) = tokio::io::duplex(256);
        let (old_engine_read, _old_engine_write) = tokio::io::split(old_engine_stream);
        let old_pending: Pending = Arc::default();
        let (processed_tx, processed_rx) = oneshot::channel::<()>();
        tokio::spawn(async move {
            let mut lines = BufReader::new(old_engine_read).lines();
            if let Ok(Some(line)) = lines.next_line().await {
                if let Some(Incoming::Reply {
                    request_id,
                    error,
                    data,
                }) = parse_line(&line)
                {
                    if let Some(entry) = old_pending.lock().unwrap().remove(&request_id) {
                        // Session-local identity check (mirrors production read_loop).
                        if entry.playback.session_id == 1 {
                            let _ = entry.tx.send((error, data));
                        }
                    }
                }
            }
            let _ = processed_tx.send(());
        });

        // Late reply arrives on old/replaced session pipe for the new session's request id.
        {
            let mut old_peer = old_peer;
            let reply = format!(
                "{}\n",
                json!({"request_id": req_id_new, "error": "success", "data": "late-from-old"})
            );
            old_peer.write_all(reply.as_bytes()).await.unwrap();
            processed_rx.await.unwrap();
        }

        assert!(
            new_rx.try_recv().is_err(),
            "late reply from replaced/old session must not complete new session request"
        );
        assert!(
            new_pending.lock().unwrap().contains_key(&req_id_new),
            "new session pending request must remain owned by new session"
        );
        let active = engine.shared.snapshot_active();
        assert_eq!(
            active.id,
            PlaybackId {
                generation: 10,
                session_id: 2
            },
            "late reply from replaced session must not mutate active playback identity/state"
        );
        assert_eq!(active.playback_op_id.as_deref(), Some("new-op"));

        // No writes/side effects on the installed new session from old session's late reply.
        let new_read = tokio::time::timeout(std::time::Duration::from_millis(30), async {
            let mut b = [0u8; 1];
            new_peer.read(&mut b).await
        })
        .await;
        assert!(
            new_read.is_err(),
            "new session pipe must be unaffected by old session late reply"
        );
    }

    #[tokio::test]
    async fn p4_requester_receiver_dropped_healthy_session_reply_cleans_pending() {
        let engine = std::sync::Arc::new(test_engine());
        let (peer, engine_stream) = tokio::io::duplex(4096);
        let (engine_read, engine_write) = tokio::io::split(engine_stream);
        let alive_flag = Arc::new(AtomicBool::new(true));
        let pending: Pending = Arc::default();
        let pending_for_loop = pending.clone();
        let (reply_processed_tx, mut reply_processed_rx) =
            tokio::sync::mpsc::unbounded_channel::<u64>();
        tokio::spawn(async move {
            let mut lines = BufReader::new(engine_read).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                if let Some(Incoming::Reply {
                    request_id,
                    error,
                    data,
                }) = parse_line(&line)
                {
                    if let Some(entry) = pending_for_loop.lock().unwrap().remove(&request_id) {
                        if entry.playback.session_id == 9 {
                            let _ = entry.tx.send((error, data));
                        }
                    }
                    let _ = reply_processed_tx.send(request_id);
                }
            }
        });

        let (ctl, rx) = TestChildCtl::new_manual();
        ctl.complete_ok();
        ctl.release_wait();
        let exit = make_exit_authority(
            9,
            SessionChild::Test {
                rx,
                wait_calls: ctl.wait_calls.clone(),
                kill_calls: ctl.kill_calls.clone(),
                released: ctl.released.clone(),
                killed: ctl.killed.clone(),
                wait_entered: ctl.wait_entered.clone(),
            },
            None,
            Some(ctl),
            None,
        );
        let session = Session {
            id: 9,
            alive: alive_flag,
            exit,
            writer: SessionWriter::Test(engine_write),
            pending: pending.clone(),
        };
        {
            let mut slot = engine.session.lock().await;
            *slot = Some(session);
        }
        engine.shared.alive.store(true, Ordering::SeqCst);

        let mut peer = peer;
        let eng = Arc::clone(&engine);
        let req = tokio::spawn(async move {
            eng.request_pinned(9, vec![json!("get_property"), json!("pause")])
                .await
        });

        // Explicit sync: command written => pending inserted.
        let cmd_line = read_one_line(&mut peer).await;
        let cmd: Value = serde_json::from_str(cmd_line.trim()).unwrap();
        let request_id = cmd["request_id"].as_u64().unwrap();
        assert!(
            pending.lock().unwrap().contains_key(&request_id),
            "pending entry must exist after command submission"
        );

        // Drop requester-side response receiver/future while session remains healthy.
        req.abort();
        let join = req.await;
        assert!(
            join.is_err(),
            "aborted requester must not complete normally"
        );

        // Reply arrives later on healthy session: read loop must remove pending entry even if receiver dropped.
        let reply = format!(
            "{}\n",
            json!({"request_id": request_id, "error": "success", "data": false})
        );
        peer.write_all(reply.as_bytes()).await.unwrap();
        let processed = reply_processed_rx.recv().await;
        assert_eq!(processed, Some(request_id), "read loop must process reply");
        assert!(
            pending.lock().unwrap().is_empty(),
            "pending request must be removed after reply even when requester receiver was dropped"
        );
    }

    #[tokio::test]
    async fn p4_shutdown_with_inflight_pending_request_cleans_up_and_releases_session_mutex() {
        let engine = Arc::new(test_engine());
        let (ctl, rx) = TestChildCtl::new_manual();
        let (session, mut peer, _alive, pending) =
            test_session_with_exit(901, true, ctl.clone(), rx, None, None);
        {
            let mut slot = engine.session.lock().await;
            *slot = Some(session);
        }
        engine.shared.alive.store(true, Ordering::SeqCst);

        // Start an in-flight pinned request (no reply will be sent).
        let eng_req = Arc::clone(&engine);
        let req = tokio::spawn(async move {
            eng_req
                .request_pinned(901, vec![json!("get_property"), json!("pause")])
                .await
        });

        // Explicit sync: command observed on pipe => pending request registered.
        let cmd_line = read_one_line(&mut peer).await;
        let cmd: Value = serde_json::from_str(cmd_line.trim()).unwrap();
        assert_eq!(cmd["command"][0], "get_property");
        let req_id = cmd["request_id"].as_u64().unwrap();
        assert!(
            pending.lock().unwrap().contains_key(&req_id),
            "pending entry must exist for in-flight request"
        );

        let eng_shutdown = Arc::clone(&engine);
        let shutdown = tokio::spawn(async move {
            eng_shutdown.shutdown().await;
        });

        // Shutdown progresses to quit write while exit authority is gated.
        ctl.wait_entered().await;
        let quit_line = read_one_line(&mut peer).await;
        let quit: Value = serde_json::from_str(quit_line.trim()).unwrap();
        assert_eq!(quit["command"][0], "quit");

        // Shutdown must not deadlock holding session mutex while awaiting authority completion.
        let guard = match engine.session.try_lock() {
            Ok(g) => g,
            Err(_) => {
                ctl.complete_ok();
                ctl.release_wait();
                let _ = shutdown.await;
                let _ = req.await;
                panic!("session-slot mutex must be available during shutdown with pending request");
            }
        };
        assert!(
            guard.is_none(),
            "session slot must be taken during shutdown"
        );
        drop(guard);

        ctl.complete_ok();
        ctl.release_wait();

        let req_res = req.await.unwrap();
        assert!(
            req_res.is_err(),
            "in-flight pending request must fail/clean up during shutdown/session termination"
        );
        shutdown.await.unwrap();

        assert!(
            pending.lock().unwrap().is_empty(),
            "pending state must be cleaned up after shutdown/request completion"
        );
        assert!(engine.shutting_down.load(Ordering::SeqCst));
    }

    #[tokio::test]
    async fn p4_shutdown_with_inflight_cached_play_pending_retains_protection_until_confirmed_exit()
    {
        let (paths, root) = temp_paths("p4-shutdown-cached-pending");
        let reg = crate::audio_cache::ActiveUseRegistry::new();
        // Ambiguous cached submissions must remain protected fail-closed until definitive disposition/confirmed exit.
        let tracker = CachedUseTracker::new_for_tests_with_probe(
            reg.clone(),
            paths.clone(),
            Arc::new(|_, _| crate::audio_cache::ReleaseProbeResult::Releasable),
        );
        let blob = make_blob(&paths, "sd-pending");

        let mut engine = test_engine();
        engine.cached_use = Some(tracker.clone());
        let engine = Arc::new(engine);

        let (ctl, rx) = TestChildCtl::new_manual();
        let notify_count = Arc::new(AtomicU64::new(0));
        let (session, mut peer, _alive, pending) = test_session_with_exit(
            901,
            true,
            ctl.clone(),
            rx,
            Some(tracker.clone()),
            Some(notify_count.clone()),
        );
        {
            let mut slot = engine.session.lock().await;
            *slot = Some(session);
        }
        engine.shared.alive.store(true, Ordering::SeqCst);

        // Start cached play; registration happens before submission, first pinned command becomes in-flight pending.
        let eng_play = Arc::clone(&engine);
        let blob_play = blob.clone();
        let play = tokio::spawn(async move {
            eng_play
                .play(
                    Target::File(blob_play.clone()),
                    &[],
                    1.0,
                    "op-sd-pending".into(),
                    Some(blob_play),
                )
                .await
        });

        // Explicit sync: first command observed => submitted/in-flight pending request exists.
        let cmd_line = read_one_line(&mut peer).await;
        let cmd: Value = serde_json::from_str(cmd_line.trim()).unwrap();
        assert_eq!(cmd["command"][0], "set_property");
        assert_eq!(cmd["command"][1], "volume");
        let req_id = cmd["request_id"].as_u64().unwrap();
        assert!(
            pending.lock().unwrap().contains_key(&req_id),
            "in-flight pending request must exist"
        );
        assert_eq!(
            engine.shared.snapshot_active().id,
            PlaybackId {
                generation: 1,
                session_id: 901
            }
        );
        let st = tracker
            .holder_state(1)
            .expect("cached holder must be registered");
        assert!(st.registered);
        assert!(reg.is_active_path(&paths, &blob));

        // Trigger shutdown while request is still pending/in-flight and exit authority completion is gated.
        let eng_shutdown = Arc::clone(&engine);
        let shutdown = tokio::spawn(async move {
            eng_shutdown.shutdown().await;
        });

        // Explicit sync: shutdown progressed to quit write; exit authority gated in wait.
        ctl.wait_entered().await;
        let quit_line = read_one_line(&mut peer).await;
        let quit: Value = serde_json::from_str(quit_line.trim()).unwrap();
        assert_eq!(quit["command"][0], "quit");

        // No deadlock: session mutex must be releasable while awaiting authority completion.
        let guard = match engine.session.try_lock() {
            Ok(g) => g,
            Err(_) => {
                ctl.complete_ok();
                ctl.release_wait();
                let _ = shutdown.await;
                let _ = play.await;
                panic!("session-slot mutex must be available during shutdown with in-flight cached request");
            }
        };
        assert!(
            guard.is_none(),
            "session slot must be taken during shutdown"
        );
        drop(guard);

        // Close peer to terminate session I/O so pending waiter/read side can complete deterministically
        // while process-exit authority remains unconfirmed (gated).
        drop(peer);

        let play_res = play.await.unwrap();
        assert!(
            play_res.is_err(),
            "in-flight cached request must fail/clean up on shutdown/session termination"
        );
        assert!(
            pending.lock().unwrap().is_empty(),
            "pending state must be cleaned up"
        );

        // Fail-closed: cached protection retained until definitive disposition/confirmed process exit.
        assert_eq!(
            notify_count.load(Ordering::SeqCst),
            0,
            "no confirmed process exit before authority completion"
        );
        let st_after = tracker.holder_state(1);
        if let Some(sta) = st_after {
            assert!(
                sta.registered,
                "ambiguous cached holder must remain protected before confirmed exit"
            );
            assert!(
                reg.is_active_path(&paths, &blob),
                "blob must remain protected fail-closed"
            );
        } else {
            // If a definitive disposition was reached, protection may be released; that is acceptable.
            assert!(!reg.is_active_path(&paths, &blob));
        }

        // Confirm process exit -> definitive disposition/release path.
        ctl.complete_ok();
        ctl.release_wait();
        shutdown.await.unwrap();
        assert_eq!(
            notify_count.load(Ordering::SeqCst),
            1,
            "confirmed exit must notify tracker exactly once"
        );
        wait_tracker_untracked(&tracker, 1).await;
        assert!(
            !reg.is_active_path(&paths, &blob),
            "protection released only after confirmed process termination/disposition"
        );
        assert!(engine.shutting_down.load(Ordering::SeqCst));

        let _ = std::fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn p4_stop_racing_with_cached_play_replacement_does_not_mutate_wrong_generation_or_session(
    ) {
        let (paths, root) = temp_paths("p4-stop-race");
        let reg = crate::audio_cache::ActiveUseRegistry::new();
        let tracker = CachedUseTracker::new_for_tests_fast_releasable(reg.clone(), paths.clone());
        let blob = make_blob(&paths, "race");

        let mut engine = test_engine();
        engine.cached_use = Some(tracker.clone());

        let (session, mut peer, _alive, _pending) = test_session(7, true);
        {
            let mut slot = engine.session.lock().await;
            *slot = Some(session);
        }
        engine.shared.alive.store(true, Ordering::SeqCst);

        let eng = std::sync::Arc::new(engine);
        let eng_play = Arc::clone(&eng);
        let blob_play = blob.clone();
        let play = tokio::spawn(async move {
            eng_play
                .play(
                    Target::File(blob_play.clone()),
                    &[],
                    1.0,
                    "op-race".into(),
                    Some(blob_play),
                )
                .await
        });

        // Explicit sync: play submitted first command and is awaiting reply.
        let first_line = read_one_line(&mut peer).await;
        let first_cmd: Value = serde_json::from_str(first_line.trim()).unwrap();
        assert_eq!(first_cmd["command"][0], "set_property");
        assert_eq!(first_cmd["command"][1], "volume");
        let first_req_id = first_cmd["request_id"].as_u64().unwrap();
        assert_eq!(
            eng.shared.snapshot_active().id,
            PlaybackId {
                generation: 1,
                session_id: 7
            }
        );
        assert!(
            tracker.holder_state(1).is_some(),
            "cached play must register generation 1 before submission"
        );

        // Interleave stop while play is in-flight (awaiting volume reply), pinned to same session.
        let eng_stop = Arc::clone(&eng);
        let stop = tokio::spawn(async move { eng_stop.stop(None).await });

        // Explicit sync: stop command written (stop raced/interleaved).
        let stop_line = read_one_line(&mut peer).await;
        let stop_cmd: Value = serde_json::from_str(stop_line.trim()).unwrap();
        assert_eq!(stop_cmd["command"][0], "stop");
        let stop_req_id = stop_cmd["request_id"].as_u64().unwrap();

        // Complete interleaved operations deterministically.
        let reply_first = format!(
            "{}\n",
            json!({"request_id": first_req_id, "error": "success", "data": null})
        );
        peer.write_all(reply_first.as_bytes()).await.unwrap();
        // The Windows sequence may finish sending its pinned load and unpause.
        #[cfg(windows)]
        for _ in 0..2 {
            let line = read_one_line(&mut peer).await;
            let v: Value = serde_json::from_str(line.trim()).unwrap();
            let id = v["request_id"].as_u64().unwrap();
            let reply = format!(
                "{}\n",
                json!({"request_id": id, "error": "success", "data": null})
            );
            peer.write_all(reply.as_bytes()).await.unwrap();
        }
        let reply_stop = format!(
            "{}\n",
            json!({"request_id": stop_req_id, "error": "success", "data": null})
        );
        peer.write_all(reply_stop.as_bytes()).await.unwrap();

        let stop_res = stop.await.unwrap();
        assert!(stop_res.is_ok(), "stop must succeed");
        let play_res = play.await.unwrap();
        #[cfg(target_os = "linux")]
        assert_eq!(
            play_res.as_ref().err().map(String::as_str),
            Some("a newer playback request replaced this one")
        );

        // Invariants: stop must not mutate/dispose the wrong playback generation or session.
        // Stop targeted generation 1 (active at stop time) and advanced generation to 2; active cleared.
        let active = eng.shared.snapshot_active();
        assert_eq!(
            active.id,
            PlaybackId::default(),
            "stop must leave no active playback identity"
        );
        assert_eq!(
            eng.shared.generation.load(Ordering::SeqCst),
            2,
            "generation must advance exactly once for stop"
        );
        // Play submission completed for generation 1 on session 7; result may be Ok(1) or Err, but must not corrupt identity.
        if let Ok(g) = play_res {
            assert_eq!(g, 1, "play must report its own generation");
        }
        // Generation 1 holder disposed/terminal by stop (exact generation) and must not leak; no other session/generation affected.
        wait_tracker_untracked(&tracker, 1).await;
        assert!(
            !reg.is_active_path(&paths, &blob),
            "raced stop must dispose exact stopped cached generation"
        );
        assert_eq!(tracker.registered_count(), 0);

        let _ = std::fs::remove_dir_all(root);
    }
}
