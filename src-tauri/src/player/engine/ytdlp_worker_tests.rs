use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;

use super::super::{ExtractionMode, YtDlpStreamCache};
use super::*;

const FIXTURE: &str = r#"
import json, os, pathlib, sys, time
def send(kind, **fields):
    print(json.dumps(dict(type=kind, version=1, **fields)), flush=True)
send('ready', yt_dlp_version='fixture')
for line in sys.stdin:
    req = json.loads(line)
    action = req['args'][-1].split('=')[-1]
    if action == 'fresh':
        assert '--check-formats' in req['args']
        assert '--retries' in req['args']
        assert 'youtube:player_client=visionos,tv_samsung' in req['args']
    if action == 'crash':
        sys.exit(2)
    if action == 'malformed':
        print('{bad response', flush=True)
        continue
    if action == 'oversized':
        print('x' * 65537, flush=True)
        continue
    if action.startswith('hold:'):
        pathlib.Path(action[5:]).write_text(str(os.getpid()))
        time.sleep(60)
    if action == 'extract_error':
        send('extraction_error', id=req['id'], diagnostic='HTTP Error 429')
        continue
    url = f'https://example.org/{os.getpid()}/{action}'
    if action == 'invalid':
        url = 'file:///local'
    if action == 'expired':
        url += '?expire=1'
    send('success', id=req['id'] + (action == 'wrong_id'), stream={
        'url': url, 'available_at': time.time() + 8 if action == 'readiness' else None})
"#;

struct Fixture {
    root: PathBuf,
    cli: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!("noctane-worker-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&root).unwrap();
        let cli = root.join("yt-dlp");
        std::fs::write(&cli, "#!/bin/sh\nif [ \"$1\" = --version ]; then echo fixture; exit; fi\necho '{\"url\":\"https://example.org/cli\"}'\n").unwrap();
        std::fs::set_permissions(&cli, std::fs::Permissions::from_mode(0o700)).unwrap();
        Self { root, cli }
    }

    fn pool(&self) -> Pool {
        Pool {
            script: FIXTURE,
            ..Pool::new(2)
        }
    }

