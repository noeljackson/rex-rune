use super::*;
use rex_rune::keymap::{Overrides, resolve};
use rune::Mods;
use serde_json::json;

#[test]
fn layout_matrix() {
    for (binding, text, code, base, shift, logo, expected) in [
        (
            "ctrl+shift+t",
            "Е",
            Code::KeyT,
            Some('е'),
            true,
            false,
            true,
        ),
        ("ctrl+,", "б", Code::Comma, Some('б'), false, false, true),
        (
            "ctrl++",
            "+",
            Code::BracketRight,
            Some('+'),
            false,
            false,
            true,
        ),
        ("ctrl+0", "à", Code::Digit0, Some('à'), false, false, true),
        (
            "ctrl+shift+t",
            "T",
            Code::KeyK,
            Some('t'),
            true,
            false,
            true,
        ),
        (
            "ctrl+shift+k",
            "T",
            Code::KeyK,
            Some('t'),
            true,
            false,
            false,
        ),
        (
            "ctrl+shift+5",
            "%",
            Code::Digit5,
            Some('5'),
            true,
            false,
            true,
        ),
        (
            "ctrl+[KeyQ]",
            "a",
            Code::KeyQ,
            Some('a'),
            false,
            false,
            true,
        ),
        ("ctrl+shift+t", "T", Code::KeyK, None, true, false, true),
        ("ctrl+shift+t", "Е", Code::KeyT, None, true, false, true),
        ("ctrl+,", "б", Code::Comma, None, false, false, true),
        ("ctrl+0", "à", Code::Digit0, None, false, false, true),
        ("ctrl+shift+5", "%", Code::Digit5, None, true, false, true),
        ("cmd+k", "k", Code::KeyK, Some('k'), false, false, false),
    ] {
        let ev = KeyEvent {
            key: Key::Text(text.into()),
            mods: Mods {
                ctrl: true,
                shift,
                logo,
                ..Mods::default()
            },
        };
        assert_eq!(
            matches(
                &Chord::parse(binding).unwrap(),
                Input {
                    event: &ev,
                    code: Some(code),
                    base,
                    repeat: false,
                    alt_graph: false,
                }
            ),
            expected,
            "{binding}, {text}, {base:?}"
        );
    }
    let ev = KeyEvent {
        key: Key::Command('k'),
        mods: Mods {
            logo: true,
            ..Mods::default()
        },
    };
    assert!(matches(
        &Chord::parse("cmd+k").unwrap(),
        Input {
            event: &ev,
            code: None,
            base: None,
            repeat: false,
            alt_graph: false,
        }
    ));
    assert!(!matches(
        &Chord::parse("ctrl+k").unwrap(),
        Input {
            event: &ev,
            code: None,
            base: None,
            repeat: false,
            alt_graph: false,
        }
    ));
}

#[test]
fn sequences_complete_cancel_and_do_not_retry_failed_tail() {
    let map = resolve(
        &[],
        &Overrides::parse(&json!([
            {"keys":"ctrl+b>c>s", "action":"session.switch"},
            {"keys":"ctrl+b>z", "action":"pane.zoom"},
            {"keys":"x", "action":"client.settings"}
        ])),
        &[],
    );
    let mut seq = Sequence::default();
    let mut step = |key: Key, ctrl| {
        let event = KeyEvent {
            key,
            mods: Mods {
                ctrl,
                ..Mods::default()
            },
        };
        seq.advance(
            &map,
            Input {
                event: &event,
                code: None,
                base: None,
                repeat: false,
                alt_graph: false,
            },
            |_| true,
        )
    };
    assert_eq!(step(Key::Command('b'), true), Step::Pending);
    assert_eq!(step(Key::Text("c".into()), false), Step::Pending);
    assert!(matches!(
        step(Key::Text("s".into()), false),
        Step::Run { sequence: true, .. }
    ));
    assert_eq!(step(Key::Command('b'), true), Step::Pending);
    assert_eq!(step(Key::Escape, false), Step::Pending);
    assert_eq!(step(Key::Text("z".into()), false), Step::None);
    assert_eq!(step(Key::Command('b'), true), Step::Pending);
    assert_eq!(step(Key::Text("x".into()), false), Step::None);
    assert!(matches!(
        step(Key::Text("x".into()), false),
        Step::Run {
            sequence: false,
            ..
        }
    ));
}

