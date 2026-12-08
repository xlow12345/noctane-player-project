//! Persistent artwork debug logging for Noctane.
//!
//! Writes pipe-delimited log lines to:
//!   %APPDATA%\com.noctane.musicplayer\logs\artwork-debug.log
//!
//! Each line: timestamp|stage|details
//!
//! Works in both debug and release builds. No sensitive data is logged.

use std::fs::{self, File, OpenOptions};
use std::io::{BufWriter, Write};
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use std::time::SystemTime;

use chrono::{DateTime, Utc};

const MAX_LOG_SIZE: u64 = 10 * 1024 * 1024; // 10 MB
const MAX_ROTATED_FILES: usize = 3;
const LOG_DIR_NAME: &str = "com.noctane.musicplayer";
const LOG_SUBDIR: &str = "logs";
const LOG_FILE_NAME: &str = "artwork-debug.log";

/// Thread-safe persistent artwork debug logger.
pub struct ArtworkLog {
    writer: Mutex<Option<BufWriter<File>>>,
    log_dir: PathBuf,
}

impl ArtworkLog {
    pub fn new() -> std::io::Result<Self> {
        let appdata = std::env::var_os("APPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| std::env::temp_dir());
        let log_dir = appdata.join(LOG_DIR_NAME).join(LOG_SUBDIR);
        fs::create_dir_all(&log_dir)?;

        let log_path = log_dir.join(LOG_FILE_NAME);
        let writer = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&log_path)
            .map(BufWriter::new)?;

        Ok(Self {
            writer: Mutex::new(Some(writer)),
            log_dir,
        })
    }

    /// Write one entry to the log file with a timestamp. Rotates if needed.
    pub fn log(&self, stage: &str, details: &str) {
        let dt: DateTime<Utc> = SystemTime::now().into();
        let timestamp = dt.format("%Y-%m-%d %H:%M:%S%.3f").to_string();
        let line = format!("{}|{}|{}\n", timestamp, stage, details);

        // Check size outside the lock.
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
}

/// Global singleton access point.
static ARTWORK_LOG: OnceLock<ArtworkLog> = OnceLock::new();

/// Initialize the global artwork log (called once from lib.rs setup).
pub fn init() -> std::io::Result<()> {
    ARTWORK_LOG.set(ArtworkLog::new()?).map_err(|_| {
        std::io::Error::new(
            std::io::ErrorKind::AlreadyExists,
            "artwork log already initialized",
        )
    })
}

/// Get the global artwork log, if initialized.
pub fn get() -> Option<&'static ArtworkLog> {
    ARTWORK_LOG.get()
}

/// Write a diagnostic entry from Rust backend code.
pub fn log_artwork(stage: &str, details: &str) {
    if let Some(log) = ARTWORK_LOG.get() {
        log.log(stage, details);
    }
}

/// Write an entry and also print to stderr (for development visibility).
pub fn log_artwork_verbose(stage: &str, details: &str) {
    eprintln!("[noctane:diag:artwork] {} | {}", stage, details);
    if let Some(log) = ARTWORK_LOG.get() {
        log.log(stage, details);
    }
}

/// Request from the frontend to write a diagnostic entry.
#[derive(Debug, serde::Deserialize)]
pub struct ArtworkLogEntryRequest {
    pub stage: String,
    pub details: String,
}

/// Log an artwork diagnostic event from the frontend.
#[tauri::command]
pub fn artwork_log_write(req: ArtworkLogEntryRequest) {
    if let Some(log) = ARTWORK_LOG.get() {
        log.log(&req.stage, &req.details);
    }
}

/// Open the artwork debug log file in Notepad.
#[tauri::command]
pub fn artwork_log_open() -> Result<String, String> {
    if let Some(log) = ARTWORK_LOG.get() {
        let path = log.log_path().clone();
        let path_str = path.to_string_lossy().to_string();
        let path_clone = path;
        tauri::async_runtime::spawn(async move {
            #[cfg(target_os = "windows")]
            {
                let _ = std::process::Command::new("notepad")
                    .arg(&path_clone)
                    .spawn();
            }
            #[cfg(not(target_os = "windows"))]
            {
                let _ = std::process::Command::new("xdg-open")
                    .arg(&path_clone)
                    .spawn();
            }
        });
        Ok(path_str)
    } else {
        Err("artwork log not initialized".into())
    }
}
