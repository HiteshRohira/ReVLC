//! Opt-in local performance instrumentation, active only when `REVLC_PERF_LOG`
//! is set in the environment. Zero I/O and negligible overhead otherwise.

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::sync::{Mutex, OnceLock};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

struct Logger {
    t0: Instant,
    file: Mutex<File>,
}

static LOGGER: OnceLock<Option<Logger>> = OnceLock::new();

fn unix_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

/// Initializes process-wide perf logging at process entry.
pub fn init() {
    let _ = LOGGER.get_or_init(|| {
        let path = std::env::var_os("REVLC_PERF_LOG")?;
        if path.is_empty() {
            return None;
        }
        let file = OpenOptions::new().create(true).append(true).open(path).ok()?;
        let logger = Logger { t0: Instant::now(), file: Mutex::new(file) };
        let pid = std::process::id();
        let line = json!({
            "ts_ms": 0.0,
            "wall_ms": unix_ms(),
            "pid": pid,
            "phase": "process_start",
            "detail": {
                "args": std::env::args().skip(1).collect::<Vec<_>>(),
                "version": env!("CARGO_PKG_VERSION"),
                "debug": cfg!(debug_assertions),
            }
        });
        if let Ok(mut f) = logger.file.lock() {
            let _ = writeln!(f, "{line}");
            let _ = f.flush();
        }
        Some(logger)
    });
}

#[inline]
pub fn enabled() -> bool {
    LOGGER.get().is_some_and(Option::is_some)
}

pub fn mark(phase: &str, dur_ms: Option<f64>, detail: Value) {
    let Some(Some(logger)) = LOGGER.get() else { return };
    let ts_ms = (logger.t0.elapsed().as_secs_f64() * 1000.0 * 1000.0).round() / 1000.0;
    let mut obj = serde_json::Map::new();
    obj.insert("ts_ms".into(), json!(ts_ms));
    obj.insert("wall_ms".into(), json!(unix_ms()));
    obj.insert("pid".into(), json!(std::process::id()));
    obj.insert("phase".into(), json!(phase));
    if let Some(d) = dur_ms {
        obj.insert("dur_ms".into(), json!((d * 1000.0).round() / 1000.0));
    }
    if !detail.is_null() {
        obj.insert("detail".into(), detail);
    }
    if let Ok(mut f) = logger.file.lock() {
        let _ = writeln!(f, "{}", Value::Object(obj));
        let _ = f.flush();
    }
}

pub struct Span {
    phase: &'static str,
    start: Option<Instant>,
}

impl Span {
    #[inline]
    pub fn start(phase: &'static str) -> Self {
        Self { phase, start: enabled().then(Instant::now) }
    }

    #[inline]
    pub fn end(self) {
        self.end_with(Value::Null);
    }

    #[inline]
    pub fn end_with(self, detail: Value) {
        if let Some(t) = self.start {
            mark(self.phase, Some(t.elapsed().as_secs_f64() * 1000.0), detail);
        }
    }
}
