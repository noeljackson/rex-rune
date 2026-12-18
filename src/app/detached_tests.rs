use super::detached::TabKey;
use super::*;
use rex_linux::connection::{Command, HostModel};
use rune::{Key, KeyEvent, Mods, Runtime};

fn pair() -> (
    Workspace,
    Workspace,
    Arc<Mutex<Desktop>>,
    flume::Receiver<HostCommand>,
) {
    let (mut source, shared) = super::tests::fixture();
    let (mut child, _) = super::tests::fixture();
    let view = serde_json::from_value(json!({"session_id":"s","revision":1,"active_window_id":"a","windows":[{"window_id":"a","label":"source","focused_block_id":"block:a","layers":[{"kind":"tiled","layer_id":"layer:a","bounds":[0,0,1,1],"layout":{"block_id":"block:a"},"blocks":[{"block_id":"block:a","creator_name":"com.superlogical.terminal"}]}]}]})).unwrap();
    let model = HostModel {
        connected: true,
        visible: true,
        selected: Some("s".into()),
        sessions: vec![rexrs::api::session::Session {
            session_id: "s".into(),
            label: "fixture".into(),
        }],
        views: HashMap::from([("s".into(), view)]),
        ..Default::default()
    };
    // The native fixture starts workers for its nonexistent socket. Give these
    // headless views private channels/models so a worker finishing shutdown
    // cannot overwrite the injected snapshot during sync/clipboard checks.
    for workspace in [&mut source, &mut child] {
        let (commands, _) = flume::unbounded();
        let (_, wake) = flume::unbounded();
        workspace.hosts[0].connection = rex_linux::connection::HostConnection {
            model: Arc::new(Mutex::new(model.clone())),
            commands,
            wake,
            beat: Default::default(),
        };
        workspace.hosts[0].model = model.clone();
    }
    let mut state = WindowState::new(shared.clone(), 2);
    state.target = Some(("s".into(), "a".into()));
    state.dedicated = Some(TabKey {
        endpoint: source.settings.hosts[0].endpoint.clone(),
        session: "s".into(),
        tab: "a".into(),
    });
    child.desktop = Some(state);
    shared
        .lock()
        .unwrap()
        .windows
        .insert(1, source.handle.clone());
    shared
        .lock()
        .unwrap()
        .windows
        .insert(2, child.handle.clone());
    let (sent, received) = flume::unbounded();
    source.hosts[0].connection.commands = sent;
    (source, child, shared, received)
}

fn key(ws: &Workspace) -> TabKey {
    ws.detach_key(&ws.active_tab().unwrap()).unwrap()
}
fn frame(ws: Workspace) -> Runtime<Workspace> {
    super::super::tests::runtime_at(ws, (1440., 900.))
}
fn rect(rt: &Runtime<Workspace>, key: &str) -> [f32; 4] {
    rt.elements()
        .into_iter()
        .find(|e| !e.exiting && e.key.as_deref() == Some(key))
        .unwrap_or_else(|| panic!("missing {key}"))
        .rect
}
fn click(rt: &mut Runtime<Workspace>, key: &str) {
    let [x, y, w, h] = rect(rt, key);
    rt.pointer_down(x + w / 2., y + h / 2.);
    rt.pointer_up(x + w / 2., y + h / 2.);
    for _ in 0..4 {
        rt.frame(1. / 60.);
    }
}
fn no_program_mutation(rx: &flume::Receiver<HostCommand>) {
    for command in rx.try_iter() {
        match command {
            HostCommand::Visibility(_)
            | HostCommand::Claim { .. }
            | HostCommand::PrefetchViews(_) => {}
            _ => panic!("detachment/restoration must not mutate programs"),
        }
    }
}

