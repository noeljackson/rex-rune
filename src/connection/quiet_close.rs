//! Whether a close would end only idle shells, for Ask before closing's "If a program is
//! running" choice (#223). Best effort: it reads what Rex last reported, which can be out of
//! date by the time the server closes, and no server method closes only if idle. A close that
//! skips its question on this account is therefore always held for Undo close
//! ([`super::MAX_UNDO_CLOSE_SECS`]), and anything this client does not know counts as a
//! program running.
use super::{HostModel, UNDO_CLOSE_SECS_MIN_API_REVISION, activity::ProgramState};
use rexrs::api::session::Window;
use std::collections::HashSet;

/// What a close would end. A floating layer has no variant: `session.close_layer` cannot be
/// undone, so closing one always asks.
#[derive(Clone, Copy, Debug)]
pub enum Closing<'a> {
    /// These panes of the session.
    Panes {
        session: &'a str,
        blocks: &'a [String],
    },
    /// These tabs of the session, every pane in every layer of each.
    Tabs {
        session: &'a str,
        windows: &'a [String],
    },
    /// The whole session, every pane in every tab of the view this client opened.
    Session(&'a str),
}

/// True only when the host is connected on API 33 or later (where a close can be held for
/// longer than a minute), this connection is attached to the session, every pane the close
/// would end is known from the session's opened view, there is at least one, and each of them has its own shell in front with no program
/// status saying it is working or waiting for the person.
pub fn quiet(model: &HostModel, closing: Closing) -> bool {
    model.connected
        && model
            .protocol
            .api_revision_at_least(UNDO_CLOSE_SECS_MIN_API_REVISION)
        && affected(model, closing)
            .is_some_and(|blocks| !blocks.is_empty() && blocks.iter().all(|b| idle_shell(model, b)))
}

/// Every pane the close would end, or None when the cached view cannot say.
fn affected<'a>(model: &'a HostModel, closing: Closing<'a>) -> Option<Vec<&'a str>> {
    let session = match closing {
        Closing::Panes { session, .. }
        | Closing::Tabs { session, .. }
        | Closing::Session(session) => session,
    };
    // Rex holds a close for Undo close only for a client attached to its session, and a
    // cached view (one read for Activity or after a request) does not mean attached.
    if !model.attached.contains(session) || model.background_views.contains(session) {
        return None;
    }
    let view = model.views.get(session)?;
    match closing {
        Closing::Panes { blocks, .. } => {
            let known: HashSet<&str> = panes_of(view.windows.iter())?.into_iter().collect();
            blocks
                .iter()
                .map(|block| known.get(block.as_str()).copied())
                .collect()
        }
        Closing::Tabs { windows, .. } => {
            let tabs = windows
                .iter()
                .map(|id| {
                    view.windows
                        .iter()
                        .find(|w| w.window_id.as_deref() == Some(id))
                })
                .collect::<Option<Vec<_>>>()?;
            panes_of(tabs.into_iter())
        }
        Closing::Session(_) => panes_of(view.windows.iter()),
    }
}

/// The panes of these tabs, or None if one of them has no ID to know it by.
fn panes_of<'a>(windows: impl Iterator<Item = &'a Window>) -> Option<Vec<&'a str>> {
    windows
        .flat_map(|w| &w.layers)
        .flat_map(|l| &l.blocks)
        .map(|b| b.block_id.as_deref())
        .collect()
}

fn idle_shell(model: &HostModel, block: &str) -> bool {
    let shell = model.places.get(block).and_then(|place| place.shell);
    let front = model.foreground.get(block).and_then(|chain| chain.first());
    shell.is_some()
        && front == shell.as_ref()
        // Program status read on this connection, so a missing record means none.
        && model.status_read.contains(block)
        && !model.activity.get(block).is_some_and(|records| {
            records
                .values()
                .any(|r| matches!(r.state, ProgramState::Working | ProgramState::Blocked))
        })
}

#[cfg(test)]
#[path = "quiet_close_tests.rs"]
mod tests;
