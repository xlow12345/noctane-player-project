//! Opt-in Linux workers. One process per existing extraction lane, using private pipes.

use std::io;
use std::path::Path;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::sync::{watch, Mutex, OnceCell};
use tokio::time::{timeout, timeout_at, Instant};

use super::{extractor_failure, perf_log, ExtractedStream, Failure, ResolvedStream};

const VERSION: u32 = 1;
const MAX_FRAME: usize = 64 * 1024;
const STARTUP_TIMEOUT: Duration = Duration::from_secs(2);
const SCRIPT: &str = include_str!("ytdlp_worker.py");

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Fault {
    Unavailable,
    Startup,
    StartupTimeout,
    Version,
    Busy,
    Prewarming,
    NotReady,
    Transport,
    Protocol,
    InvalidStream(Failure),
    Timeout,
    Shutdown,
}

#[derive(Serialize)]
struct Request<'a> {
    version: u32,
    id: u64,
    args: &'a [&'a str],
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
enum Reply {
    Ready {
        version: u32,
        yt_dlp_version: String,
    },
    Success {
        version: u32,
        id: u64,
        stream: ExtractedStream,
    },
    ExtractionError {
        version: u32,
        id: u64,
        diagnostic: String,
    },
}

struct Worker {
    child: Child,
    input: Option<ChildStdin>,
    output: BufReader<ChildStdout>,
}

impl Worker {
    async fn start(cli: &Path, script: &str) -> Result<(Self, String), Fault> {
        let mut command = Command::new("python3");
        command
            .args(["-u", "-c", script])
            .arg(cli)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .process_group(0)
            .kill_on_drop(true);
        let parent = std::process::id() as libc::pid_t;
        // Avoid leaving the worker behind if Noctane exits without running shutdown.
        unsafe {
            command.pre_exec(move || {
                if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL, 0, 0, 0) < 0 {
                    return Err(io::Error::last_os_error());
                }
                if libc::getppid() != parent {
                    return Err(io::Error::from_raw_os_error(libc::ESRCH));
                }
                Ok(())
            });
        }
        let mut child = command.spawn().map_err(|_| Fault::Unavailable)?;
        let input = child.stdin.take().ok_or(Fault::Startup)?;
        let output = child.stdout.take().ok_or(Fault::Startup)?;
        let mut worker = Self {
            child,
            input: Some(input),
            output: BufReader::new(output),
        };
        match worker.read_reply().await {
            Ok(Reply::Ready {
                version: VERSION,
                yt_dlp_version,
            }) => Ok((worker, yt_dlp_version)),
            _ => Err(Fault::Startup),
        }
    }

    async fn read_reply(&mut self) -> Result<Reply, Fault> {
        let mut frame = Vec::new();
        (&mut self.output)
            .take((MAX_FRAME + 1) as u64)
            .read_until(b'\n', &mut frame)
            .await
            .map_err(|_| Fault::Transport)?;
        if frame.is_empty() {
            return Err(Fault::Transport);
        }
        if frame.len() > MAX_FRAME || !frame.ends_with(b"\n") {
            return Err(Fault::Protocol);
        }
        serde_json::from_slice(&frame).map_err(|_| Fault::Protocol)
    }

    async fn submit(&mut self, request: &Request<'_>) -> Result<Reply, Fault> {
        let mut frame = serde_json::to_vec(request).map_err(|_| Fault::Protocol)?;
        if frame.len() >= MAX_FRAME {
            return Err(Fault::Protocol);
        }
        frame.push(b'\n');
        self.input
            .as_mut()
            .ok_or(Fault::Transport)?
            .write_all(&frame)
            .await
            .map_err(|_| Fault::Transport)?;
        self.read_reply().await
    }

    async fn stop(mut self) {
        // Python exits its request loop on EOF. Drop forcibly stops an unresponsive worker.
        drop(self.input.take());
        let _ = timeout(Duration::from_millis(200), self.child.wait()).await;
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        if let Some(pid) = self.child.id() {
            // A canceled extraction may have launched a JavaScript helper in this group.
            unsafe { libc::kill(-(pid as libc::pid_t), libc::SIGKILL) };
        }
    }
}

#[derive(Default)]
struct Timing {
    queue_us: u128,
    startup_us: u128,
    job_us: u128,
    validation_us: u128,
}

pub(super) struct Pool {
    foreground: Mutex<Option<Worker>>,
    background: Vec<Mutex<Option<Worker>>>,
    shutdown: watch::Sender<bool>,
    cli_version: OnceCell<String>,
    unsupported: AtomicBool,
    prewarming: AtomicBool,
    next_id: AtomicU64,
    script: &'static str,
}

impl Pool {
    pub(super) fn new(background: usize) -> Self {
        Self {
            foreground: Mutex::new(None),
            background: (0..background).map(|_| Mutex::new(None)).collect(),
            shutdown: watch::channel(false).0,
            cli_version: OnceCell::new(),
            unsupported: AtomicBool::new(false),
            prewarming: AtomicBool::new(false),
            next_id: AtomicU64::new(1),
            script: SCRIPT,
        }
    }

    pub(super) async fn prewarm(&self, cli: &Path) {
        let mut shutdown = self.shutdown.subscribe();
        if self.prewarming.swap(true, Ordering::Relaxed) {
            return;
        }
        if let Ok(mut slot) = self.foreground.try_lock() {
            if slot.is_none() && !self.unsupported.load(Ordering::Relaxed) {
                *slot = self.prewarm_worker(cli, &mut shutdown).await;
            }
        }
        self.prewarming.store(false, Ordering::Relaxed);
    }

