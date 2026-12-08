//! Persistent performance logging for Noctane.
//!
//! Writes pipe-delimited log lines to:
//!   %APPDATA%\com.noctane.musicplayer\logs\performance.log
//!
//! Each line: timestamp|elapsed_ms|op_id|provider|event|details
//!
//! Works in both debug and release builds. No sensitive data is logged.

use std::fs::{self, File, OpenOptions};
use std::io::{BufWriter, Write};
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use std::time::{Instant, SystemTime};

use chrono::{DateTime, Utc};
use serde::Deserialize;
use uuid::Uuid;

const MAX_LOG_SIZE: u64 = 10 * 1024 * 1024; // 10 MB
const MAX_ROTATED_FILES: usize = 3;
const LOG_DIR_NAME: &str = "com.noctane.musicplayer";
const LOG_SUBDIR: &str = "logs";
const LOG_FILE_NAME: &str = "performance.log";

/// A single performance log entry.
#[derive(Clone, Debug)]
pub struct PerfEntry {
    pub op_id: String,
    pub elapsed_ms: u128,
    pub provider: Option<String>,
    pub event: String,
    pub details: Option<String>,
}

/// Thread-safe persistent performance logger.
pub struct PerfLogger {
    writer: Mutex<Option<BufWriter<File>>>,
    log_dir: PathBuf,
    start_time: Instant,
    is_cold_start: bool,
}

impl PerfLogger {
    pub fn new() -> std::io::Result<Self> {
        let appdata = std::env::var_os("APPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| std::env::temp_dir());
        let log_dir = appdata.join(LOG_DIR_NAME).join(LOG_SUBDIR);
        fs::create_dir_all(&log_dir)?;

        let log_path = log_dir.join(LOG_FILE_NAME);
        let is_cold_start = !log_path.exists();

        let writer = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&log_path)
            .map(BufWriter::new)?;

        Ok(Self {
            writer: Mutex::new(Some(writer)),
            log_dir,
            start_time: Instant::now(),
            is_cold_start,
        })
    }

    /// Write one entry to the log file. Rotates if the file exceeds MAX_LOG_SIZE.
    pub fn log(&self, entry: PerfEntry) {
        let dt: DateTime<Utc> = SystemTime::now().into();
        let timestamp = dt.format("%Y-%m-%d %H:%M:%S%.3f").to_string();
        let elapsed_ms = self.start_time.elapsed().as_millis() as u64;
        let provider = entry.provider.as_deref().unwrap_or("-");
        let details = entry.details.as_deref().unwrap_or("-");
        let line = format!(
            "{}|{}|{}|{}|{}|{}\n",
            timestamp, elapsed_ms, entry.op_id, provider, entry.event, details
        );

        // Check size outside the lock to avoid deadlock during rotation.
        let needs_rotation = {
            let writer = self.writer.lock().unwrap();
            if let Some(w) = writer.as_ref() {
                w.get_ref()
                    .metadata()
                    .map(|m| m.len() > MAX_LOG_SIZE)
                    .unwrap_or(false)
            } else {
                false
            }
        };

        if needs_rotation {
            self.rotate();
        }

        let mut writer = self.writer.lock().unwrap();
        if let Some(w) = writer.as_mut() {
            let _ = w.write_all(line.as_bytes());
            let _ = w.flush();
        }
    }

    fn rotate(&self) {
        for i in (0..MAX_ROTATED_FILES).rev() {
            let from = if i == 0 {
                self.log_dir.join(LOG_FILE_NAME)
            } else {
                self.log_dir.join(format!("{}.{}", LOG_FILE_NAME, i))
            };
            let to = self.log_dir.join(format!("{}.{}", LOG_FILE_NAME, i + 1));
            if from.exists() {
                let _ = fs::rename(&from, &to);
            }
        }
        let file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.log_dir.join(LOG_FILE_NAME))
            .map(BufWriter::new);
        if let Ok(f) = file {
            *self.writer.lock().unwrap() = Some(f);
        }
    }

    pub fn log_dir(&self) -> &PathBuf {
        &self.log_dir
    }

    pub fn log_path(&self) -> PathBuf {
        self.log_dir.join(LOG_FILE_NAME)
    }

    pub fn is_cold_start(&self) -> bool {
        self.is_cold_start
    }

    pub fn start_time(&self) -> Instant {
        self.start_time
    }
}

/// Global singleton access point for internal Rust code.
static PERF_LOGGER: OnceLock<PerfLogger> = OnceLock::new();

/// Initialize the global logger (called once from lib.rs setup).
pub fn init() -> std::io::Result<()> {
    PERF_LOGGER.set(PerfLogger::new()?).map_err(|_| {
        std::io::Error::new(
            std::io::ErrorKind::AlreadyExists,
            "perf logger already initialized",
        )
    })
}

/// Get the global logger, if initialized.
pub fn get() -> Option<&'static PerfLogger> {
    PERF_LOGGER.get()
}

/// Generate a new operation ID.
pub fn new_op_id() -> String {
    Uuid::new_v4().to_string()
}

/// Request from the frontend to log a performance event.
#[derive(Debug, Deserialize)]
pub struct LogEventRequest {
    pub op_id: String,
    pub provider: Option<String>,
    pub event: String,
    pub details: Option<String>,
}

/// Log a performance event from the frontend.
#[tauri::command]
pub fn perf_log_event(req: LogEventRequest) {
    if let Some(logger) = PERF_LOGGER.get() {
        logger.log(PerfEntry {
            op_id: req.op_id,
            elapsed_ms: 0,
            provider: req.provider,
            event: req.event,
            details: req.details,
        });
    }
}

