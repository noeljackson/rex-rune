//! The pause remote navigation waits for (#314). It starts when a live terminal takes typing
//! (`Workspace::typed_into_terminal`), never on a key a shortcut, popup or field took, which
//! only the prompt idle rule counts. The paste paths assert it in their own tests: the
//! clipboard in `tests.rs`, the primary selection in `terminal_settings_tests.rs`, Insert
//! path and Go to directory in `directory_tests.rs`, and `pane.send_key`, the lock keys,
//! wheel turns and dropped files beside the tests that already drive them.
use super::remote_tests::{pending, reply};
use super::*;
use crate::app::{actions, prompts::IDLE_DELAY, remote::TYPING};
use rex_rune::connection::{Command, perform::Outcome};
use rune::{PhysicalInput, PhysicalKeyCode as Code};
use serde_json::{Value, json};
use std::time::{Duration, Instant};

const TYPING_REFUSAL: &str = "The person is typing; try again after a pause; nothing was done.";

struct Rig {
    rt: Runtime<Workspace>,
    host: flume::Receiver<HostCommand>,
    terminal: flume::Receiver<HostCommand>,
}

/// Host 0 on screen with remote control on, a one-pane tab and a live terminal in it.
/// Ctrl+J is a shortcut that types nothing: it toggles the sidebar.
fn fixture() -> Rig {
    let (mut ws, host) = tabbed_workspace("single");
    ws.settings.hosts[0].remote_control = true;
    ws.local_keymap = actions::resolve(&rex_rune::keymap::Overrides::parse(&json!([
        {"keys": "ctrl+j", "action": "client.sidebar.toggle"}
    ])));
    let (sender, terminal) = flume::unbounded();
    live_terminal(&mut ws, "block:a", &sender);
    Rig {
        rt: runtime(ws),
        host,
        terminal,
    }
}

impl Rig {
    /// Ask for a remote `pane.focus`, which is navigation and leaves a one-pane tab as it
    /// is. True when it ran, false when it was refused because the person is typing; any
    /// other answer fails the test.
    fn navigation_runs(&mut self) -> bool {
        self.host.drain();
        self.rt.update(|s, tx| {
            s.remote_perform(0, pending("pane.focus", json!({"direction": "right"})), tx)
        });
        match reply(&self.host) {
            Outcome::Performed => true,
            Outcome::Error {
                code: "refused",
                message,
            } if message == TYPING_REFUSAL => false,
            other => panic!("{other:?}"),
        }
    }

    /// Ask for a remote `session.select` of the other tab. `None` once the navigation was
    /// sent to the host, else the refusal.
    fn select_session(&mut self) -> Option<String> {
        self.host.drain();
        self.rt.update(|s, tx| {
            s.remote_perform(
                0,
                pending(
                    "session.select",
                    json!({"session_id": "s", "window_id": "split"}),
                ),
                tx,
            )
        });
        let mut navigated = false;
        for command in self.host.try_iter() {
            match command {
                HostCommand::PerformReply {
                    outcome: Outcome::Error { message, .. },
                    ..
                } => return Some(message),
                HostCommand::PerformReply { outcome, .. } => panic!("{outcome:?}"),
                HostCommand::Navigate {
                    session, window, ..
                } => {
                    navigated |= session == "s" && window.as_deref() == Some("split");
                }
                _ => {}
            }
        }
        assert!(navigated, "neither refused nor sent");
        None
    }

    /// A key on its physical key: a press, a repeat or a release.
    fn key(&mut self, code: Code, key: Key, pressed: bool, repeat: bool) {
        let event = KeyEvent {
            key,
            mods: Mods::default(),
        };
        self.rt.physical_key_input(
            PhysicalInput::Key {
                key: code,
                mods: event.mods,
                pressed,
                repeat,
                text: None,
                consumed_mods: Mods::default(),
            },
            event,
            None,
        );
        self.rt.frame(1. / 60.);
    }

