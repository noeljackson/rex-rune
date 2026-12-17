//! Whether the threads a window depends on are still running, and a record when one stops.
//!
//! A frozen window has more than one cause, and the process is usually restarted before anyone
//! can look at it. So the client watches itself: each thread that must keep running stamps a
//! [`Beat`], a watcher thread checks the stamps, and when one stops for [`STALL`] it writes a
//! report under `$XDG_STATE_HOME/rex-rune/stalls/` (default `~/.local/state`). The report
//! holds which thread stopped, the last pipeline events (`pipe_trace`), and every thread's
//! stack, read with `gdb` when it is installed. A host worker that stops is also restarted, so
//! its panes come back without restarting the client.
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::{Duration, Instant};

/// How long a thread may go without its beat before it counts as stopped. Far past anything
/// a healthy thread does: the host worker's executor runs every second, and the UI thread
/// drains a probe within a frame or two even while it waits on the GPU.
pub const STALL: Duration = Duration::from_secs(20);
/// How often the watcher checks.
const EVERY: Duration = Duration::from_secs(2);
/// Reports kept; the oldest go first.
const KEEP: usize = 20;

fn start() -> Instant {
    static START: OnceLock<Instant> = OnceLock::new();
    *START.get_or_init(Instant::now)
}

fn now_ms() -> u64 {
    start().elapsed().as_millis() as u64
}

/// The last time a thread showed it was running. Clones share the stamp.
#[derive(Clone, Debug)]
pub struct Beat(Arc<AtomicU64>);
impl Default for Beat {
    fn default() -> Self {
        let beat = Self(Arc::default());
        beat.beat();
        beat
    }
}
impl Beat {
    pub fn beat(&self) {
        self.0.store(now_ms(), Ordering::Relaxed);
    }
    pub fn age(&self) -> Duration {
        Duration::from_millis(now_ms().saturating_sub(self.0.load(Ordering::Relaxed)))
    }
    /// Whether `other` is this beat (or a clone of it).
    pub fn same(&self, other: &Beat) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
    fn weak(&self) -> Weak<AtomicU64> {
        Arc::downgrade(&self.0)
    }
    /// A handle that doesn't keep the beat watched: a recovery closure holds one of these, so
    /// a thread that ended normally (its owner dropped every `Beat`) is never reported.
    pub fn downgrade(&self) -> WeakBeat {
        WeakBeat(self.weak())
    }
}

/// A `Beat` that doesn't keep itself watched (`Beat::downgrade`).
#[derive(Clone, Debug)]
pub struct WeakBeat(Weak<AtomicU64>);
impl WeakBeat {
    /// Whether `beat` is the one this was made from.
    pub fn is(&self, beat: &Beat) -> bool {
        self.0.as_ptr() == Arc::as_ptr(&beat.0)
    }
}

type Recover = Box<dyn Fn() + Send + Sync>;

struct Watched {
    name: String,
    beat: Weak<AtomicU64>,
    /// Asks the owner to replace the stopped thread; `None` for a thread that can't be.
    recover: Option<Recover>,
    reported: bool,
}

fn watched() -> &'static Mutex<Vec<Watched>> {
    static WATCHED: OnceLock<Mutex<Vec<Watched>>> = OnceLock::new();
    WATCHED.get_or_init(|| {
        std::thread::Builder::new()
            .name("rex-stall-watch".into())
            .spawn(watcher)
            .expect("stall watcher");
        Mutex::new(Vec::new())
    })
}

/// Watch `beat` under `name` for as long as any clone of it lives. When it stops, a report is
/// written and `recover`, if given, is called once (from the watcher thread).
pub fn watch(name: impl Into<String>, beat: &Beat, recover: Option<Recover>) {
    watched()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push(Watched {
            name: name.into(),
            beat: beat.weak(),
            recover,
            reported: false,
        });
}

fn watcher() {
    let mut last = Instant::now();
    loop {
        std::thread::sleep(EVERY);
        // A watcher that woke late was stopped with the rest of the process (a debugger, a
        // SIGSTOP): every beat is old for that reason alone, so skip the round.
        let late = last.elapsed() > EVERY + Duration::from_secs(5);
        last = Instant::now();
        if late {
            continue;
        }
        let mut stopped = Vec::new();
        {
            let mut list = watched().lock().unwrap_or_else(|e| e.into_inner());
            list.retain(|w| w.beat.strong_count() > 0);
            for w in list.iter_mut() {
                let Some(stamp) = w.beat.upgrade() else {
                    continue;
                };
                let age =
                    Duration::from_millis(now_ms().saturating_sub(stamp.load(Ordering::Relaxed)));
                if age < STALL {
                    w.reported = false;
                } else if !w.reported {
                    w.reported = true;
                    stopped.push((w.name.clone(), age, w.recover.is_some()));
                }
            }
        }
        for (name, age, recoverable) in stopped {
            crate::pipe_trace::event("stall", format!("{name} {}s", age.as_secs()));
            let path = report(&reports_dir(), &name, age, true);
            eprintln!(
                "rex-rune: {name} has not run for {}s; report: {}",
                age.as_secs(),
                path.as_deref()
                    .map_or("(not written)".into(), |p| p.display().to_string())
            );
            if recoverable {
                let list = watched().lock().unwrap_or_else(|e| e.into_inner());
                if let Some(recover) = list
                    .iter()
                    .find(|w| w.name == name)
                    .and_then(|w| w.recover.as_ref())
                {
                    recover();
                }
            }
        }
    }
}

