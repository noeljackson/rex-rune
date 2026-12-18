//! Dragging a tab in the sidebar: up and down reorders it in its session; sideways tears it
//! off into its own window.
//!
//! The gesture starts as a press on a tab row. Once the pointer has travelled past [`INTENT_PX`],
//! its direction decides what the user means, once: mostly vertical is a reorder, mostly
//! horizontal is a tear-off (the tab strip's only gesture). A reorder never shows the tear-off
//! preview, and a tear-off never reorders.

use super::workspace::Workspace;

/// How far the pointer travels, in layout points, before a sidebar drag means anything.
pub(super) const INTENT_PX: f32 = 6.;

/// What a drag of a sidebar tab is doing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Intent {
    /// Still a press: the pointer hasn't travelled far enough to tell.
    Pending,
    /// Up or down: the tab moves within its session's order.
    Reorder,
    /// Sideways: the tab leaves for a window of its own.
    TearOff,
}

impl Intent {
    /// What a drag that has travelled `(dx, dy)` window points means, given the view's scale.
    /// `None` while it is still too short to tell.
    pub(super) fn of(dx: f32, dy: f32, scale: f32) -> Option<Self> {
        let (dx, dy) = (dx / scale, dy / scale);
        if dx.hypot(dy) < INTENT_PX {
            return None;
        }
        Some(if dy.abs() > dx.abs() {
            Self::Reorder
        } else {
            Self::TearOff
        })
    }
}

/// A place to drop a reordered tab, relative to the session's order of tabs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Drop {
    /// Before the tab that is at this place in the order now.
    Before(usize),
    /// At the end of the session.
    End,
}

/// Where a tab at place `dragged` in its session lands when dropped at window point
/// `(x, y)`, over `rects` (that session's tab rows, in order, as the sidebar laid them out).
/// The sidebar is `sidebar_width` points wide.
///
/// A point level with the rows but in the sidebar's margin, or below its last row, drops at
/// the nearer end. A point past the sidebar, or one that would leave the tab where it is,
/// drops nowhere. `None` means the order would not change.
pub(super) fn drop_at(
    x: f32,
    y: f32,
    rects: &[[f32; 4]],
    sidebar_width: f32,
    dragged: usize,
) -> Option<Drop> {
    if x < 0. || x > sidebar_width || rects.is_empty() || dragged >= rects.len() {
        return None;
    }
    let first = rects[0][1];
    let last_row = rects[rects.len() - 1];
    let last = last_row[1] + last_row[3];
    // The place in the current order the tab is dropped at: before `index`.
    let index = if y < first {
        0
    } else if y >= last {
        rects.len()
    } else {
        let mut at = rects.len();
        for (index, rect) in rects.iter().enumerate() {
            let (top, bottom) = (rect[1], rect[1] + rect[3]);
            if y >= top && y < bottom {
                at = if y < top + rect[3] / 2. {
                    index
                } else {
                    index + 1
                };
                break;
            }
            if index + 1 < rects.len() && y >= bottom && y < rects[index + 1][1] {
                at = index + 1;
                break;
            }
        }
        at
    };
    // Before itself, or just after itself: the order is the same.
    if index == dragged || index == dragged + 1 {
        return None;
    }
    // `index` is a place in the order as it is now, which is what the server is asked to
    // move the tab before: it names the tab at that place, and moves the dragged one out
    // itself. Adjusting for the dragged tab's removal here would name the wrong tab.
    // Past the last tab there is nothing to be before: that is the end.
    Some(if index < rects.len() {
        Drop::Before(index)
    } else {
        Drop::End
    })
}

impl Workspace {
    /// The host and session whose tab is being dragged up or down, while one is.
    pub(super) fn reordered_session(&self) -> Option<(usize, String)> {
        let drag = self.tab_drag.as_ref()?;
        (drag.intent == Intent::Reorder).then(|| (drag.target.host, drag.target.session.clone()))
    }