#[test]
fn newest_available_binding_decides_sequence_or_single() {
    for (entries, expected) in [
        (
            json!([{"keys":"ctrl+b", "action":"pane.zoom"},{"keys":"ctrl+b>c", "action":"client.tab.new"}]),
            true,
        ),
        (
            json!([{"keys":"ctrl+b>c", "action":"client.tab.new"},{"keys":"ctrl+b", "action":"pane.zoom"}]),
            false,
        ),
    ] {
        let map = resolve(&[], &Overrides::parse(&entries), &[]);
        let event = KeyEvent {
            key: Key::Command('b'),
            mods: Mods {
                ctrl: true,
                ..Mods::default()
            },
        };
        let input = Input {
            event: &event,
            code: None,
            base: None,
            repeat: false,
            alt_graph: false,
        };
        let step = Sequence::default().advance(&map, input, |_| true);
        assert_eq!(step == Step::Pending, expected);
        let step = Sequence::default().advance(&map, input, |i| i != 0);
        assert_eq!(step == Step::Pending, !expected);
    }
}

#[test]
fn modifier_only_passes_at_depth_zero_but_does_not_cancel_a_prefix() {
    let map = resolve(
        &[],
        &Overrides::parse(&json!([{"keys":"ctrl+b>c","action":"pane.zoom"}])),
        &[],
    );
    let mut seq = Sequence::default();
    let modifier = KeyEvent {
        key: Key::Modifier {
            modifier: rune::Modifier::ShiftLeft,
            pressed: true,
        },
        mods: Mods::default(),
    };
    let input = Input {
        event: &modifier,
        code: None,
        base: None,
        repeat: false,
        alt_graph: false,
    };
    assert_eq!(seq.advance(&map, input, |_| true), Step::None);
    let prefix = KeyEvent {
        key: Key::Command('b'),
        mods: Mods {
            ctrl: true,
            ..Mods::default()
        },
    };
    assert_eq!(
        seq.advance(
            &map,
            Input {
                event: &prefix,
                ..input
            },
            |_| true
        ),
        Step::Pending
    );
    assert_eq!(seq.advance(&map, input, |_| true), Step::Pending);
    assert_eq!(seq.depth, 1);
}

#[test]
fn send_key_uses_payload_builder_for_both_edges_and_rejects_f13() {
    let [press, release] = crate::app::keys::synthesize("ctrl+b").unwrap();
    assert_eq!(press["key"], "key_b");
    assert_eq!(press["mods"], "ctrl");
    assert_eq!(press["action"], "press");
    assert_eq!(release["action"], "release");
    assert_eq!(release["text"], "");
    assert!(crate::app::keys::synthesize("f13").is_none());
    assert!(crate::app::keys::synthesize("ctrl+b>c").is_none());
    let [press, _] = crate::app::keys::synthesize("ctrl+[KeyT]").unwrap();
    assert_eq!(press["key"], "key_t");
    assert_eq!(press["unshifted_codepoint"], 0);
}

