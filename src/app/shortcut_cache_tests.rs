//! Shortcut hints: one cached answer per keymap identity, never a stale one.
use super::*;
use crate::app::{actions, compatibility, keycaps, workspace::HostId};
use rex_rune::{connection::keymap::Snapshot, keymap::Overrides};
use rexrs::api::client::{Binding, KeymapResponse};
use serde_json::{Value, json};
use std::sync::Arc;

/// The hint `shortcut_chords` would find with no cache: the scan it replaced, byte for
/// byte, so tests can compare the cached answer against the uncached rule.
fn uncached_chords(ws: &Workspace, action: &str, args: &Value) -> Vec<Vec<String>> {
    let empty = |args: &Value| {
        args.is_null()
            || args.as_object().is_some_and(|a| {
                a.is_empty()
                    || (action == actions::FOCUS_HISTORY_REVERSE
                        && a.len() == 1
                        && a.get("scope").and_then(Value::as_str) == Some("any"))
            })
    };
    let map = ws.effective_keymap();
    let server = ws
        .keymap_snapshot()
        .map_or(&[][..], |snapshot| snapshot.reply.actions.as_slice());
    let effective = actions::effective(map, server);
    effective
        .iter()
        .find(|b| {
            let bound = b.binding.args.as_ref().unwrap_or(&Value::Null);
            b.binding.mode.is_none()
                && b.binding.action == action
                && (bound == args || (empty(bound) && empty(args)))
        })
        .or_else(|| {
            effective.iter().find(|b| {
                if b.binding.mode.is_some() {
                    return false;
                }
                compatibility::alias(&b.binding.action).is_some_and(|(name, alias_args)| {
                    name == action && (alias_args == *args || empty(&alias_args) && empty(args))
                })
            })
        })
        .and_then(|b| b.chords.as_ref())
        .map(|chords| chords.iter().map(|chord| chord.keycaps()).collect())
        .unwrap_or_default()
}

/// A workspace with one live host and no server keymap, as at startup on a fresh install.
fn local() -> Workspace {
    let (mut ws, _rx) = tabbed_workspace("single");
    ws.hosts[0].model.keymap = None;
    ws
}

/// A server keymap whose `action` is on `keys`, at `generation`.
fn snapshot(generation: u64, action: &str, keys: &[&str]) -> Arc<Snapshot> {
    snapshot_with(generation, action, Value::Null, keys)
}

fn snapshot_with(generation: u64, action: &str, args: Value, keys: &[&str]) -> Arc<Snapshot> {
    let overrides = Overrides::parse(&json!([override_entry(action, &args, keys)]));
    let resolved = actions::resolve(&overrides);
    Arc::new(Snapshot {
        generation,
        reply: KeymapResponse {
            bindings: resolved
                .bindings
                .iter()
                .map(|row| row.binding.clone())
                .collect(),
            ..Default::default()
        },
        resolved,
    })
}

/// A local keymap whose `action` is on `keys`.
fn local_keymap(action: &str, args: Value, keys: &[&str]) -> rex_rune::keymap::Resolved {
    let overrides = Overrides::parse(&json!([override_entry(action, &args, keys)]));
    actions::resolve(&overrides)
}

/// One shortcut override as Settings writes it: keys as one spelling, args only if any.
fn override_entry(action: &str, args: &Value, keys: &[&str]) -> Value {
    let mut entry = json!({"keys": keys.join(">"), "action": action});
    if !args.is_null() {
        entry["args"] = args.clone();
    }
    entry
}

fn hints(ws: &Workspace, action: &str, args: &Value) -> Vec<Vec<String>> {
    let cached = ws.shortcut_chords(action, args);
    assert_eq!(
        cached,
        uncached_chords(ws, action, args),
        "{action} {args} must match the uncached scan"
    );
    cached
}

