use super::Life;
use crate::window::sight::{Cover, Sight};

#[test]
fn showing_uncovers_and_hiding_stamps_only_a_shown_window() {
    let mut life = Life::Unopened;
    life.hide(|| panic!("a window that never showed has no hide to stamp"));
    assert_eq!(life, Life::Unopened);
    assert!(life.show() && life.uncovered());
    assert!(!life.cover(Cover::System, true) && life.covered());
    life.hide(|| 7);
    assert_eq!(life.hidden_at(), Some(7));
    life.hide(|| panic!("hiding again keeps the first stamp"));
    assert!(!life.cover(Cover::System, true), "a hidden window has nothing to cover");
    assert_eq!(life, Life::Hidden { at: 7 });
    assert!(life.show() && life.uncovered(), "showing uncovers");
}

#[test]
fn a_finished_window_never_shows_or_closes_again() {
    let mut life = Life::Shown { sight: Sight::Seen };
    life.finish();
    assert!(!life.show() && life.finished());
    assert!(!life.closes(false, true), "its close hook ran once");
    assert!(!life.cover(Cover::System, false));
}

#[test]
fn a_hidden_window_closes_alike_whether_or_not_it_kept_its_window() {
    let hidden = Life::Hidden { at: 1 };
    // Released while hidden (`release_gpu_when_hidden`, or Wayland unmapping it): without
    // `keep_running` a close still runs `on_close` and ends the window.
    assert!(hidden.closes(false, false));
    assert!(hidden.closes(false, true));
    assert!(!hidden.closes(true, false) && !hidden.closes(true, true));
    assert!(Life::Shown { sight: Sight::Seen.step(Cover::System, true) }.closes(true, true));
    assert!(!Life::Unopened.closes(false, false), "nothing to close");
    assert!(Life::Unopened.closes(false, true) && !Life::Unopened.closes(true, true));
}

/// A compositor's suspension, and nothing of ours, is what a paint request refutes: a suspended
/// toplevel is never asked to paint, so being asked means the surface is on screen again.
#[test]
fn only_the_systems_own_suspension_is_refuted_by_a_paint() {
    let mut life = Life::Unopened;
    assert!(life.show() && life.uncovered());
    assert!(!life.suspended_only(), "an uncovered window has nothing to refute");
    life.cover(Cover::System, true);
    assert!(life.suspended_only(), "the compositor suspended it, and nothing else covers it");
    life.cover(Cover::Surface, true);
    assert!(
        !life.suspended_only(),
        "a drawable we refused still stands: the paint is the retry that finds out, not a resume"
    );
    life.cover(Cover::Surface, false);
    assert!(life.suspended_only(), "our refusal lifted, the suspension is the word again");
    life.cover(Cover::System, false);
    assert!(!life.suspended_only() && life.uncovered(), "the resume itself clears it");
}

/// What the fix is for: a suspension whose resume never comes, cleared by the paint.
#[test]
fn a_paint_clears_a_suspension_the_compositor_never_lifted() {
    let mut life = Life::Unopened;
    assert!(life.show() && life.uncovered());
    life.cover(Cover::System, true);
    // No resume arrives. The compositor composites the surface again and asks for a paint.
    if life.suspended_only() {
        life.cover(Cover::System, false);
    }
    assert!(life.uncovered(), "the paint was the resume: the window draws again");
}
