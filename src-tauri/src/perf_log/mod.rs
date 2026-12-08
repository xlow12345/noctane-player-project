//! Persistent performance logging module.
//!
//! Writes pipe-delimited log lines to:
//!   %APPDATA%\com.noctane.musicplayer\logs\performance.log
//!
//! Each line: timestamp|elapsed_ms|op_id|provider|event|details

pub mod commands;

pub use perf_log_core::*;

// Re-export everything from the inline module below
mod perf_log_core {
    use std::fs::{self, File, OpenOptions};
    use std::io::{BufWriter, Write};
    use std::path::PathBuf;
    use std::sync::{Mutex, OnceLock};
    use std::time::{SystemTime, UNIX_EPOCH, Instant};

    use chrono::{DateTime, Utc};
    use uuid::Uuid;

    const MAX_LOG_SIZE: u64 = 10 * 1024 * 1024; // 10 MB
    const MAX_ROTATED_FILES: usize = 3;
    const LOG_DIR_NAME: &str = "com.noctane.musicplayer";
    const LOG_SUBDIR: &str = "logs";
    const LOG_FILE_NAME: &str = "performance.log";

    #[derive(Clone, Debug)]
    pub struct PerfEntry {
        pub op_id: String,
        pub elapsed_ms: u64,
        pub provider: Option<String>,
        pub event: String,
        pub details: Option<String>,
    }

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

        pub fn is_cold_start(&self) -> bool {
            self.is_cold_start
        }

        pub fn start_time(&self) -> Instant {
            self.start_time
        }
    }

    static PERF_LOGGER: OnceLock<PerfLogger> = OnceLock::new();

    pub fn init() -> std::io::Result<()> {
        PERF_LOGGER
            .set(PerfLogger::new()?)
            .map_err(|_| {
                std::io::Error::new(std::io::ErrorKind::AlreadyExists, "perf logger already initialized")
            })
    }

    pub fn get() -> Option<&'static PerfLogger> {
        PERF_LOGGER.get()
    }

    pub fn new_op_id() -> String {
        Uuid::new_v4().to_string()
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
