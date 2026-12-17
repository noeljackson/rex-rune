//! When each window's next frame is asked for, and painted. A frame a window asks for while it
//! paints is asked for at the end of the loop's turn (`Windows::about_to_wait`); on Windows a
//! window whose asked-for paint the system keeps putting off is painted there.
//!
//! Windows makes up a `WM_PAINT` for one window at a time, the top one first, and winit ends its
//! message pass after each paint. A window in front that asks again inside its paint, or from a
//! timer or a wake each turn, is painted every turn, and one behind it, its frame asked for by
//! the same stream event, waited until the front one rested: a second and a half after a short
//! reply, the whole reply while one streams.

use crate::time::Instant;
use std::time::Duration;

/// How long a window's asked-for paint may wait while the loop turns before the loop paints it
/// itself: about a frame.
pub(in crate::window) const STARVE: Duration = Duration::from_millis(16);

/// One window's next frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::window) enum Redraw {
    /// No frame is on its way, and none is wanted.
    Idle,
    /// The system was asked for a paint at `at`, which hasn't come yet.
    Asked { at: Instant },
    /// The system was asked for a paint, and a display tick or synchronous draw already drew
    /// that work before `RedrawRequested` arrived (macOS).
    Satisfied,
    /// The window paints, and nothing has asked for another frame since it started.
    Painting,
    /// The window paints, and wants the next frame.
    PaintingAgain,
    /// The window painted and wants the next frame, which the turn's end asks for.
    #[cfg(any(not(target_os = "macos"), test))]
    Wants,
}

#[derive(Clone, Copy, Debug)]
pub(in crate::window) enum RedrawEvent {
    /// Something asks for a frame: an input, a wake, a timer, the frame that just drew.
    Ask(Instant),
    /// A frame drew outside `RedrawRequested` (macOS/Win11 `DisplayTick` or synchronous resize): an
    /// already-queued `RedrawRequested` (`Asked`) is stale unless something asks again.
    #[cfg_attr(not(any(test, target_os = "macos", target_os = "windows")), allow(dead_code))]
    DrewOutsidePaint,
    /// The macOS launch frame drew synchronously outside `RedrawRequested` while `Idle`, ahead of
    /// AppKit's initial `WinitView::drawRect:` (`RedrawRequested`): satisfies that impending
    /// initial paint without affecting post-launch unsolicited OS exposes.
    #[cfg(any(test, target_os = "macos"))]
    DrewLaunchOutsidePaint,
    /// A frame finished drawing inside `RedrawRequested` (`Host::paint`) on macOS: leaves `Idle`
    /// as `Idle` so subsequent unsolicited OS exposes always draw and preserves any `Asked`
    /// requested during the paint.
    #[cfg(any(test, target_os = "macos"))]
    DrewInPaint,
    /// A paint starts.
    #[cfg(not(target_os = "macos"))]
    Paint,
    /// The paint ends.
    #[cfg(not(target_os = "macos"))]
    Painted,
    /// The loop's turn ends. `paints`: the window is on screen, and Windows puts its paint off
    /// behind the others'.
    TurnEnds { now: Instant, paints: bool },
}

/// What the window does for a step.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::window) enum RedrawEffect {
    None,
    /// `Window::request_redraw`.
    Request,
    /// Paint now, and drop the system's paint still on its way.
    PaintNow,
}

impl Redraw {
    pub(in crate::window) fn step(self, event: RedrawEvent) -> (Redraw, RedrawEffect) {
        use {Redraw::*, RedrawEffect as E, RedrawEvent::*};
        match (self, event) {
            // Asked inside the paint: winit would ask the system again before the paint returns.
            (Painting | PaintingAgain, Ask(_)) => (PaintingAgain, E::None),
            // The first ask's time is how long it has waited.
            (Asked { at }, Ask(_)) => (Asked { at }, E::Request),
            (Idle | Satisfied, Ask(now)) => (Asked { at: now }, E::Request),
            #[cfg(any(not(target_os = "macos"), test))]
            (Wants, Ask(now)) => (Asked { at: now }, E::Request),
            (Asked { .. }, DrewOutsidePaint) => (Satisfied, E::None),
            (state, DrewOutsidePaint) => (state, E::None),
            #[cfg(any(test, target_os = "macos"))]
            (Idle | Asked { .. }, DrewLaunchOutsidePaint) => (Satisfied, E::None),
            #[cfg(any(test, target_os = "macos"))]
            (state, DrewLaunchOutsidePaint) => (state, E::None),
            #[cfg(any(test, target_os = "macos"))]
            (state, DrewInPaint) => (state, E::None),
            #[cfg(not(target_os = "macos"))]
            (_, Paint) => (Painting, E::None),
            #[cfg(not(target_os = "macos"))]
            (Painting, Painted) => (Idle, E::None),
            #[cfg(not(target_os = "macos"))]
            (PaintingAgain, Painted) => (Wants, E::None),
            #[cfg(not(target_os = "macos"))]
            (state, Painted) => (state, E::None),
            #[cfg(any(not(target_os = "macos"), test))]
            (Wants, TurnEnds { now, .. }) => (Asked { at: now }, E::Request),
            (Asked { at }, TurnEnds { now, paints: true }) if now >= at + STARVE => (Painting, E::PaintNow),
            (state, TurnEnds { .. }) => (state, E::None),
        }
    }

