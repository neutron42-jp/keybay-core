use std::fs::OpenOptions;
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};

use serde::Serialize;

#[derive(Debug, Clone, Serialize)]
pub struct SessionLogRecord {
    pub session_id: u64,
    pub epoch: u64,
    pub event: String,
    pub detail: serde_json::Value,
}

/// Non-blocking append-only JSONL logger (dsh-style session log).
pub struct SessionLogger {
    enabled: Arc<AtomicBool>,
    tx: mpsc::SyncSender<SessionLogRecord>,
}

impl SessionLogger {
    pub fn new(log_path: PathBuf, initially_enabled: bool) -> Self {
        let enabled = Arc::new(AtomicBool::new(initially_enabled));
        let (tx, rx) = mpsc::sync_channel::<SessionLogRecord>(1024);

        let _ = std::thread::Builder::new()
            .name("keybay-jsonl-log".into())
            .spawn(move || {
                let mut file = None;
                while let Ok(rec) = rx.recv() {
                    if file.is_none() {
                        if let Some(parent) = log_path.parent() {
                            let _ = std::fs::create_dir_all(parent);
                        }
                        file = OpenOptions::new()
                            .create(true)
                            .append(true)
                            .open(&log_path)
                            .ok();
                    }
                    if let Some(f) = file.as_mut()
                        && let Ok(line) = serde_json::to_string(&rec)
                    {
                        let _ = writeln!(f, "{line}");
                    }
                }
            });

        Self { enabled, tx }
    }

    pub fn set_enabled(&self, enabled: bool) {
        self.enabled.store(enabled, Ordering::Relaxed);
    }

    pub fn log(&self, session_id: u64, epoch: u64, event: &str, detail: serde_json::Value) {
        if !self.enabled.load(Ordering::Relaxed) {
            return;
        }
        let _ = self.tx.try_send(SessionLogRecord {
            session_id,
            epoch,
            event: event.to_string(),
            detail,
        });
    }
}
