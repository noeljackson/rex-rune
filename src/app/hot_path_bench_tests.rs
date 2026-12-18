//! Micro-benchmarks for #298's hot paths: run with
//! `cargo test --release --bin rex-rune hot_path -- --ignored --nocapture`.
//!
//! Each benchmark measures the code that was there against the code that replaced it,
//! in the same binary and profile, so the numbers describe the change rather than the
//! machine. `_before` reproductions stay here beside the live path.
use super::*;
use crate::app::{actions, compatibility};
use base64::{Engine, engine::general_purpose::STANDARD};
use rex_rune::{
    connection::{Connection, TerminalSender},
    keymap::Overrides,
    terminal::{ApcParser, Chunk, Renderer},
};
use serde_json::{Value, json};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};

fn report(name: &str, before: impl std::fmt::Display, after: impl std::fmt::Display) {
    println!("BENCH {name}: before={before} after={after}");
}

// ---------------------------------------------------------------- parser

/// The parser this replaced: every byte into `pending`, `starts_with` twice, and
/// `remove(0)` for each byte that turned out not to be the prefix.
fn apc_before(prefix: &[u8], bytes: &[u8], out: &mut Vec<u8>, metadata: &mut usize) {
    let mut pending: Vec<u8> = Vec::new();
    for &byte in bytes {
        pending.push(byte);
        loop {
            if pending.starts_with(prefix) {
                if pending.len() > 1024 * 1024 {
                    return;
                }
                if pending.ends_with(b"\x1b\\") {
                    *metadata += 1;
                    out.extend_from_slice(&pending[prefix.len()..pending.len() - 2]);
                    pending.clear();
                }
                break;
            }
            if prefix.starts_with(&pending) {
                break;
            }
            out.push(pending.remove(0));
        }
    }
    out.extend_from_slice(&pending);
}

/// A synthetic stream shaped like a browser's: Kitty tiles with plain output between.
fn kitty_stream(total: usize, nonce: u64) -> Vec<u8> {
    let nonce = nonce.to_string();
    let prefix = format!("\x1b_rex1;{nonce};");
    let pixel: Vec<u8> = [0u8, 0, 0, 0].repeat(64 * 64);
    let tile = format!(
        "\x1b_Ga=T,f=32,s=64,v=64,c=8,r=4,i=1,q=2;{}\x1b\\",
        STANDARD.encode(&pixel)
    );
    let rex = "{\"type\":\"resize\",\"cols\":120,\"rows\":40}";
    let mut stream = Vec::with_capacity(total + 1024);
    while stream.len() < total {
        stream.extend_from_slice(b"\x1b[38;5;250mplain terminal output \x1b[0m\r\n");
        stream.extend_from_slice(tile.as_bytes());
        stream.extend_from_slice(prefix.as_bytes());
        stream.extend_from_slice(rex.as_bytes());
        stream.extend_from_slice(b"\x1b\\");
    }
    stream.truncate(total);
    stream
}

#[test]
#[ignore]
fn hot_path_apc_parser_64_mib() {
    let stream = kitty_stream(64 * 1024 * 1024, 7);
    let prefix = b"\x1b_rex1;7;".to_vec();
    let mut out = Vec::new();
    let mut metadata = 0;
    let start = Instant::now();
    apc_before(&prefix, &stream, &mut out, &mut metadata);
    let before = start.elapsed();
    report(
        "apc_parser 64 MiB",
        format!(
            "{:.0} ms, {:.0} MB/s",
            before.as_secs_f64() * 1000.,
            stream.len() as f64 / before.as_secs_f64() / 1e6
        ),
        {
            let mut parser = ApcParser::new(7);
            let start = Instant::now();
            let mut bytes = 0;
            parser
                .feed_with(&stream, |chunk| {
                    match chunk {
                        Chunk::Output(output) => bytes += output.len(),
                        Chunk::Metadata(_) => {}
                    }
                    Ok(())
                })
                .unwrap();
            let after = start.elapsed();
            assert!(bytes > 0);
            format!(
                "{:.0} ms, {:.0} MB/s",
                after.as_secs_f64() * 1000.,
                stream.len() as f64 / after.as_secs_f64() / 1e6
            )
        },
    );
}

// ---------------------------------------------------------------- shortcuts

fn bench_workspace() -> Workspace {
    let (ws, _rx) = tabbed_workspace("single");
    ws
}

