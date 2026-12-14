//! `REX_TRACE_PIPE=1`: a line on stderr for every step by which terminal output becomes a
//! frame the UI holds, so a frozen window can be read as a sequence rather than a snapshot.
//!
//! Three links, one line each:
//!
//!   `frame`    the host worker stored a new frame for a block            (connection.rs)
//!   `wake`     it asked the UI to refresh that block, with the model's revision
//!   `wake!full` it could not: the block's one-slot wake channel already held a wake
//!   `refresh`  the UI thread copied a frame into its terminal, `new` or `same`  (term.rs)
//!
//! A healthy run alternates `frame` and `refresh ... new` for a block that is producing
//! output. What a freeze looks like is the question this trace exists to answer; the shapes
//! to look for:
//!   - `frame` lines continuing for a block with no `refresh` after them: the UI never
//!     copied (the wake thread is stuck, or `handle.update` is not running the closure);
//!   - `refresh ... same` in a long run: the UI is copying, but the frame it finds is the one
//!     it already had (the worker's frames are not reaching the model it reads);
//!   - nothing at all for a block the server is writing to: the worker is not producing
//!     frames.
//!
//! `wake!full` is normal in bursts and loses nothing: a wake left in the slot is consumed
//! after whatever frame was stored, so the next copy sees it. It is logged because a long
//! run of only `wake!full` would show the UI thread not draining.
//!
//! The last [`KEEP`] events are always kept in memory, and a stall report (`stall.rs`) carries
//! them, so a freeze leaves its last steps even when stderr goes nowhere (a desktop launch).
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

/// Whether events are recorded: always, so callers may skip work only for a detail no one
/// will read. Printing is [`printing`].
pub fn enabled() -> bool {
    true
}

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

/// `block` shortened to what tells blocks apart: the last segment of its ID.
pub fn block(id: &str) -> &str {
    id.rsplit(':').next().unwrap_or(id)
}