#[test]
fn the_last_tab_becomes_a_placeholder_only_after_a_real_destination_is_registered() {
    let (mut source, child, shared, rx) = pair();
    let before = source.model().view().unwrap().clone();
    let key = key(&source);
    assert!(!source.publish_detached(key.clone(), 99, &mut Tx::default()));
    assert!(!source.detached_here());
    assert!(source.publish_detached(key, 2, &mut Tx::default()));
    assert!(source.detached_here());
    assert!(!child.detached_here());
    assert!(source.focused_block().is_none());
    assert!(source.visible_terminal_keys().is_empty());
    assert!(!source.tab_seen(0, "s", "a"));
    source.claim_visible();
    assert!(source.claimed.is_empty());
    assert_eq!(source.model().view().unwrap(), &before);
    assert_eq!(shared.lock().unwrap().detached.len(), 1);
    let rt = frame(source);
    assert!(rect(&rt, "detached-go")[2] > 0.);
    assert!(rect(&rt, "detached-restore")[2] > 0.);
    assert!(
        !rt.elements()
            .iter()
            .any(|e| !e.exiting && e.key.as_deref() == Some("pane:block:a"))
    );
    no_program_mutation(&rx);
}

#[test]
fn restore_keeps_the_original_tab_blocks_and_claims_its_size_again() {
    let (mut source, _, shared, rx) = pair();
    let before = source.model().view().unwrap().clone();
    source
        .claimed
        .insert((source.hosts[0].id, "block:a".into()));
    assert!(source.publish_detached(key(&source), 2, &mut Tx::default()));
    rx.try_iter().for_each(drop);
    let mut rt = frame(source);
    click(&mut rt, "detached-restore");
    assert_eq!(
        shared.lock().unwrap().detached.get(&key(&rt.state)),
        Some(&1)
    );
    assert!(!rt.state.detached_here());
    assert_eq!(rt.state.focused_block().as_deref(), Some("block:a"));
    assert_eq!(rt.state.model().view().unwrap(), &before);
    assert!(
        rx.try_iter()
            .any(|c| matches!(c,HostCommand::Claim { blocks,.. } if blocks==vec!["block:a"]))
    );
}

#[test]
fn closing_the_owner_restores_other_views_and_closing_the_source_preserves_the_owner() {
    for close_owner in [false, true] {
        let (mut source, mut child, shared, rx) = pair();
        let original = source.model().view().unwrap().clone();
        assert!(source.publish_detached(key(&source), 2, &mut Tx::default()));
        if close_owner {
            closed(&mut child, &mut Tx::default());
            source.poll_detached(Instant::now(), &mut Tx::default());
            assert!(!source.detached_here());
            assert!(shared.lock().unwrap().windows.contains_key(&1));
        } else {
            closed(&mut source, &mut Tx::default());
            assert!(!child.detached_here());
            assert_eq!(shared.lock().unwrap().detached.get(&key(&child)), Some(&2));
            assert!(shared.lock().unwrap().windows.contains_key(&2));
        }
        assert_eq!(source.model().view().unwrap(), &original);
        assert_eq!(child.model().view().unwrap(), &original);
        no_program_mutation(&rx);
    }
}

#[test]
fn ownership_can_move_again_without_an_old_restore_control_stealing_it_back() {
    let (mut source, mut child, shared, rx) = pair();
    let tab = key(&source);
    assert!(source.publish_detached(tab.clone(), 2, &mut Tx::default()));
    shared
        .lock()
        .unwrap()
        .windows
        .insert(3, child.handle.clone());
    assert!(child.publish_detached(tab.clone(), 3, &mut Tx::default()));
    source.restore_detached_target(tab.clone(), 2, &mut Tx::default());
    assert_eq!(shared.lock().unwrap().detached.get(&tab), Some(&3));
    source.restore_detached(&mut Tx::default());
    assert_eq!(shared.lock().unwrap().detached.get(&tab), Some(&1));
    no_program_mutation(&rx);
}

#[test]
fn server_tab_removal_clears_ownership_but_an_unattached_session_does_not() {
    let (mut source, _, shared, rx) = pair();
    let tab = key(&source);
    assert!(source.publish_detached(tab.clone(), 2, &mut Tx::default()));
    let view = source.hosts[0].model.views.remove("s").unwrap();
    source.poll_detached(Instant::now(), &mut Tx::default());
    assert!(shared.lock().unwrap().detached.contains_key(&tab));
    source.hosts[0].model.views.insert("s".into(), view);
    source.hosts[0]
        .model
        .views
        .get_mut("s")
        .unwrap()
        .windows
        .clear();
    source.poll_detached(Instant::now(), &mut Tx::default());
    assert!(shared.lock().unwrap().detached.is_empty());
    assert!(!source.detached_here());
    no_program_mutation(&rx);
}

