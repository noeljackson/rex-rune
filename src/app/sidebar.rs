//! The optional host → session sidebar. It slides in and out; rows activate on click only
//! (keyboard session navigation is the Ctrl K switcher, so arrows never switch sessions).
use super::{
    activity::{program_icon, progress_bar, tab_activity, tab_name, tab_progress, tab_word},
    panel::Intent,
    panes::divider_handle,
    tabs::{TabAction, muted_mark, target_ring},
    theme::*,
    widgets::{chrome_button, glyph},
    workspace::Workspace,
};
use rex_linux::connection::HostCommand;
use rune::{
    Cursor, Cx, Edge, El, PointerButton, ScrollSpec, SpringPair, Transition, Tx, col, el, row, text,
};

const HOST_ROW: f32 = 28.;
const SESSION_ROW: f32 = 30.;
const ROW_RADIUS: f32 = SESSION_ROW / 2.;
/// How tall the line marking where a dragged tab will land is.
const DROP_MARK: f32 = 2.;
const NOTE_ROW: f32 = 28.;
const GROUP_GAP: f32 = 12.;

/// Kept in the row even at rest: revealing Close must not shift its foreground.
fn close_button(
    key: String,
    help: String,
    enabled: bool,
    on_press: impl Fn(&mut Workspace, &mut Tx) + 'static,
) -> El {
    let button = el()
        .key(key)
        .role("button")
        .label(format!("Close tab · {help}"))
        .help("Close tab")
        .size(22., 22.)
        .radius(11.)
        .center()
        .hover(white(0.09))
        .press(white(0.13))
        .group_opacity(0., 1.)
        .opacity(if enabled { 1. } else { 0.35 })
        .preserve_focus_on_press(true)
        .focusable(enabled)
        .tab_index(-1)
        .disabled(!enabled)
        .cursor(if enabled {
            Cursor::Pointer
        } else {
            Cursor::Default
        })
        .child(glyph(&CLOSE, 18., rgb(muted())));
    if enabled {
        button.on_press_tx(on_press)
    } else {
        button
    }
}

fn host_header(s: &Workspace, index: usize) -> El {
    let config = &s.settings.hosts[index];
    let connected = s.hosts[index].model.connected;
    let active = index == s.active;
    // An offline host dims; its Retry connection row below says why.
    let tone = rgb(if active && connected { ink() } else { muted() });
    let new_help = format!("New session on {}", config.label);
    // One step to a new session; offline hosts keep the slot so the column lines up.
    let plus = if connected {
        el().key(format!("host-new-session:{index}"))
            .role("button")
            .label(new_help.clone())
            .help(new_help)
            .size(22., 22.)
            .center()
            .radius(6.)
            .hover(white(0.06))
            .press(white(0.1))
            .cursor(Cursor::Pointer)
            .preserve_focus_on_press(true)
            .tab_index(-1)
            .on_press_tx(move |s: &mut Workspace, tx: &mut Tx| {
                s.create_session(index, None, tx);
                tx.blur();
            })
            .child(glyph(&PLUS, 13., rgb(muted())))
    } else {
        el().key(format!("host-new-session-slot:{index}"))
            .size(22., 22.)
    };
    row()
        .key(format!("host:{index}"))
        .h(HOST_ROW)
        .pl(2.)
        // The + lines up under the panel header's +.
        .pr(1.)
        .gap(4.)
        .center_y()
        .on_secondary_press(move |s: &mut Workspace, p, _| s.host_menu(index, (p.x, p.y)))
        .child(
            el().key(format!("host-disclosure:{index}"))
                .role("button")
                .label(if config.collapsed {
                    "Expand host"
                } else {
                    "Collapse host"
                })
                .size(18., 22.)
                .center()
                .radius(6.)
                .hover(white(0.06))
                .cursor(Cursor::Pointer)
                .preserve_focus_on_press(true)
                .help(if config.collapsed {
                    "Expand host"
                } else {
                    "Collapse host"
                })
                .on_press_tx(move |s: &mut Workspace, tx: &mut Tx| {
                    s.settings.hosts[index].collapsed = !s.settings.hosts[index].collapsed;
                    s.save();
                    tx.blur();
                })
                .child(glyph(
                    if config.collapsed { &RIGHT } else { &CHEVRON },
                    13.,
                    rgb(muted()),
                )),
        )
        .child(
            row()
                .key(format!("host-label:{index}"))
                .role("button")
                .label(config.label.clone())
                .grow(1.)
                .shrink()
                .h_full()
                .gap(6.)
                .center_y()
                .cursor(Cursor::Pointer)
                .preserve_focus_on_press(true)
                .on_press_tx(move |s: &mut Workspace, tx: &mut Tx| {
                    s.activate_host(index, tx);
                    tx.blur();
                })
                .child(glyph(s.host_icon(index), 13., tone))
                .child(
                    text(config.label.clone())
                        .font(label_caps())
                        .text_case(rune::TextCase::Uppercase)
                        .color(tone)
                        .truncate()
                        .grow(1.)
                        .shrink(),
                ),
        )
        .child(plus)
}

