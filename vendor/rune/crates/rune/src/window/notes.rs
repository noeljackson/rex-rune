//! Why the window has or hasn't drawn, kept as counts the app can read. Four freezes of one app
//! had the same look from outside, a window that stopped changing, and a different cause each
//! time: a frame callback the compositor never answered, an image the driver would not give, a
//! resume that never came. None left a trace in the app's state, which always read as healthy
//! and at rest. So the host counts what it did with each frame it was asked for, and why it
//! skipped, and the app can print those counts (`AppHandle::frame_notes`) in a bug report or a
//! watchdog of its own.
//!
//! The counts are plain numbers; what they mean is in [`FrameNote`]. Whether they amount to a
//! stall is for the app to say, which knows whether the window is on screen.

use std::sync::atomic::{AtomicU64, Ordering};

/// What the host did with a frame, counted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrameNote {
    /// A frame reached the screen.
    Drawn,
    /// A frame was owed and the window says it is covered, so it was not drawn.
    SkippedCovered,
    /// A frame was owed and the surface gave no drawable (`Missed`).
    Missed,
    /// The system asked for a paint while the window said it was covered: the cover was stale
    /// (`Life::suspended_only`), and this paint cleared it.
    StaleCoverCleared,
    /// The compositor's frame callback was asked for again after one went unanswered.
    CallbackReset,
    /// The surface gave no drawable for `STUCK_SURFACE` and was replaced.
    SurfaceReplaced,
    /// Of those, a new surface on the same device sufficed (`Host::resurface`).
    Resurfaced,
}

impl FrameNote {
    pub const ALL: [FrameNote; 7] = [
        FrameNote::Drawn,
        FrameNote::SkippedCovered,
        FrameNote::Missed,
        FrameNote::StaleCoverCleared,
        FrameNote::CallbackReset,
        FrameNote::SurfaceReplaced,
        FrameNote::Resurfaced,
    ];

    /// The name a report prints, and what it counts.
    pub fn label(self) -> &'static str {
        match self {
            FrameNote::Drawn => "frames drawn",
            FrameNote::SkippedCovered => "frames skipped (covered)",
            FrameNote::Missed => "frames with no drawable",
            FrameNote::StaleCoverCleared => "stale suspensions cleared by a paint",
            FrameNote::CallbackReset => "frame callbacks reset",
            FrameNote::SurfaceReplaced => "surfaces replaced after no drawable",
            FrameNote::Resurfaced => "of those, on the same device",
        }
    }
}

/// The counts, shared between the window host (which counts on the UI thread) and the app
/// (which reads from anywhere). Every counter is relaxed: they are a report, not a protocol.
#[derive(Debug, Default)]
pub struct FrameNotes {
    counts: [AtomicU64; 7],
    /// Drawn frames by why they committed (`CommitWhy` bits, one count per bit), and in the
    /// last slot the drawn frames that committed nothing (motion, a timer, a resize): what asks
    /// a window for frames it keeps drawing.
    why: [AtomicU64; 11],
    /// What asked the window for its paints: the system (`RedrawRequested`), an app wake, a live
    /// value's wake, the redraw that starved (painted at the turn's end). Each paint counts once.
    paints: [AtomicU64; 4],
    /// The last frame drawn, on the host's monotonic clock, so a reader can tell a window that
    /// rests from one that is stuck.
    last_drawn_ticks: AtomicU64,
}

/// What asked the window to paint (`FrameNotes::painted_from`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PaintFrom {
    /// The system's `RedrawRequested`: a request the compositor let through.
    System,
    /// A redraw that waited past `STARVE` and was painted at the turn's end.
    Starved,
    /// A display link's tick (macOS).
    DisplayTick,
    /// Anything else (the first frame, a resize).
    Other,
}

impl FrameNotes {
    pub fn count(&self, note: FrameNote) {
        self.counts[note as usize].fetch_add(1, Ordering::Relaxed);
    }

    pub fn get(&self, note: FrameNote) -> u64 {
        self.counts[note as usize].load(Ordering::Relaxed)
    }

    pub fn set_last_drawn(&self, ticks: u64) {
        self.last_drawn_ticks.store(ticks, Ordering::Relaxed);
    }

    pub fn last_drawn(&self) -> u64 {
        self.last_drawn_ticks.load(Ordering::Relaxed)
    }

    /// A copy of the counts, for a reader on another thread.
    pub fn snapshot(notes: &FrameNotes) -> FrameNotes {
        let out = FrameNotes::default();
        for note in FrameNote::ALL {
            let i = note as usize;
            out.counts[i].store(notes.counts[i].load(Ordering::Relaxed), Ordering::Relaxed);
        }
        out.last_drawn_ticks.store(notes.last_drawn_ticks.load(Ordering::Relaxed), Ordering::Relaxed);
        out
    }

    /// The report a bug quote carries: one line per count, then the two timestamps.
    pub fn report(&self) -> String {
        let mut out = String::from("Window frames:");
        for note in FrameNote::ALL {
            out.push_str(&format!("\n  {}: {}", note.label(), self.get(note)));
        }
        out.push_str(&format!("\n  last drawn at: {}", self.last_drawn()));
        out.push_str(&format!("\n  drawn frames by cause: {}", self.why_report()));
        let [system, starved, display, other] = self.paints.each_ref().map(|c| c.load(Ordering::Relaxed));
        out.push_str(&format!("\n  paints asked by: system {system}, starved redraw {starved}, display tick {display}, other {other}"));
        out
    }

    /// A paint, by what asked for it (`PaintFrom`).
    pub(crate) fn painted_from(&self, from: PaintFrom) {
        self.paints[from as usize].fetch_add(1, Ordering::Relaxed);
    }

    /// A drawn frame's `CommitWhy` bits (0 when it committed nothing).
    pub(crate) fn drawn_because(&self, why: u16) {
        if why == 0 {
            self.why[10].fetch_add(1, Ordering::Relaxed);
        }
        for bit in 0..10 {
            if why & (1 << bit) != 0 {
                self.why[bit].fetch_add(1, Ordering::Relaxed);
            }
        }
    }

    /// `name n, ...` for every cause that drew a frame.
    pub fn why_report(&self) -> String {
        let names = crate::runtime::CommitWhy::NAMES.iter().copied().chain(["no commit (motion, timer)"]);
        let parts: Vec<String> = names
            .zip(&self.why)
            .map(|(n, c)| (n, c.load(Ordering::Relaxed)))
            .filter(|(_, c)| *c > 0)
            .map(|(n, c)| format!("{n} {c}"))
            .collect();
        if parts.is_empty() { "none".into() } else { parts.join(", ") }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_report_names_every_count() {
        let notes = FrameNotes::default();
        notes.count(FrameNote::Drawn);
        notes.count(FrameNote::StaleCoverCleared);
        let report = notes.report();
        for note in FrameNote::ALL {
            assert!(report.contains(note.label()), "{report} lacks {}", note.label());
        }
        assert!(report.contains("frames drawn: 1"));
        assert!(report.contains("stale suspensions cleared by a paint: 1"));
        assert!(report.contains("frames with no drawable: 0"));
    }

    #[test]
    fn every_note_has_its_own_count() {
        let notes = FrameNotes::default();
        for (i, note) in FrameNote::ALL.iter().enumerate() {
            for _ in 0..=i {
                notes.count(*note);
            }
        }
        for (i, note) in FrameNote::ALL.iter().enumerate() {
            assert_eq!(notes.get(*note), i as u64 + 1, "{}", (*note).label());
        }
    }
}