#[test]
fn a_placeholder_discards_clipboard_events_and_terminal_keys() {
    use rex_linux::connection::clipboard::ClipboardCopy;
    let (mut source, _, _, rx) = pair();
    assert!(source.publish_detached(key(&source), 2, &mut Tx::default()));
    let model = source.hosts[0].model.clone();
    *source.hosts[0].connection.model.lock().unwrap() = model;
    let mut rt = frame(source);
    let clipboard = rune::clipboard::memory();
    clipboard.set_text("sentinel");
    rt.use_clipboard(&clipboard);
    rt.update(|s, tx| {
        s.hosts[0].connection.model.lock().unwrap().clipboard = Some(ClipboardCopy {
            session: "s".into(),
            block: "block:a".into(),
            text: "hidden copy".into(),
        });
        s.sync(0, tx);
    });
    rt.key(KeyEvent {
        key: Key::Text("x".into()),
        mods: Mods::default(),
    });
    rt.frame(1. / 60.);
    assert_eq!(
        clipboard.text().as_deref().map(String::as_str),
        Some("sentinel")
    );
    assert!(!rx.try_iter().any(|c| matches!(
        c,
        HostCommand::Terminal {
            command: Command::Key(_),
            ..
        }
    )));
}

#[test]
fn a_tab_drag_cancels_on_epoch_focus_session_or_target_changes() {
    for interruption in ["epoch", "focus", "session", "tab"] {
        let (source, _, shared, _) = pair();
        let mut rt = frame(source);
        let [x, y, w, h] = rect(&rt, "tab:a");
        rt.pointer_down(x + w / 2., y + h / 2.);
        rt.pointer_move(x + w / 2. + 20., y + h / 2. + 70.);
        rt.frame(1. / 60.);
        assert!(rt.state.tab_drag.is_some());
        rt.update(|s, tx| {
            match interruption {
                "epoch" => s.hosts[0].model.connection_epoch += 1,
                "focus" => s.window_focus(false),
                "session" => s.hosts[0].model.selected = None,
                "tab" => s.hosts[0].model.views.get_mut("s").unwrap().windows.clear(),
                _ => unreachable!(),
            };
            s.poll_detached(Instant::now(), tx);
        });
        assert!(rt.state.tab_drag.is_none());
        rt.pointer_up(x + w / 2. + 20., y + h / 2. + 70.);
        rt.frame(1. / 60.);
        assert!(rt.state.desktop.as_ref().unwrap().local_opening.is_none());
        assert!(shared.lock().unwrap().detached.is_empty());
    }
}

fn unopened_native() -> WindowHandle {
    rune::open_window(rune::WindowSpec::new(
        "never-mapped-test-view",
        rune::AppSpec::new("test", (800., 600.), || (), |_, _| rune::el()),
    ))
}

#[test]
fn an_unfinished_open_never_hides_the_source_and_failure_is_not_retried() {
    for failure in ["pending", "timeout", "epoch", "removed", "unregistered"] {
        let (mut source, _, shared, rx) = pair();
        let tab = key(&source);
        let before = source.model().view().unwrap().clone();
        let now = Instant::now();
        let deadline = now + MAX_WAIT;
        source.desktop.as_mut().unwrap().local_opening = Some(super::detached::LocalOpening {
            key: tab,
            host: source.hosts[0].id,
            epoch: source.hosts[0].model.connection_epoch,
            status: Arc::new(AtomicU8::new(if failure == "pending" { 0 } else { 3 })),
            native: unopened_native(),
            child: 2,
            deadline,
        });
        match failure {
            "epoch" => source.hosts[0].model.connection_epoch += 1,
            "removed" => source.hosts[0]
                .model
                .views
                .get_mut("s")
                .unwrap()
                .windows
                .clear(),
            "unregistered" => {
                shared.lock().unwrap().windows.remove(&2);
            }
            _ => {}
        }
        source.poll_detached(
            if failure == "timeout" { deadline } else { now },
            &mut Tx::default(),
        );
        assert!(!source.detached_here());
        assert!(shared.lock().unwrap().detached.is_empty());
        if failure == "pending" {
            assert!(source.desktop.as_ref().unwrap().local_opening.is_some());
            source.poll_detached(deadline, &mut Tx::default());
        }
        assert!(source.desktop.as_ref().unwrap().local_opening.is_none());
        source.poll_detached(deadline + MAX_WAIT, &mut Tx::default());
        assert!(source.desktop.as_ref().unwrap().local_opening.is_none());
        if failure != "removed" {
            assert_eq!(source.model().view().unwrap(), &before);
        }
        no_program_mutation(&rx);
    }
}

