# Vendored Rune: window-chrome additions

`crates/rune`, `crates/rune-motion`, `crates/rune-staging`, `crates/rune-taffy` and
`crates/procwatch` are [anomalyco/rune](https://github.com/anomalyco/rune) at
`d70929a4dae263d16d2e8088e7bfe53f58f619ad` (MIT, see `LICENSE`), with the changes below.
The only manifest changes are replacing `edition.workspace`/`license.workspace` with their
values and dropping `[lints] workspace = true`, since these crates sit outside Rune's
workspace. `rune-taffy` (the layout store `rune` depends on) is an unpatched snapshot.
`procwatch` is an optional dependency of `rune` (the `frame-profile` feature).

`rune-kit`, `rune-highlights` and `rune-theme-opencode` still come from the same git
revision. The root `Cargo.toml` patches `rune`, `rune-motion` and `rune-staging` to these
paths so the whole dependency graph sees a single `rune`. Nothing outside the vendored
`rune` depends on `rune-taffy` or `procwatch`, so they need no `[patch]` entry.

## Changes

- `WindowHandle::drag_preview(content_key, heading_key)` captures rendered elements
  once into a bounded 256 × 224 pt native cursor thumbnail. It follows the existing
  pointer grab beyond the source on X11 and Wayland, without a second toplevel or
  client-positioned Wayland window. Missing content produces a heading-only card.
  The resource belongs to one gesture, respects display scale, and clears on release,
  blur, explicit `clear_drag_preview()` or window closure. Normal cursor caching is
  invalidated on clear. Rex's private pointer checks capture the actual cursor on
  X11 and at 150% Wayland scale and verify release opens only the captured tab.

- `WindowHandle::focus_from(source)` requests cross-window activation from a local user
  interaction. On Wayland a private queue on winit's display observes this surface's
  pointer/key presses and requests an XDG token with their real seat and serial (winit
  0.30's request omits them). Input is observed from window creation; the queue is
  pumped without blocking each event-loop turn. Tokens go to the existing target
  surface. One pending request per source, exact token matching and a two-second
  input/response lifetime prevent stale activation; each serial is consumed once. Closed
  targets are never recreated. Other platforms use normal activation; compositor policy
  still decides focus. Handle routing has a unit test; Rex's private tab tear-off
  acceptance checks the resulting native focus on X11 and Wayland.

- `Runtime::physical_key_input` is public so Rex's headless tests can inject the native
  physical/logical pair, base character, repeat and release without scripts or private
  runtime access. No dispatch behavior changes. `src/app/physical_input_tests.rs` checks
  base/code/modifier delivery, repeat reporting and release routing through this API.

Rex runs in a borderless window and draws its own chrome: resize bands, a drag region and
the window manager's menu on right-click. It has no minimize or maximize buttons;
`examples/chrome_spike.rs` exercises those. A borderless Linux window cannot minimize,
edge-resize or open the window manager's menu, and its view cannot tell whether it is
maximized. The patch adds the following without changing existing behavior on macOS
(maximizing is `Tx::toggle_maximized`, which Rune has):

- `Cx::window_maximized()`, refreshed on every `Resized`; the view re-runs when it changes.
- `Tx::minimize()` works on borderless windows off macOS (used by the spike only).
- `El::window_resize(WindowEdge)` (winit `drag_resize_window`, started inside the press),
  `WindowEdge`, `TitlebarAction::Resize` and `Cursor::ResizeEdge(WindowEdge)`.
- `Tx::show_window_menu(x, y)` (winit `show_window_menu`; Wayland and Windows only in winit).
- Off macOS, a `window_drag` press waits for 3pt of travel before `drag_window`, so the
  region's double-click (maximize) still reaches Rune: an X11 move grab otherwise takes the
  second press.
- `set_app_icon()` registers a native window icon on Linux, decoding any image the `image`
  dependency reads into unmodified RGBA before startup. All top-level windows opened after
  the call receive it through `WindowOptions`. This supplies X11's `_NET_WM_ICON` for task
  lists that do not resolve desktop-file icons; Wayland still uses the app ID and the
  installed desktop entry. Invalid images return `Err`. macOS and Windows keep Rune's own
  `set_app_icon`.
- `El::no_wrap()` for styled display text without ellipsis or fade. Rex owns terminal line
  breaks, so fractional-DPI width rounding must not wrap a text run onto another row
  (`rich()` turns wrapping on).
- Native dead keys are retained as `Key::Dead` events instead of being dropped, so terminal
  clients can send their physical press and `composing` state before the completed text.
  A completed key carries winit's composed text, so a dead key followed by Space types its
  accent rather than a space. Headless scripts accept
  `{"type":"key","dead":"~","code":"backquote"}` for this path.
- `text::set_app_font_paths()` and `TextSystem::new_with_paths()` register native font files by
  path, so large system fonts stay memory-mapped instead of being copied into process-lifetime
  byte buffers. Symbol and math fallbacks go through the same per-file cache as CJK and script
  fallbacks, so a file the app registered is not loaded twice. The embedded-font API is
  unchanged.
- The Linux symbol fallback accepts both `Noto Sans Symbols 2` and `Noto Sans Symbols2`
  as family names for the installed font, so symbols such as `⏵` can use it.
- A paint the system was asked for and never delivered is painted by the loop once it has
  waited `STARVE` (`window/redraw.rs`, `any_host.rs`), on Wayland as on Windows. winit
  withholds `RedrawRequested` while a frame callback is outstanding, and a compositor only
  answers a callback once it has drawn the surface; one requested for a surface that leaves the
  screen before that (a workspace switch, a move to another output, a fullscreen window over
  it, a sleeping display) is never answered, so the window stopped redrawing for good, with
  every later `request_redraw` dropped by winit's single latch and nothing left to wake the loop.
  The ask now also gives the loop a wake deadline (`Win::redraw_deadline`), and the paint the
  loop runs itself first calls winit's `Window::reset_frame_callback` (Rex's vendored winit,
  `vendor/winit/README.md`), so the present that follows requests a fresh callback and the
  window is throttled again. A hidden, covered or minimized window keeps sleeping: it cannot
  paint, and a surface that is really not drawable backs off through `Missed` as before.
  `window/redraw.rs` has the state test.

- A window resuming from a compositor suspension draws the frame it owes behind a fresh frame
  callback (`window/sight.rs`, `resume`). winit reports the resume from the `xdg_toplevel.configure`
  that carries it, before the resumed surface has a buffer, and it holds `RedrawRequested` back
  while a callback is outstanding; the one requested before the suspension is never answered.
  `Host::set_cover` used to draw at once on resume, which asked the driver for an image of a
  surface the compositor had not brought up. The NVIDIA driver held each `vkAcquireNextImageKHR`
  for 1 to 3 s and failed it, Rune's own backoff retried, and the loop got about 100 ms of
  event-loop time per cycle for minutes: a frozen window whose state read as healthy and
  covered. On resume it now forgets the unanswered callback first (`Window::reset_frame_callback`),
  so winit delivers the redraw it owes and the present asks for a new callback against a ready
  surface. A drawable the window itself refused as occluded (`Cover::Surface`) is retried at
  once, as before, and AppKit keeps drawing at once: its occlusion change means the surface is
  already drawable. `window/sight.rs` has the decision test.

Spike: `examples/chrome_spike.rs` and `scripts/chrome-spike-x11.py`.

Drop this copy once upstream Rune has equivalent APIs.

### A surface that stops giving drawables is replaced

`window/draw.rs`, `window/win.rs` (`STUCK_SURFACE`, `Win::missing_since`), `window/create.rs`,
`window/notes.rs` (`FrameNote::SurfaceReplaced`). After a display sleeps and wakes, NVIDIA under
Hyprland can leave a window's Vulkan surface giving no drawable for good: every
`get_current_texture` times out, the window keeps asking, and nothing reaches the screen until the
app restarts. A shown window whose surface has given no drawable for 3 s now marks it lost
(`surface_ok = false`), and the next frame replaces the surface and device through the existing
`replace_lost_surface`, as a restart would. Debug builds take `RUNE_TEST_STUCK_SURFACE=<secs>` to
make the first surface stuck from that many seconds after start, for the lab check
(`scripts/stuck-surface-check.py`).

A display that is asleep gives no drawable either, and a new surface can't draw there. Replacing on
the timer alone remade the device every few seconds all night (16,016 times) until the driver ran
out of memory and the window's textures were lost. So a replacement happens once (`StuckSurface`),
and the next only after a frame presents, after focus or input (which a sleeping display doesn't
get), or after a minute. `RUNE_TEST_ASLEEP=<secs>` (debug) keeps every surface stuck for that long,
as a sleeping display does; the lab check runs it for 120 and 200 s.

### A pointer move that changes nothing draws nothing

`window/events.rs`, `runtime/motion/live_latch.rs`. A pointer moving over a terminal presented a
frame on every move (about 65 a second) though nothing on screen changed. Two things forced it: a
`CursorMoved` marked the next frame not quiet, so it never compared its built instances with the
last frame's (`Presented::unchanged`); and a `live_only` handler set `live_dirty`, which made
`live_pending` true with no live value bound, so every such frame counted as moving. A move with
no button held now asks for a quiet frame, and `live_dirty` counts as pending only when a live
value is bound. Measured with `scripts/perf-bench.py` (pointer sweeping the window): 65.7 to 13.7
frames a second. `scripts/hover-check.py` checks that hover feedback still draws.

### A stuck surface is replaced on the same device

`window/create.rs` (`Host::resurface`), `window/win.rs` (`Win::stuck_replace`), `window/notes.rs`
(`FrameNote::Resurfaced`). A surface replaced because it gave no drawable gets a new
`wgpu::Surface` on the device it already has, instead of a new device too. Making the device again
asks the compositor about every adapter, which once held the UI thread 21 s after a display woke,
and it drops every texture the window draws with. A device that is lost, or a new surface that
won't take the old configuration, still goes through `reattach`.

### A present the compositor never shows replaces the surface

`window/any_host.rs` (`Host::check_unshown`, `unshown_deadline`), `window/win.rs`
(`UNSHOWN_FRAME`, `Win::unanswered_since`, `Win::unshown_stuck`), `window/draw.rs`. After a
workspace switch on NVIDIA/Hyprland, frames went on presenting and nothing reached the screen until
something else made the compositor draw. On Wayland a shown window whose presents the compositor
hasn't answered for 2 s (no callback answered since, `Window::frame_callbacks_answered`, vendored
winit) now replaces its surface
on the same device, once; again only after an answered frame, input or focus, or a minute, so a
window on a hidden workspace (never answered, correctly) doesn't churn.

### Mailbox presentation on Linux

`window.rs` (`present_mode`). Under FIFO, a present on NVIDIA/Wayland while the display is off
waits inside the driver for the compositor (the UI thread sat in `vkQueuePresentKHR` ->
`wl_display_dispatch_queue` for 20 s and more), and the window often stayed frozen after the
display woke: 4 of 6 runs of a 45 s display-off in Rex Linux's lab
(`scripts/stuck-surface-check.py <app> <dir> 45`), against 0 of 6 with mailbox. Mailbox replaces a
waiting frame instead of queueing behind it, and frames are still paced by Wayland frame callbacks,
so the frame rate is unchanged (`scripts/perf-bench.py`). Linux takes mailbox when the driver offers
it and otherwise keeps `AutoVsync`; `RUNE_PRESENT_MODE=fifo|mailbox|immediate|auto` overrides it.