#[test]
fn every_known_action_matches_the_uncached_scan() {
    let mut ws = local();
    ws.hosts[0].model.keymap = Some(snapshot(1, "client.settings", &["ctrl+shift+9"]));
    ws.keymap_generation = 1;
    let args = [
        Value::Null,
        json!({}),
        json!({"scope": "any"}),
        json!({"scope": "pane"}),
        json!({"direction": "left"}),
        json!({"lines": -3}),
    ];
    // Every action this client knows, with the arguments its rows use.
    for spec in actions::SPECS {
        for args in &args {
            hints(&ws, spec.name, args);
        }
    }
    // Every alias spelling the effective map offers, and one it does not bind.
    let mut names: Vec<String> = ws
        .effective_bindings()
        .iter()
        .filter_map(|row| compatibility::alias(&row.binding.action))
        .map(|(name, _)| name.to_owned())
        .collect();
    names.extend(
        [
            "pane.focus.left",
            "pane.focus.right",
            "pane.split.auto",
            "pane.move.down",
            "client.find.open",
            "client.find.next",
            "client.find.previous",
            "client.tab.move.forward",
            "client.theme.change",
            "pane.prompt_previous",
        ]
        .map(|name| name.to_owned()),
    );
    for name in names {
        for args in &args {
            hints(&ws, &name, args);
        }
    }
    // And with no server keymap at all.
    ws.hosts[0].model.keymap = None;
    for spec in actions::SPECS {
        for args in &args {
            hints(&ws, spec.name, args);
        }
    }
}

#[test]
fn a_rebinding_shows_without_a_stale_hint() {
    let mut ws = local();
    let action = actions::FOCUS_HISTORY_REVERSE;
    assert!(
        hints(&ws, action, &Value::Null).is_empty(),
        "unbound at first"
    );
    let any = json!({"scope": "any"});
    ws.local_keymap = local_keymap(action, any.clone(), &["ctrl+shift+8"]);
    assert_eq!(
        hints(&ws, action, &Value::Null),
        [["Ctrl", "Shift", "8"]],
        "the new local keymap answers"
    );
    // A server keymap replaces the local one while it matches the generation.
    ws.hosts[0].model.keymap = Some(snapshot_with(1, action, any.clone(), &["ctrl+shift+7"]));
    ws.keymap_generation = 1;
    assert_eq!(hints(&ws, action, &Value::Null), [["Ctrl", "Shift", "7"]]);
    // A different snapshot at the same generation is a new identity, not a stale answer.
    ws.hosts[0].model.keymap = Some(snapshot_with(1, action, any.clone(), &["ctrl+shift+6"]));
    assert_eq!(hints(&ws, action, &Value::Null), [["Ctrl", "Shift", "6"]]);
    // Its revision alone drops the cache too.
    ws.hosts[0].model.keymap_revision += 1;
    let revision = ws.shortcut_hints().key().revision;
    assert_eq!(revision, ws.hosts[0].model.keymap_revision);
    hints(&ws, action, &Value::Null);
    // Disconnecting drops the server's answer back to the local one.
    ws.hosts[0].model.connected = false;
    assert_eq!(
        hints(&ws, action, &Value::Null),
        [["Ctrl", "Shift", "8"]],
        "an offline host uses this client's own keymap"
    );
}

#[test]
fn every_part_of_the_keymap_identity_rebuilds_the_cache() {
    let mut ws = local();
    ws.hosts[0].model.keymap = Some(snapshot(1, "client.settings", &["ctrl+shift+7"]));
    ws.keymap_generation = 1;
    ws.hosts[0].model.connected = true;
    hints(&ws, "client.settings", &Value::Null);
    let key = |ws: &Workspace| {
        let key = ws.shortcut_hints().key().clone();
        (
            key.host,
            key.connected,
            key.generation,
            key.revision,
            key.resolved,
            key.snapshot,
        )
    };
    let before = key(&ws);

    // The server's own keymap revision.
    ws.hosts[0].model.keymap_revision += 1;
    assert_ne!(key(&ws), before, "a server revision is a new identity");
    let revision = key(&ws);

    // The generation this client declares.
    ws.keymap_generation += 1;
    let generation = key(&ws);
    assert_ne!(generation, revision, "a local generation is a new identity");
    assert_ne!(
        generation.4, revision.4,
        "the server's keymap no longer answers, so the local one does"
    );

    // Connection state.
    ws.hosts[0].model.connected = false;
    let disconnected = key(&ws);
    assert_ne!(disconnected, generation);
    assert!(!disconnected.1);
    ws.hosts[0].model.connected = true;
    ws.keymap_generation = 1;
    let reconnected = key(&ws);
    assert!(reconnected.1);
    assert_ne!(reconnected, generation);

    // A replaced snapshot, even one that compares equal.
    ws.hosts[0].model.keymap = Some(snapshot(1, "client.settings", &["ctrl+shift+7"]));
    let replaced = key(&ws);
    assert_ne!(
        replaced.5, reconnected.5,
        "a new snapshot has a new address"
    );
    assert_ne!(
        replaced.4, reconnected.4,
        "and a fresh resolved identity, though its content is equal"
    );

    // The host this window shows.
    ws.hosts[0].id = HostId(2);
    assert_ne!(key(&ws).0, replaced.0, "another host is another identity");
}