    async fn job(
        &self,
        pool: &Pool,
        arg: &str,
        background: bool,
    ) -> Result<Result<ResolvedStream, Failure>, Fault> {
        pool.extract(
            &self.cli,
            "fixture",
            &[arg],
            background,
            false,
            Duration::from_secs(60),
            deadline(),
        )
        .await
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn deadline() -> Instant {
    Instant::now() + Duration::from_secs(5)
}

fn pid(stream: &ResolvedStream) -> &str {
    stream.url.split('/').nth(3).unwrap()
}

async fn worker_entered(path: &Path) -> String {
    timeout(Duration::from_secs(4), async {
        loop {
            if let Ok(pid) = tokio::fs::read_to_string(path).await {
                if !pid.is_empty() {
                    return pid;
                }
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("worker must enter the submitted extraction")
}

#[tokio::test]
async fn reuses_process_for_sequential_jobs_and_keeps_foreground_lane() {
    let fixture = Fixture::new();
    let pool = fixture.pool();
    let (a, b, foreground) = tokio::join!(
        fixture.job(&pool, "background_a", true),
        fixture.job(&pool, "background_b", true),
        fixture.job(&pool, "foreground", false),
    );
    let a = a.unwrap().unwrap();
    let b = b.unwrap().unwrap();
    let foreground = foreground.unwrap().unwrap();
    assert!(a.url.ends_with("/background_a"));
    assert!(b.url.ends_with("/background_b"));
    assert!(foreground.url.ends_with("/foreground"));
    assert_ne!(pid(&a), pid(&b));
    assert_ne!(pid(&a), pid(&foreground));
    assert_ne!(pid(&b), pid(&foreground));
    let next = fixture.job(&pool, "next", false).await.unwrap().unwrap();
    assert_eq!(pid(&next), pid(&foreground));
    assert!(next.url.ends_with("/next"));
    pool.shutdown().await;
}

#[tokio::test]
async fn cancellation_while_queued_and_extracting_cannot_reuse_a_partial_frame() {
    let fixture = Fixture::new();
    let pool = fixture.pool();
    let guard = pool.foreground.lock().await;
    {
        let queued = fixture.job(&pool, "never_submitted", false);
        tokio::pin!(queued);
        tokio::select! {
            biased;
            _ = &mut queued => panic!("a queued job cannot run while the lane lock is held"),
            _ = std::future::ready(()) => {},
        }
    }
    drop(guard);

    let marker = fixture.root.join("active");
    let action = format!("hold:{}", marker.display());
    let killed = {
        let active = fixture.job(&pool, &action, false);
        tokio::pin!(active);
        tokio::select! {
            _ = &mut active => panic!("fixture must still be doing the canceled job"),
            pid = worker_entered(&marker) => pid,
        }
    };
    let next = fixture
        .job(&pool, "replacement", false)
        .await
        .unwrap()
        .unwrap();
    assert!(next.url.ends_with("/replacement"));
    assert_ne!(pid(&next), killed);
    pool.shutdown().await;
}

#[tokio::test]
async fn crash_and_invalid_or_malformed_worker_results_use_cli_fallback() {
    let fixture = Fixture::new();
    let cache = YtDlpStreamCache {
        worker: Some(fixture.pool()),
        ..YtDlpStreamCache::new(2)
    };
    for action in [
        "crash",
        "invalid",
        "expired",
        "malformed",
        "oversized",
        "wrong_id",
    ] {
        let stream = cache
            .extract_with_clients(action, &fixture.cli, ExtractionMode::Unchecked, true, false)
            .await
            .unwrap();
        assert_eq!(stream.url, "https://example.org/cli", "action: {action}");
    }
    let stream = cache
        .extract_with_clients(
            "restarted",
            &fixture.cli,
            ExtractionMode::Unchecked,
            true,
            false,
        )
        .await
        .unwrap();
    assert!(stream.url.ends_with("/restarted"));
    cache.worker.as_ref().unwrap().shutdown().await;
}

#[tokio::test]
async fn prewarm_publishes_only_after_handshake_and_does_not_delay_play() {
    let fixture = Fixture::new();
    let marker = fixture.root.join("release");
    let script = format!(
        "import pathlib, time\nwhile not pathlib.Path({:?}).exists():\n    time.sleep(0.005)\n{}",
        marker.display().to_string(),
        FIXTURE,
    );
    let pool = Pool {
        script: Box::leak(script.into_boxed_str()),
        ..fixture.pool()
    };
    let prewarm = pool.prewarm(&fixture.cli);
    let play = async {
        while !pool.prewarming.load(Ordering::Relaxed) {
            tokio::task::yield_now().await;
        }
        assert_eq!(
            fixture.job(&pool, "first", false).await.unwrap_err(),
            Fault::Prewarming
        );
        std::fs::write(&marker, "").unwrap();
    };
    tokio::join!(prewarm, play);
    let warmed = pool
        .foreground
        .lock()
        .await
        .as_ref()
        .unwrap()
        .child
        .id()
        .unwrap();
    let stream = fixture
        .job(&pool, "after_ready", false)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(pid(&stream), warmed.to_string());
    pool.shutdown().await;
}

#[tokio::test]
async fn checked_recovery_uses_the_existing_worker_or_cli_without_spawning() {
    let fixture = Fixture::new();
    let cache = YtDlpStreamCache {
        worker: Some(fixture.pool()),
        ..YtDlpStreamCache::new(2)
    };
    let worker = cache.worker.as_ref().unwrap();
    let cli = cache
        .extract_with_clients(
            "no_worker",
            &fixture.cli,
            ExtractionMode::Checked,
            false,
            false,
        )
        .await
        .unwrap();
    assert_eq!(cli.url, "https://example.org/cli");
    assert!(worker.foreground.lock().await.is_none());
    worker.prewarm(&fixture.cli).await;
    let before = cache
        .extract_with_clients(
            "primary",
            &fixture.cli,
            ExtractionMode::Unchecked,
            true,
            false,
        )
        .await
        .unwrap();
    let checked = cache
        .extract_with_clients("fresh", &fixture.cli, ExtractionMode::Checked, false, false)
        .await
        .unwrap();
    assert_eq!(pid(&before), pid(&checked));
    assert!(checked.url.ends_with("/fresh"));
    let cli = cache
        .extract_with_clients(
            "malformed",
            &fixture.cli,
            ExtractionMode::Checked,
            false,
            false,
        )
        .await
        .unwrap();
    assert_eq!(cli.url, "https://example.org/cli");
    assert!(worker.foreground.lock().await.is_none());
    worker.shutdown().await;
}

#[tokio::test]
async fn prewarm_version_mismatch_leaves_cli_playback_available() {
    let fixture = Fixture::new();
    let script = "print('{\"type\":\"ready\",\"version\":1,\"yt_dlp_version\":\"other\"}', flush=True)\ninput()";
    let pool = Pool {
        script,
        ..fixture.pool()
    };
    let cache = YtDlpStreamCache {
        worker: Some(pool),
        ..YtDlpStreamCache::new(2)
    };
    let worker = cache.worker.as_ref().unwrap();
    worker.prewarm(&fixture.cli).await;
    assert!(worker.foreground.lock().await.is_none());
    assert!(worker.unsupported.load(Ordering::Relaxed));
    let stream = cache
        .extract_with_clients(
            "fallback",
            &fixture.cli,
            ExtractionMode::Unchecked,
            true,
            false,
        )
        .await
        .unwrap();
    assert_eq!(stream.url, "https://example.org/cli");
    worker.shutdown().await;
}

#[tokio::test]
async fn worker_uses_rust_readiness_and_preserves_a_classified_extraction_failure() {
    let fixture = Fixture::new();
    let pool = fixture.pool();
    let stream = fixture
        .job(&pool, "readiness", false)
        .await
        .unwrap()
        .unwrap();
    assert!(stream.ready_at.unwrap() > std::time::Instant::now());
    assert!(stream.is_fresh());
    let error = fixture
        .job(&pool, "extract_error", false)
        .await
        .unwrap()
        .unwrap_err();
    assert_eq!(error, Failure::Http(429));
    let next = fixture.job(&pool, "next", false).await.unwrap().unwrap();
    assert_eq!(pid(&stream), pid(&next));
    pool.shutdown().await;
}

#[tokio::test]
async fn timed_out_job_discards_the_process_and_releases_the_lane() {
    let fixture = Fixture::new();
    let pool = fixture.pool();
    let before = fixture.job(&pool, "ready", false).await.unwrap().unwrap();
    let marker = fixture.root.join("timeout");
    let action = format!("hold:{}", marker.display());
    let args = [action.as_str()];
    let job = pool.extract(
        &fixture.cli,
        "fixture",
        &args,
        false,
        false,
        Duration::from_secs(60),
        Instant::now() + Duration::from_millis(500),
    );
    let (result, active_pid) = tokio::join!(job, worker_entered(&marker));
    assert_eq!(result.unwrap_err(), Fault::Timeout);
    assert_eq!(active_pid, pid(&before));
    let after = fixture.job(&pool, "next", false).await.unwrap().unwrap();
    assert_ne!(pid(&after), pid(&before));
    pool.shutdown().await;
}

#[tokio::test]
async fn shutdown_interrupts_an_active_job_and_reaps_idle_worker() {
    let fixture = Fixture::new();
    let pool = fixture.pool();
    let idle = fixture.job(&pool, "idle", true).await.unwrap().unwrap();
    let marker = fixture.root.join("shutdown");
    let action = format!("hold:{}", marker.display());
    let active = fixture.job(&pool, &action, false);
    let shutdown = async {
        let pid = worker_entered(&marker).await;
        pool.shutdown().await;
        pid
    };
    let (result, active_pid) = tokio::join!(active, shutdown);
    assert_eq!(result.unwrap_err(), Fault::Shutdown);
    assert_eq!(
        fixture.job(&pool, "closed", false).await.unwrap_err(),
        Fault::Shutdown
    );
    for id in [pid(&idle), &active_pid] {
        timeout(Duration::from_secs(2), async {
            while Path::new("/proc").join(id).exists() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("worker must be reaped");
    }
}
