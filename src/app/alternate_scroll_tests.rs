//! Wheel routing through the real pane handler, with frames decoded from VT output.
use super::pane_verb_tests::{framed_terminal, rect};
use super::*;
use rex_rune::connection::Command;

fn fixture(output: &[u8]) -> (Runtime<Workspace>, flume::Receiver<HostCommand>) {
    let (mut ws, _host) = tabbed_workspace("single");
    let (sender, sent) = flume::unbounded();
    framed_terminal(&mut ws, "block:a", &sender, output);
    let mut rt = runtime(ws);
    for _ in 0..8 {
        rt.frame(1. / 60.);
    }
    let _ = sent.try_iter().count();
    (rt, sent)
}

fn wheel(rt: &mut Runtime<Workspace>, lines: f32, shift: bool) {
    let [x, y, _, _] = rect(rt, "grid:block:a");
    let cell = rt.state.metrics().cell;
    rt.wheel_event(
        rune::WheelEvent::new(0., -lines * cell.1)
            .at(x + cell.0, y + cell.1)
            .mods(Mods {
                shift,
                ..Mods::default()
            }),
    );
    rt.frame(1. / 60.);
}

fn commands(sent: &flume::Receiver<HostCommand>) -> Vec<Command> {
    sent.try_iter()
        .map(|event| match event {
            HostCommand::Terminal { block, command, .. } => {
                assert_eq!(block, "block:a");
                command
            }
            _ => panic!("unexpected non-terminal host command"),
        })
        .collect()
}

fn assert_arrows(commands: &[Command], key: &str, count: usize) {
    assert_eq!(commands.len(), count * 2);
    let (pairs, _) = commands.as_chunks::<2>();
    for pair in pairs {
        for (command, action) in pair.iter().zip(["press", "release"]) {
            let Command::Key(payload) = command else {
                panic!("expected ordinary key input");
            };
            assert_eq!(payload["key"], key);
            assert_eq!(payload["action"], action);
            assert_eq!(payload["mods"], "");
            assert_eq!(payload["text"], "");
        }
    }
}

#[test]
fn alternate_scroll_uses_ordered_arrow_pairs_in_both_directions_and_ownership_states() {
    for owner in [false, true] {
        for (lines, key) in [(-3., "arrow_up"), (2., "arrow_down")] {
            let (mut rt, sent) = fixture(b"\x1b[?1049h");
            rt.update(|s, _| {
                let term = s.active_terminal_mut().unwrap();
                term.connection.model.lock().unwrap().owner = owner;
            });
            wheel(&mut rt, lines, false);
            assert_arrows(&commands(&sent), key, lines.abs() as usize);
            assert!(
                rt.state.last_terminal_input.is_none(),
                "a wheel turn is not typing, even as arrow keys"
            );
        }
    }
}

#[test]
fn mouse_reporting_takes_priority_over_alternate_scroll() {
    let (mut rt, sent) = fixture(b"\x1b[?1049h\x1b[?1000h\x1b[?1006h");
    wheel(&mut rt, -2., false);
    let commands = commands(&sent);
    assert_eq!(commands.len(), 2);
    for command in commands {
        assert!(matches!(command, Command::Wheel(p) if p["delta_y"] == -1));
    }
    assert!(rt.state.last_terminal_input.is_none());
}

#[test]
fn primary_screen_disabled_alternate_scroll_shift_and_disconnection_keep_local_scroll() {
    for (output, shift, disconnected) in [
        (b"primary".as_slice(), false, false),
        (b"\x1b[?1049h\x1b[?1007l".as_slice(), false, false),
        (b"\x1b[?1049h".as_slice(), true, false),
        (b"\x1b[?1049h\x1b[?1000h".as_slice(), true, false),
        (b"\x1b[?1049h".as_slice(), false, true),
    ] {
        let (mut rt, sent) = fixture(output);
        if disconnected {
            rt.update(|s, _| {
                s.active_terminal_mut()
                    .unwrap()
                    .connection
                    .model
                    .lock()
                    .unwrap()
                    .control_connected = false;
            });
        }
        wheel(&mut rt, -2., shift);
        assert!(
            matches!(commands(&sent).as_slice(), [Command::Scroll(-2)]),
            "output={output:?}, shift={shift}, disconnected={disconnected}"
        );
    }
}

#[test]
fn alternate_scroll_retains_fractional_lines_and_bounds_large_turns() {
    let (mut rt, sent) = fixture(b"\x1b[?1049h");
    rt.update(|s, _| {
        s.active_terminal_mut()
            .unwrap()
            .scroll_wheel((0, 0), 0, false);
    });
    assert!(commands(&sent).is_empty());
    for _ in 0..2 {
        wheel(&mut rt, 0.4, false);
        assert!(commands(&sent).is_empty());
    }
    wheel(&mut rt, 0.4, false);
    assert_arrows(&commands(&sent), "arrow_down", 1);
    wheel(&mut rt, 100., false);
    assert_arrows(&commands(&sent), "arrow_down", 8);
}

#[test]
fn alternate_scroll_respects_input_panels_and_copy_mode() {
    let (mut rt, sent) = fixture(b"\x1b[?1049h");
    rt.update(|s, _| s.active_terminal_mut().unwrap().panel_blocks_input = true);
    wheel(&mut rt, 2., false);
    assert!(commands(&sent).is_empty());
    rt.update(|s, tx| {
        s.active_terminal_mut().unwrap().panel_blocks_input = false;
        s.enter_copy_mode(tx);
    });
    assert!(rt.state.in_copy_mode());
    let _ = commands(&sent);
    wheel(&mut rt, -2., false);
    let commands = commands(&sent);
    assert!(!commands.is_empty());
    assert!(commands.iter().all(|c| matches!(c, Command::CopyMode(_))));
    assert!(rt.state.in_copy_mode());
}