#[test]
fn focus_history_reverse_reads_its_scope_as_the_default() {
    let mut ws = local();
    ws.local_keymap = actions::resolve(&Overrides::parse(&json!([
        {"keys": "ctrl+shift+1", "action": actions::FOCUS_HISTORY_REVERSE, "args": {"scope": "any"}},
        {"keys": "ctrl+shift+2", "action": actions::FOCUS_HISTORY_REVERSE, "args": {"scope": "pane"}},
    ])));
    let plain = hints(&ws, actions::FOCUS_HISTORY_REVERSE, &Value::Null);
    assert_eq!(plain, [["Ctrl", "Shift", "1"]]);
    assert_eq!(
        hints(
            &ws,
            actions::FOCUS_HISTORY_REVERSE,
            &json!({"scope": "any"})
        ),
        plain,
        "`any` is what leaving the scope out means"
    );
    assert_eq!(
        hints(
            &ws,
            actions::FOCUS_HISTORY_REVERSE,
            &json!({"scope": "pane"})
        ),
        [["Ctrl", "Shift", "2"]],
        "another scope is another binding"
    );
    assert!(
        hints(
            &ws,
            actions::FOCUS_HISTORY_REVERSE,
            &json!({"scope": "tab"})
        )
        .is_empty(),
        "a scope nothing binds has no hint"
    );
    // The settings row and the Commands row agree.
    assert_eq!(
        ws.shortcut_detail(actions::FOCUS_HISTORY_REVERSE, &Value::Null),
        keycaps::spell(&plain)
    );
    assert_eq!(
        ws.shortcut_help("Step back", actions::FOCUS_HISTORY_REVERSE),
        format!("Step back · {}", keycaps::spell(&plain))
    );
}

#[test]
fn a_binding_to_a_key_that_cannot_be_read_has_no_hint() {
    let mut ws = local();
    let action = actions::FOCUS_HISTORY_REVERSE;
    let any = json!({"scope": "any"});
    let mut map = local_keymap(action, any.clone(), &["ctrl+shift+7"]);
    let mut unreadable: rex_rune::keymap::ResolvedBinding =
        Binding::new(["ctrl+FutureKey"], action).into();
    unreadable.binding.args = Some(any);
    map.bindings.insert(0, unreadable);
    ws.local_keymap = map;
    // The unreadable binding disables itself, so the readable one answers.
    assert_eq!(hints(&ws, action, &Value::Null), [["Ctrl", "Shift", "7"]]);
}

#[test]
fn cloning_a_resolved_keymap_allocates_a_distinct_identity() {
    let mut ws = local();
    let original = ws.local_keymap.clone();
    assert_ne!(
        original.id(),
        ws.local_keymap.id(),
        "a cloned keymap must not alias the original's cache identity"
    );
    let mut mutated = ws.local_keymap.clone();
    mutated.bindings.clear();
    let _ = ws.shortcut_chords(actions::SEARCH, &Value::Null);
    ws.local_keymap = mutated;
    assert!(
        ws.shortcut_chords(actions::SEARCH, &Value::Null).is_empty(),
        "assigning a cloned and edited map invalidates the shortcut cache"
    );
}