    /// An input method event through the app's hook, which `runtime` does not install.
    fn ime(&mut self, ime: rune::Ime) {
        self.rt.update(move |s, tx| {
            assert!(crate::app::input::on_ime(s, &ime, tx));
        });
        self.rt.frame(1. / 60.);
    }

    fn shortcut(&mut self) {
        self.rt.key(KeyEvent {
            key: Key::Command('j'),
            mods: Mods {
                ctrl: true,
                ..Mods::default()
            },
        });
        self.rt.frame(1. / 60.);
    }

    /// The typing stamp, taken so the next step starts without one.
    fn typed(&mut self) -> Option<Instant> {
        self.rt.state.last_terminal_input.take()
    }

    /// What the terminal was sent, as `key action` or `paste text`.
    fn input(&self) -> Vec<String> {
        self.terminal
            .try_iter()
            .filter_map(|command| match command {
                HostCommand::Terminal {
                    command: Command::Key(key),
                    ..
                } => Some(format!(
                    "{} {}",
                    key["key"].as_str().unwrap(),
                    key["action"].as_str().unwrap()
                )),
                HostCommand::Terminal {
                    command: Command::Paste(text),
                    ..
                } => Some(format!("paste {text}")),
                _ => None,
            })
            .collect()
    }
}

#[test]
fn a_shortcut_that_types_nothing_does_not_hold_up_remote_navigation() {
    let mut rig = fixture();
    let sidebar = rig.rt.state.sidebar.is_open();
    rig.shortcut();
    assert_ne!(rig.rt.state.sidebar.is_open(), sidebar, "the shortcut ran");
    assert!(rig.input().is_empty(), "and no terminal got its key");
    assert!(rig.rt.state.last_terminal_input.is_none());
    assert!(rig.navigation_runs());
    assert_eq!(rig.select_session(), None);
}

#[test]
fn a_shortcut_that_types_nothing_still_holds_a_prompt_back() {
    let mut rig = fixture();
    let before = Instant::now();
    rig.shortcut();
    let pressed = rig.rt.state.last_keypress.expect("a shortcut is activity");
    assert!(pressed >= before);
    let ws = &rig.rt.state;
    assert!(!ws.can_auto_open_prompt(0, pressed));
    assert!(!ws.can_auto_open_prompt(0, pressed + IDLE_DELAY - Duration::from_millis(1)));
    assert!(ws.can_auto_open_prompt(0, pressed + IDLE_DELAY));
}

#[test]
fn typing_into_a_live_terminal_makes_remote_navigation_wait_for_a_pause() {
    let mut rig = fixture();
    let before = Instant::now();
    press(&mut rig.rt, Key::Text("a".into()));
    assert_eq!(rig.input(), ["key_a press"]);
    let typed = rig.rt.state.last_terminal_input.expect("typing");
    assert!(typed >= before);
    assert!(
        rig.rt.state.last_keypress.is_some_and(|at| at >= before),
        "typing is activity for the prompt idle rule too"
    );
    assert!(!rig.navigation_runs());
    assert_eq!(rig.select_session().as_deref(), Some(TYPING_REFUSAL));
    // A shortcut in between neither shortens nor restarts the pause.
    rig.shortcut();
    assert_eq!(rig.rt.state.last_terminal_input, Some(typed));
    assert!(!rig.navigation_runs());
    // Once the pause has passed, navigation runs.
    rig.rt.state.last_terminal_input = Some(Instant::now() - TYPING);
    assert!(rig.navigation_runs());
    assert_eq!(rig.select_session(), None);
}

#[test]
fn a_held_keys_repeats_restart_the_pause_and_its_release_does_not() {
    let mut rig = fixture();
    rig.key(Code::KeyA, Key::Text("a".into()), true, false);
    assert!(rig.typed().is_some());
    rig.key(Code::KeyA, Key::Text("a".into()), true, true);
    assert!(rig.typed().is_some(), "a repeat types again");
    rig.key(Code::KeyA, Key::Text("a".into()), false, false);
    assert_eq!(
        rig.input(),
        ["key_a press", "key_a repeat", "key_a release"]
    );
    assert!(rig.typed().is_none(), "a release follows its press");
    assert!(rig.navigation_runs());
}

