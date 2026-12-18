//! A wheel turn that only forwards to the program draws nothing new.
use super::pane_verb_tests::{framed_terminal, rect};
use super::*;
use rex_rune::connection::Command;

fn fixture(output: &[u8]) -> (Runtime<Workspace>, flume::Receiver<HostCommand>) {
    let (mut ws, _host) = tabbed_workspace("single");
    let (sender, sent) = flume::unbounded();
    framed_terminal(&mut ws, "block:a", &sender, output);
    let mut rt = runtime(ws);
    // The live-only self-check adds commits of its own in debug builds.
    rt.check_live_only(false);
    for _ in 0..8 {
        rt.frame(1. / 60.);
    }
    let _ = sent.try_iter().count();
    (rt, sent)
}

/// One wheel turn over the grid, as the number of commits it caused.
fn wheel(rt: &mut Runtime<Workspace>, dy: f32) -> u64 {
    let [x, y, _, _] = rect(rt, "grid:block:a");
    let cell = rt.state.metrics().cell;
    let before = rt.stats.commits;
    rt.wheel_event(
        rune::WheelEvent::new(0., dy * cell.1)
            .at(x + cell.0, y + cell.1)
            .mods(Mods::default()),
    );
    rt.frame(1. / 60.);
    rt.stats.commits - before
}

fn commands(sent: &flume::Receiver<HostCommand>) -> Vec<Command> {
    sent.try_iter()
        .map(|event| match event {
            HostCommand::Terminal { block, command, .. } => {
                assert_eq!(block, "block:a");
                command
            }
            _ => panic!("unexpected host command"),
        })
        .collect()
}

#[test]
fn a_wheel_turn_a_tracking_program_reads_commits_nothing() {
    // DEC 1000: the program reports the wheel itself, so the turn is only input.
    let (mut rt, sent) = fixture(b"tracking\x1b[?1000h");
    assert_eq!(wheel(&mut rt, -1.), 0, "forwarding a turn draws nothing");
    let sent = commands(&sent);
    assert!(
        sent.iter()
            .any(|command| matches!(command, Command::Wheel(_))),
        "the turn still reached the program"
    );
}

#[test]
fn a_wheel_turn_a_dead_terminal_scrolls_commits_nothing() {
    // Not live, so the turn scrolls this client's copy of the scrollback and the frame
    // arrives from the data worker afterwards.
    let (mut rt, sent) = fixture(b"scrollback\r\n");
    let key = rt.state.term_key("block:a");
    {
        let term = rt.state.terminals.get(&key).expect("the pane");
        let mut model = term.connection.model.lock().unwrap();
        model.connected = false;
        model.control_connected = false;
    }
    assert_eq!(wheel(&mut rt, -1.), 0, "a local scroll draws nothing here");
    let sent = commands(&sent);
    assert!(
        sent.iter()
            .any(|command| matches!(command, Command::Scroll(_))),
        "the turn still asked the worker to scroll"
    );
}

#[test]
fn a_wheel_turn_below_one_line_commits_nothing() {
    let (mut rt, sent) = fixture(b"sub-line\x1b[?1000h");
    assert_eq!(wheel(&mut rt, -0.25), 0, "a sub-line delta draws nothing");
    assert!(commands(&sent).is_empty(), "and sends nothing");
}
