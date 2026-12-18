use super::*;
use PhysicalKeyCode as C;

#[test]
fn physical_codes_use_ghostty_names() {
    for (code, name) in [
        (C::KeyA, "key_a"),
        (C::Digit7, "digit_7"),
        (C::ArrowUp, "arrow_up"),
        (C::PageDown, "page_down"),
        (C::BracketLeft, "bracket_left"),
        (C::Backquote, "backquote"),
        (C::F12, "f12"),
        (C::Numpad0, "numpad_0"),
        (C::NumpadAdd, "numpad_add"),
        (C::IntlBackslash, "intl_backslash"),
        (C::Enter, "enter"),
    ] {
        assert_eq!(code_name(code), name);
    }
}

#[test]
fn key_payloads() {
    let shift = Mods {
        shift: true,
        ..Default::default()
    };
    let ctrl = Mods {
        ctrl: true,
        cmd: true,
        ..Default::default()
    };
    let typed = KeyEvent {
        key: Key::Text("A".into()),
        mods: shift,
    };
    let p = payload(&typed, Some(C::KeyA), Some('a'), Action::Press).unwrap();
    assert_eq!(p["key"], "key_a");
    assert_eq!(p["mods"], "shift");
    assert_eq!(p["consumed_mods"], "shift");
    assert_eq!(p["text"], "A");
    assert_eq!(p["unshifted_codepoint"], 'a' as u32);

    let interrupt = KeyEvent {
        key: Key::Command('c'),
        mods: ctrl,
    };
    let p = payload(&interrupt, Some(C::KeyC), None, Action::Press).unwrap();
    assert_eq!(
        (p["key"].as_str(), p["mods"].as_str(), p["text"].as_str()),
        (Some("key_c"), Some("ctrl"), Some(""))
    );

    let enter = KeyEvent {
        key: Key::Enter,
        mods: Mods::default(),
    };
    let p = payload(&enter, Some(C::Enter), None, Action::Repeat).unwrap();
    assert_eq!(
        (p["text"].as_str(), p["action"].as_str()),
        (Some("\n"), Some("repeat"))
    );
    let p = payload(&enter, None, None, Action::Release).unwrap();
    assert_eq!(
        (p["key"].as_str(), p["text"].as_str()),
        (Some("enter"), Some(""))
    );
}

#[test]
fn shift_enter_keeps_shift_for_the_encoder() {
    // With shift marked consumed, Ghostty's Kitty encoder sends a bare `\r` and apps
    // cannot tell Shift+Enter from Enter.
    let shift_enter = KeyEvent {
        key: Key::Enter,
        mods: Mods {
            shift: true,
            ..Default::default()
        },
    };
    let p = payload(&shift_enter, Some(C::Enter), None, Action::Press).unwrap();
    assert_eq!(
        (
            p["mods"].as_str(),
            p["consumed_mods"].as_str(),
            p["text"].as_str()
        ),
        (Some("shift"), Some(""), Some("\n"))
    );
}

#[test]
fn composed_space_keeps_the_accent_and_physical_position() {
    let completed = KeyEvent {
        key: Key::Text("~".into()),
        mods: Mods::default(),
    };
    let last = payload(&completed, Some(C::Space), Some(' '), Action::Press).unwrap();
    assert_eq!(
        (
            last["key"].as_str(),
            last["text"].as_str(),
            last["composing"].as_bool()
        ),
        (Some("space"), Some("~"), Some(false))
    );
}

const NONE: Mods = Mods {
    shift: false,
    cmd: false,
    alt: false,
    ctrl: false,
    logo: false,
};
const SHIFT: Mods = Mods {
    shift: true,
    ..NONE
};
/// Rune sets both off macOS.
const CTRL: Mods = Mods {
    ctrl: true,
    cmd: true,
    ..NONE
};
const ALT: Mods = Mods { alt: true, ..NONE };

fn with(a: Mods, b: Mods) -> Mods {
    Mods {
        shift: a.shift || b.shift,
        cmd: a.cmd || b.cmd,
        alt: a.alt || b.alt,
        ctrl: a.ctrl || b.ctrl,
        logo: a.logo || b.logo,
    }
}

fn ev(key: Key, mods: Mods) -> KeyEvent {
    KeyEvent { key, mods }
}

/// (key, mods, consumed_mods, text, unshifted_codepoint)
fn fields(p: &Value) -> (&str, &str, &str, &str, u64) {
    (
        p["key"].as_str().unwrap(),
        p["mods"].as_str().unwrap(),
        p["consumed_mods"].as_str().unwrap(),
        p["text"].as_str().unwrap(),
        p["unshifted_codepoint"].as_u64().unwrap(),
    )
}

fn text(t: &str) -> Key {
    Key::Text(t.into())
}