/// A session names a collection; its terminal tabs, not the group, carry close buttons.
fn session_row(s: &Workspace, index: usize, id: &str, label: &str) -> El {
    let target = id.to_owned();
    let menu_id = id.to_owned();
    let targeted = s
        .panel
        .as_ref()
        .and_then(|p| p.session.as_ref())
        .is_some_and(|t| t.host == index && t.session == id);
    let mut header = row()
        .key(format!("session:{index}:{id}"))
        .role("button")
        .label(format!("{label} · session"))
        .h(24.)
        .px(10.)
        .center_y()
        .cursor(Cursor::Pointer)
        .preserve_focus_on_press(true)
        .help_when_truncated(format!("{} · {label}", s.settings.hosts[index].label))
        .on_press_tx(move |s: &mut Workspace, tx: &mut Tx| {
            s.select(index, target.clone(), tx);
            tx.blur();
        })
        .on_secondary_press(move |s: &mut Workspace, p, _| {
            s.session_menu(index, menu_id.clone(), (p.x, p.y))
        })
        .child(
            text(label.to_owned())
                .key("session-label")
                .motion(rune::Spring::NONE)
                .font(medium(11.5))
                .color(rgb(muted()))
                .truncate()
                .grow(1.)
                .shrink(),
        );
    if targeted {
        header = header.child(
            el().key(format!("session-target:{index}:{id}"))
                .pin(Some(0.), Some(0.), Some(0.), Some(0.))
                .radius(12.)
                .border(1.5, rgb(accent())),
        );
    }
    header
}
fn window_row(s: &Workspace, index: usize, session: &str, tab: &rexrs::api::session::Window) -> El {
    let Some(id) = tab.window_id.as_deref() else {
        return el();
    };
    let model = &s.hosts[index].model;
    let active = index == s.active
        && model.selected.as_deref() == Some(session)
        && model
            .window_for(session)
            .is_some_and(|w| w.window_id.as_deref() == Some(id));
    let activity = tab_activity(model, tab);
    let label = tab_name(model, tab);
    let (target_session, target_window) = (session.to_owned(), id.to_owned());
    let (rename_session, rename_window) = (session.to_owned(), id.to_owned());
    let (menu_session, menu_window) = (session.to_owned(), id.to_owned());
    let drag_target = s.tab_target(index, session, id);
    let close_target = drag_target.clone();
    let shown = s.tab_activity_shown(index, id);
    let quiet = s.tab_muted(index, id);
    let mut row = row()
        .key(format!("sidebar-tab:{index}:{session}:{id}"))
        .role("tab")
        .focus_selected(active)
        .label(if quiet {
            format!("{label} · Muted")
        } else {
            label.clone()
        })
        .h(SESSION_ROW)
        .ml(12.)
        .pl(10.)
        .pr(4.)
        .gap(8.)
        .center_y()
        .radius(ROW_RADIUS)
        .continuous_corners()
        .hover_group_focus()
        .cursor(Cursor::Pointer)
        .preserve_focus_on_press(true)
        .help_when_truncated(label.clone())
        .pointer_buttons([PointerButton::Middle])
        .on_press_tx(move |s: &mut Workspace, tx: &mut Tx| {
            if tx.button() == PointerButton::Primary && s.tab_press_suppressed {
                return;
            }
            // Middle-click closes, behind the same confirmation as Close tab.
            if tx.button() == PointerButton::Middle {
                if let Some(target) = s.tab_target(index, &target_session, &target_window) {
                    s.perform(Intent::Window(target, TabAction::Close), tx);
                }
            } else {
                s.select_window(index, target_session.clone(), target_window.clone(), tx);
                tx.blur();
            }
        })
        .on_double_press_tx(move |s: &mut Workspace, tx: &mut Tx| {
            if let Some(target) = s.tab_target(index, &rename_session, &rename_window) {
                s.perform(Intent::Window(target, TabAction::Rename), tx);
            }
        })
        .on_secondary_press(move |s: &mut Workspace, p, _| {
            s.tab_menu(index, &menu_session, &menu_window, (p.x, p.y))
        })
        .child(
            glyph(
                program_icon(activity.program.as_deref()),
                15.,
                rgb(if active { ink() } else { muted() }),
            )
            .key(format!("sidebar-tab-icon:{index}:{session}:{id}"))
            // Selection must not replay a tint fade on the program mark. Rune
            // gives even very short springs a 100 ms text/icon-color duration.
            .motion(rune::Spring::NONE),
        )
        .child(
            text(label)
                .key("sidebar-tab-label")
                .motion(rune::Spring::NONE)
                .font(if active { medium(12.5) } else { ui(12.5) })
                .color(rgb(if active { ink() } else { muted() }))
                .truncate()
                .grow(1.)
                .min_w(0.),
        );
    if let Some(target) = drag_target {
        row = row
            .no_window_drag()
            .on_drag(move |s: &mut Workspace, gesture, tx| {
                s.drag_sidebar_tab(&target, gesture, tx)
            });
    }

    if active {
        row = row
            .fill(white(0.11))
            .border_gradient(1., white(0.15), white(0.04));
    } else {
        row = row.hover(white(0.05));
    }
    if shown
        && let Some((word, tone)) =
            tab_word(&activity, s.unseen_on(index, id), s.bell_on(index, id))
    {
        row = row.child(text(word).font(medium(10.5)).color(rgb(tone)));
    }
    if quiet {
        row = row.child(muted_mark(id));
    }
    if shown && let Some(progress) = tab_progress(&activity) {
        row = row.child(progress_bar(format!("tab-progress:{id}"), progress, 10.));
    }
    let close_enabled = model.connected && close_target.is_some();
    row = row.child(close_button(
        format!("sidebar-tab-close:{index}:{session}:{id}"),
        tab_name(model, tab),
        close_enabled,
        move |s, tx| {
            if let Some(target) = &close_target {
                s.perform(Intent::Window(target.clone(), TabAction::Close), tx);
            }
        },
    ));
    if s.tab_targeted(index, id) {
        row = row.child(target_ring(id, ROW_RADIUS));
    }
    row
}