#[test]
fn a_ready_remote_detach_cannot_publish_after_consent_expiry_or_reconnect() {
    for failure in ["consent", "expiry", "epoch"] {
        let (mut source, _, shared, rx) = pair();
        let now = Instant::now();
        let pending = Pending {
            epoch: source.hosts[0].model.connection_epoch,
            received: now,
            request: serde_json::from_value(
                json!({"call_id":"once", "action":"client.tab.move_to_new_window"}),
            )
            .unwrap(),
        };
        source.desktop.as_mut().unwrap().pending = Some(Opening {
            host: source.hosts[0].id,
            pending,
            status: Arc::new(AtomicU8::new(3)),
            native: unopened_native(),
            detach: Some(key(&source)),
            child: 2,
        });
        match failure {
            "consent" => {
                shared.lock().unwrap().settings.hosts[0].set_remote_access(RemoteAccess::Off)
            }
            "epoch" => source.hosts[0].model.connection_epoch += 1,
            _ => {}
        }
        source.poll_desktop(
            if failure == "expiry" {
                now + MAX_WAIT
            } else {
                now
            },
            &mut Tx::default(),
        );
        assert!(source.desktop.as_ref().unwrap().pending.is_none());
        assert!(shared.lock().unwrap().detached.is_empty());
        assert!(!source.detached_here());
        let replies: Vec<_> = rx.try_iter().collect();
        assert_eq!(replies.len(), 1);
        assert!(
            matches!(&replies[0], HostCommand::PerformReply { epoch: 0, call_id, outcome: Outcome::Error { .. } } if call_id == "once")
        );
        source.poll_desktop(now + MAX_WAIT + MAX_WAIT, &mut Tx::default());
        no_program_mutation(&rx);
    }
}

#[test]
fn a_queued_restore_close_rechecks_ownership_dialogs_and_dedication() {
    let (mut source, mut child, shared, _) = pair();
    let tab = key(&source);
    assert!(source.publish_detached(tab.clone(), 2, &mut Tx::default()));
    source.restore_detached(&mut Tx::default());
    assert!(child.close_restored_destination(&tab, 1));
    child.picker(false);
    assert!(!child.close_restored_destination(&tab, 1));
    child.panel = None;
    assert!(child.close_restored_destination(&tab, 1));
    shared.lock().unwrap().detached.insert(tab.clone(), 2);
    assert!(
        !child.close_restored_destination(&tab, 1),
        "a late callback must not close a window that became owner again"
    );
    shared.lock().unwrap().detached.insert(tab.clone(), 1);
    child.desktop.as_mut().unwrap().dedicated = None;
    assert!(
        !child.close_restored_destination(&tab, 1),
        "a destination used for other work stays open"
    );
}

#[test]
fn a_detached_terminal_has_pane_controls_and_no_workspace_navigation() {
    let (_, mut child, _, _) = pair();
    child.desktop.as_mut().unwrap().terminal = Some(key(&child));
    child.sidebar.set_open(true);
    child.settings.vertical_tabs = true;
    let rt = frame(child);
    assert!(rect(&rt, "terminal-window-bar")[2] > 0.);
    assert!(rect(&rt, "close-terminal-window")[2] > 0.);
    for direction in ["left", "right", "up", "down"] {
        assert!(rect(&rt, &format!("pane-split-{direction}:block:a"))[2] > 0.);
    }
    assert!(!rt.elements().iter().any(|e| !e.exiting
        && e.key.as_deref().is_some_and(|k| {
            k == "toolbar" || k == "tabs" || k == "identity" || k.starts_with("sidebar-tab:")
        })));
}

