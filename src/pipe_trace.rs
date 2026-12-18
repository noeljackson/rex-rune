//! Recent events a stall report carries (`stall.rs`): the last [`KEEP`] are always kept in
//! memory, so a freeze leaves its last steps even when stderr goes nowhere (a desktop launch).
//! `REX_TRACE_PIPE` (anything but `0`) also prints every line to stderr.
use std::collections::VecDeque;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
static START: Mutex<Option<Instant>> = Mutex::new(None);
static SEQ: AtomicU64 = AtomicU64::new(0);

/// Events kept in memory for a stall report.
pub const KEEP: usize = 400;
static RECENT: Mutex<VecDeque<String>> = Mutex::new(VecDeque::new());

/// Whether events are also printed to stderr. Read once; the variable is not looked at again.
pub fn printing() -> bool {
    *ENABLED.get_or_init(|| std::env::var_os("REX_TRACE_PIPE").is_some_and(|v| v != "0"))
}

/// The last [`KEEP`] events, oldest first.
pub fn recent() -> Vec<String> {
    RECENT
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .cloned()
        .collect()
}

/// One trace line: milliseconds since the first line, a sequence number, `what`, and `detail`.
pub fn event(what: &str, detail: impl std::fmt::Display) {
    // The first call sets the clock. A lock on every line is fine: this is a diagnostic.
    let ms = {
        let mut start = START.lock().unwrap_or_else(|e| e.into_inner());
        let start = start.get_or_insert_with(Instant::now);
        start.elapsed().as_millis()
    };
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    let line = format!("rex-pipe +{ms:>8}ms #{seq:<6} {what:<10} {detail}");
    if printing() {
        eprintln!("{line}");
    }
    let mut recent = RECENT.lock().unwrap_or_else(|e| e.into_inner());
    if recent.len() == KEEP {
        recent.pop_front();
    }
    recent.push_back(line);
}