/// The line between two rows that shows where a dragged tab will land.
fn drop_marker(key: String) -> El {
    el().key(key)
        .role("separator")
        .h(DROP_MARK)
        .ml(22.)
        .mr(10.)
        .radius(DROP_MARK)
        .fill(rgb(accent()))
}

fn note(text_: &str, color: u32) -> El {
    row()
        .h(NOTE_ROW)
        .px(12.)
        .center_y()
        .child(text(text_.to_owned()).font(ui(12.5)).color(rgb(color)))
}

fn new_session(s: &Workspace, index: usize) -> El {
    let help = format!("New session on {}", s.settings.hosts[index].label);
    row()
        .key(format!("new-session-on:{index}"))
        .role("button")
        .label(help.clone())
        .help(help)
        .h(SESSION_ROW)
        .px(10.)
        .gap(10.)
        .center_y()
        .radius(9.)
        .continuous_corners()
        .fill(white(0.04))
        .box_shadow(inset(1., white(0.06)))
        .hover(white(0.08))
        .press(white(0.12))
        .cursor(Cursor::Pointer)
        .preserve_focus_on_press(true)
        .tab_index(-1)
        .on_press_tx(move |s: &mut Workspace, tx: &mut Tx| {
            s.perform(Intent::CreateOn(index, None), tx);
            tx.blur();
        })
        .child(glyph(&PLUS, 14., rgb(accent())))
        .child(
            text("New session")
                .font(medium(12.5))
                .color(rgb(accent()))
                .truncate(),
        )
}

