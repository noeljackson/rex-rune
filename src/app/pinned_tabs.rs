//! Saved local links to server tabs. Missing links remain removable from the toolbar.
use super::{
    activity::tab_name,
    navigation::Visit,
    panel::{Entry, Intent, PanelKind},
    tabs::TabTarget,
    workspace::{HostId, Workspace},
};
use rex_rune::{
    settings::{MAX_PINNED_TABS, PinnedTab},
    slots::{SlotId, SplitAxis},
};
use rexrs::api::session::Window;
use rune::Tx;

pub const PIN: &str = "client.tab.pin";
pub const GOTO: &str = "client.pinned.goto";

pub struct PendingPin {
    host: HostId,
    epoch: u64,
    pin: PinnedTab,
    location: PendingLocation,
}

enum PendingLocation {
    Navigation(u64),
    Slot(SlotId),
}

fn same(a: &PinnedTab, b: &PinnedTab) -> bool {
    a.endpoint == b.endpoint && a.session == b.session && a.window == b.window
}

impl Workspace {
    fn pin_host(&self, pin: &PinnedTab) -> Option<usize> {
        self.settings
            .hosts
            .iter()
            .position(|h| h.endpoint == pin.endpoint)
    }

    fn pin_window<'a>(&'a self, host: usize, pin: &PinnedTab) -> Option<(&'a str, &'a Window)> {
        let model = &self.hosts[host].model;
        // A transfer preserves the window ID. Prefer the saved session while it still
        // lists that tab; otherwise look through the other listed sessions' cached views.
        model
            .sessions
            .iter()
            .filter(|s| s.session_id == pin.session)
            .chain(
                model
                    .sessions
                    .iter()
                    .filter(|s| s.session_id != pin.session),
            )
            .find_map(|s| {
                let id = s.session_id.as_str();
                model
                    .window_in(id, Some(&pin.window))
                    .map(|window| (id, window))
            })
    }

    pub fn pin_index(&self, host: usize, session: &str, window: &str) -> Option<usize> {
        self.settings.pinned_tabs.iter().position(|pin| {
            pin.endpoint == self.settings.hosts[host].endpoint
                && pin.window == window
                && (self
                    .pin_window(host, pin)
                    .map(|(id, _)| id)
                    .unwrap_or(&pin.session)
                    == session)
        })
    }

    /// The pins the toolbar draws: none while multi-server workspaces are off, when the
    /// saved ones wait in settings and their tabs show as ordinary tabs.
    pub fn shown_pins(&self) -> &[PinnedTab] {
        if self.multi_server_enabled() {
            &self.settings.pinned_tabs
        } else {
            &[]
        }
    }

    /// [`Self::pin_index`] for a pin the toolbar draws.
    pub fn shown_pin_index(&self, host: usize, session: &str, window: &str) -> Option<usize> {
        if !self.multi_server_enabled() {
            return None;
        }
        self.pin_index(host, session, window)
    }

    pub fn pin_label(&self, target: &TabTarget) -> &'static str {
        if self
            .pin_index(target.host, &target.session, &target.window)
            .is_some()
        {
            "Unpin tab"
        } else {
            "Pin tab"
        }
    }

    pub fn toggle_pin(&mut self, target: &TabTarget) {
        if !self.require_multi_server() {
            return;
        }
        if let Some(index) = self.pin_index(target.host, &target.session, &target.window) {
            self.settings.pinned_tabs.remove(index);
        } else {
            let Some(window) = self.tab_window(target) else {
                return;
            };
            if self.settings.pinned_tabs.len() >= MAX_PINNED_TABS {
                self.inform("You can pin up to nine tabs. Unpin one to make room.");
                return;
            }
            self.settings.pinned_tabs.push(PinnedTab {
                endpoint: self.settings.hosts[target.host].endpoint.clone(),
                session: target.session.clone(),
                window: target.window.clone(),
                label: tab_name(
                    &self.hosts[target.host].model,
                    window,
                    self.generated_titles(),
                ),
            });
        }
        self.reveal_tab_again = true;
        self.save();
    }

    pub fn unpin(&mut self, pin: &PinnedTab) {
        if !self.require_multi_server() {
            return;
        }
        let size = self.settings.pinned_tabs.len();
        self.settings.pinned_tabs.retain(|p| !same(p, pin));
        if self.settings.pinned_tabs.len() != size {
            self.reveal_tab_again = true;
            self.save();
        }
    }

    pub fn pin_presentation(&self, pin: &PinnedTab) -> (String, Option<&'static str>, bool) {
        let fallback = if pin.label.is_empty() {
            "Pinned tab"
        } else {
            &pin.label
        };
        let Some(host) = self.pin_host(pin) else {
            return (fallback.to_owned(), Some("Host removed"), false);
        };
        let model = &self.hosts[host].model;
        let located = self.pin_window(host, pin);
        let label = located.map_or_else(
            || fallback.to_owned(),
            |(_, w)| tab_name(model, w, self.generated_titles()),
        );
        let state = if !model.connected {
            Some("Offline")
        } else if located.is_none()
            && (model.views.contains_key(&pin.session)
                || !model.sessions.iter().any(|s| s.session_id == pin.session))
        {
            Some("Not found")
        } else {
            None
        };
        let active = host == self.active
            && self
                .model()
                .window()
                .is_some_and(|w| w.window_id.as_deref() == Some(&pin.window));
        (
            format!("{} · {label}", self.settings.hosts[host].label),
            state,
            active,
        )
    }

    pub fn pin_menu(&mut self, pin: PinnedTab, at: (f32, f32)) {
        if !self.require_multi_server() {
            return;
        }
        let (title, _, _) = self.pin_presentation(&pin);
        self.open_panel(PanelKind::Pinned(pin), &title, &[]);
        let scale = self.ui_scale();
        self.panel.as_mut().expect("pin menu").anchor = Some((at.0 / scale, at.1 / scale));
    }

    /// A pinned pill's menu: Unpin tab, and while its tab is on a connected host and the
    /// workspace has room, opening that tab in a new slot.
    pub(super) fn pin_menu_entries(&self, pin: &PinnedTab) -> Vec<Entry> {
        let mut entries = vec![Entry::new("Unpin tab", "", "", Intent::Unpin(pin.clone()))];
        let target = self
            .pin_host(pin)
            .filter(|&host| self.hosts[host].model.connected)
            .and_then(|host| {
                let (session, _) = self.pin_window(host, pin)?;
                Some(Visit {
                    host: self.hosts[host].id,
                    session: session.to_owned(),
                    window: Some(pin.window.clone()),
                })
            });
        if self.multi_server_enabled()
            && self.slots.can_split()
            && let Some(visit) = target.clone()
        {
            for (label, axis) in [
                ("Open in split right", SplitAxis::Horizontal),
                ("Open in split down", SplitAxis::Vertical),
            ] {
                entries.push(
                    Entry::new(label, "", "", Intent::OpenInSplit(visit.clone(), axis))
                        .in_section(1),
                );
            }
        }
        if self.multi_server_enabled()
            && let Some(visit) = target
        {
            entries.push(
                Entry::new(
                    "Add to workspace…",
                    "",
                    "",
                    Intent::AddToWorkspaceMenu(visit),
                )
                .in_section(1),
            );
        }
        entries
    }

    pub fn goto_pin(&mut self, pin: &PinnedTab, tx: &mut Tx) {
        if !self.require_multi_server() {
            return;
        }
        self.pending_pin = None;
        if !self.settings.pinned_tabs.iter().any(|p| same(p, pin)) {
            return;
        }
        let Some(host) = self.pin_host(pin) else {
            self.inform("That pinned tab's host is no longer in the workspace.");
            return;
        };
        let model = &self.hosts[host].model;
        if !model.connected {
            self.activate_host(host, tx);
            self.inform("That pinned tab's host is offline.");
        } else if let Some((session, _)) = self.pin_window(host, pin) {
            self.select_window(host, session.to_owned(), pin.window.clone(), tx);
        } else if model.sessions.iter().any(|s| s.session_id == pin.session) {
            if model.views.contains_key(&pin.session) {
                self.select(host, pin.session.clone(), tx);
                self.inform("That pinned tab closed; showing its session.");
            } else {
                let id = self.hosts[host].id;
                let epoch = model.connection_epoch;
                let location = if self.slots.in_workspace()
                    && self.slots.get(self.slots.focused).is_some_and(|slot| {
                        slot.host == id && slot.session.as_ref() == Some(&pin.session)
                    }) {
                    self.select_window(host, pin.session.clone(), pin.window.clone(), tx);
                    Some(PendingLocation::Slot(self.slots.focused))
                } else {
                    // Load the session before selecting the exact tab so a closed cold
                    // pin can still show the session and explain what happened.
                    self.select(host, pin.session.clone(), tx);
                    self.navigation
                        .pending
                        .as_ref()
                        .map(|p| PendingLocation::Navigation(p.id))
                };
                self.pending_pin = location.map(|location| PendingPin {
                    host: id,
                    epoch,
                    pin: pin.clone(),
                    location,
                });
            }
        } else {
            self.activate_host(host, tx);
            self.inform("That pinned tab's session closed; showing its host.");
        }
    }

    pub(super) fn sync_pin(&mut self, index: usize, tx: &mut Tx) {
        let Some(pending) = &self.pending_pin else {
            return;
        };
        let host = &self.hosts[index];
        if host.id != pending.host {
            return;
        }
        let alive = self.panel.is_none()
            && host.model.connected
            && host.model.connection_epoch == pending.epoch
            && self.active == index;
        if !alive {
            self.pending_pin = None;
            return;
        }
        let done = match pending.location {
            PendingLocation::Navigation(id) => {
                if self.navigation.pending.as_ref().is_none_or(|p| p.id != id)
                    || host.model.navigation_result == Some((id, false))
                {
                    self.pending_pin = None;
                    return;
                }
                host.model.navigation_result == Some((id, true))
            }
            PendingLocation::Slot(id) => {
                let Some(slot) = self.slots.get(id).filter(|s| {
                    self.slots.in_workspace() && self.slots.focused == id && s.host == pending.host
                }) else {
                    self.pending_pin = None;
                    return;
                };
                if slot
                    .session
                    .as_ref()
                    .is_some_and(|session| session != &pending.pin.session)
                {
                    self.pending_pin = None;
                    return;
                }
                host.model.views.contains_key(&pending.pin.session)
                    || !host
                        .model
                        .sessions
                        .iter()
                        .any(|s| s.session_id == pending.pin.session)
            }
        };
        if done {
            let pending = self.pending_pin.take().expect("pending pin");
            let already_visible =
                self.pin_window(index, &pending.pin)
                    .is_some_and(|(session, _)| {
                        self.model().selected.as_deref() == Some(session)
                            && self.model().window().is_some_and(|w| {
                                w.window_id.as_deref() == Some(&pending.pin.window)
                            })
                    });
            if !already_visible {
                if self.model().selected.as_ref() == Some(&pending.pin.session)
                    && self.pin_window(index, &pending.pin).is_none()
                    && self.model().views.contains_key(&pending.pin.session)
                {
                    self.inform("That pinned tab closed; showing its session.");
                } else {
                    self.goto_pin(&pending.pin, tx);
                }
            }
        }
    }

    pub fn goto_pin_index(&mut self, index: usize, tx: &mut Tx) {
        if !self.require_multi_server() {
            return;
        }
        if let Some(pin) = index
            .checked_sub(1)
            .and_then(|i| self.settings.pinned_tabs.get(i))
            .cloned()
        {
            self.perform(Intent::GoPinned(index, pin), tx);
        } else {
            self.inform("There is no pinned tab at that position.");
        }
    }
}