#[test]
fn detached_navigation_is_consumed_locally_and_cannot_create_another_tab() {
    use crate::app::{actions, navigation::Visit, panel::Intent};
    let (_, mut child, _, _) = pair();
    child.desktop.as_mut().unwrap().terminal = Some(key(&child));
    let (sent, rx) = flume::unbounded();
    child.hosts[0].connection.commands = sent;
    let original = child.model().view().unwrap().clone();
    for action in [
        "client.tab.new",
        "client.tab.next",
        "client.tab.previous",
        "session.new",
        "session.switch",
        "client.sidebar.toggle",
    ] {
        assert!(!child.terminal_action_allowed(action));
        assert!(actions::run(
            &mut child,
            action,
            &Value::Null,
            &mut Tx::default()
        ));
    }
    child.perform(Intent::NewWindow, &mut Tx::default());
    child.perform(Intent::CreateOn(0, None), &mut Tx::default());
    child.perform(Intent::ChooseHost(String::new()), &mut Tx::default());
    assert!(child.panel.is_none());
    child.navigate_to(
        Visit {
            host: child.hosts[0].id,
            session: "s".into(),
            window: Some("other".into()),
        },
        &mut Tx::default(),
    );
    assert!(child.navigation.pending.is_none());
    assert_eq!(child.model().view().unwrap(), &original);
    assert!(rx.try_iter().next().is_none());
    for direction in ["left", "right", "up", "down"] {
        assert!(child.terminal_action_allowed(&format!("pane.split.{direction}")));
    }
}

#[test]
fn detached_remote_navigation_replies_once_without_changing_the_terminal() {
    let (_, mut child, _, _) = pair();
    child.desktop.as_mut().unwrap().terminal = Some(key(&child));
    child.settings.hosts[0].set_remote_access(RemoteAccess::Workspace);
    let (sent, rx) = flume::unbounded();
    child.hosts[0].connection.commands = sent;
    let original = child.model().view().unwrap().clone();
    for (action, args) in [
        ("client.tab.new", Value::Null),
        ("client.tab.next", Value::Null),
        ("session.select", json!({"session_id":"other"})),
        ("client.sidebar.toggle", Value::Null),
    ] {
        let pending = Pending {
            epoch: child.hosts[0].model.connection_epoch,
            received: Instant::now(),
            request: serde_json::from_value(
                json!({"call_id":"isolated", "action":action, "args":args}),
            )
            .unwrap(),
        };
        child.remote_perform(0, pending, &mut Tx::default());
        let commands: Vec<_> = rx.try_iter().collect();
        assert_eq!(commands.len(), 1, "{action} must send only a reply");
        let HostCommand::PerformReply { outcome, .. } = commands.into_iter().next().unwrap() else {
            panic!()
        };
        assert!(matches!(outcome, Outcome::Error { code, .. } if code == "refused"));
        assert_eq!(child.model().view().unwrap(), &original);
        assert!(child.navigation.pending.is_none());
    }
}

#[test]
fn removal_of_the_owned_tab_never_shows_or_targets_an_unrelated_terminal() {
    let (_, mut child, _, _) = pair();
    child.desktop.as_mut().unwrap().terminal = Some(key(&child));
    let view = child.hosts[0].model.views.get_mut("s").unwrap();
    view.windows[0].window_id = Some("other".into());
    view.active_window_id = Some("other".into());
    assert!(!child.terminal_contents_available());
    assert!(child.focused_block().is_none());
    assert!(child.visible_terminal_keys().is_empty());
    assert!(!child.terminal_action_allowed("pane.split.right"));
    assert!(!child.terminal_action_allowed("client.tab.close"));
    let rt = frame(child);
    assert!(rect(&rt, "terminal-unavailable")[2] > 0.);
    assert!(
        !rt.elements()
            .iter()
            .any(|e| !e.exiting && e.key.as_deref() == Some("panes"))
    );
}

