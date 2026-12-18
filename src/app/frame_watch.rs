//! A window that stopped drawing, noticed from inside the app. Four freezes of this client had
//! one look from outside, a window whose screen stopped changing, and a different cause each
//! time, none of which left a trace in the app's own state. The window layer now counts what it
//! did with each frame (`rune::window::FrameNotes`), and this reads those counts on a timer and
//! says so when they stop moving while the window is on screen and owes a frame.
//!
//! It is deliberately a watchdog and not a fix: it cannot know why the compositor stopped
//! answering. It says nothing at the time (a stall is intermittent and redraws on the next
//! workspace switch, so a notice for it is noise); it counts the stall, and Copy debug info
//! reports the count beside the frame counts.

use rune::{FrameNote, FrameNotes};
use std::time::{Duration, Instant};

/// How often the counts are compared.
pub(super) const EVERY: Duration = Duration::from_secs(5);

/// How long the window must have owed a frame without drawing before it is called stuck. Long
/// enough that a window merely waiting for its next frame, or one the user is not looking at,
/// is never reported.
pub(super) const STALL: Duration = Duration::from_secs(30);

/// What the watchdog decided on a poll.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Verdict {
    /// Nothing to say.
    Quiet,
    /// The window owes a frame and has not drawn for `STALL`, while on screen.
    Stalled,
}

/// The watchdog's memory: what the counts were when it last looked, and when it last saw a
/// frame drawn.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Watch {
    /// When the counts were last compared.
    checked: Option<Instant>,
    /// The drawn count at the last comparison that saw it change, and when.
    drawn: u64,
    /// When the drawn count last moved. `None` until the first frame.
    last_drawn: Option<Instant>,
    /// The skipped-or-missed count when the stall was last reported, so it is reported once.
    reported_at: u64,
}

impl Watch {
    /// Look at the counts. `on_screen` is whether the window is visible, which only the app
    /// knows (it tracks its own occlusion); `now` is the app's clock.
    pub(super) fn poll(&mut self, notes: &FrameNotes, on_screen: bool, now: Instant) -> Verdict {
        if self.checked.is_some_and(|at| now < at + EVERY) {
            return Verdict::Quiet;
        }
        self.checked = Some(now);
        let drawn = notes.get(FrameNote::Drawn);
        if drawn != self.drawn {
            self.drawn = drawn;
            self.last_drawn = Some(now);
            return Verdict::Quiet;
        }
        // No frame since the last look. That is a stall only if one is owed, the window is on
        // screen, and it has been a while: a resting window with nothing to draw is the normal
        // case and must stay silent.
        let stuck = notes.get(FrameNote::SkippedCovered) + notes.get(FrameNote::Missed);
        let owed_and_stalled = self.last_drawn.is_some_and(|at| now >= at + STALL) && stuck > 0;
        if !(on_screen && owed_and_stalled) {
            return Verdict::Quiet;
        }
        if self.reported_at == stuck {
            return Verdict::Quiet;
        }
        self.reported_at = stuck;
        Verdict::Stalled
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn notes(drawn: u64, skipped: u64, missed: u64) -> FrameNotes {
        let n = FrameNotes::default();
        for _ in 0..drawn {
            n.count(FrameNote::Drawn);
        }
        for _ in 0..skipped {
            n.count(FrameNote::SkippedCovered);
        }
        for _ in 0..missed {
            n.count(FrameNote::Missed);
        }
        n
    }

    #[test]
    fn a_window_that_keeps_drawing_is_never_reported() {
        let mut w = Watch::default();
        let t0 = Instant::now();
        for i in 1..=20u32 {
            let n = notes(u64::from(i), 3, 0);
            assert_eq!(
                w.poll(&n, true, t0 + EVERY * i),
                Verdict::Quiet,
                "frame {i} drew"
            );
        }
    }

    #[test]
    fn a_stall_on_screen_is_reported_once_after_the_bound() {
        let mut w = Watch::default();
        let t0 = Instant::now();
        // The window drew, then stopped and started skipping.
        assert_eq!(w.poll(&notes(10, 0, 0), true, t0), Verdict::Quiet);
        assert_eq!(
            w.poll(&notes(10, 5, 0), true, t0 + EVERY),
            Verdict::Quiet,
            "not yet 30s"
        );
        assert_eq!(
            w.poll(&notes(10, 5, 0), true, t0 + EVERY * 2),
            Verdict::Quiet,
            "still not 30s"
        );
        assert_eq!(
            w.poll(&notes(10, 5, 0), true, t0 + EVERY * 7),
            Verdict::Stalled,
            "30s and owed"
        );
        // Reported once per stall, however many polls pass.
        assert_eq!(
            w.poll(&notes(10, 5, 0), true, t0 + EVERY * 8),
            Verdict::Quiet,
            "already said"
        );
        assert_eq!(
            w.poll(&notes(10, 5, 0), true, t0 + EVERY * 9),
            Verdict::Quiet
        );
        // More skips while still stuck: the stall moved, so it is reported again.
        assert_eq!(
            w.poll(&notes(10, 6, 0), true, t0 + EVERY * 10),
            Verdict::Stalled,
            "the stall moved"
        );
    }

    #[test]
    fn a_resting_window_with_nothing_owed_stays_silent() {
        let mut w = Watch::default();
        let t0 = Instant::now();
        assert_eq!(w.poll(&notes(10, 0, 0), true, t0), Verdict::Quiet);
        // Nothing drawn for minutes, and nothing owed either.
        for i in 1..=20u32 {
            assert_eq!(
                w.poll(&notes(10, 0, 0), true, t0 + EVERY * i),
                Verdict::Quiet
            );
        }
    }

    #[test]
    fn a_stall_off_screen_is_not_reported() {
        let mut w = Watch::default();
        let t0 = Instant::now();
        assert_eq!(w.poll(&notes(10, 0, 0), true, t0), Verdict::Quiet);
        for i in 1..=10u32 {
            assert_eq!(
                w.poll(&notes(10, 5, 0), false, t0 + EVERY * i),
                Verdict::Quiet,
                "hidden: skipping is right"
            );
        }
    }

    #[test]
    fn a_window_that_never_drew_is_not_a_stall() {
        // Before the first frame there is nothing to have stopped.
        let mut w = Watch::default();
        let t0 = Instant::now();
        assert_eq!(
            w.poll(&notes(0, 5, 0), true, t0 + EVERY * 20),
            Verdict::Quiet
        );
    }

    #[test]
    fn the_polls_are_rate_limited() {
        let mut w = Watch::default();
        let t0 = Instant::now();
        assert_eq!(w.poll(&notes(1, 0, 0), true, t0), Verdict::Quiet);
        // Within EVERY: not even looked at, so a frame in between is not noticed yet.
        assert_eq!(
            w.poll(&notes(2, 0, 0), true, t0 + Duration::from_secs(1)),
            Verdict::Quiet
        );
        assert_eq!(w.poll(&notes(2, 0, 0), true, t0 + EVERY), Verdict::Quiet);
    }
}