    /// While a tab is being reordered: the tab it is dragged (`Some(window)` on its host and
    /// session) and the tab it would land before (`None` for the end). `None` when no tab is
    /// being reordered.
    pub(super) fn reorder_landing(&self) -> Option<((usize, String, String), Option<String>)> {
        let drag = self.tab_drag.as_ref()?;
        if drag.intent != Intent::Reorder {
            return None;
        }
        let target = &drag.target;
        // Where it lands now, from the pointer's last position and the rows the view has read.
        // `None` until the rows are in, and while the tab would stay where it is.
        let landing = drag.pointer.and_then(|(x, y)| self.reorder_drop(x, y))?;
        Some((
            (target.host, target.session.clone(), target.window.clone()),
            landing,
        ))
    }

    /// Where a tab being reordered lands under the pointer, as a request to the server: the
    /// tab to move it before, or `None` for the end. `None` altogether when it would not move.
    pub(super) fn reorder_drop(&self, x: f32, y: f32) -> Option<Option<String>> {
        let drag = self.tab_drag.as_ref()?;
        if drag.intent != Intent::Reorder {
            return None;
        }
        let order = self.tab_order(&drag.target)?.1;
        let dragged = order.iter().position(|id| *id == drag.target.window)?;
        let rows = self.reorder_rows.borrow();
        // A row for every tab, in the order the rows were read in.
        if rows.len() != order.len() {
            return None;
        }
        match drop_at(x, y, &rows, self.sidebar.width(), dragged)? {
            Drop::Before(index) => order.get(index).map(|before| Some(before.clone())),
            Drop::End => Some(None),
        }
    }