#[test]
fn sidebar_tearoff_captures_another_cached_session_without_switching_the_source() {
    let (mut source, _, _, _) = pair();
    source.sidebar.set_open(true);
    source.settings.vertical_tabs = true;
    let mut other = source.model().view().unwrap().clone();
    other.session_id = Some("other-session".into());
    other.windows[0].window_id = Some("other-tab".into());
    other.active_window_id = Some("other-tab".into());
    source.hosts[0]
        .model
        .sessions
        .push(rexrs::api::session::Session {
            session_id: "other-session".into(),
            label: "other".into(),
        });
    source.hosts[0]
        .model
        .views
        .insert("other-session".into(), other);
    let mut rt = frame(source);
    let [x, y, w, h] = rect(&rt, "sidebar-tab:0:other-session:other-tab");
    rt.pointer_down(x + w / 2., y + h / 2.);
    rt.pointer_move(x + w / 2. + 40., y + h / 2.);
    rt.frame(1. / 60.);
    assert!(rt.state.tab_drag.is_some());
    assert_eq!(rt.state.model().selected.as_deref(), Some("s"));
    rt.key(KeyEvent {
        key: Key::Escape,
        mods: Mods::default(),
    });
    rt.frame(1. / 60.);
    assert!(rt.state.tab_drag.is_none());
    rt.pointer_up(x + w / 2. + 40., y + h / 2.);
    rt.frame(1. / 60.);
    assert!(rt.state.desktop.as_ref().unwrap().local_opening.is_none());
    assert!(rt.state.navigation.pending.is_none());
    assert_eq!(rt.state.model().selected.as_deref(), Some("s"));
}

// ---- Dragging a tab in the sidebar: up and down reorders it; sideways tears it off ----

/// The source workspace of `pair`, listing its session's three tabs `a`, `b`, `c` in the
/// sidebar, in a runtime that has laid them out.
fn sidebar_three() -> (
    Runtime<Workspace>,
    Arc<Mutex<Desktop>>,
    flume::Receiver<HostCommand>,
) {
    let (mut source, _, shared, received) = pair();
    let view = source.model().view().unwrap().clone();
    let mut with_tabs = view.clone();
    with_tabs.windows.clear();
    for (id, label) in [("a", "alpha"), ("b", "beta"), ("c", "gamma")] {
        let mut window = view.windows[0].clone();
        window.window_id = Some(id.into());
        window.label = Some(label.into());
        with_tabs.windows.push(window);
    }
    with_tabs.active_window_id = Some("a".into());
    let mut other = with_tabs.clone();
    other.windows.truncate(1);
    other.active_window_id = Some("a".into());
    other.windows[0].window_id = Some("a".into());
    source.hosts[0].model.views.insert("s".into(), with_tabs);
    source.hosts[0].model = rex_linux::connection::HostModel {
        views: source.hosts[0].model.views.clone(),
        ..source.hosts[0].model.clone()
    };
    source.sidebar.set_open(true);
    source.settings.vertical_tabs = true;
    let mut rt = frame(source);
    for _ in 0..8 {
        rt.frame(1. / 60.);
    }
    (rt, shared, received)
}

/// Drag `key`'s row by `(dx, dy)` window points in steps, and release.
fn drag_row(rt: &mut Runtime<Workspace>, key: &str, dx: f32, dy: f32) {
    let [x, y, w, h] = rect(rt, key);
    let (x, y) = (x + w / 2., y + h / 2.);
    rt.pointer_down(x, y);
    for step in 1..=6 {
        rt.pointer_move(x + dx * step as f32 / 6., y + dy * step as f32 / 6.);
        rt.frame(1. / 60.);
    }
    rt.pointer_up(x + dx, y + dy);
    for _ in 0..4 {
        rt.frame(1. / 60.);
    }
}

/// The `session.move_window` requests sent: `(window, before)`, `None` for the end.
fn moves(rx: &flume::Receiver<HostCommand>) -> Vec<(String, Option<String>)> {
    rx.try_iter()
        .filter_map(|command| match command {
            HostCommand::Request { method, payload } if method == "session.move_window" => Some((
                payload["window_id"].as_str().unwrap_or_default().to_owned(),
                payload["before_window_id"].as_str().map(str::to_owned),
            )),
            _ => None,
        })
        .collect()
}

/// Whether a tab left for a window of its own: one is opening, or one has been detached.
fn tore_off(rt: &Runtime<Workspace>, shared: &Arc<Mutex<Desktop>>) -> bool {
    rt.state.desktop.as_ref().unwrap().local_opening.is_some()
        || rt.state.desktop.as_ref().unwrap().pending.is_some()
        || !shared.lock().unwrap().detached.is_empty()
}