#[test]
fn a_press_spells_the_chord_that_finds_it_on_any_layout() {
    let ctrl = Mods {
        ctrl: true,
        cmd: true,
        ..Mods::default()
    };
    let shift = Mods {
        shift: true,
        ..Mods::default()
    };
    let ctrl_shift = Mods {
        shift: true,
        ..ctrl
    };
    for (key, mods, code, base, spelled) in [
        // A native Ctrl chord: the lowercased character, with or without its code.
        (Key::Command('j'), ctrl_shift, None, None, "ctrl+shift+j"),
        (
            Key::Command('j'),
            ctrl_shift,
            Some(Code::KeyJ),
            Some('j'),
            "ctrl+shift+j",
        ),
        (
            Key::Text("J".into()),
            ctrl_shift,
            None,
            None,
            "ctrl+shift+j",
        ),
        // Russian: the key's US character, which the defaults are spelled with.
        (
            Key::Text("Е".into()),
            ctrl_shift,
            Some(Code::KeyT),
            Some('е'),
            "ctrl+shift+t",
        ),
        // Dvorak: the letter the layout types, not the key's position.
        (
            Key::Text("T".into()),
            ctrl_shift,
            Some(Code::KeyK),
            Some('t'),
            "ctrl+shift+t",
        ),
        // AZERTY's digit row and a shifted symbol: the unshifted key.
        (
            Key::Text("à".into()),
            ctrl,
            Some(Code::Digit0),
            Some('à'),
            "ctrl+0",
        ),
        (
            Key::Text("%".into()),
            ctrl_shift,
            Some(Code::Digit5),
            Some('5'),
            "ctrl+shift+5",
        ),
        // German: plus is a key of its own.
        (
            Key::Text("+".into()),
            ctrl,
            Some(Code::BracketRight),
            Some('+'),
            "ctrl++",
        ),
        (Key::Command(','), ctrl, None, None, "ctrl+,"),
        (
            Key::Text(" ".into()),
            ctrl_shift,
            Some(Code::Space),
            None,
            "ctrl+shift+space",
        ),
        (Key::Enter, ctrl_shift, None, None, "ctrl+shift+enter"),
        (Key::PageUp, shift, None, None, "shift+pageup"),
        (Key::Function(3), Mods::default(), None, None, "f3"),
        (Key::Tab, ctrl, None, None, "ctrl+tab"),
        (
            Key::Left,
            Mods { alt: true, ..ctrl },
            None,
            None,
            "ctrl+alt+left",
        ),
        // The numpad's plus is the character it types.
        (
            Key::Text("+".into()),
            ctrl,
            Some(Code::NumpadAdd),
            None,
            "ctrl++",
        ),
        // A key with no character and no name: its physical code.
        (
            Key::Insert,
            Mods::default(),
            Some(Code::Insert),
            None,
            "[Insert]",
        ),
        (
            Key::Command('k'),
            Mods {
                logo: true,
                ..Mods::default()
            },
            None,
            None,
            "cmd+k",
        ),
    ] {
        let event = KeyEvent { key, mods };
        let input = Input {
            event: &event,
            code,
            base,
            repeat: false,
            alt_graph: false,
        };
        let chord = chord_of(input).unwrap_or_else(|| panic!("{spelled}: no chord"));
        assert_eq!(chord.spelling(), spelled);
        assert!(matches(&chord, input), "{spelled} finds its own press");
        // And it reads back as the same chord from a file.
        assert_eq!(Chord::parse(spelled).unwrap(), chord);
    }
    // A modifier going down and a key with nothing to call it are no chord.
    for (key, code) in [
        (
            Key::Modifier {
                modifier: rune::Modifier::ControlLeft,
                pressed: true,
            },
            Some(Code::ControlLeft),
        ),
        (Key::Insert, None),
    ] {
        let event = KeyEvent {
            key,
            mods: Mods::default(),
        };
        assert!(
            chord_of(Input {
                event: &event,
                code,
                base: None,
                repeat: false,
                alt_graph: false,
            })
            .is_none()
        );
    }
}

/// What a Mac keyboard sends, matched as a Mac's shortcuts are: Command is `cmd`, Control
/// is Control, and neither stands in for the other.
#[test]
fn on_a_mac_command_matches_cmd_and_control_stays_control() {
    let command = Mods {
        cmd: true,
        logo: true,
        ..Mods::default()
    };
    let control = Mods {
        ctrl: true,
        ..Mods::default()
    };
    let press = |key: Key, mods: Mods, code: Option<Code>, base: Option<char>, binding: &str| {
        let event = KeyEvent { key, mods };
        let input = Input {
            event: &event,
            code,
            base,
            repeat: false,
            alt_graph: false,
        };
        matches_on(&Chord::parse(binding).unwrap(), input, true)
    };
    let k = || Key::Command('k');
    let typed_k = || Key::Text("k".into());
    assert!(press(k(), command, Some(Code::KeyK), Some('k'), "cmd+k"));
    assert!(!press(k(), command, Some(Code::KeyK), Some('k'), "ctrl+k"));
    // Control+K is the program's: no Command shortcut takes it.
    assert!(!press(
        typed_k(),
        control,
        Some(Code::KeyK),
        Some('k'),
        "cmd+k"
    ));
    assert!(press(
        typed_k(),
        control,
        Some(Code::KeyK),
        Some('k'),
        "ctrl+k"
    ));
    assert!(press(Key::Tab, control, Some(Code::Tab), None, "ctrl+tab"));
    let option_command = Mods {
        alt: true,
        ..command
    };
    assert!(press(
        Key::Left,
        option_command,
        Some(Code::ArrowLeft),
        None,
        "alt+cmd+left"
    ));
    // Shift+Command+]: the layout types `}`, the key's own character is `]`.
    let shift_command = Mods {
        shift: true,
        ..command
    };
    assert!(press(
        Key::Command('}'),
        shift_command,
        Some(Code::BracketRight),
        Some(']'),
        "shift+cmd+]"
    ));
    // Recording spells Command as `cmd`, and the spelling finds its own press.
    let event = KeyEvent {
        key: k(),
        mods: command,
    };
    let input = Input {
        event: &event,
        code: Some(Code::KeyK),
        base: Some('k'),
        repeat: false,
        alt_graph: false,
    };
    let recorded = chord_of_on(input, true).unwrap();
    assert_eq!(recorded.spelling(), "cmd+k");
    assert_eq!(recorded.keycaps_on(true), ["Cmd", "K"]);
    assert!(matches_on(&recorded, input, true));
}