    /// Rex: when the loop must turn to see whether an asked-for paint the system still owes the
    /// window has waited long enough to paint itself (`STARVE`): on Wayland the system's paint
    /// may never come (a frame callback the compositor never answers), and nothing else would
    /// wake the loop. `None` when no paint is owed.
    pub(in crate::window) fn deadline(self) -> Option<Instant> {
        match self {
            Self::Asked { at } => Some(at + STARVE),
            _ => None,
        }
    }

    /// Consumes a macOS `RedrawRequested` on entry to `paint`, returning `true` when that
    /// `RedrawRequested` was already satisfied by a prior `DisplayTick` or synchronous draw.
    #[cfg_attr(not(any(test, target_os = "macos")), allow(dead_code))]
    pub(in crate::window) fn take_on_paint(self) -> (Redraw, bool) {
        match self {
            Redraw::Satisfied => (Redraw::Idle, true),
            Redraw::Asked { .. } | Redraw::Idle => (Redraw::Idle, false),
            other => (other, false),
        }
    }
}

/// Chooses the macOS [`RedrawEvent`] after a frame finishes presenting.
///
/// - Inside `RedrawRequested` (`in_paint == true`): [`RedrawEvent::DrewInPaint`], leaving `Idle`
///   as `Idle` so subsequent unsolicited OS exposes always draw and preserving any `Asked` queued
///   during the paint.
/// - Launch frame drawn synchronously outside `RedrawRequested` (`!in_paint && launch_frame`):
///   [`RedrawEvent::DrewLaunchOutsidePaint`], satisfying AppKit's impending initial
///   `WinitView::drawRect:` (`RedrawRequested`) without re-encoding a redundant Frame 2.
/// - Post-launch out-of-paint draws (`DisplayTick`, synchronous resize):
///   [`RedrawEvent::DrewOutsidePaint`], satisfying an already-queued `Asked` without turning
///   `Idle` into a dangling `Satisfied`.
#[cfg(any(test, target_os = "macos"))]
#[inline]
pub(in crate::window) const fn macos_draw_redraw_event(
    in_paint: bool,
    launch_frame: bool,
) -> RedrawEvent {
    if in_paint {
        RedrawEvent::DrewInPaint
    } else if launch_frame {
        RedrawEvent::DrewLaunchOutsidePaint
    } else {
        RedrawEvent::DrewOutsidePaint
    }
}

#[cfg(test)]
#[path = "redraw_tests.rs"]
mod tests;

#[cfg(test)]
mod rex_starve_tests {
    use super::*;

    /// Rex: on Wayland, winit withholds `RedrawRequested` while a frame callback is outstanding,
    /// and a compositor that never draws the surface again never answers it. The paint the window
    /// asked for is still owed after the loop turns, so the loop must turn again by `STARVE`,
    /// then the window paints it itself; a window that can't paint (hidden, covered, minimized)
    /// keeps sleeping.
    #[test]
    fn an_asked_paint_the_system_never_delivers_is_painted_after_starve() {
        use {Redraw::*, RedrawEffect::*, RedrawEvent::*};
        let t0 = crate::time::now();
        let (state, effect) = Idle.step(Ask(t0));
        assert_eq!((state, effect), (Asked { at: t0 }, Request), "the system is asked for the paint");
        assert_eq!(state.deadline(), Some(t0 + STARVE), "and the loop turns again by the bound");
        let just_before = t0 + STARVE - Duration::from_millis(1);
        assert_eq!(state.step(TurnEnds { now: just_before, paints: true }), (Asked { at: t0 }, None));
        assert_eq!(state.step(TurnEnds { now: t0 + Duration::from_secs(60), paints: false }), (Asked { at: t0 }, None));
        let (painting, effect) = state.step(TurnEnds { now: t0 + STARVE, paints: true });
        assert_eq!((painting, effect), (Painting, PaintNow));
        assert_eq!(painting.deadline(), Option::None, "a paint in progress owes the loop no turn");
    }
}