#[test]
fn dragging_a_sidebar_tab_straight_down_reorders_it_and_never_tears_it_off() {
    let (mut rt, shared, rx) = sidebar_three();
    let row = "sidebar-tab:0:s:a";
    // Onto the top half of `c`'s row, which means before `c`.
    let dy = rect(&rt, "sidebar-tab:0:s:c")[1] + 4. - rect(&rt, row)[1] - rect(&rt, row)[3] / 2.;
    drag_row(&mut rt, row, 0., dy);
    // Moved before the tab it was dropped on: a real move in the session's order.
    assert_eq!(moves(&rx), vec![("a".to_owned(), Some("c".to_owned()))]);
    assert!(
        !tore_off(&rt, &shared),
        "a vertical drag never tears the tab off"
    );
    std::fs::remove_file(&rt.state.settings_path).ok();
}

#[test]
fn dragging_a_sidebar_tab_straight_up_moves_it_before_an_earlier_tab() {
    let (mut rt, shared, rx) = sidebar_three();
    let row = "sidebar-tab:0:s:c";
    // Onto the top half of `a`'s row, which means before `a`.
    let dy = rect(&rt, "sidebar-tab:0:s:a")[1] + 4. - rect(&rt, row)[1] - rect(&rt, row)[3] / 2.;
    drag_row(&mut rt, row, 0., dy);
    assert_eq!(moves(&rx), vec![("c".to_owned(), Some("a".to_owned()))]);
    assert!(!tore_off(&rt, &shared));
    std::fs::remove_file(&rt.state.settings_path).ok();
}

#[test]
fn a_vertical_drag_shows_no_tear_off_preview_however_far_it_goes() {
    let (mut rt, shared, _rx) = sidebar_three();
    let [x, y, w, h] = rect(&rt, "sidebar-tab:0:s:a");
    let (x, y) = (x + w / 2., y + h / 2.);
    rt.pointer_down(x, y);
    // Far further than a tear-off ever needed, straight down.
    rt.pointer_move(x, y + 400.);
    rt.frame(1. / 60.);
    let drag = rt.state.tab_drag.as_ref().expect("the drag is held");
    assert!(drag.sidebar);
    assert_eq!(drag.intent, crate::app::tab_drag::Intent::Reorder);
    assert!(
        !drag.preview,
        "a reorder never captures the tear-off preview"
    );
    rt.pointer_move(x, y + 1400.);
    rt.frame(1. / 60.);
    assert!(!rt.state.tab_drag.as_ref().unwrap().preview);
    rt.pointer_up(x, y + 1400.);
    rt.frame(1. / 60.);
    assert!(
        !tore_off(&rt, &shared),
        "a long vertical drag still only reorders"
    );
    std::fs::remove_file(&rt.state.settings_path).ok();
}

#[test]
fn dragging_a_sidebar_tab_sideways_still_tears_it_off() {
    let (mut rt, shared, rx) = sidebar_three();
    // Out of the sidebar and into the pane area.
    drag_row(&mut rt, "sidebar-tab:0:s:a", 900., 0.);
    assert!(
        tore_off(&rt, &shared),
        "a sideways drag out of the sidebar tears the tab off"
    );
    assert!(moves(&rx).is_empty(), "a tear-off does not also reorder");
    std::fs::remove_file(&rt.state.settings_path).ok();
}

#[test]
fn dropping_a_tab_on_its_own_row_reorders_nothing() {
    let (mut rt, _shared, rx) = sidebar_three();
    let [x, y, w, h] = rect(&rt, "sidebar-tab:0:s:b");
    let (x, y) = (x + w / 2., y + h / 2.);
    // Far enough up to be a reorder, then back onto its own row.
    rt.pointer_down(x, y);
    rt.pointer_move(x, y - 8.);
    rt.frame(1. / 60.);
    rt.pointer_move(x, y + 1.);
    rt.frame(1. / 60.);
    rt.pointer_up(x, y + 1.);
    rt.frame(1. / 60.);
    assert!(
        moves(&rx).is_empty(),
        "a tab dropped on its own row stays put"
    );
    std::fs::remove_file(&rt.state.settings_path).ok();
}