#[test]
fn caps_remapped_to_escape_sends_escape_on_every_edge() {
    for (mods, name) in [(NONE, ""), (CTRL, "ctrl"), (ALT, "alt"), (SHIFT, "shift")] {
        for (action, edge) in [
            (Action::Press, "press"),
            (Action::Repeat, "repeat"),
            (Action::Release, "release"),
        ] {
            let p = payload(&ev(Key::Escape, mods), Some(C::CapsLock), None, action).unwrap();
            assert_eq!(fields(&p), ("escape", name, "", "", 0));
            assert_eq!(p["action"], edge);
        }
    }
}

#[test]
fn lock_keys_are_named_after_what_they_do_on_every_edge() {
    // `caps:swapescape` puts Caps Lock on the Escape key: it must reach a kitty keyboard
    // program as Caps Lock, never as Escape. A base character is never its codepoint.
    for (key, physical, name) in [
        (Key::CapsLock, Some(C::CapsLock), "caps_lock"),
        (Key::CapsLock, Some(C::Escape), "caps_lock"),
        (Key::CapsLock, None, "caps_lock"),
        (Key::NumLock, Some(C::NumLock), "num_lock"),
        (Key::NumLock, None, "num_lock"),
    ] {
        for base in [None, Some('a')] {
            for (mods, held) in [(NONE, ""), (SHIFT, "shift"), (CTRL, "ctrl")] {
                for (action, edge) in [
                    (Action::Press, "press"),
                    (Action::Repeat, "repeat"),
                    (Action::Release, "release"),
                ] {
                    let p = payload(&ev(key.clone(), mods), physical, base, action).unwrap();
                    assert_eq!(
                        fields(&p),
                        (name, held, "", "", 0),
                        "{key:?} on {physical:?}"
                    );
                    assert_eq!(p["action"], edge);
                    assert_eq!(p["composing"], false);
                }
            }
        }
    }
}

#[test]
fn named_keys_follow_the_layout_except_for_distinct_keypad_functions() {
    for (key, physical, name, typed) in [
        (Key::Backspace, C::CapsLock, "backspace", ""),
        (Key::Tab, C::CapsLock, "tab", "\t"),
        (Key::Enter, C::CapsLock, "enter", "\n"),
        (Key::Delete, C::CapsLock, "delete", ""),
        (Key::Left, C::Numpad4, "arrow_left", ""),
        (Key::Up, C::CapsLock, "arrow_up", ""),
        (Key::Down, C::CapsLock, "arrow_down", ""),
        (Key::Right, C::CapsLock, "arrow_right", ""),
        (Key::Home, C::CapsLock, "home", ""),
        (Key::End, C::CapsLock, "end", ""),
        (Key::PageUp, C::CapsLock, "page_up", ""),
        (Key::PageDown, C::CapsLock, "page_down", ""),
        (Key::Function(1), C::CapsLock, "f1", ""),
        (Key::Enter, C::NumpadEnter, "numpad_enter", "\n"),
        (Key::Backspace, C::NumpadBackspace, "numpad_backspace", ""),
        (Key::Escape, C::NumpadEnter, "escape", ""),
    ] {
        let p = payload(&ev(key, NONE), Some(physical), None, Action::Press).unwrap();
        assert_eq!(fields(&p), (name, "", "", typed, 0));
    }
}

