//! GPU handles for Kitty images: shared pixels, in-place updates and slot recycling.
use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};
use rex_rune::connection::{Connection, TerminalSender};

/// A Kitty RGBA image, `c=4` cells wide and `r=2` tall, one flat colour.
fn kitty(id: u32, width: u32, height: u32, pixel: [u8; 4]) -> Vec<u8> {
    let data: Vec<u8> = pixel.repeat((width * height) as usize);
    format!(
        "\x1b_Ga=T,f=32,s={width},v={height},c=4,r=2,i={id},q=2;{}\x1b\\",
        STANDARD.encode(data)
    )
    .into_bytes()
}

/// One pane fed through the real decoder, renderer and cache, as the app drives it.
struct Pane {
    connection: Connection,
    terminal: ghostty_vt::Terminal,
    renderer: rex_rune::terminal::Renderer,
    cache: rune::ImageCache,
    term: Term,
    frames: usize,
}

impl Pane {
    fn new(output: &[u8]) -> Self {
        let connection = Connection {
            model: Default::default(),
            commands: TerminalSender::new(flume::unbounded().0, "s".into(), "block:image".into()),
            wake: flume::unbounded().1,
        };
        let mut terminal = ghostty_vt::Terminal::new(ghostty_vt::TerminalOptions {
            cols: 20,
            rows: 6,
            ..Default::default()
        })
        .unwrap();
        // Cell pixel size decides a placement's on-screen size; zero means not drawn.
        terminal.resize(20, 6, 8, 16).unwrap();
        rex_rune::terminal::graphics::install_decoder().unwrap();
        rex_rune::terminal::graphics::configure(&mut terminal).unwrap();
        terminal.vt_write(output);
        let mut pane = Self {
            connection: connection.clone(),
            terminal,
            renderer: rex_rune::terminal::Renderer::new().unwrap(),
            cache: rune::ImageCache::new(Arc::new(|| {})),
            term: Term::new(connection),
            frames: 0,
        };
        pane.frame();
        pane
    }

    /// Decode output into a frame and cache its images, as the workspace does each frame.
    fn show(&mut self, output: &[u8]) {
        self.terminal.vt_write(output);
        self.frame();
    }

    fn frame(&mut self) {
        let frame = self.renderer.frame(&self.terminal).unwrap();
        {
            let mut model = self.connection.model.lock().unwrap();
            model.connected = true;
            model.control_connected = true;
            model.frame = Some(Arc::new(frame));
        }
        self.term.refresh();
        self.term.cache_images(Some(&self.cache));
        self.frames += 1;
    }

    fn images(&self) -> &Vec<TermImage> {
        &self.term.frame.as_ref().expect("a frame").images
    }

    fn screen(&self) -> i32 {
        self.images()[0].pixels.screen
    }

    /// Rune's handle identity and generation, as its `Debug` prints them
    /// (`Pixels(3, 4x4, gen 1)`).
    fn handle(&self, id: u32) -> (u64, u32, u32, u64) {
        handle(
            &self
                .term
                .images
                .get(&(self.screen(), id))
                .expect("cached image")
                .texture,
        )
    }
}

fn handle(pixels: &rune::Pixels) -> (u64, u32, u32, u64) {
    let debug = format!("{pixels:?}");
    let inside = debug
        .strip_prefix("Pixels(")
        .and_then(|rest| rest.strip_suffix(')'))
        .expect("Rune Pixels debug shape");
    let parts: Vec<&str> = inside.split(", ").collect();
    let id: u64 = parts[0].parse().expect("handle id");
    let (width, height) = parts[1].split_once('x').expect("size");
    let generation: u64 = parts[2]
        .strip_prefix("gen ")
        .expect("generation")
        .parse()
        .expect("generation number");
    (
        id,
        width.parse().expect("width"),
        height.parse().expect("height"),
        generation,
    )
}