#[test]
fn a_click_on_a_sidebar_tab_selects_it_and_drags_nothing() {
    let (mut rt, _shared, rx) = sidebar_three();
    click(&mut rt, "sidebar-tab:0:s:b");
    assert!(moves(&rx).is_empty());
    assert!(rt.state.tab_drag.is_none());
    std::fs::remove_file(&rt.state.settings_path).ok();
}

#[test]
fn a_reorder_shows_a_line_where_the_tab_will_land() {
    let (mut rt, _shared, _rx) = sidebar_three();
    let [x, y, w, h] = rect(&rt, "sidebar-tab:0:s:a");
    let (x, y) = (x + w / 2., y + h / 2.);
    rt.pointer_down(x, y);
    // Not yet moved: no drag, so no line.
    assert!(rect_opt(&rt, "sidebar-drop:0:s:b").is_none());
    // Down onto the top half of `c`: the line is in front of `c`, and nowhere else.
    let target = rect(&rt, "sidebar-tab:0:s:c")[1] + 4.;
    rt.pointer_move(x, target);
    rt.frame(1. / 60.);
    assert!(
        rect_opt(&rt, "sidebar-drop:0:s:c").is_some(),
        "a line before c"
    );
    assert!(
        rect_opt(&rt, "sidebar-drop:0:s:b").is_none(),
        "and not before b"
    );
    assert!(
        rect_opt(&rt, "sidebar-drop-end:0:s").is_none(),
        "nor at the end"
    );
    // The dragged row is still there: the list does not reflow under the pointer.
    assert!(rect_opt(&rt, "sidebar-tab:0:s:a").is_some());
    rt.pointer_up(x, target);
    rt.frame(1. / 60.);
    // Released: the line is gone.
    assert!(rect_opt(&rt, "sidebar-drop:0:s:c").is_none());
    std::fs::remove_file(&rt.state.settings_path).ok();
}

#[test]
fn a_reorder_past_the_last_row_shows_the_line_at_the_end() {
    let (mut rt, _shared, _rx) = sidebar_three();
    let [x, y, w, h] = rect(&rt, "sidebar-tab:0:s:a");
    let (x, y) = (x + w / 2., y + h / 2.);
    rt.pointer_down(x, y);
    // Below `c`'s row, still inside the sidebar.
    let target = rect(&rt, "sidebar-tab:0:s:c")[1] + rect(&rt, "sidebar-tab:0:s:c")[3] + 20.;
    rt.pointer_move(x, target);
    rt.frame(1. / 60.);
    assert!(
        rect_opt(&rt, "sidebar-drop-end:0:s").is_some(),
        "the line is at the end"
    );
    assert!(rect_opt(&rt, "sidebar-drop:0:s:c").is_none());
    rt.pointer_up(x, target);
    rt.frame(1. / 60.);
    std::fs::remove_file(&rt.state.settings_path).ok();
}

#[test]
fn a_reorder_back_on_its_own_row_shows_no_line() {
    let (mut rt, _shared, _rx) = sidebar_three();
    let [x, y, w, h] = rect(&rt, "sidebar-tab:0:s:b");
    let (x, y) = (x + w / 2., y + h / 2.);
    rt.pointer_down(x, y);
    rt.pointer_move(x, y - 8.);
    rt.frame(1. / 60.);
    rt.pointer_move(x, y + 1.);
    rt.frame(1. / 60.);
    for key in [
        "sidebar-drop:0:s:a",
        "sidebar-drop:0:s:b",
        "sidebar-drop:0:s:c",
        "sidebar-drop-end:0:s",
    ] {
        assert!(rect_opt(&rt, key).is_none(), "no line at {key}");
    }
    rt.pointer_up(x, y + 1.);
    rt.frame(1. / 60.);
    std::fs::remove_file(&rt.state.settings_path).ok();
}

/// Where the element keyed `key` is, if the view shows it.
fn rect_opt(rt: &Runtime<Workspace>, key: &str) -> Option<[f32; 4]> {
    rt.elements()
        .into_iter()
        .find(|e| !e.exiting && e.key.as_deref() == Some(key))
        .map(|e| e.rect)
}
