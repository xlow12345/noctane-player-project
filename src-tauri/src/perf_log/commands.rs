//! Performance logging commands for Tauri IPC.
//!
//! Frontend calls these to log frontend-side timing events.
//! Backend code calls perf_log::get().log(...) directly.

use serde::Deserialize;

use crate::perf_log::{PerfEntry, PerfLogger};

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
    if let Some(logger) = crate::perf_log::get() {
        logger.log(PerfEntry {
            op_id: req.op_id,
            elapsed_ms: 0, // filled in by log()
            provider: req.provider,
            event: req.event,
            details: req.details,
        });
    }
}

/// Open the log folder in the system file explorer.
#[tauri::command]
pub fn perf_log_open_folder() -> Result<String, String> {
    if let Some(logger) = crate::perf_log::get() {
        let dir = logger.log_dir().clone();
        let dir_str = dir.to_string_lossy().to_string();
        let dir_clone = dir;
        tauri::async_runtime::spawn(async move {
            #[cfg(target_os = "windows")]
            {
                let _ = std::process::Command::new("explorer").arg(&dir_clone).spawn();
            }
            #[cfg(not(target_os = "windows"))]
            {
                let _ = std::process::Command::new("xdg-open").arg(&dir_clone).spawn();
            }
        });
        Ok(dir_str)
    } else {
        Err("performance logger not initialized".into())
    }
}