#[test]
fn modified_keys_keep_their_modifiers_in_the_payload() {
    type Row<'a> = (
        &'a str,
        KeyEvent,
        Option<C>,
        Option<char>,
        (&'a str, &'a str, &'a str, &'a str, u64),
    );
    let rows: Vec<Row> = vec![
        (
            "layout A on physical Q",
            ev(text("a"), NONE),
            Some(C::KeyQ),
            Some('a'),
            ("key_q", "", "", "a", 97),
        ),
        (
            "layout Ctrl+C on physical I",
            ev(Key::Command('c'), CTRL),
            Some(C::KeyI),
            Some('c'),
            ("key_i", "ctrl", "", "c", 99),
        ),
        (
            "Tab",
            ev(Key::Tab, NONE),
            Some(C::Tab),
            None,
            ("tab", "", "", "\t", 0),
        ),
        (
            "Shift+Tab",
            ev(Key::Tab, SHIFT),
            Some(C::Tab),
            None,
            ("tab", "shift", "", "\t", 0),
        ),
        (
            "Enter",
            ev(Key::Enter, NONE),
            Some(C::Enter),
            None,
            ("enter", "", "", "\n", 0),
        ),
        (
            "Shift+Enter",
            ev(Key::Enter, SHIFT),
            Some(C::Enter),
            None,
            ("enter", "shift", "", "\n", 0),
        ),
        (
            "Ctrl+Enter",
            ev(Key::Enter, CTRL),
            Some(C::Enter),
            None,
            ("enter", "ctrl", "", "", 0),
        ),
        (
            "Alt+Enter",
            ev(Key::Enter, ALT),
            Some(C::Enter),
            None,
            ("enter", "alt", "", "", 0),
        ),
        (
            "Ctrl+Shift+Enter",
            ev(Key::Enter, with(SHIFT, CTRL)),
            Some(C::Enter),
            None,
            ("enter", "shift+ctrl", "", "", 0),
        ),
        (
            "Space",
            ev(text(" "), NONE),
            Some(C::Space),
            Some(' '),
            ("space", "", "", " ", 32),
        ),
        (
            "Shift+Space",
            ev(text(" "), SHIFT),
            Some(C::Space),
            Some(' '),
            ("space", "shift", "", " ", 32),
        ),
        (
            "Shift+Up",
            ev(Key::Up, SHIFT),
            Some(C::ArrowUp),
            None,
            ("arrow_up", "shift", "", "", 0),
        ),
        (
            "Ctrl+Left",
            ev(Key::Left, CTRL),
            Some(C::ArrowLeft),
            None,
            ("arrow_left", "ctrl", "", "", 0),
        ),
        (
            "Alt+Right",
            ev(Key::Right, ALT),
            Some(C::ArrowRight),
            None,
            ("arrow_right", "alt", "", "", 0),
        ),
        (
            "Shift+Home",
            ev(Key::Home, SHIFT),
            Some(C::Home),
            None,
            ("home", "shift", "", "", 0),
        ),
        (
            "Ctrl+End",
            ev(Key::End, CTRL),
            Some(C::End),
            None,
            ("end", "ctrl", "", "", 0),
        ),
        (
            "Shift+PageUp",
            ev(Key::PageUp, SHIFT),
            Some(C::PageUp),
            None,
            ("page_up", "shift", "", "", 0),
        ),
        (
            "Ctrl+PageDown",
            ev(Key::PageDown, CTRL),
            Some(C::PageDown),
            None,
            ("page_down", "ctrl", "", "", 0),
        ),
        (
            "Shift+Backspace",
            ev(Key::Backspace, SHIFT),
            Some(C::Backspace),
            None,
            ("backspace", "shift", "", "", 0),
        ),
        (
            "Ctrl+Backspace",
            ev(Key::Backspace, CTRL),
            Some(C::Backspace),
            None,
            ("backspace", "ctrl", "", "", 0),
        ),
        (
            "Alt+Backspace",
            ev(Key::Backspace, ALT),
            Some(C::Backspace),
            None,
            ("backspace", "alt", "", "", 0),
        ),
        (
            "Shift+Delete",
            ev(Key::Delete, SHIFT),
            Some(C::Delete),
            None,
            ("delete", "shift", "", "", 0),
        ),
        (
            "Ctrl+Delete",
            ev(Key::Delete, CTRL),
            Some(C::Delete),
            None,
            ("delete", "ctrl", "", "", 0),
        ),
        (
            "Shift+a",
            ev(text("A"), SHIFT),
            Some(C::KeyA),
            Some('a'),
            ("key_a", "shift", "shift", "A", 97),
        ),
        (
            "Shift+1",
            ev(text("!"), SHIFT),
            Some(C::Digit1),
            Some('1'),
            ("digit_1", "shift", "shift", "!", 49),
        ),
        (
            "Russian Shift+ф",
            ev(text("Ф"), SHIFT),
            Some(C::KeyA),
            Some('ф'),
            ("key_a", "shift", "shift", "Ф", 'ф' as u64),
        ),
        // xkb counts Shift as consumed on a cased key even when Caps Lock cancels it.
        (
            "Caps+Shift+a",
            ev(text("a"), SHIFT),
            Some(C::KeyA),
            Some('a'),
            ("key_a", "shift", "shift", "a", 97),
        ),
        // AltGr is a layout level, not a Rune modifier.
        (
            "AltGr+2 (sv)",
            ev(text("@"), NONE),
            Some(C::Digit2),
            Some('2'),
            ("digit_2", "", "", "@", 50),
        ),
        (
            "Alt+Shift+a",
            ev(text("A"), with(ALT, SHIFT)),
            Some(C::KeyA),
            Some('a'),
            ("key_a", "shift+alt", "shift", "A", 97),
        ),
        (
            "logical Shift+Space",
            ev(text(" "), SHIFT),
            None,
            None,
            ("space", "shift", "", " ", 0),
        ),
        (
            "logical Shift+A",
            ev(text("A"), SHIFT),
            None,
            None,
            ("key_a", "shift", "shift", "A", 0),
        ),
    ];
    for (label, event, code, base, expected) in rows {
        let p = payload(&event, code, base, Action::Press).unwrap();
        assert_eq!(fields(&p), expected, "{label}");
        assert_eq!(p["action"], "press", "{label}");
    }
}

#[test]
fn shifted_dead_key_composition_consumes_shift_for_the_composed_text() {
    let composed = payload(
        &ev(text("Ä"), SHIFT),
        Some(C::KeyA),
        Some('a'),
        Action::Press,
    )
    .unwrap();
    assert_eq!(fields(&composed), ("key_a", "shift", "shift", "Ä", 97));
    assert_eq!(composed["composing"], false);
}

