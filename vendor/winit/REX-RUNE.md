# Vendored winit

`Cargo.toml`, `build.rs`, `LICENSE` and `src/` are the `vendor/winit` directory of
[anomalyco/rune](https://github.com/anomalyco/rune) at `b6370e54e9d383dc86559bfcff6ac5f9dedf7acf`:
winit 0.30.13 with Rune's `vendor/winit.patch` (MIT or Apache-2.0, see `LICENSE`). The
manifest drops the example and test targets, whose sources are not copied. The root
`Cargo.toml` patches `winit` to this path instead of Rune's git source; bump the two together.

## Changes

- `Window::reset_frame_callback()` forgets a frame callback the compositor never answered.
  On Wayland winit withholds `WindowEvent::RedrawRequested` while a callback is outstanding
  (`platform_impl/linux/wayland/event_loop/mod.rs`, `FrameCallbackState::Requested`), and
  only `pre_present_notify` after a present asks for the next one. A compositor answers a
  callback once it has drawn the surface, so one requested for a surface that leaves the
  screen first (a workspace switch, a move to another output, a sleeping display) may never
  be answered, and every later `request_redraw` is dropped by winit's single latch. Nothing
  public reset the state. Rune's host calls it before a paint the loop runs itself and on a
  resume (`vendor/rune/README.md`).
- `Window::frame_callbacks_answered()` counts the callbacks the compositor has answered, so an
  app can tell that frames it presents are not being shown: a count that stops moving while
  the window presents on screen. (Whether one is outstanding says nothing: a window that
  presents continuously always has one.) Rune replaces such a surface (`check_unshown`).
- Debug builds read `WINIT_TEST_DROP_FRAME_CALLBACKS=<from>,<secs>`
  (`wayland/state.rs`): callbacks are dropped for `secs` seconds from `from` seconds after the
  first one, for `scripts/stuck-surface-check.py` (`UNSHOWN=`). Release builds don't contain it.

Every other platform defines both methods as a no-op and `0`. Drop this copy once winit (or
Rune's winit patch) has an equivalent.