    async fn prewarm_worker(
        &self,
        cli: &Path,
        shutdown: &mut watch::Receiver<bool>,
    ) -> Option<Worker> {
        let start = Instant::now();
        let result = tokio::select! {
            biased;
            _ = shutdown.wait_for(|closed| *closed) => Err(Fault::Shutdown),
            result = self.start_with_timeout(cli) => result,
        };
        perf_log(
            "yt-dlp worker prewarm",
            Some(&format!(
                "startup_us={} fault={:?}",
                start.elapsed().as_micros(),
                result.as_ref().err(),
            )),
            None,
        );
        result.ok()
    }

    pub(super) async fn extract(
        &self,
        cli: &Path,
        video_id: &str,
        args: &[&str],
        background: bool,
        ready_only: bool,
        ttl: Duration,
        deadline: Instant,
    ) -> Result<Result<ResolvedStream, Failure>, Fault> {
        let mut shutdown = self.shutdown.subscribe();
        let start = Instant::now();
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let mut timings = Timing::default();
        let request = Request {
            version: VERSION,
            id,
            args,
        };
        let attempt = async {
            if self.unsupported.load(Ordering::Relaxed) {
                return Err(Fault::Unavailable);
            }
            let mut slot = if background {
                // The caller already holds a background permit. There is no second queue.
                self.background
                    .iter()
                    .find_map(|slot| slot.try_lock().ok())
                    .ok_or(Fault::Busy)?
            } else if ready_only {
                self.foreground.try_lock().map_err(|_| Fault::NotReady)?
            } else if let Ok(slot) = self.foreground.try_lock() {
                slot
            } else {
                if self.prewarming.load(Ordering::Relaxed) {
                    return Err(Fault::Prewarming);
                }
                self.foreground.lock().await
            };
            timings.queue_us = start.elapsed().as_micros();
            // On cancel, drop this process instead of ever reusing a partially read frame.
            let mut worker = match slot.take() {
                Some(worker) => worker,
                None if ready_only => return Err(Fault::NotReady),
                None => {
                    let start = Instant::now();
                    let result = self.start_with_timeout(cli).await;
                    timings.startup_us = start.elapsed().as_micros();
                    result?
                }
            };
            let start = Instant::now();
            let reply = worker.submit(&request).await;
            timings.job_us = start.elapsed().as_micros();
            let start = Instant::now();
            let result = match reply? {
                Reply::Success {
                    version: VERSION,
                    id: reply_id,
                    stream,
                } if reply_id == id => {
                    let validated = ResolvedStream::new(stream, ttl);
                    timings.validation_us = start.elapsed().as_micros();
                    Ok(validated.map_err(Fault::InvalidStream)?)
                }
                Reply::ExtractionError {
                    version: VERSION,
                    id: reply_id,
                    diagnostic,
                } if reply_id == id => Err(extractor_failure(&diagnostic)),
                _ => return Err(Fault::Protocol),
            };
            *slot = Some(worker);
            Ok(result)
        };
        let result = tokio::select! {
            biased;
            _ = shutdown.wait_for(|closed| *closed) => Err(Fault::Shutdown),
            result = timeout_at(deadline, attempt) => result.unwrap_or(Err(Fault::Timeout)),
        };
        perf_log("yt-dlp worker attempt", Some(&format!(
            "video_id={video_id} worker_id={id} background={background} ready_only={ready_only} queue_us={} startup_us={} job_us={} validation_us={} total_us={} fault={:?}",
            timings.queue_us, timings.startup_us, timings.job_us, timings.validation_us, start.elapsed().as_micros(), result.as_ref().err(),
        )), None);
        result
    }

    async fn start_with_timeout(&self, cli: &Path) -> Result<Worker, Fault> {
        let result = timeout(STARTUP_TIMEOUT, self.start(cli))
            .await
            .unwrap_or(Err(Fault::StartupTimeout));
        if matches!(result, Err(Fault::Unavailable | Fault::Version)) {
            self.unsupported.store(true, Ordering::Relaxed);
        }
        result
    }

    async fn start(&self, cli: &Path) -> Result<Worker, Fault> {
        // The embedding must resolve the same installed yt-dlp version as the configured CLI.
        let version = self.cli_version.get_or_try_init(|| async {
            let output = Command::new(cli)
                .arg("--version")
                .kill_on_drop(true)
                .output()
                .await
                .map_err(|_| Fault::Unavailable)?;
            let version = String::from_utf8(output.stdout).map_err(|_| Fault::Version)?;
            if !output.status.success() || version.trim().is_empty() {
                return Err(Fault::Version);
            }
            Ok(version.trim().to_owned())
        });
        let ((worker, embedded), cli_version) =
            tokio::try_join!(Worker::start(cli, self.script), version)?;
        if &embedded != cli_version {
            return Err(Fault::Version);
        }
        Ok(worker)
    }

    pub(super) async fn shutdown(&self) {
        self.shutdown.send_replace(true);
        for slot in std::iter::once(&self.foreground).chain(&self.background) {
            let worker = slot.lock().await.take();
            if let Some(worker) = worker {
                worker.stop().await;
            }
        }
    }
}

#[cfg(test)]
#[path = "ytdlp_worker_tests.rs"]
mod tests;