#[test]
fn press_repeat_and_release_carry_the_same_identity() {
    for (label, event, code, base) in [
        ("Shift+Tab", ev(Key::Tab, SHIFT), C::Tab, None),
        ("Shift+Space", ev(text(" "), SHIFT), C::Space, Some(' ')),
        ("Shift+a", ev(text("A"), SHIFT), C::KeyA, Some('a')),
        ("Ctrl+Left", ev(Key::Left, CTRL), C::ArrowLeft, None),
    ] {
        let [press, repeat, release] = [Action::Press, Action::Repeat, Action::Release]
            .map(|action| payload(&event, Some(code), base, action).unwrap());
        let identity = |p: &Value| {
            let (key, mods, consumed, _, unshifted) = fields(p);
            (
                key.to_owned(),
                mods.to_owned(),
                consumed.to_owned(),
                unshifted,
            )
        };
        assert_eq!(identity(&repeat), identity(&press), "{label} repeat");
        assert_eq!(identity(&release), identity(&press), "{label} release");
        assert_eq!(
            [&press, &repeat, &release].map(|p| p["action"].as_str().unwrap()),
            ["press", "repeat", "release"],
            "{label}"
        );
        assert_eq!(release["text"], "", "{label} release types nothing");
    }
}

/// The bytes Ghostty's encoder (the library the Rex server encodes `client.key` with) writes
/// for a payload, in legacy mode or with Kitty flags `CSI > 3 u`.
fn encode(p: &Value, kitty: bool) -> Vec<u8> {
    use ghostty_vt::key::KittyKeyFlags;
    encode_with_flags(
        p,
        if kitty {
            KittyKeyFlags::DISAMBIGUATE | KittyKeyFlags::REPORT_EVENTS
        } else {
            KittyKeyFlags::empty()
        },
    )
}

fn encode_with_flags(p: &Value, kitty_flags: ghostty_vt::key::KittyKeyFlags) -> Vec<u8> {
    use ghostty_vt::key::{self as g, Encoder, Event};
    let key = match p["key"].as_str().unwrap() {
        "tab" => g::Key::Tab,
        "enter" => g::Key::Enter,
        "space" => g::Key::Space,
        "arrow_up" => g::Key::ArrowUp,
        "arrow_left" => g::Key::ArrowLeft,
        "arrow_right" => g::Key::ArrowRight,
        "home" => g::Key::Home,
        "end" => g::Key::End,
        "page_up" => g::Key::PageUp,
        "page_down" => g::Key::PageDown,
        "backspace" => g::Key::Backspace,
        "delete" => g::Key::Delete,
        "key_a" => g::Key::A,
        "digit_0" => g::Key::Digit0,
        "digit_1" => g::Key::Digit1,
        "digit_2" => g::Key::Digit2,
        "digit_3" => g::Key::Digit3,
        "digit_6" => g::Key::Digit6,
        "digit_8" => g::Key::Digit8,
        "key_c" => g::Key::C,
        "key_u" => g::Key::U,
        "key_x" => g::Key::X,
        "minus" => g::Key::Minus,
        "period" => g::Key::Period,
        "quote" => g::Key::Quote,
        "backquote" => g::Key::Backquote,
        "semicolon" => g::Key::Semicolon,
        "bracket_left" => g::Key::BracketLeft,
        "bracket_right" => g::Key::BracketRight,
        "backslash" => g::Key::Backslash,
        "slash" => g::Key::Slash,
        other => panic!("no Ghostty key for {other}"),
    };
    let mods = |field: &str| {
        p[field]
            .as_str()
            .unwrap()
            .split('+')
            .filter(|m| !m.is_empty())
            .fold(g::Mods::empty(), |all, m| {
                all | match m {
                    "shift" => g::Mods::SHIFT,
                    "ctrl" => g::Mods::CTRL,
                    "alt" => g::Mods::ALT,
                    "super" => g::Mods::SUPER,
                    other => panic!("unknown modifier {other}"),
                }
            })
    };
    let action = match p["action"].as_str().unwrap() {
        "press" => g::Action::Press,
        "repeat" => g::Action::Repeat,
        _ => g::Action::Release,
    };
    let text = p["text"].as_str().unwrap();
    let mut event = Event::new().unwrap();
    event
        .set_action(action)
        .set_key(key)
        .set_mods(mods("mods"))
        .set_consumed_mods(mods("consumed_mods"))
        .set_utf8((!text.is_empty()).then(|| text.to_owned()));
    if let Some(c) =
        char::from_u32(p["unshifted_codepoint"].as_u64().unwrap() as u32).filter(|&c| c != '\0')
    {
        event.set_unshifted_codepoint(c);
    }
    let mut encoder = Encoder::new().unwrap();
    if !kitty_flags.is_empty() {
        encoder.set_kitty_flags(kitty_flags);
    }
    let mut out = Vec::new();
    encoder.encode_to_vec(&event, &mut out).unwrap();
    out
}

