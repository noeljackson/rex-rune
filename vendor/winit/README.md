# Vendored winit: reset a frame callback the compositor never answered, and report `SUSPENDED`

This is [`winit`](https://github.com/rust-windowing/winit) 0.30.13 from crates.io
(`Cargo.toml`, `src/`, `build.rs`; MIT or Apache-2.0, see `LICENSE`), with two additions.
`Cargo.toml.orig` is kept for reference; Cargo builds from `Cargo.toml`.

Upstream file hashes (sha256), so a bump can tell what changed:

```
2aeb741d47b763ee198ca915c330a6bf0b1fc094dd69357e80278b7852289c61  Cargo.toml
924aead3c0bd3e446e8ee51193c636916f8b0b9d2cbb964e81e160db0f07a2ec  src/lib.rs
30b6c00aa143046e4b1d7277e5fd08ae7ef7f7f084b0c0e62c89e0dda8a5c6c2  src/platform_impl/linux/wayland/window/mod.rs
d09f9c19235a36d0a0068eb82428a27e3a4f318f31925368e573310ae791030a  src/platform_impl/linux/wayland/window/state.rs
dd1ceefa859550fb109460ff9b536307dfa457069899244da0220c0a81267edb  src/platform_impl/linux/wayland/event_loop/mod.rs
18beef206a1d0a1cf72ac65b1cefb4984bc204ca0638ecbbe2cb2c8d316422c9  src/platform_impl/linux/wayland/state.rs
```

## Change

- `Window::reset_frame_callback()` forgets a frame callback the compositor never
  answered. On Wayland, winit withholds `WindowEvent::RedrawRequested` while a frame
  callback is outstanding (`platform_impl/linux/wayland/event_loop/mod.rs`,
  `FrameCallbackState::Requested`), and only `pre_present_notify` after a present asks
  for the next one. A compositor answers a callback once it has drawn the surface, so a
  callback requested for a surface that leaves the screen before that (a workspace
  switch, a move to another output, a fullscreen window covering it, a sleeping
  display) may never be answered. winit then keeps holding the redraw back forever, and
  `request_redraw` is a single latch, so every later request is dropped without waking
  the loop: the window stops redrawing until some unrelated event arrives. Nothing
  public resets the state; this does, so the next `pre_present_notify` sends a fresh
  `wl_surface.frame`. A late `done` for the old callback is delivered as usual and
  leaves the state consistent (it was already reset).

  The other platforms define the method as a no-op, since they use no frame callbacks.

- `xdg_toplevel` v6 `SUSPENDED` is reported as `WindowEvent::Occluded` (backported from Rune
  upstream `4b84c8bbf`, "fix(wayland): map xdg_toplevel v6 SUSPENDED to Occluded"). Stock winit
  stores the state but emits no event, so an app is never told its window left the screen when
  the compositor suspends it (a workspace switch, a minimize). `WindowState::configure` now
  returns `ConfigureOutcome { resized, occluded }`; `suspended_occlusion_transition` yields
  `Some(true)`/`Some(false)` only when the suspended state actually changes (never below
  xdg-shell v6); the event loop pushes the event in wire order (`push_configure_occlusion`).
  Without it Rune kept drawing to the suspended surface, and each `vkAcquireNextImageKHR`
  blocked the UI thread in the NVIDIA driver for seconds at a time waiting for an image the
  compositor never releases. Rex's Rune already handles both edges of `Occluded`
  (`Host::set_cover`), so this needs no Rune change.

## Why here, and upstream

Rex saw this as a terminal window that froze until clicked; the UI thread was asleep
in `epoll_wait` with `RedrawRequested` withheld. Rune's host uses this after an
asked-for redraw has waited past a frame interval (`vendor/rune/README.md`).

The right long-term home is winit: either the hold-back should time out and ask for a
new callback, or this reset should be public. Once an equivalent is in a winit release
Rune depends on, drop this directory and the `[patch.crates-io]` entry in the root
`Cargo.toml`.

The `SUSPENDED` change is already in Rune upstream's own `vendor/winit.patch`. When Rex moves
its Rune pin past `4b84c8bbf`, it carries the hunk itself and this backport goes with it.

## `Window::frame_callbacks_answered`

`src/window.rs`, `src/platform_impl/linux/{mod.rs, wayland/window/{mod.rs,state.rs}, x11/window.rs}`,
and a `0` stub on every other platform. Counts the frame callbacks the compositor has answered, so
an app can tell that presented frames are not being shown: a count that stops moving while the
window presents on screen. (A first version reported whether a callback was outstanding; a window
that presents continuously always has one, so it read every animating window as unshown.) Rune uses
it to replace a surface the compositor stopped drawing (`Host::check_unshown`).

Debug builds also read `WINIT_TEST_DROP_FRAME_CALLBACKS=<from>,<secs>` in
`wayland/state.rs`: frame callbacks are dropped for `secs` seconds starting `from` seconds after the
first, for Rex Linux's lab check (`scripts/stuck-surface-check.py`, `UNSHOWN=`). Release builds
don't contain it.