/// The hint scan this replaced, run through the same effective list every lookup.
fn chords_before(ws: &Workspace, action: &str, args: &Value) -> Vec<Vec<String>> {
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
        .map(|s| s.reply.actions.as_slice())
        .unwrap_or(&[]);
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
                b.binding.mode.is_none()
                    && compatibility::alias(&b.binding.action).is_some_and(|(name, alias_args)| {
                        name == action && (alias_args == *args || empty(&alias_args) && empty(args))
                    })
            })
        })
        .and_then(|b| b.chords.as_ref())
        .map(|chords| chords.iter().map(|c| c.keycaps()).collect())
        .unwrap_or_default()
}

#[test]
#[ignore]
fn hot_path_shortcut_lookups() {
    let mut ws = bench_workspace();
    ws.hosts[0].model.keymap = Some(Arc::new(rex_rune::connection::keymap::Snapshot {
        generation: 1,
        reply: Default::default(),
        resolved: actions::resolve(&Overrides::parse(&json!([
            {"keys": "ctrl+shift+1", "action": "client.settings"},
            {"keys": "ctrl+shift+2", "action": actions::FOCUS_HISTORY_REVERSE, "args": {"scope": "any"}},
        ]))),
    }));
    ws.keymap_generation = 1;
    let lookups: Vec<(&str, Value)> = vec![
        ("client.palette.toggle", Value::Null),
        ("client.settings", Value::Null),
        ("client.tab.new", Value::Null),
        ("pane.split", json!({"direction": "best_fit"})),
        ("pane.focus", json!({"direction": "left"})),
        ("session.switch", Value::Null),
        (actions::FOCUS_HISTORY_REVERSE, Value::Null),
        (actions::SEARCH, Value::Null),
        ("client.tab.next", Value::Null),
        ("pane.zoom", Value::Null),
        ("client.sidebar.toggle", Value::Null),
    ];
    const FRAMES: usize = 10_000;
    let start = Instant::now();
    let mut found = 0;
    for _ in 0..FRAMES {
        for (action, args) in &lookups {
            found += chords_before(&ws, action, args).len();
        }
    }
    let before = start.elapsed();
    let start = Instant::now();
    for _ in 0..FRAMES {
        for (action, args) in &lookups {
            found += ws.shortcut_chords(action, args).len();
        }
    }
    let after = start.elapsed();
    assert!(found > 0);
    report(
        "shortcut lookups (11 per frame)",
        format!("{:.1} us/frame", before.as_secs_f64() * 1e6 / FRAMES as f64),
        format!("{:.1} us/frame", after.as_secs_f64() * 1e6 / FRAMES as f64),
    );
}

// ---------------------------------------------------------------- frame pipeline