#[test]
fn modified_keys_encode_distinctly_in_legacy_and_kitty_modes() {
    use Action::{Press, Release, Repeat};
    // (label, event, code, base, action, legacy bytes, Kitty bytes); `None` = not checked.
    // Legacy Shift+Backspace is a bare DEL: the legacy encoding has no way to say Shift there.
    type Row<'a> = (
        &'a str,
        KeyEvent,
        C,
        Option<char>,
        Action,
        Option<&'a [u8]>,
        &'a [u8],
    );
    let rows: Vec<Row> = vec![
        (
            "Tab",
            ev(Key::Tab, NONE),
            C::Tab,
            None,
            Press,
            Some(b"\t"),
            b"\t",
        ),
        (
            "Shift+Tab",
            ev(Key::Tab, SHIFT),
            C::Tab,
            None,
            Press,
            Some(b"\x1b[Z"),
            b"\x1b[9;2u",
        ),
        (
            "Shift+Tab repeat",
            ev(Key::Tab, SHIFT),
            C::Tab,
            None,
            Repeat,
            None,
            b"\x1b[9;2:2u",
        ),
        (
            "Enter",
            ev(Key::Enter, NONE),
            C::Enter,
            None,
            Press,
            Some(b"\r"),
            b"\r",
        ),
        (
            "Shift+Enter",
            ev(Key::Enter, SHIFT),
            C::Enter,
            None,
            Press,
            Some(b"\x1b[27;2;13~"),
            b"\x1b[13;2u",
        ),
        (
            "Ctrl+Enter",
            ev(Key::Enter, CTRL),
            C::Enter,
            None,
            Press,
            Some(b"\x1b[27;5;13~"),
            b"\x1b[13;5u",
        ),
        (
            "Alt+Enter",
            ev(Key::Enter, ALT),
            C::Enter,
            None,
            Press,
            Some(b"\x1b\r"),
            b"\x1b[13;3u",
        ),
        (
            "Ctrl+Shift+Enter",
            ev(Key::Enter, with(CTRL, SHIFT)),
            C::Enter,
            None,
            Press,
            Some(b"\x1b[27;6;13~"),
            b"\x1b[13;6u",
        ),
        (
            "Space",
            ev(text(" "), NONE),
            C::Space,
            Some(' '),
            Press,
            Some(b" "),
            b" ",
        ),
        (
            "Shift+Space",
            ev(text(" "), SHIFT),
            C::Space,
            Some(' '),
            Press,
            Some(b" "),
            b"\x1b[32;2u",
        ),
        (
            "Shift+Space release",
            ev(text(" "), SHIFT),
            C::Space,
            Some(' '),
            Release,
            None,
            b"\x1b[32;2:3u",
        ),
        (
            "Shift+Up",
            ev(Key::Up, SHIFT),
            C::ArrowUp,
            None,
            Press,
            Some(b"\x1b[1;2A"),
            b"\x1b[1;2:1A",
        ),
        (
            "Ctrl+Left",
            ev(Key::Left, CTRL),
            C::ArrowLeft,
            None,
            Press,
            Some(b"\x1b[1;5D"),
            b"\x1b[1;5:1D",
        ),
        (
            "Alt+Right",
            ev(Key::Right, ALT),
            C::ArrowRight,
            None,
            Press,
            Some(b"\x1b[1;3C"),
            b"\x1b[1;3:1C",
        ),
        (
            "Shift+Home",
            ev(Key::Home, SHIFT),
            C::Home,
            None,
            Press,
            Some(b"\x1b[1;2H"),
            b"\x1b[1;2:1H",
        ),
        (
            "Ctrl+End",
            ev(Key::End, CTRL),
            C::End,
            None,
            Press,
            Some(b"\x1b[1;5F"),
            b"\x1b[1;5:1F",
        ),
        (
            "Shift+PageUp",
            ev(Key::PageUp, SHIFT),
            C::PageUp,
            None,
            Press,
            Some(b"\x1b[5;2~"),
            b"\x1b[5;2~",
        ),
        (
            "Ctrl+PageDown",
            ev(Key::PageDown, CTRL),
            C::PageDown,
            None,
            Press,
            Some(b"\x1b[6;5~"),
            b"\x1b[6;5~",
        ),
        (
            "Backspace",
            ev(Key::Backspace, NONE),
            C::Backspace,
            None,
            Press,
            Some(b"\x7f"),
            b"\x7f",
        ),
        (
            "Shift+Backspace",
            ev(Key::Backspace, SHIFT),
            C::Backspace,
            None,
            Press,
            Some(b"\x7f"),
            b"\x1b[127;2u",
        ),
        (
            "Ctrl+Backspace",
            ev(Key::Backspace, CTRL),
            C::Backspace,
            None,
            Press,
            Some(b"\x08"),
            b"\x1b[127;5u",
        ),
        (
            "Alt+Backspace",
            ev(Key::Backspace, ALT),
            C::Backspace,
            None,
            Press,
            Some(b"\x1b\x7f"),
            b"\x1b[127;3u",
        ),
        (
            "Shift+Delete",
            ev(Key::Delete, SHIFT),
            C::Delete,
            None,
            Press,
            Some(b"\x1b[3;2~"),
            b"\x1b[3;2~",
        ),
        (
            "Ctrl+Delete",
            ev(Key::Delete, CTRL),
            C::Delete,
            None,
            Press,
            Some(b"\x1b[3;5~"),
            b"\x1b[3;5~",
        ),
        (
            "Shift+a",
            ev(text("A"), SHIFT),
            C::KeyA,
            Some('a'),
            Press,
            Some(b"A"),
            b"A",
        ),
        (
            "Shift+a release",
            ev(text("A"), SHIFT),
            C::KeyA,
            Some('a'),
            Release,
            None,
            b"\x1b[97;2:3u",
        ),
        (
            "Shift+1",
            ev(text("!"), SHIFT),
            C::Digit1,
            Some('1'),
            Press,
            Some(b"!"),
            b"!",
        ),
        (
            "Alt+Shift+a",
            ev(text("A"), with(ALT, SHIFT)),
            C::KeyA,
            Some('a'),
            Press,
            None,
            b"\x1b[97;4u",
        ),
    ];
    let show = |b: &[u8]| String::from_utf8_lossy(b).escape_debug().to_string();
    for (label, event, code, base, action, legacy, kitty) in rows {
        let p = payload(&event, Some(code), base, action).unwrap();
        if let Some(legacy) = legacy {
            assert_eq!(show(&encode(&p, false)), show(legacy), "{label} (legacy)");
        }
        assert_eq!(show(&encode(&p, true)), show(kitty), "{label} (Kitty)");
    }
}