    /// Move the tab being reordered to where it was dropped: the server's order, so every
    /// client sees it. Nothing where it would not move.
    pub(super) fn commit_reorder(&mut self, x: f32, y: f32) {
        let Some(before) = self.reorder_drop(x, y) else {
            return;
        };
        let target = self.tab_drag.as_ref().map(|d| d.target.clone());
        let Some(target) = target else { return };
        let mut payload = serde_json::json!({"window_id": target.window});
        if let Some(before) = before {
            payload["before_window_id"] = serde_json::json!(before);
        }
        self.tab_request(&target, "session.move_window", payload);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Five rows of 30 points, 2 apart, starting 100 points down:
    //
    //   row 0: 100..130 (mid 115)   row 1: 132..162 (mid 147)   row 2: 164..194 (mid 179)
    //   row 3: 196..226 (mid 211)   row 4: 228..258
    //
    // Gaps: 130..132, 162..164, 194..196, 226..228.
    fn rects() -> Vec<[f32; 4]> {
        (0..5)
            .map(|i| [12., 100. + 32. * i as f32, 280., 30.])
            .collect()
    }

    #[test]
    fn a_straight_vertical_drag_is_a_reorder_and_never_a_tear_off() {
        // Any distance straight down or up, however far: still a reorder.
        for dy in [7., 20., 120., 900.] {
            assert_eq!(Intent::of(0., dy, 1.), Some(Intent::Reorder), "down {dy}");
            assert_eq!(Intent::of(0., -dy, 1.), Some(Intent::Reorder), "up {dy}");
        }
    }

    #[test]
    fn a_sideways_drag_is_a_tear_off() {
        for dx in [7., 40., 300.] {
            assert_eq!(Intent::of(dx, 0., 1.), Some(Intent::TearOff), "right {dx}");
            assert_eq!(Intent::of(-dx, 0., 1.), Some(Intent::TearOff), "left {dx}");
        }
    }

    #[test]
    fn the_larger_axis_decides_once_the_pointer_has_moved() {
        assert_eq!(Intent::of(30., 10., 1.), Some(Intent::TearOff));
        assert_eq!(Intent::of(10., 30., 1.), Some(Intent::Reorder));
        // Exactly diagonal counts as sideways, the tab strip's gesture.
        assert_eq!(Intent::of(20., 20., 1.), Some(Intent::TearOff));
    }

    #[test]
    fn a_click_is_not_a_drag() {
        // Under the threshold in every direction, and at the threshold exactly.
        assert_eq!(Intent::of(0., 0., 1.), None);
        assert_eq!(
            Intent::of(3., 4., 1.),
            None,
            "5 points is a sloppily aimed click"
        );
        assert_eq!(Intent::of(6., 0., 1.), Some(Intent::TearOff));
        // The threshold is in layout points: the same 12 window points at 200% is 6.
        assert_eq!(Intent::of(0., 11., 2.), None);
        assert_eq!(Intent::of(0., 12., 2.), Some(Intent::Reorder));
    }

    #[test]
    fn dropping_on_a_row_s_half_or_a_gap_names_the_place_before_it() {
        let r = rects();
        // Top half of the third row (164..179): before it. Bottom half (179..194):
        // after it, before the fourth.
        assert_eq!(drop_at(100., 170., &r, 300., 0), Some(Drop::Before(2)));
        assert_eq!(drop_at(100., 185., &r, 300., 0), Some(Drop::Before(3)));
        // In the gap between rows three and four (194..196).
        assert_eq!(drop_at(100., 195., &r, 300., 0), Some(Drop::Before(3)));
        // The exact middle of a row is its bottom half.
        assert_eq!(drop_at(100., 179., &r, 300., 0), Some(Drop::Before(3)));
    }

    #[test]
    fn the_height_decides_the_place_and_the_width_only_whether_it_is_a_drop() {
        let r = rects();
        // In the sidebar's left or right margin, level with row 1 (132..162): before row 1,
        // the same as dropping on that row. Drifting sideways never snaps to an end.
        assert_eq!(drop_at(4., 140., &r, 300., 2), Some(Drop::Before(1)));
        assert_eq!(drop_at(296., 140., &r, 300., 2), Some(Drop::Before(1)));
        assert_eq!(drop_at(100., 140., &r, 300., 2), Some(Drop::Before(1)));
        assert_eq!(drop_at(100., 300., &r, 300., 1), Some(Drop::End));
        // From the first row to below the last: to the end.
        assert_eq!(drop_at(100., 300., &r, 300., 0), Some(Drop::End));
        // From the last row to above the first.
        assert_eq!(drop_at(100., 20., &r, 300., 4), Some(Drop::Before(0)));
    }

    #[test]
    fn dropping_where_the_tab_already_is_moves_nothing() {
        let r = rects();
        // On itself, on either half, or in the gap just after it.
        assert_eq!(drop_at(100., 170., &r, 300., 2), None, "top of its own row");
        assert_eq!(
            drop_at(100., 185., &r, 300., 2),
            None,
            "bottom of its own row"
        );
        assert_eq!(drop_at(100., 195., &r, 300., 2), None, "gap right below it");
        // The last tab dropped below the rows.
        assert_eq!(drop_at(100., 300., &r, 300., 4), None);
        // The first tab dropped above them.
        assert_eq!(drop_at(100., 20., &r, 300., 0), None);
    }

    #[test]
    fn moving_down_names_a_row_after_the_tab_and_moving_up_one_before() {
        let r = rects();
        // First tab dropped on the fourth row's top half (196..211): before the fourth,
        // which is the place it keeps once the first leaves.
        assert_eq!(drop_at(100., 200., &r, 300., 0), Some(Drop::Before(3)));
        // Last tab dropped on the second row's top half (132..147): before the second.
        assert_eq!(drop_at(100., 140., &r, 300., 4), Some(Drop::Before(1)));
        // Third tab dropped below every row: to the end, after the last. There is no tab
        // after the last to be before, so this is the end rather than `Before`.
        assert_eq!(drop_at(100., 300., &r, 300., 2), Some(Drop::End));
    }

    #[test]
    fn dropping_outside_the_sidebar_or_with_nothing_listed_drops_nowhere() {
        let r = rects();
        assert_eq!(drop_at(-1., 140., &r, 300., 0), None, "left of the window");
        assert_eq!(
            drop_at(301., 140., &r, 300., 0),
            None,
            "past the sidebar's edge"
        );
        assert_eq!(
            drop_at(100., 140., &[], 300., 0),
            None,
            "no rows to drop on"
        );
    }
}
