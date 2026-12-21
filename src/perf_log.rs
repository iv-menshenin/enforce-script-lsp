//! Lightweight JSONL performance logger.
//!
//! Enabled only by `init()` (called from the LSP server entry point), so unit
//! tests never write logs. Default directory is `/var/logs/enforce-script-lsp`
//! (override with `ENFORCE_LSP_LOG_DIR`); if it is not writable, falls back to
//! `/tmp/enforce-script-lsp/logs`. One file per server run:
//! `lsp-<pid>-<epoch_ms>.jsonl`.

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use serde_json::{Map, Value};

static LOGGER: OnceLock<Mutex<Option<File>>> = OnceLock::new();
static START: OnceLock<Instant> = OnceLock::new();

fn epoch_ms() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
}

fn elapsed_ms(start: Instant) -> f64 {
    let ms = start.elapsed().as_secs_f64() * 1000.0;
    (ms * 1000.0).round() / 1000.0
}

/// Milliseconds since logger init (or since first call if `init` was skipped).
pub fn uptime_ms() -> f64 {
    START.get().map(|s| elapsed_ms(*s)).unwrap_or(0.0)
}

/// Helper for rounding a duration to microseconds (f64 milliseconds, 3 digits).
pub fn ms(start: Instant) -> f64 {
    elapsed_ms(start)
}

/// Resident set size of this process in MiB (Linux `/proc/self/status`).
/// Returns 0.0 on platforms without `/proc` or if reading fails.
pub fn rss_mb() -> f64 {
    let Ok(status) = std::fs::read_to_string("/proc/self/status") else {
        return 0.0;
    };
    for line in status.lines() {
        if let Some(rest) = line.strip_prefix("VmRSS:") {
            let kb: f64 = rest
                .split_whitespace()
                .next()
                .and_then(|v| v.parse::<f64>().ok())
                .unwrap_or(0.0);
            return (kb / 1024.0 * 10.0).round() / 10.0;
        }
    }
    0.0
}

#[cfg(target_env = "gnu")]
unsafe extern "C" {
    fn malloc_trim(pad: usize) -> i32;
}

/// Ask the system allocator to return freed heap pages to the OS (glibc only;
/// no-op elsewhere) and log the RSS before/after. Useful after large drops
/// (index/workspace rebuilds, environment cache clears) so freed arenas do not
/// keep the process RSS permanently high.
pub fn trim_memory(reason: &str) {
    let before = rss_mb();
    #[cfg(target_env = "gnu")]
    {
        let _ = unsafe { malloc_trim(0) };
    }
    let after = rss_mb();
    event(
        "memory.trim",
        serde_json::json!({
            "reason": reason,
            "before_mb": before,
            "after_mb": after,
        }),
    );
}

fn open_log_file() -> Option<(PathBuf, File)> {
    let candidates: Vec<PathBuf> = std::env::var_os("ENFORCE_LSP_LOG_DIR")
        .map(PathBuf::from)
        .into_iter()
        .chain([
            PathBuf::from("/var/logs/enforce-script-lsp"),
            PathBuf::from("/tmp/enforce-script-lsp/logs"),
        ])
        .collect();

    for dir in candidates {
        if std::fs::create_dir_all(&dir).is_err() {
            continue;
        }
        let file_name = format!("lsp-{}-{}.jsonl", std::process::id(), epoch_ms());
        let path = dir.join(file_name);
        match OpenOptions::new().create(true).append(true).open(&path) {
            Ok(file) => return Some((path, file)),
            Err(_) => continue,
        }
    }
    None
}

/// Enable performance logging for this process. Safe to call more than once.
pub fn init() {
    let _ = START.set(Instant::now());
    let _ = LOGGER.get_or_init(|| {
        let log = match open_log_file() {
            Some((path, mut file)) => {
                let mut map = Map::new();
                map.insert("path".to_string(), Value::String(path.display().to_string()));
                write_event_locked(&mut file, "logger.init", Value::Object(map));
                Some(file)
            }
            None => None,
        };
        Mutex::new(log)
    });
}

/// Write one JSON object line. No-op when logging was not initialized.
pub fn event(event: &str, fields: Value) {
    let Some(lock) = LOGGER.get() else {
        return;
    };
    let Ok(mut guard) = lock.lock() else {
        return;
    };
    if let Some(file) = guard.as_mut() {
        write_event_locked(file, event, fields);
    }
}

fn write_event_locked(file: &mut File, event: &str, fields: Value) {
    let mut map = Map::new();
    map.insert("ts_ms".to_string(), Value::from(epoch_ms() as u64));
    map.insert("uptime_ms".to_string(), Value::from(uptime_ms()));
    map.insert("pid".to_string(), Value::from(std::process::id()));
    map.insert("event".to_string(), Value::String(event.to_string()));
    if let Value::Object(fields) = fields {
        for (k, v) in fields {
            map.insert(k, v);
        }
    }
    let line = Value::Object(map).to_string();
    let _ = writeln!(file, "{}", line);
    let _ = file.flush();
}