#[test]
fn a_composed_press_and_its_plain_release_may_differ_in_consumption_but_not_in_bytes() {
    // Dead `~` then Shift+Space: winit gives the press the composed text and the release only
    // the plain key, so each decides on its own text. Ghostty ignores consumption on a
    // release, so the Kitty release is the same either way.
    let press = payload(
        &ev(text("~"), SHIFT),
        Some(C::Space),
        Some(' '),
        Action::Press,
    )
    .unwrap();
    let release = payload(
        &ev(text(" "), SHIFT),
        Some(C::Space),
        Some(' '),
        Action::Release,
    )
    .unwrap();
    assert_eq!(fields(&press), ("space", "shift", "shift", "~", 32));
    assert_eq!(fields(&release), ("space", "shift", "", "", 32));
    assert_eq!(encode(&press, true), b"~");
    let mut consumed_release = release.clone();
    consumed_release["consumed_mods"] = "shift".into();
    assert_eq!(encode(&release, true), b"\x1b[32;2:3u");
    assert_eq!(encode(&consumed_release, true), encode(&release, true));
}

/// (label, event, physical key, base, expected text, legacy bytes, Kitty bytes), each pressed.
/// Colemak-DH (angle mod) puts C on QWERTY's X and L on QWERTY's U.
type ControlRow<'a> = (
    &'a str,
    KeyEvent,
    C,
    Option<char>,
    &'a str,
    &'a [u8],
    &'a [u8],
);