#[test]
fn composed_text_a_terminal_took_starts_the_pause() {
    let mut rig = fixture();
    rig.ime(rune::Ime::Preedit("ni".into(), None, vec![]));
    assert_eq!(rig.rt.state.active_terminal().unwrap().preedit, "ni");
    assert!(
        rig.typed().is_none(),
        "text still being composed is not sent"
    );
    rig.ime(rune::Ime::Commit("你好".into()));
    assert_eq!(rig.input(), ["paste 你好"]);
    assert!(rig.typed().is_some());
    rig.ime(rune::Ime::Commit(String::new()));
    assert!(rig.input().is_empty());
    assert!(rig.typed().is_none(), "an empty commit types nothing");
}

#[test]
fn a_key_local_echo_predicts_starts_the_pause() {
    use rex_rune::settings::terminal::LocalEcho;
    let (mut ws, host) = tabbed_workspace("single");
    ws.settings.hosts[0].remote_control = true;
    let (sender, terminal) = flume::unbounded();
    super::pane_verb_tests::framed_terminal(&mut ws, "block:a", &sender, b"$ ");
    ws.set_local_echo(LocalEcho::Always);
    let term = ws.active_terminal_mut().unwrap();
    term.echo_test_latency = Some(90);
    term.echo_test_clock = Some(Instant::now());
    let mut rig = Rig {
        rt: runtime(ws),
        host,
        terminal,
    };
    rig.terminal.drain();
    press(&mut rig.rt, Key::Text("a".into()));
    assert_eq!(rig.input(), ["key_a press"]);
    assert!(rig.rt.state.last_terminal_input.is_some());
    assert!(!rig.navigation_runs());
}

#[test]
fn keys_no_live_terminal_took_start_no_pause() {
    // A terminal that is not live swallows the key.
    let mut rig = fixture();
    rig.rt.update(|s, _| {
        let term = s.active_terminal_mut().unwrap();
        term.connection.model.lock().unwrap().control_connected = false;
    });
    press(&mut rig.rt, Key::Text("a".into()));
    rig.ime(rune::Ime::Commit("b".into()));
    assert!(rig.input().is_empty());
    assert!(rig.rt.state.last_keypress.is_some());
    assert!(rig.rt.state.last_terminal_input.is_none());
    assert!(rig.navigation_runs());

    // Keys typed into a terminal's search field stay in the field. Remote navigation is
    // refused while the field has focus, and waits for nothing once it is closed.
    let mut rig = fixture();
    ctrl_shift(&mut rig.rt, 'f');
    for c in ["a", "b"] {
        press(&mut rig.rt, Key::Text(c.into()));
    }
    let key = rig.rt.state.term_key("block:a");
    assert_eq!(
        rig.rt.state.terminals[&key].search.as_ref().unwrap().text,
        "ab"
    );
    press(&mut rig.rt, Key::Escape);
    assert!(rig.rt.state.terminals[&key].search.is_none());
    assert!(rig.input().is_empty());
    assert!(rig.rt.state.last_keypress.is_some());
    assert!(rig.rt.state.last_terminal_input.is_none());
    assert!(rig.navigation_runs());
}

#[test]
fn only_view_actions_that_navigate_wait_for_the_pause() {
    let mut rig = fixture();
    press(&mut rig.rt, Key::Text("a".into()));
    assert!(!rig.navigation_runs());
    for (action, args) in [
        ("client.sidebar.toggle", Value::Null),
        ("pane.scroll", json!({"lines": 1})),
    ] {
        rig.host.drain();
        rig.rt
            .update(|s, tx| s.remote_perform(0, pending(action, args), tx));
        assert_eq!(reply(&rig.host), Outcome::Performed, "{action}");
    }
}