/// One press as a layout makes it, matched against `binding`.
fn press(
    binding: &str,
    key: Key,
    mods: Mods,
    code: Option<Code>,
    base: Option<char>,
    alt_graph: bool,
) -> bool {
    let event = KeyEvent { key, mods };
    matches(
        &Chord::parse(binding).unwrap(),
        Input {
            event: &event,
            code,
            base,
            repeat: false,
            alt_graph,
        },
    )
}

fn ctrl() -> Mods {
    Mods {
        ctrl: true,
        ..Mods::default()
    }
}

fn alt() -> Mods {
    Mods {
        alt: true,
        ..Mods::default()
    }
}

#[test]
fn a_higher_layout_level_types_its_own_character_284() {
    // Neo QWERTZ: Mod3 is AltGr on Level 3, and the chord is the character it types.
    for (typed, base, code, character, lower) in [
        ("[", 'e', Code::KeyE, "[", "e"),
        ("\\", 'a', Code::KeyA, "\\", "a"),
        ("$", 'x', Code::KeyX, "$", "x"),
    ] {
        assert!(
            press(
                character,
                Key::Text(typed.into()),
                Mods::default(),
                Some(code),
                Some(base),
                true
            ),
            "Mod3+{base} is {character}"
        );
        assert!(
            !press(
                lower,
                Key::Text(typed.into()),
                Mods::default(),
                Some(code),
                Some(base),
                true
            ),
            "Mod3+{base} is not {lower}"
        );
    }
    // A modifier on top of the higher level keeps spelling the level's character.
    let shift = Mods {
        shift: true,
        ..Mods::default()
    };
    let ctrl_alt = Mods {
        ctrl: true,
        alt: true,
        ..Mods::default()
    };
    for (binding, without, mods, typed) in [
        ("ctrl+[", "ctrl+e", ctrl(), Key::Command('[')),
        ("alt+[", "alt+e", alt(), Key::Command('[')),
        ("ctrl+alt+[", "ctrl+alt+e", ctrl_alt, Key::Command('[')),
        ("shift+ε", "shift+e", shift, Key::Text("ε".into())),
    ] {
        assert!(
            press(
                binding,
                typed.clone(),
                mods,
                Some(Code::KeyE),
                Some('e'),
                true
            ),
            "{binding}"
        );
        assert!(
            !press(without, typed, mods, Some(Code::KeyE), Some('e'), true),
            "{without} is not {binding}"
        );
    }
}

#[test]
fn neo_level_five_is_the_character_without_alt_graph() {
    // Neo's Mod4 is Level 5 and leaves AltGr unset: no Shift or Alt still means the level
    // changed the character.
    assert!(press(
        "4",
        Key::Text("4".into()),
        Mods::default(),
        Some(Code::KeyJ),
        Some('j'),
        false
    ));
    assert!(!press(
        "j",
        Key::Text("4".into()),
        Mods::default(),
        Some(Code::KeyJ),
        Some('j'),
        false
    ));
    assert!(press(
        "ctrl+4",
        Key::Command('4'),
        ctrl(),
        Some(Code::KeyJ),
        Some('j'),
        false
    ));
    assert!(!press(
        "ctrl+j",
        Key::Command('4'),
        ctrl(),
        Some(Code::KeyJ),
        Some('j'),
        false
    ));
}