#[test]
fn a_new_image_takes_a_shared_handle_the_next_frame_keeps() {
    let mut pane = Pane::new(&kitty(1, 4, 4, [255, 0, 0, 255]));
    assert_eq!(pane.images().len(), 1);
    assert_eq!(pane.term.images.len(), 1);
    let (id, width, height, generation) = pane.handle(1);
    assert_eq!((width, height), (4, 4));
    assert_eq!(generation, 1, "a shared handle is ready at once");
    assert!(
        matches!(pane.screen(), 0 | 1),
        "the image is keyed by its own screen"
    );

    // The same image on the next frame rewrites nothing.
    pane.show(b"");
    assert_eq!(pane.handle(1), (id, width, height, generation));

    // New pixels for the same protocol id update the same handle in place.
    pane.show(&kitty(1, 4, 4, [0, 0, 255, 255]));
    let (new_id, width, height, new_generation) = pane.handle(1);
    assert_eq!(
        (new_id, width, height),
        (id, 4, 4),
        "the handle, its atlas slot and its node identity survive"
    );
    assert_eq!(
        new_generation,
        generation + 1,
        "the replacement bytes were published"
    );
    assert_eq!(pane.term.images.len(), 1);
    assert_eq!(
        pane.images()[0].pixels.rgba.as_ref(),
        [0u8, 0, 255, 255].repeat(16)
    );
}

#[test]
fn an_evicted_image_hands_its_slot_to_a_new_one_of_its_size() {
    let mut pane = Pane::new(&kitty(1, 4, 4, [255, 0, 0, 255]));
    let (first, _, _, _) = pane.handle(1);

    // Image 1 goes away and image 2 of the same size arrives in the same frame.
    pane.show(
        &[
            b"\x1b_Ga=d,d=i,i=1,q=2\x1b\\".to_vec(),
            kitty(2, 4, 4, [0, 255, 0, 255]),
        ]
        .concat(),
    );
    assert_eq!(pane.term.images.len(), 1, "the evicted handle is dropped");
    assert_eq!(pane.images().len(), 1);
    assert_eq!(pane.images()[0].pixels.id, 2);
    let (second, width, height, _) = pane.handle(2);
    assert_eq!(
        second, first,
        "a new image of the evicted image's size takes its slot"
    );
    assert_eq!((width, height), (4, 4));

    // A different size gets a handle of its own.
    pane.show(
        &[
            b"\x1b_Ga=d,d=i,i=2,q=2\x1b\\".to_vec(),
            kitty(3, 8, 8, [0, 0, 255, 255]),
        ]
        .concat(),
    );
    let (third, width, height, _) = pane.handle(3);
    assert_ne!(third, second, "another size is another handle");
    assert_eq!((width, height), (8, 8));
    assert_eq!(pane.term.images.len(), 1);
}

#[test]
fn an_empty_frame_drops_every_handle() {
    let mut pane = Pane::new(
        &[
            kitty(1, 4, 4, [255, 0, 0, 255]),
            kitty(2, 4, 4, [0, 255, 0, 255]),
        ]
        .concat(),
    );
    assert_eq!(pane.term.images.len(), 2);
    pane.show(b"\x1b_Ga=d,d=A,q=2\x1b\\");
    assert!(pane.images().is_empty());
    assert!(pane.term.images.is_empty());
    // And with no cache at all.
    pane.term.cache_images(None);
    assert!(pane.term.images.is_empty());
}

#[test]
fn large_images_take_the_cache_mip_chain_instead_of_the_shared_path() {
    let cache = rune::ImageCache::new(Arc::new(|| {}));
    // 2048 is the largest side Rune's shared path takes; one more is the cache's.
    let small = ImagePixels {
        screen: 0,
        id: 1,
        generation: 1,
        width: 2048,
        height: 1,
        rgba: Arc::from(vec![0u8; 2048 * 4]),
    };
    let large = ImagePixels {
        width: 2049,
        ..small.clone()
    };
    assert!(shares_pixels(&small));
    assert!(!shares_pixels(&large));
    let shared = image_texture(&cache, &small);
    assert_eq!(shared.size(), (2048, 1));
    // The cache's own handle is not ready until its worker has premultiplied the image.
    let cached = image_texture(&cache, &large);
    assert_eq!(cached.size(), (0, 0));
}