pub fn sidebar(s: &Workspace, cx: &mut Cx<Workspace>) -> El {
    let mut list = col().key("sidebar-content").px(8.);
    let mut height = 0.;
    // While a tab is dragged up or down, where its session's rows are, for the drop. Read
    // here, inside the view, so a row the drag scrolls past is where it is now; the drag
    // itself runs between frames and reads what this left.
    if let Some((host, session)) = s.reordered_session() {
        let rows = s.hosts[host]
            .model
            .views
            .get(&session)
            .into_iter()
            .flat_map(|view| view.windows.iter())
            .filter_map(|w| w.window_id.as_deref())
            .filter_map(|id| cx.window_layout(&format!("sidebar-tab:{host}:{session}:{id}")))
            .collect::<Vec<_>>();
        *s.reorder_rows.borrow_mut() = rows;
    } else {
        s.reorder_rows.borrow_mut().clear();
    }
    // After the rows, so this frame's drop is worked out from this frame's rows.
    let reorder = s.reorder_landing();
    for (index, host) in s.hosts.iter().enumerate() {
        let config = &s.settings.hosts[index];
        let mut group = col()
            .key(format!("group:{index}"))
            .role("group")
            .label(config.label.clone())
            .gap(2.)
            .child(host_header(s, index));
        height += HOST_ROW;
        if !config.collapsed {
            for session in &host.model.sessions {
                if host
                    .model
                    .views
                    .get(&session.session_id)
                    .is_some_and(|view| view.windows.is_empty())
                {
                    continue;
                }
                let mut collection = col()
                    .key(format!("session-group:{index}:{}", session.session_id))
                    .role("group")
                    .label(session.label.clone())
                    .gap(2.)
                    .child(session_row(s, index, &session.session_id, &session.label));
                height += 26.;
                if let Some(view) = host.model.views.get(&session.session_id) {
                    // While a tab of this session is dragged up or down: which tab, and
                    // where it lands. `before` is the tab it goes in front of, `None` for the
                    // end; nothing when it would stay where it is.
                    let landing = reorder.as_ref().and_then(|((h, sess, window), before)| {
                        (*h == index && *sess == session.session_id).then_some((window, before))
                    });
                    let (dragged, before) =
                        landing.map_or((None, None), |(w, b)| (Some(w), b.clone()));
                    for tab in &view.windows {
                        if let Some(id) = tab.window_id.as_deref() {
                            if before.as_deref() == Some(id) {
                                collection = collection.child(drop_marker(format!(
                                    "sidebar-drop:{index}:{}:{id}",
                                    session.session_id
                                )));
                                height += DROP_MARK + 2.;
                            }
                            let row = window_row(s, index, &session.session_id, tab);
                            // The tab being dragged stays in its place, lifted, so the list
                            // does not reflow under the pointer.
                            collection =
                                collection.child(if dragged.map(String::as_str) == Some(id) {
                                    row.opacity(0.45).ml(6.)
                                } else {
                                    row
                                });
                            height += SESSION_ROW + 2.;
                        }
                    }
                    // Dropped past this session's last tab.
                    if dragged.is_some() && before.is_none() {
                        collection = collection.child(drop_marker(format!(
                            "sidebar-drop-end:{index}:{}",
                            session.session_id
                        )));
                        height += DROP_MARK + 2.;
                    }
                }
                group = group.child(collection);
            }
            if host.model.sessions.iter().all(|session| {
                host.model
                    .views
                    .get(&session.session_id)
                    .is_some_and(|view| view.windows.is_empty())
            }) {
                if host.model.connected {
                    group = group.child(new_session(s, index));
                    height += SESSION_ROW + 2.;
                } else {
                    group = group.child(note("Waiting for connection…", muted()));
                    height += NOTE_ROW;
                }
            }
            if !host.model.connected {
                let status = host.model.status.clone();
                group = group.child(
                    note("Retry connection", accent())
                        .key(format!("retry-host:{index}"))
                        .role("button")
                        .radius(9.)
                        .hover(white(0.05))
                        .cursor(Cursor::Pointer)
                        .preserve_focus_on_press(true)
                        .help(status)
                        .on_press_tx(move |s: &mut Workspace, tx: &mut Tx| {
                            s.send(index, HostCommand::Reconnect);
                            tx.blur();
                        }),
                );
                height += NOTE_ROW;
            }
        }
        list = list.child(group.pb(GROUP_GAP));
        height += GROUP_GAP;
    }
    let viewport = cx.layout_size("sidebar-list").map_or(0., |[_, h]| h);
    let overflow = viewport > 0. && height > viewport + 1.;
    let width = s.sidebar.width();
    let fx = &s.sidebar_fx;
    let mut scroller = col()
        .key("sidebar-list")
        .grow(1.)
        .min_h(0.)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .scroll_edge_fade(12.)
        .child(list);
    if overflow {
        scroller = scroller.on_scroll_offset(fx.watch(width, viewport, |offset, max| {
            if offset < max - 1. {
                "More sessions and hosts below".into()
            } else {
                "Earlier sessions and hosts above".into()
            }
        }));
    }
    let mut area = col().grow(1.).min_h(0.).child(scroller);
    if overflow {
        area = area.child(fx.thumb_el());
    }
    let mut panel = col()
        .w_full()
        .grow(1.)
        .min_h(0.)
        .radius(CARD_RADIUS)
        .continuous_corners()
        .fill(white(0.025))
        .border_gradient(1., white(0.07), white(0.02))
        .pt(8.)
        .gap(8.)
        .child(area);
    if overflow {
        panel = panel.child(fx.hint_el());
    }
    let keys = s.shortcut_detail("session.switch", &serde_json::Value::Null);
    let search_help = if keys.is_empty() {
        "Find a session".to_owned()
    } else {
        format!("Find a session · {keys}")
    };
    panel = panel.child(
        row()
            .h(40.)
            .px(8.)
            .center_y()
            .justify_between()
            .child(chrome_button(
                "session-search",
                &SEARCH,
                &search_help,
                28.,
                |s, tx| s.perform(Intent::Switcher, tx),
            ))
            .child(
                row()
                    .gap(2.)
                    .child(chrome_button(
                        "new-session",
                        &PLUS,
                        "New session… · choose a host",
                        28.,
                        |s, tx| s.perform(Intent::ChooseHost(String::new()), tx),
                    ))
                    .child(chrome_button(
                        "add-host",
                        &SETTINGS_GLOBE,
                        "Add host",
                        28.,
                        |s, tx| s.perform(Intent::AddHost, tx),
                    )),
            ),
    );
    col()
        .key("sidebar")
        .w(width)
        .h_full()
        .pb(MARGIN)
        .pl(MARGIN)
        .transition(
            Transition::move_edge(Edge::Leading)
                .combined(Transition::opacity())
                .springs(SpringPair::new(SNAPPY, SNAPPY)),
        )
        .child(panel)
}

/// The sidebar's resize edge, in the gutter beside it.
pub fn sidebar_edge(s: &Workspace) -> El {
    divider_handle(
        el().key("sidebar-edge").w(10.).ml(-1.).mr(-9.).h_full(),
        true,
        s.sidebar_drag_start.is_some(),
        false,
    )
    .on_drag(|s: &mut Workspace, d, tx| {
        let start = *s.sidebar_drag_start.get_or_insert(s.sidebar.width());
        s.sidebar.drag_to(start + d.dx / s.ui_scale());
        tx.instant();
        if d.phase == rune::Phase::Up {
            s.sidebar_drag_start = None;
            s.save();
        }
    })
    .on_double_press(|s: &mut Workspace| {
        s.sidebar.reset_width();
        s.save();
    })
}
