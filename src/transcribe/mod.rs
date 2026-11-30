//! Live meeting transcription with AssemblyAI Streaming v3, EU data zone only.
//!
//! Data flow: microphone + system audio (Mac) → 16 kHz mono PCM16 in 50 ms chunks →
//! `wss://streaming.eu.assemblyai.com/v3/ws` → turns with speaker labels and language →
//! the notch panel and local files (Markdown + JSON) in the app's data folder.
//! Nothing is stored by the provider beyond what the account's retention settings allow
//! (zero retention needs the account opted out of model training).

pub mod audio;
pub mod client;
pub mod detect;
pub mod model;
pub mod protocol;
pub mod service;
pub mod store;
pub mod usage;

/// One place for the provider settings, so swapping model or host is a one-line change.
pub mod config {
    /// EU data residency endpoint. There is no fallback to the US or edge endpoints.
    pub const HOST: &str = "streaming.eu.assemblyai.com";
    /// Streaming model. The docs (Nov 2026) list `assemblyai-stt-3-7-realtime` for
    /// notetakers with realtime speaker labels; `universal-streaming-multilingual`
    /// from the spec is no longer offered.
    pub const MODEL: &str = "assemblyai-stt-3-7-realtime";
    pub const SAMPLE_RATE: u32 = 16_000;
    /// 50 ms chunks: 800 samples, 1600 bytes (docs allow 20–1000 ms).
    pub const CHUNK_MS: u32 = 50;
    pub const CHUNK_SAMPLES: usize = (SAMPLE_RATE * CHUNK_MS / 1000) as usize;
    /// Pricing page (Nov 2026): $0.30/h model + $0.12/h speaker labels.
    pub const DEFAULT_RATE_PER_HOUR: f64 = 0.42;
    /// The microphone session needs no speaker labels: $0.30/h.
    pub const RATE_PLAIN_PER_HOUR: f64 = 0.30;
    pub const DEFAULT_MONTHLY_BUDGET: f64 = 15.0;
    /// Provider maximum session length is 3 hours; roll over to a new connection before.
    pub const MAX_SESSION_SECS: u64 = 3 * 3600;
    pub const ROLLOVER_AFTER_SECS: u64 = 3 * 3600 - 10 * 60;
    /// Audio kept in memory while reconnecting.
    pub const RECONNECT_BUFFER_SECS: usize = 60;
    /// Keychain account for the API key (never in settings files or logs).
    pub const KEYCHAIN_ACCOUNT: &str = "assemblyai-api-key";
    pub const STOP_TIMEOUT_SECS: u64 = 5;
    pub const COUNTDOWN_SECS: u64 = 30;
    /// Turns kept in memory for the view; the full transcript is on disk.
    pub const MAX_TURNS_IN_MEMORY: usize = 500;
}

static LOG_FILE: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();

/// Where log lines go: `<data folder>/transcription.log` (kept under 1 MB).
pub fn set_log_dir(dir: &std::path::Path) {
    let _ = LOG_FILE.set(dir.join("transcription.log"));
}

/// Metadata-only log line (never transcript text or audio): events, durations, error codes.
pub fn log(msg: &str) {
    let line = format!("{} {msg}", chrono::Local::now().format("%Y-%m-%d %H:%M:%S"));
    eprintln!("[transcription] {line}");
    if let Some(p) = LOG_FILE.get() {
        if std::fs::metadata(p).map(|m| m.len() > 1_000_000).unwrap_or(false) {
            let _ = std::fs::rename(p, p.with_extension("log.old"));
        }
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(p) {
            use std::io::Write;
            let _ = writeln!(f, "{line}");
        }
    }
}
