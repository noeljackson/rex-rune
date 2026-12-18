//! Kitty image painting order and row passes, through the real pane view.
use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};
use rex_rune::connection::{Connection, TerminalSender};
use std::sync::Arc;

/// A Kitty RGBA image placed at the cursor, `c=4` cells wide and `r=2` tall.
fn kitty(id: u32, z: Option<i32>) -> Vec<u8> {
    let data: Vec<u8> = [255u8, 0, 0, 255].repeat(16);
    let z = z.map_or_else(String::new, |z| format!(",z={z}"));
    format!(
        "\x1b_Ga=T,f=32,s=4,v=4,c=4,r=2,i={id}{z},q=2;{}\x1b\\",
        STANDARD.encode(data)
    )
    .into_bytes()
}

/// Place the last transmitted image `id` again at the cursor, from row `row`.
fn place(id: u32, row: u16, placement: u32) -> Vec<u8> {
    format!("\x1b[{row};1H\x1b_Ga=p,i={id},p={placement},c=4,r=2,q=2\x1b\\").into_bytes()
}

/// A drawn workspace whose only pane has `output` in its terminal, images included.
fn drawing(output: &[u8]) -> Runtime<Workspace> {
    drawing_terminal(4, output).0
}

fn drawing_terminal(
    rows: u16,
    output: &[u8],
) -> (
    Runtime<Workspace>,
    ghostty_vt::Terminal,
    rex_rune::terminal::Renderer,
    Connection,
) {
    let (mut ws, _rx) = tabbed_workspace("single");
    ws.images = Some(rune::ImageCache::new(Arc::new(|| {})));
    let (sender, _sent) = flume::unbounded();
    let connection = Connection {
        model: Default::default(),
        commands: TerminalSender::new(sender, "s".into(), "block:a".into()),
        wake: flume::unbounded().1,
    };
    let mut terminal = ghostty_vt::Terminal::new(ghostty_vt::TerminalOptions {
        cols: 40,
        rows,
        ..Default::default()
    })
    .unwrap();
    // A placement's on-screen size comes from the cell's pixel size.
    terminal.resize(40, rows, 8, 16).unwrap();
    rex_rune::terminal::graphics::install_decoder().unwrap();
    rex_rune::terminal::graphics::configure(&mut terminal).unwrap();
    terminal.vt_write(output);
    let mut renderer = rex_rune::terminal::Renderer::new().unwrap();
    {
        let mut model = connection.model.lock().unwrap();
        model.connected = true;
        model.control_connected = true;
        model.frame = Some(Arc::new(renderer.frame(&terminal).unwrap()));
    }
    let mut term = crate::app::term::Term::new(connection.clone());
    term.refresh();
    term.cache_images(ws.images.as_ref());
    ws.terminals.insert(ws.term_key("block:a"), term);
    let mut rt = runtime(ws);
    for _ in 0..6 {
        rt.frame(1. / 60.);
    }
    (rt, terminal, renderer, connection)
}

fn layers(rt: &Runtime<Workspace>) -> Vec<i32> {
    let key = rt.state.term_key("block:a");
    let frame = rt.state.terminals.get(&key).unwrap().frame.clone().unwrap();
    frame
        .images
        .iter()
        .map(|image| image.placement.layer)
        .collect()
}

/// The drawn grid's own element keys in paint order: one per row pass and one per image.
fn grid_keys(rt: &Runtime<Workspace>) -> Vec<String> {
    rt.elements()
        .iter()
        .filter(|element| !element.flying && !element.exiting)
        .filter_map(|element| element.path.rsplit('/').next())
        .map(|last| last.replace("%2F", "/").trim_start_matches("#!").to_owned())
        .filter(|key| key.starts_with("gblock:a/r") || key.starts_with("gblock:a/img:"))
        .collect()
}

#[test]
fn an_image_between_the_cells_splits_the_rows_into_two_passes() {
    // Kitty places an image with a negative z below the text, which is layer 1.
    let rt = drawing(&kitty(1, Some(-1)));
    assert_eq!(layers(&rt), [1]);
    let keys = grid_keys(&rt);
    assert_eq!(
        keys,
        [
            "gblock:a/r0:Background",
            "gblock:a/r1:Background",
            "gblock:a/r2:Background",
            "gblock:a/r3:Background",
            "gblock:a/img:1:0",
            "gblock:a/r0:Text",
            "gblock:a/r1:Text",
            "gblock:a/r2:Text",
            "gblock:a/r3:Text",
        ],
        "backgrounds, the image, then the text, in that order"
    );
}

#[test]
fn an_image_above_the_cells_keeps_one_row_pass() {
    let rt = drawing(&kitty(1, Some(1)));
    assert_eq!(layers(&rt), [2]);
    let keys = grid_keys(&rt);
    assert_eq!(
        keys,
        [
            "gblock:a/r0:All",
            "gblock:a/r1:All",
            "gblock:a/r2:All",
            "gblock:a/r3:All",
            "gblock:a/img:1:0",
        ],
        "one pass of rows, then the image above them"
    );
}

#[test]
fn placements_keep_stable_keys_and_paint_in_order() {
    // The same image placed three times on rows 2, 3 and 4 of a 6-row grid:
    // each placement has its own key, by occurrence.
    let thrice = [
        b"\x1b[2;1H".to_vec(),
        kitty(7, Some(1)),
        place(7, 3, 2),
        place(7, 4, 3),
    ]
    .concat();
    let (mut rt, mut terminal, mut renderer, connection) = drawing_terminal(6, &thrice);
    assert_eq!(layers(&rt), [2, 2, 2]);
    let rows_before: Vec<i32> = {
        let key = rt.state.term_key("block:a");
        rt.state.terminals[&key]
            .frame
            .as_ref()
            .unwrap()
            .images
            .iter()
            .map(|image| image.placement.cell[1])
            .collect()
    };
    let keys = grid_keys(&rt);
    let images: Vec<&str> = keys
        .iter()
        .map(String::as_str)
        .filter(|key| key.contains("/img:"))
        .collect();
    assert_eq!(
        images,
        ["gblock:a/img:7:0", "gblock:a/img:7:1", "gblock:a/img:7:2"],
        "a placement's key names its image and which placement of it, never its position"
    );
    // Scrolling the grid up by one row moves every placement without renumbering its key.
    terminal.vt_write(b"\x1b[6;1H\r\n");
    {
        let mut model = connection.model.lock().unwrap();
        model.frame = Some(Arc::new(renderer.frame(&terminal).unwrap()));
    }
    let key = rt.state.term_key("block:a");
    let rows_after: Vec<i32> = {
        let ws = &mut rt.state;
        let term = ws.terminals.get_mut(&key).unwrap();
        term.refresh();
        term.cache_images(ws.images.as_ref());
        term.frame
            .as_ref()
            .unwrap()
            .images
            .iter()
            .map(|image| image.placement.cell[1])
            .collect()
    };
    assert_eq!(rows_after.len(), rows_before.len());
    assert_ne!(rows_after, rows_before, "scrolling moved the placements");
    for _ in 0..3 {
        rt.frame(1. / 60.);
    }
    let after = grid_keys(&rt);
    let images: Vec<&str> = after
        .iter()
        .map(String::as_str)
        .filter(|key| key.contains("/img:"))
        .collect();
    assert_eq!(
        images,
        ["gblock:a/img:7:0", "gblock:a/img:7:1", "gblock:a/img:7:2"]
    );
}