fn control_rows() -> Vec<ControlRow<'static>> {
    let ctrl_shift = with(CTRL, SHIFT);
    let ctrl_alt = with(CTRL, ALT);
    vec![
        (
            "Colemak-DH Ctrl+C",
            ev(Key::Command('c'), CTRL),
            C::KeyX,
            Some('c'),
            "c",
            b"\x03",
            b"\x1b[99;5u",
        ),
        (
            "Colemak-DH Ctrl+L",
            ev(Key::Command('l'), CTRL),
            C::KeyU,
            Some('l'),
            "l",
            b"\x0c",
            b"\x1b[108;5u",
        ),
        (
            "Colemak-DH Ctrl+Alt+C",
            ev(Key::Command('c'), ctrl_alt),
            C::KeyX,
            Some('c'),
            "c",
            b"\x1b\x03",
            b"\x1b[99;7u",
        ),
        (
            "Colemak-DH Ctrl+Shift+C",
            ev(Key::Command('c'), ctrl_shift),
            C::KeyX,
            Some('c'),
            "C",
            b"\x1b[99;6u",
            b"\x1b[99;6u",
        ),
        (
            "Colemak-DH Ctrl+Shift+Alt+C",
            ev(Key::Command('c'), with(ctrl_shift, ALT)),
            C::KeyX,
            Some('c'),
            "C",
            b"\x1b[99;8u",
            b"\x1b[99;8u",
        ),
        (
            "macOS-shaped Ctrl+Shift+C (Text, Shift's case)",
            ev(
                text("C"),
                Mods {
                    cmd: false,
                    ..ctrl_shift
                },
            ),
            C::KeyX,
            Some('c'),
            "C",
            b"\x1b[99;6u",
            b"\x1b[99;6u",
        ),
        (
            "QWERTY Ctrl+C",
            ev(Key::Command('c'), CTRL),
            C::KeyC,
            Some('c'),
            "c",
            b"\x03",
            b"\x1b[99;5u",
        ),
        (
            "Ctrl+Shift+- (Bash undo)",
            ev(Key::Command('_'), ctrl_shift),
            C::Minus,
            Some('-'),
            "_",
            b"\x1f",
            b"\x1b[45;6u",
        ),
        (
            "Ctrl+Shift+1",
            ev(Key::Command('!'), ctrl_shift),
            C::Digit1,
            Some('1'),
            "!",
            b"\x1b[33;5u",
            b"\x1b[49;6u",
        ),
        (
            "Ctrl+Shift+2",
            ev(Key::Command('@'), ctrl_shift),
            C::Digit2,
            Some('2'),
            "@",
            b"\x1b[64;5u",
            b"\x1b[50;6u",
        ),
        (
            "Ctrl+2",
            ev(Key::Command('2'), CTRL),
            C::Digit2,
            Some('2'),
            "2",
            b"\x00",
            b"\x1b[50;5u",
        ),
        (
            "Ctrl+]",
            ev(Key::Command(']'), CTRL),
            C::BracketRight,
            Some(']'),
            "]",
            b"\x1d",
            b"\x1b[93;5u",
        ),
        (
            "Ctrl+\\",
            ev(Key::Command('\\'), CTRL),
            C::Backslash,
            Some('\\'),
            "\\",
            b"\x1c",
            b"\x1b[92;5u",
        ),
        (
            "Ctrl+/",
            ev(Key::Command('/'), CTRL),
            C::Slash,
            Some('/'),
            "/",
            b"\x1f",
            b"\x1b[47;5u",
        ),
        // Space is not a graphic character: no text, as before.
        (
            "Ctrl+Space",
            ev(text(" "), CTRL),
            C::Space,
            Some(' '),
            "",
            b"\x00",
            b"\x1b[32;5u",
        ),
        // Rune names a non-ASCII chord after the US key in its place; that is not what the
        // layout types, so the physical key decides, as before.
        (
            "Russian Ctrl+С",
            ev(Key::Command('c'), CTRL),
            C::KeyC,
            Some('с'),
            "",
            b"\x03",
            b"\x1b[1089;5u",
        ),
        (
            "macOS-shaped Russian Ctrl+С",
            ev(text("с"), Mods { cmd: false, ..CTRL }),
            C::KeyC,
            Some('с'),
            "",
            b"\x03",
            b"\x1b[1089;5u",
        ),
        (
            "German Ctrl+Ö",
            ev(Key::Command(';'), CTRL),
            C::Semicolon,
            Some('ö'),
            "",
            b"",
            b"\x1b[246;5u",
        ),
        // German Shift+3 types `§`, which Rune also replaces with the US `3`: `3` would
        // encode Escape.
        (
            "German Ctrl+Shift+3",
            ev(Key::Command('3'), ctrl_shift),
            C::Digit3,
            Some('3'),
            "",
            b"",
            b"\x1b[51;6u",
        ),
        // European shifted non-ASCII punctuation whose base is ASCII punctuation different
        // from the US key at `physical`: Rune's US stand-in (`\\`, `]`, `` ` ``) must be
        // rejected so it never emits SIGQUIT (`0x1c`), Ctrl+] (`0x1d`), or a fake backtick.
        (
            "French AZERTY Ctrl+Shift+* (Backslash, Shift='µ' -> US '\\\\')",
            ev(Key::Command('\\'), ctrl_shift),
            C::Backslash,
            Some('*'),
            "",
            b"",
            b"\x1b[42;6u",
        ),
        (
            "Swiss Ctrl+Shift+$ (Backslash, Shift='£' -> US '\\\\')",
            ev(Key::Command('\\'), ctrl_shift),
            C::Backslash,
            Some('$'),
            "",
            b"",
            b"\x1b[36;6u",
        ),
        (
            "French AZERTY Ctrl+Shift+$ (BracketRight, Shift='£' -> US ']')",
            ev(Key::Command(']'), ctrl_shift),
            C::BracketRight,
            Some('$'),
            "",
            b"",
            b"\x1b[36;6u",
        ),
        (
            "German nodeadkeys Ctrl+Shift+^ (Backquote, Shift='°' -> US '`')",
            ev(Key::Command('`'), ctrl_shift),
            C::Backquote,
            Some('^'),
            "",
            b"",
            b"\x1b[94;6u",
        ),
        // Turkish Caps Lock Ctrl+İ (Quote, base='i', Rune remaps 'İ' to '\'').
        (
            "Turkish Caps Lock Ctrl+İ",
            ev(Key::Command('\''), CTRL),
            C::Quote,
            Some('i'),
            "",
            b"",
            b"\x1b[105;5u",
        ),
        // French AZERTY Ctrl+0 (Digit0, base='à', Rune remaps 'à' to '0'): text stays empty
        // and Ghostty's legacy encoder emits the digit from physical Digit0, as before.
        (
            "French AZERTY Ctrl+0",
            ev(Key::Command('0'), CTRL),
            C::Digit0,
            Some('à'),
            "",
            b"0",
            b"\x1b[224;5u",
        ),
        // QWERTY punctuation and digit Control chords matching Ghostty's legacy/fixterms table.
        (
            "Ctrl+[",
            ev(Key::Command('['), CTRL),
            C::BracketLeft,
            Some('['),
            "[",
            b"\x1b[91;5u",
            b"\x1b[91;5u",
        ),
        (
            "Ctrl+.",
            ev(Key::Command('.'), CTRL),
            C::Period,
            Some('.'),
            ".",
            b"\x1b[46;5u",
            b"\x1b[46;5u",
        ),
        (
            "Ctrl+6",
            ev(Key::Command('6'), CTRL),
            C::Digit6,
            Some('6'),
            "6",
            b"\x1e",
            b"\x1b[54;5u",
        ),
        (
            "Ctrl+Shift+6",
            ev(Key::Command('^'), ctrl_shift),
            C::Digit6,
            Some('6'),
            "^",
            b"\x1e",
            b"\x1b[54;6u",
        ),
        (
            "Ctrl+8",
            ev(Key::Command('8'), CTRL),
            C::Digit8,
            Some('8'),
            "8",
            b"\x7f",
            b"\x1b[56;5u",
        ),
        // macOS Text preserves the layout's actual case (e.g. Caps Lock + Shift typing 'c').
        (
            "macOS-shaped Caps+Shift Ctrl+c keeps Text case",
            ev(
                text("c"),
                Mods {
                    cmd: false,
                    ..ctrl_shift
                },
            ),
            C::KeyX,
            Some('c'),
            "c",
            b"\x03",
            b"\x1b[99;6u",
        ),
    ]
}