#[test]
fn german_altgr_symbols_never_match_their_base_key() {
    assert!(press(
        "[",
        Key::Text("[".into()),
        Mods::default(),
        Some(Code::Digit8),
        Some('8'),
        true
    ));
    assert!(!press(
        "8",
        Key::Text("[".into()),
        Mods::default(),
        Some(Code::Digit8),
        Some('8'),
        true
    ));
    assert!(press(
        "@",
        Key::Text("@".into()),
        Mods::default(),
        Some(Code::KeyQ),
        Some('q'),
        true
    ));
    assert!(!press(
        "q",
        Key::Text("@".into()),
        Mods::default(),
        Some(Code::KeyQ),
        Some('q'),
        true
    ));
    // A non-ASCII higher level match has no US physical fallback.
    assert!(press(
        "€",
        Key::Text("€".into()),
        Mods::default(),
        Some(Code::KeyE),
        Some('e'),
        true
    ));
    assert!(!press(
        "e",
        Key::Text("€".into()),
        Mods::default(),
        Some(Code::KeyE),
        Some('e'),
        true
    ));
}

#[test]
fn caps_lock_option_shift_and_rune_remaps_still_match_their_base_key() {
    // Caps Lock only changes a letter's case.
    assert!(press(
        "e",
        Key::Text("E".into()),
        Mods::default(),
        Some(Code::KeyE),
        Some('e'),
        false
    ));
    // A US Ctrl+Shift+5 is still the digit's chord.
    let ctrl_shift = Mods {
        ctrl: true,
        shift: true,
        ..Mods::default()
    };
    assert!(press(
        "ctrl+shift+5",
        Key::Text("%".into()),
        ctrl_shift,
        Some(Code::Digit5),
        Some('5'),
        false
    ));
    // Option+A on a Mac types `å` but stays the `a` key.
    assert!(press(
        "alt+a",
        Key::Text("å".into()),
        alt(),
        Some(Code::KeyA),
        Some('a'),
        false
    ));
    assert!(!press(
        "alt+å",
        Key::Text("å".into()),
        alt(),
        Some(Code::KeyA),
        Some('a'),
        false
    ));
    // Rune remaps a non-ASCII key under Ctrl to its US character: both spellings match.
    assert!(press(
        "ctrl+v",
        Key::Command('v'),
        ctrl(),
        Some(Code::KeyV),
        Some('м'),
        false
    ));
    assert!(press(
        "ctrl+м",
        Key::Command('v'),
        ctrl(),
        Some(Code::KeyV),
        Some('м'),
        false
    ));
    assert!(press(
        "ctrl+;",
        Key::Command(';'),
        ctrl(),
        Some(Code::Semicolon),
        Some('ö'),
        false
    ));
    assert!(press(
        "ctrl+ö",
        Key::Command(';'),
        ctrl(),
        Some(Code::Semicolon),
        Some('ö'),
        false
    ));
    // A remap on a higher level is that level's character alone.
    assert!(press(
        "ctrl+[",
        Key::Command('['),
        ctrl(),
        Some(Code::KeyE),
        Some('у'),
        true
    ));
    assert!(!press(
        "ctrl+e",
        Key::Command('['),
        ctrl(),
        Some(Code::KeyE),
        Some('у'),
        true
    ));
    assert!(!press(
        "ctrl+у",
        Key::Command('['),
        ctrl(),
        Some(Code::KeyE),
        Some('у'),
        true
    ));
}