/// Open the log folder in the system file explorer.
#[tauri::command]
pub fn perf_log_open_folder() -> Result<String, String> {
    if let Some(logger) = PERF_LOGGER.get() {
        let dir = logger.log_dir().clone();
        let dir_str = dir.to_string_lossy().to_string();
        let dir_clone = dir;
        tauri::async_runtime::spawn(async move {
            #[cfg(target_os = "windows")]
            {
                let _ = std::process::Command::new("explorer")
                    .arg(&dir_clone)
                    .spawn();
            }
            #[cfg(not(target_os = "windows"))]
            {
                let _ = std::process::Command::new("xdg-open")
                    .arg(&dir_clone)
                    .spawn();
            }
        });
        Ok(dir_str)
    } else {
        Err("performance logger not initialized".into())
    }
}

/// Export a compact diagnostic report for the last 3 playback attempts.
/// Includes prefetch events, cache hit/miss, yt-dlp timing, semaphore waits,
/// mpv loadfile timing, and playback-start timing, all correlated by video_id
/// and op_id. Limited to 100 KB.
#[tauri::command]
pub fn perf_log_export() -> Result<String, String> {
    if let Some(logger) = PERF_LOGGER.get() {
        let log_path = logger.log_path();
        let log_content = std::fs::read_to_string(&log_path)
            .map_err(|e| format!("failed to read performance log: {e}"))?;

        let export_path = logger.log_dir().join("playback-diagnostics.txt");

        // Parse all log lines into entries: (timestamp, elapsed_ms, op_id, provider, event, details)
        let mut entries: Vec<(String, String, String, String, String, String)> = Vec::new();
        for line in log_content.lines() {
            if line.is_empty() {
                continue;
            }
            let parts: Vec<&str> = line.splitn(6, '|').collect();
            if parts.len() >= 6 {
                entries.push((
                    parts[0].to_string(), // timestamp
                    parts[1].to_string(), // elapsed_ms
                    parts[2].to_string(), // op_id
                    parts[3].to_string(), // provider
                    parts[4].to_string(), // event
                    parts[5].to_string(), // details
                ));
            }
        }

        // Find the last 3 playback attempts: events whose event name contains "play"
        // (e.g. "playback.play_started", "playback.play_completed") but not prefetch events.
        let playback_indices: Vec<usize> = entries
            .iter()
            .enumerate()
            .filter(|(_, e)| {
                let ev = &e.4;
                ev.contains("play") && !ev.contains("prefetch")
            })
            .map(|(i, _)| i)
            .collect();

        let last_3_playbacks: Vec<usize> = playback_events_last_n(&playback_indices, 3);

        // Collect op_ids from those playback events
        let playback_op_ids: std::collections::HashSet<String> = last_3_playbacks
            .iter()
            .filter_map(|i| {
                let op_id = entries[*i].2.clone();
                if op_id.is_empty() {
                    None
                } else {
                    Some(op_id)
                }
            })
            .collect();

        // Extract video_ids from details of all events (not just playback events)
        let mut video_ids: std::collections::HashSet<String> = std::collections::HashSet::new();
        for entry in &entries {
            if let Some(vid) = extract_video_id(&entry.5) {
                video_ids.insert(vid);
            }
        }

        // Select relevant entries:
        // 1. The playback events themselves
        // 2. All events with matching op_ids
        // 3. All events mentioning any of the video_ids
        let mut selected: std::collections::HashSet<usize> = std::collections::HashSet::new();
        for i in &last_3_playbacks {
            selected.insert(*i);
        }
        for (i, entry) in entries.iter().enumerate() {
            if playback_op_ids.contains(&entry.2) {
                selected.insert(i);
            }
            for vid in &video_ids {
                if entry.5.contains(&format!("video_id={vid}")) {
                    selected.insert(i);
                }
            }
        }

        // Sort selected indices to preserve original chronological order
        let mut selected_sorted: Vec<usize> = selected.into_iter().collect();
        selected_sorted.sort();

        // Build output, limit to 100 KB
        const MAX_BYTES: usize = 100 * 1024;
        let mut out = String::new();
        out.push_str("=== Noctane Playback Diagnostics (Compact) ===\n");
        out.push_str("Last 3 playback attempts with correlated events\n\n");

        let mut bytes_written = out.len();
        for i in selected_sorted {
            let entry = &entries[i];
            let line = format!(
                "{}|{}|{}|{}|{}|{}\n",
                entry.0, entry.1, entry.2, entry.3, entry.4, entry.5
            );
            if bytes_written + line.len() > MAX_BYTES {
                out.push_str("\n[... truncated to 100 KB ...]\n");
                break;
            }
            out.push_str(&line);
            bytes_written += line.len();
        }

        std::fs::write(&export_path, out)
            .map_err(|e| format!("failed to write diagnostics file: {e}"))?;

        Ok(export_path.to_string_lossy().to_string())
    } else {
        Err("performance logger not initialized".into())
    }
}

/// Return the last n indices from a sorted vec.
fn playback_events_last_n(indices: &[usize], n: usize) -> Vec<usize> {
    let start = indices.len().saturating_sub(n);
    indices[start..].to_vec()
}

/// Extract a YouTube video ID from a details string like "video_id=abc123 def=456".
fn extract_video_id(details: &str) -> Option<String> {
    let prefix = "video_id=";
    let pos = details.find(prefix)?;
    let start = pos + prefix.len();
    let end = details[start..]
        .find(|c: char| c.is_whitespace())
        .unwrap_or(details[start..].len());
    let vid = &details[start..start + end];
    if vid.is_empty() {
        None
    } else {
        Some(vid.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generates_op_ids() {
        let id1 = new_op_id();
        let id2 = new_op_id();
        assert_ne!(id1, id2);
        assert_eq!(id1.len(), 36);
    }
}