#[test]
fn large_image_in_place_update_never_poisons_image_cache() {
    let mut pane = Pane::new(&kitty(1, 2049, 1, [255, 0, 0, 255]));
    let red_rgba = Arc::clone(&pane.images()[0].pixels.rgba);
    let red_entry = pane.cache.rgba(2049, 1, Arc::clone(&red_rgba));
    let (red_id, _, _, _) = handle(red_entry.pixels());
    assert_eq!(pane.handle(1).0, red_id);
    assert!(!pane.term.images[&(pane.screen(), 1)].shared);

    // Replacing the same protocol id with new large pixels must obtain a fresh
    // cache handle instead of calling set_shared on Rune's ImageCache entry.
    pane.show(&kitty(1, 2049, 1, [0, 0, 255, 255]));
    let blue_rgba = Arc::clone(&pane.images()[0].pixels.rgba);
    let blue_entry = pane.cache.rgba(2049, 1, Arc::clone(&blue_rgba));
    let (blue_id, _, _, _) = handle(blue_entry.pixels());
    assert_ne!(
        blue_id, red_id,
        "distinct large images have distinct cache handles"
    );
    assert_eq!(pane.handle(1).0, blue_id);
    assert!(!pane.term.images[&(pane.screen(), 1)].shared);
    assert_eq!(
        handle(pane.cache.rgba(2049, 1, red_rgba).pixels()).0,
        red_id,
        "the original ImageCache entry stays intact"
    );
}

#[test]
fn transitions_across_the_shared_image_ceiling_never_reuse_handles() {
    let mut pane = Pane::new(&kitty(1, 4, 4, [255, 0, 0, 255]));
    let (small_id, _, _, _) = pane.handle(1);
    assert!(pane.term.images[&(pane.screen(), 1)].shared);

    // Growing past 2048 px switches from a private shared handle to Rune's ImageCache.
    pane.show(&kitty(1, 2049, 1, [0, 255, 0, 255]));
    let large_rgba = Arc::clone(&pane.images()[0].pixels.rgba);
    // Keep a live ImageCache handle (as another pane sharing this image would) so
    // the cache entry stays resident across the transition back to <= 2048 px.
    let large_entry = pane.cache.rgba(2049, 1, Arc::clone(&large_rgba));
    let large_cache_id = handle(large_entry.pixels()).0;
    let (large_id, _, _, _) = pane.handle(1);
    assert_ne!(large_id, small_id);
    assert_eq!(large_id, large_cache_id);
    assert!(!pane.term.images[&(pane.screen(), 1)].shared);

    // Shrinking back under 2048 px switches back to a fresh private shared handle
    // without overwriting the ImageCache handle to 4x4.
    pane.show(&kitty(1, 4, 4, [0, 0, 255, 255]));
    let (back_small_id, width, height, _) = pane.handle(1);
    assert_ne!(back_small_id, large_id);
    assert_eq!((width, height), (4, 4));
    assert!(pane.term.images[&(pane.screen(), 1)].shared);
    let still_large = pane.cache.rgba(2049, 1, large_rgba);
    assert_eq!(handle(still_large.pixels()).0, large_cache_id);
    assert_ne!(
        still_large.pixels().size(),
        (4, 4),
        "the cached large handle was never overwritten with the small tile's size"
    );
}

#[test]
fn evicted_large_image_is_never_recycled() {
    let mut pane = Pane::new(&kitty(1, 2049, 1, [255, 0, 0, 255]));
    let red_rgba = Arc::clone(&pane.images()[0].pixels.rgba);
    // Keep the ImageCache entry alive as another consumer would while this pane evicts it.
    let red_entry = pane.cache.rgba(2049, 1, Arc::clone(&red_rgba));
    let (first_id, _, _, _) = pane.handle(1);
    assert_eq!(handle(red_entry.pixels()).0, first_id);
    assert!(!pane.term.images[&(pane.screen(), 1)].shared);

    // Evict image 1 and introduce image 2 with the exact same >2048 px dimensions.
    pane.show(
        &[
            b"\x1b_Ga=d,d=i,i=1,q=2\x1b\\".to_vec(),
            kitty(2, 2049, 1, [0, 255, 0, 255]),
        ]
        .concat(),
    );
    let (second_id, _, _, _) = pane.handle(2);
    assert_ne!(
        second_id, first_id,
        "an evicted ImageCache handle must never be recycled via set_shared"
    );
    assert!(!pane.term.images[&(pane.screen(), 2)].shared);
    assert_eq!(
        handle(pane.cache.rgba(2049, 1, red_rgba).pixels()).0,
        first_id
    );
}