#[test]
fn recording_spells_a_higher_layout_levels_character() {
    for (spelled, key, mods, code, base, alt_graph) in [
        (
            "[",
            Key::Text("[".into()),
            Mods::default(),
            Some(Code::KeyE),
            Some('e'),
            true,
        ),
        (
            "ctrl+[",
            Key::Command('['),
            ctrl(),
            Some(Code::KeyE),
            Some('e'),
            true,
        ),
        (
            "alt+[",
            Key::Text("[".into()),
            alt(),
            Some(Code::KeyE),
            Some('e'),
            true,
        ),
        (
            "4",
            Key::Text("4".into()),
            Mods::default(),
            Some(Code::KeyJ),
            Some('j'),
            false,
        ),
        (
            "€",
            Key::Text("€".into()),
            Mods::default(),
            Some(Code::KeyE),
            Some('e'),
            true,
        ),
    ] {
        let event = KeyEvent { key, mods };
        let input = Input {
            event: &event,
            code,
            base,
            repeat: false,
            alt_graph,
        };
        let chord = chord_of(input).unwrap_or_else(|| panic!("{spelled}: no chord"));
        assert_eq!(chord.spelling(), spelled);
        assert!(matches(&chord, input), "{spelled} finds its own press");
        assert_eq!(Chord::parse(spelled).unwrap(), chord);
    }
}

#[test]
fn unspellable_higher_level_characters_never_fall_back_to_physical_codes() {
    for (key, mods, code, base, alt_graph) in [
        // Neo Mod3+I types `>`, which is the sequence separator and cannot be parsed as a key.
        (
            Key::Text(">".into()),
            Mods::default(),
            Some(Code::KeyI),
            Some('i'),
            true,
        ),
        (Key::Command('>'), ctrl(), Some(Code::KeyI), Some('i'), true),
        // Neo Mod3+Space types NBSP (U+00A0), which is whitespace and has no chord spelling.
        (
            Key::Text("\u{00a0}".into()),
            Mods::default(),
            Some(Code::Space),
            Some(' '),
            true,
        ),
    ] {
        let event = KeyEvent { key, mods };
        let input = Input {
            event: &event,
            code,
            base,
            repeat: false,
            alt_graph,
        };
        assert_eq!(
            chord_of(input),
            None,
            "unspellable higher-level press must not record as a physical code"
        );
    }
}

#[test]
fn turkish_and_greek_caps_lock_stays_on_the_base_key() {
    // Turkish Caps Lock: `i` (on Quote) types `İ` (two-char lowercase "i\u{307}"),
    // and `ı` (on KeyI) types `I`. Neither is a higher layout level, and `i` vs `ı` stay distinct.
    assert!(press(
        "i",
        Key::Text("İ".into()),
        Mods::default(),
        Some(Code::Quote),
        Some('i'),
        false
    ));
    assert!(!press(
        "ı",
        Key::Text("İ".into()),
        Mods::default(),
        Some(Code::Quote),
        Some('i'),
        false
    ));
    assert!(press(
        "ı",
        Key::Text("I".into()),
        Mods::default(),
        Some(Code::KeyI),
        Some('ı'),
        false
    ));
    // Distinct lowercase letters stay distinct when no US physical fallback applies.
    assert!(!press(
        "i",
        Key::Text("ı".into()),
        Mods::default(),
        None,
        Some('ı'),
        false
    ));
    // Turkish Caps Lock + Ctrl+i: Rune remaps `Command('İ')` on Quote to `Command('\'')`,
    // while `base` is ASCII `'i'`. Off macOS this stays `ctrl+i`, not `ctrl+'`.
    let turkish_ctrl_i = KeyEvent {
        key: Key::Command('\''),
        mods: ctrl(),
    };
    let turkish_input = Input {
        event: &turkish_ctrl_i,
        code: Some(Code::Quote),
        base: Some('i'),
        repeat: false,
        alt_graph: false,
    };
    assert!(matches_on(
        &Chord::parse("ctrl+i").unwrap(),
        turkish_input,
        false
    ));
    assert!(!matches_on(
        &Chord::parse("ctrl+'").unwrap(),
        turkish_input,
        false
    ));
    assert_eq!(
        chord_of_on(turkish_input, false).unwrap().spelling(),
        "ctrl+i"
    );
    // Greek Caps Lock: `ς` uppercases to `Σ`, which still matches `ς`, while `σ` stays distinct.
    assert!(press(
        "ς",
        Key::Text("Σ".into()),
        Mods::default(),
        Some(Code::KeyW),
        Some('ς'),
        false
    ));
    assert!(!press(
        "ς",
        Key::Text("σ".into()),
        Mods::default(),
        Some(Code::KeyS),
        Some('σ'),
        false
    ));
}