/// A pane with `tiles` Kitty images on a large terminal, fed `frames` scroll frames.
fn tile_frame_bench(tiles: u32, frames: usize) {
    let cache = rune::ImageCache::new(Arc::new(|| {}));
    let mut terminal = ghostty_vt::Terminal::new(ghostty_vt::TerminalOptions {
        cols: 180,
        rows: 50,
        ..Default::default()
    })
    .unwrap();
    terminal.resize(180, 50, 8, 16).unwrap();
    rex_rune::terminal::graphics::install_decoder().unwrap();
    rex_rune::terminal::graphics::configure(&mut terminal).unwrap();
    // 256x256 opaque tiles, as a browser sends them.
    let pixel: Vec<u8> = [12u8, 34, 56, 255].repeat(256 * 256);
    let data = STANDARD.encode(&pixel);
    for id in 1..=tiles {
        terminal.vt_write(
            format!("\x1b[{id};1H\x1b_Ga=T,f=32,s=256,v=256,c=16,r=8,i={id},q=2;{data}\x1b\\")
                .as_bytes(),
        );
    }
    terminal.vt_write(&vec![b'x'; 180 * 50]);
    let connection = Connection {
        model: Default::default(),
        commands: TerminalSender::new(flume::unbounded().0, "s".into(), "block:bench".into()),
        wake: flume::unbounded().1,
    };
    // Before: a renderer with no row cache and every tile through `ImageCache::rgba`.
    let start = Instant::now();
    for frame in 0..frames {
        terminal.vt_write(format!("\x1b[50;1Hscroll {frame}").as_bytes());
        let mut renderer = Renderer::new().unwrap();
        let framed = renderer.frame(&terminal).unwrap();
        for image in &framed.images {
            let pixels = &image.pixels;
            let _ = cache.rgba(pixels.width, pixels.height, Arc::clone(&pixels.rgba));
        }
        let mut hashed = 0u64;
        for row in &framed.cells {
            let mut hasher = std::collections::hash_map::DefaultHasher::new();
            for cell in row.iter() {
                rex_rune::terminal::cell_hash(cell, &mut hasher);
            }
            hashed = hashed.wrapping_add(std::hash::Hasher::finish(&hasher));
        }
        assert!(hashed != 0 || frame + 1 < frames);
    }
    let before = start.elapsed();
    // After: one renderer with its row cache, in-place shared handles, and one hash per row.
    let mut renderer = Renderer::new().unwrap();
    let mut term = crate::app::term::Term::new(connection.clone());
    {
        let mut model = connection.model.lock().unwrap();
        model.connected = true;
        model.frame = Some(Arc::new(renderer.frame(&terminal).unwrap()));
    }
    term.refresh();
    let start = Instant::now();
    for frame in 0..frames {
        terminal.vt_write(format!("\x1b[50;1Hscroll {frame}").as_bytes());
        let framed = Arc::new(renderer.frame(&terminal).unwrap());
        {
            let mut model = connection.model.lock().unwrap();
            model.frame = Some(Arc::clone(&framed));
        }
        term.refresh();
        term.cache_images(Some(&cache));
        let mut hashed = 0u64;
        for hash in &framed.row_hashes {
            hashed = hashed.wrapping_add(*hash);
        }
        assert!(hashed != 0 || frame + 1 < frames);
    }
    let after = start.elapsed();
    report(
        &format!("frame pipeline 180x50, {tiles} changed tiles x {frames} frames"),
        format!(
            "{:.2} ms/frame",
            before.as_secs_f64() * 1000. / frames as f64
        ),
        format!(
            "{:.2} ms/frame",
            after.as_secs_f64() * 1000. / frames as f64
        ),
    );
}

#[test]
#[ignore]
fn hot_path_frame_pipeline() {
    tile_frame_bench(30, 120);
}

#[test]
#[ignore]
fn hot_path_tile_handles_only() {
    // The image half alone: what a changed tile costs before and after.
    let cache = rune::ImageCache::new(Arc::new(|| {}));
    let bytes: Arc<[u8]> = Arc::from([7u8, 8, 9, 255].repeat(256 * 256));
    const TILES: usize = 300;
    let start = Instant::now();
    for _ in 0..TILES {
        let _ = cache.rgba(256, 256, Arc::clone(&bytes));
    }
    let before = start.elapsed();
    let handle = rune::Pixels::from_shared(256, 256, Arc::clone(&bytes));
    let start = Instant::now();
    for _ in 0..TILES {
        handle.set_shared(256, 256, Arc::clone(&bytes));
    }
    let after = start.elapsed();
    report(
        "256x256 tile handle (300)",
        format!("{:.3} ms", before.as_secs_f64() * 1000.),
        format!("{:.3} ms", after.as_secs_f64() * 1000.),
    );
}

// ---------------------------------------------------------------- publishing

#[test]
#[ignore]
fn hot_path_sync_publish_pacing() {
    // A program that finishes a synchronized update whenever it likes. Before, a frame
    // waited for the next 16 ms coalescing tick. After, a finished update draws at once
    // with the floor in `SYNC_END_PUBLISH_MIN`, while any other update still waits for
    // the 8 ms tick.
    let before_tick = Duration::from_millis(16);
    let after_tick = Duration::from_millis(8);
    let floor = rex_rune::connection::SYNC_END_PUBLISH_MIN;
    let per_second = |tick: Duration, floor: Option<Duration>| {
        let bound = floor.map_or(tick, |floor| floor.min(tick));
        1000 / bound.as_millis().max(1)
    };
    report(
        "sync-end publishes per second",
        format!(
            "{} frames, up to {} ms late",
            per_second(before_tick, None),
            before_tick.as_millis()
        ),
        format!(
            "{} frames, up to {} ms late",
            per_second(after_tick, Some(floor)),
            floor.as_millis()
        ),
    );
    // The unclosed-hold safety net is unchanged and still bounds a program that never
    // ends its update.
    assert_eq!(
        rex_rune::terminal::RENDER_HOLD_LIMIT,
        Duration::from_secs(1)
    );
}