#[test]
fn kitty_alternate_reporting_receives_shifted_control_layout_character() {
    use ghostty_vt::key::KittyKeyFlags;
    let flags = KittyKeyFlags::DISAMBIGUATE
        | KittyKeyFlags::REPORT_EVENTS
        | KittyKeyFlags::REPORT_ALTERNATES;
    let ctrl_shift = with(CTRL, SHIFT);
    let show = |b: &[u8]| String::from_utf8_lossy(b).escape_debug().to_string();
    for (label, event, code, base, expected) in [
        (
            "Colemak-DH Ctrl+Shift+C",
            ev(Key::Command('c'), ctrl_shift),
            C::KeyX,
            Some('c'),
            &b"\x1b[99:67:120;6u"[..],
        ),
        (
            "Ctrl+Shift+-",
            ev(Key::Command('_'), ctrl_shift),
            C::Minus,
            Some('-'),
            b"\x1b[45:95;6u",
        ),
        (
            "Ctrl+Shift+1",
            ev(Key::Command('!'), ctrl_shift),
            C::Digit1,
            Some('1'),
            b"\x1b[49:33;6u",
        ),
    ] {
        let press = payload(&event, Some(code), base, Action::Press).unwrap();
        assert_eq!(
            show(&encode_with_flags(&press, flags)),
            show(expected),
            "{label} (Kitty REPORT_ALTERNATES)"
        );
    }
}

#[test]
fn windows_altgr_text_bypasses_control_text() {
    // Windows delivers AltGr characters as Key::Text with ctrl+cmd+alt; text() keeps them.
    let event = ev(text("@"), with(CTRL, ALT));
    let press = payload(&event, Some(C::Digit2), Some('2'), Action::Press).unwrap();
    assert_eq!(press["text"], "@");
}

#[test]
fn control_chords_send_the_layout_character_and_keep_shift() {
    use Action::{Press, Release, Repeat};
    let show = |b: &[u8]| String::from_utf8_lossy(b).escape_debug().to_string();
    for (label, event, code, base, typed, legacy, kitty) in control_rows() {
        let [press, repeat, release] = [Press, Repeat, Release]
            .map(|action| payload(&event, Some(code), base, action).unwrap());
        assert_eq!(press["text"], typed, "{label}");
        assert_eq!(repeat["text"], typed, "{label} repeat");
        assert_eq!(release["text"], "", "{label} release types nothing");
        for p in [&press, &repeat, &release] {
            assert_eq!(
                p["consumed_mods"], "",
                "{label} keeps Shift for the encoder"
            );
            assert_eq!(p["key"], code_name(code), "{label} keeps its physical key");
        }
        assert_eq!(
            show(&encode(&press, false)),
            show(legacy),
            "{label} (legacy)"
        );
        assert_eq!(show(&encode(&press, true)), show(kitty), "{label} (Kitty)");
    }
}

#[test]
fn only_physical_control_chords_get_layout_text() {
    for (label, event, code, base) in [
        (
            "logical Ctrl+C",
            ev(Key::Command('c'), CTRL),
            None,
            Some('c'),
        ),
        (
            "Super+C",
            ev(text("c"), Mods { logo: true, ..NONE }),
            Some(C::KeyX),
            Some('c'),
        ),
        (
            "Ctrl+Super+C",
            ev(Key::Command('c'), Mods { logo: true, ..CTRL }),
            Some(C::KeyX),
            Some('c'),
        ),
        ("no base", ev(Key::Command('c'), CTRL), Some(C::KeyX), None),
        ("Ctrl+Enter", ev(Key::Enter, CTRL), Some(C::Enter), None),
    ] {
        let p = payload(&event, code, base, Action::Press).unwrap();
        assert_eq!(p["text"], "", "{label}");
    }
}