/// `$XDG_STATE_HOME/rex-rune/stalls`, default `~/.local/state/rex-rune/stalls`.
pub fn reports_dir() -> PathBuf {
    std::env::var_os("XDG_STATE_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/state")))
        .unwrap_or_else(std::env::temp_dir)
        .join("rex-rune/stalls")
}

/// Write a stall report into `dir`: what stopped and for how long, the recent pipeline events,
/// and (with `stacks`) every thread's stack. Returns the file written.
pub fn report(dir: &Path, name: &str, age: Duration, stacks: bool) -> Option<PathBuf> {
    std::fs::create_dir_all(dir).ok()?;
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let slug: String = name
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    let path = dir.join(format!("stall-{stamp}-{slug}.txt"));
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .ok()?;
    let _ = writeln!(
        file,
        "rex-rune {} stall report\n{name} has not run for {} s (limit {} s).\nProcess {}, up {} s.\n\nRecent pipeline events (oldest first):",
        env!("CARGO_PKG_VERSION"),
        age.as_secs(),
        STALL.as_secs(),
        std::process::id(),
        start().elapsed().as_secs(),
    );
    for line in crate::pipe_trace::recent() {
        let _ = writeln!(file, "  {line}");
    }
    if stacks {
        let _ = writeln!(file, "\nThread stacks:");
        let _ = file.flush();
        write_stacks(&file);
    }
    prune(dir);
    Some(path)
}

/// Every thread's stack from `gdb`, appended to `file`. Yama (`ptrace_scope` 1) lets only an
/// ancestor trace a process, so this process names the one `gdb` it starts as its tracer, and
/// takes that back after. A missing `gdb` leaves a line saying so.
fn write_stacks(file: &std::fs::File) {
    let pid = std::process::id();
    let Ok(out) = file.try_clone() else { return };
    let Ok(err) = file.try_clone() else { return };
    // `sleep` first: the tracer is named after the child exists, and `exec` keeps its pid.
    let child = std::process::Command::new("sh")
        .arg("-c")
        .arg(format!(
            "command -v gdb >/dev/null || {{ echo '  (gdb is not installed)'; exit 0; }}; sleep 0.3; exec gdb -nx -batch -p {pid} -ex 'set pagination off' -ex 'set print thread-events off' -ex 'thread apply all bt 40' 2>&1"
        ))
        .stdin(std::process::Stdio::null())
        .stdout(out)
        .stderr(err)
        .spawn();
    let Ok(mut child) = child else { return };
    // SAFETY: prctl with integer arguments only; it changes who may trace this process.
    #[cfg(target_os = "linux")]
    unsafe {
        libc::prctl(libc::PR_SET_PTRACER, child.id() as libc::c_ulong, 0, 0, 0);
    }
    let deadline = Instant::now() + Duration::from_secs(120);
    loop {
        match child.try_wait() {
            Ok(Some(_)) | Err(_) => break,
            Ok(None) if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                break;
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(200)),
        }
    }
    // SAFETY: as above; 0 clears the named tracer.
    #[cfg(target_os = "linux")]
    unsafe {
        libc::prctl(libc::PR_SET_PTRACER, 0 as libc::c_ulong, 0, 0, 0);
    }
}

fn prune(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut reports: Vec<_> = entries
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .is_some_and(|n| n.to_string_lossy().starts_with("stall-"))
        })
        .collect();
    reports.sort();
    let extra = reports.len().saturating_sub(KEEP);
    for old in &reports[..extra] {
        let _ = std::fs::remove_file(old);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_beat_ages_until_it_beats_again() {
        let beat = Beat::default();
        assert!(beat.age() < Duration::from_secs(1));
        beat.0.store(0, Ordering::Relaxed);
        std::thread::sleep(Duration::from_millis(20));
        assert!(beat.age() >= Duration::from_millis(20));
        beat.beat();
        assert!(beat.age() < Duration::from_secs(1));
        assert!(beat.same(&beat.clone()));
        assert!(!beat.same(&Beat::default()));
        assert!(beat.downgrade().is(&beat) && !beat.downgrade().is(&Beat::default()));
    }

    #[test]
    fn a_dropped_beat_is_not_reported() {
        // A host worker that was replaced or removed drops its beat; its watch entry must go
        // with it, not age into a stall report. The recovery closure holds a weak handle.
        let beat = Beat::default();
        let weak = beat.downgrade();
        watch(
            "dropped-beat-test",
            &beat,
            Some(Box::new(move || {
                let _ = &weak;
            })),
        );
        drop(beat);
        let list = watched().lock().unwrap();
        let entry = list.iter().find(|w| w.name == "dropped-beat-test").unwrap();
        assert_eq!(
            entry.beat.strong_count(),
            0,
            "nothing keeps a dropped beat alive"
        );
    }

    #[test]
    fn a_report_names_the_thread_and_carries_recent_events() {
        let dir = std::env::temp_dir().join(format!("rex-stall-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        crate::pipe_trace::event("frame", "report-test-marker");
        let path = report(&dir, "host worker 3", Duration::from_secs(42), false).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(
            text.contains("host worker 3 has not run for 42 s"),
            "{text}"
        );
        assert!(text.contains("report-test-marker"), "{text}");
        assert!(
            path.file_name()
                .unwrap()
                .to_string_lossy()
                .ends_with("host-worker-3.txt")
        );
        for i in 0..KEEP + 3 {
            std::fs::write(dir.join(format!("stall-0-{i:03}.txt")), "").unwrap();
        }
        prune(&dir);
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), KEEP);
        std::fs::remove_dir_all(&dir).ok();
    }
}
