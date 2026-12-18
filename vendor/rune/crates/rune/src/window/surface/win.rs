//! The open window: its surface, native handles, pacing and first-frame state.

use std::sync::Arc;
use std::time::Duration;

use winit::window::Window;

use super::*;
use crate::render::Gpu;
use crate::window::state::FirstFrame;
#[cfg(target_os = "windows")]
use crate::window::win32::covered_draw::CoveredDraw;

mod presentation;

/// How long `on_ready` waits for a first frame that never comes, as when the window opens
/// hidden or its drawable never arrives. A covered or occluded window doesn't wait for it.
pub(in crate::window) const READY_FALLBACK: Duration = Duration::from_secs(1);

/// How long a sampled monitor refresh rate stays valid before re-querying the OS.
pub(in crate::window) const DISPLAY_HZ_TTL: Duration = super::poll_pace::REFRESH_TTL;

/// Explicit state machine for caching one window's monitor refresh rate across frames.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(in crate::window) enum DisplayHzEntry {
    #[default]
    Empty,
    Sampled {
        hz: Option<f64>,
        scale_bits: u64,
        monitor_id: Option<u64>,
        sampled_at: crate::time::Instant,
    },
}

/// Outcome returned by [`DisplayHzEntry::step`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub(in crate::window) enum DisplayHzOutcome {
    /// Cached refresh rate is fresh; return without querying the OS.
    Hit(Option<f64>),
    /// Cache is empty, expired, or invalidated; query the OS and feed [`DisplayHzEvent::Sampled`].
    Sample,
}

/// Events driving [`DisplayHzEntry`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub(in crate::window) enum DisplayHzEvent {
    /// Looks up the cached rate for `(now, scale_bits)`. When `monitor_check` is `Some(id)`,
    /// a mismatched monitor handle invalidates immediately even within [`DISPLAY_HZ_TTL`].
    Query {
        now: crate::time::Instant,
        scale_bits: u64,
        monitor_check: Option<Option<u64>>,
    },
    /// Stores an OS-sampled refresh rate (including `None`, cached for [`DISPLAY_HZ_TTL`]).
    Sampled {
        hz: Option<f64>,
        scale_bits: u64,
        monitor_id: Option<u64>,
        now: crate::time::Instant,
    },
    /// Explicit invalidation on move, resize, scale change, or display change.
    Invalidate,
}

impl DisplayHzEntry {
    pub(in crate::window) fn step(&mut self, event: DisplayHzEvent) -> DisplayHzOutcome {
        match event {
            DisplayHzEvent::Query {
                now,
                scale_bits,
                monitor_check,
            } => match *self {
                Self::Sampled {
                    hz,
                    scale_bits: cached_scale,
                    monitor_id,
                    sampled_at,
                } if cached_scale == scale_bits
                    && now.saturating_duration_since(sampled_at) < DISPLAY_HZ_TTL
                    && monitor_check.is_none_or(|id| monitor_id == id) =>
                {
                    DisplayHzOutcome::Hit(hz)
                }
                _ => {
                    *self = Self::Empty;
                    DisplayHzOutcome::Sample
                }
            },
            DisplayHzEvent::Sampled {
                hz,
                scale_bits,
                monitor_id,
                now,
            } => {
                *self = Self::Sampled {
                    hz,
                    scale_bits,
                    monitor_id,
                    sampled_at: now,
                };
                DisplayHzOutcome::Hit(hz)
            }
            DisplayHzEvent::Invalidate => {
                *self = Self::Empty;
                DisplayHzOutcome::Sample
            }
        }
    }
}

#[cfg(target_os = "windows")]
fn platform_monitor_id(monitor: Option<&winit::monitor::MonitorHandle>) -> Option<u64> {
    use winit::platform::windows::MonitorHandleExtWindows;
    monitor.map(|m| m.hmonitor() as usize as u64)
}

#[cfg(not(target_os = "windows"))]
fn platform_monitor_id(_monitor: Option<&winit::monitor::MonitorHandle>) -> Option<u64> {
    None
}

#[cfg(test)]
pub(in crate::window) use super::retries::SURFACE_BACKOFF;
pub(in crate::window) use super::retries::{SURFACE_TRIES, SurfaceRetries, SurfaceStep};

/// Rex: how long a shown window may go without a drawable before its surface is replaced. A
/// surface can stop giving drawables for good while everything else about it reads healthy:
/// after a display sleeps and wakes (NVIDIA on Wayland), each `get_current_texture` times out
/// and the window never draws again. A new surface draws at once, as restarting the app did.
pub(in crate::window) const STUCK_SURFACE: Duration = Duration::from_secs(3);
/// Rex: after a replacement that didn't present, the wait before the next one may happen
/// without the user coming back (`StuckSurface`).
pub(in crate::window) const STUCK_RETRY: Duration = Duration::from_secs(60);
/// Rex: how long a shown window's present may go unanswered by the compositor before the window
/// counts it as not shown (Wayland): after a workspace switch on NVIDIA/Hyprland, frames went on
/// presenting and nothing reached the screen until something else made the compositor draw.
pub(in crate::window) const UNSHOWN_FRAME: Duration = Duration::from_secs(2);

/// Rex: whether a surface with no drawable may be replaced. A display that is asleep gives no
/// drawable either, and a new surface can't draw there: replacing on a timer alone remade the
/// device every few seconds all night, until the driver ran out of memory and the textures the
/// window draws with were lost (16,016 replacements before a morning wake). So a replacement
/// happens once, and the next only after a frame presented, after the user came back (input or
/// focus, which a sleeping display doesn't get), or after `STUCK_RETRY`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::window) enum StuckSurface {
    /// The last replacement presented, or there was none: the next may happen.
    Ready,
    /// A replacement at `at` hasn't worked yet: it is the `failures`th in a row that no
    /// present or answered callback followed.
    Spent { at: crate::time::Instant, failures: u32 },
}

/// Rex: replacements in a row that didn't help before the timer stops asking for more. A
/// display that is asleep makes every replacement useless, and the one-minute retry alone
/// still replaced a surface 1,166 times over one night, until the driver gave up the morning
/// the display woke and the client exited. Five, then silence until a present, an answered
/// frame callback or the user says otherwise.
pub(in crate::window) const STUCK_LIMIT: u32 = 5;

impl Default for StuckSurface {
    fn default() -> Self { Self::Ready }
}

impl StuckSurface {
    /// Whether a surface stuck at `now` may be replaced; records the replacement if so. A
    /// minute after a replacement that didn't work there may be another one, but after
    /// `STUCK_LIMIT` in a row with no present or answered callback the timer stops: nothing
    /// says the next one would help, and a display that is asleep makes every one useless.
    /// A present, an answered callback or input (`ready`) starts over.
    pub(in crate::window) fn replace(&mut self, now: crate::time::Instant) -> bool {
        match *self {
            Self::Spent { at, .. } if now < at + STUCK_RETRY => false,
            Self::Spent { failures, .. } if failures >= STUCK_LIMIT => false,
            _ => {
                let failures = match *self {
                    Self::Spent { failures, .. } => failures + 1,
                    Self::Ready => 1,
                };
                *self = Self::Spent { at: now, failures };
                true
            }
        }
    }
    /// A frame presented, or the user came back: the next stuck surface may be replaced.
    pub(in crate::window) fn ready(&mut self) { *self = Self::Ready; }
}

/// Rex: a window's watch over a surface that stopped working while it reads healthy
/// (`vendor/rune/README.md`).
#[derive(Debug, Default)]
pub(in crate::window) struct SurfaceWatch {
    /// When the current run of frames with no drawable began; `None` once a frame presents.
    /// A run past `STUCK_SURFACE` replaces the surface, once per `StuckSurface`.
    pub(in crate::window) missing_since: Option<crate::time::Instant>,
    /// Whether a stuck surface may be replaced now (`StuckSurface`).
    pub(in crate::window) stuck: StuckSurface,
    /// When the last present went out, with the count of answered frame callbacks then, while
    /// none has been answered since. A shown window whose present stays unanswered for
    /// `UNSHOWN_FRAME` is not being shown: the surface is replaced (`Host::check_unshown`).
    pub(in crate::window) unanswered_since: std::cell::Cell<Option<(crate::time::Instant, u64)>>,
    /// Whether an unshown surface may be replaced now. Its own guard, reset only by a frame the
    /// compositor answered or by the user: a present proves nothing here (a window on a hidden
    /// workspace presents and is never answered), so sharing `stuck` would replace every 2 s.
    pub(in crate::window) unshown_stuck: StuckSurface,
    /// The surface is being replaced because it stopped working, not because its device went:
    /// `replace_lost_surface` makes a new surface on the same device first.
    pub(in crate::window) replace_on_same_device: bool,
}

#[cfg(test)]
#[test]
fn a_stuck_surface_is_replaced_once_until_a_present_or_the_user_comes_back() {
    let t0 = crate::time::now();
    let mut stuck = StuckSurface::default();
    assert!(stuck.replace(t0), "the first stuck surface is replaced");
    // A display still asleep: no further replacement for a minute, however often it misses.
    for s in [3, 10, 30, 59] {
        assert!(!stuck.replace(t0 + Duration::from_secs(s)), "replaced again at {s}s");
    }
    assert!(stuck.replace(t0 + STUCK_RETRY), "once a minute at most while nobody is there");
    stuck.ready();
    assert!(stuck.replace(t0 + STUCK_RETRY + Duration::from_secs(1)), "input or a present allows the next at once");
}

/// Rex: a replacement that didn't help is not retried for ever. A display asleep made the
/// one-minute retry replace a surface all night (1,166 times); after `STUCK_LIMIT` in a row
/// with nothing working, the timer stops until a present, an answered callback or the user.
#[test]
fn useless_replacements_stop_after_a_limit_until_something_works() {
    let t0 = crate::time::now();
    let mut stuck = StuckSurface::default();
    let mut at = t0;
    for n in 1..=STUCK_LIMIT {
        assert!(stuck.replace(at), "replacement {n} goes ahead");
        at += STUCK_RETRY;
    }
    for m in 1..10 {
        assert!(!stuck.replace(at + STUCK_RETRY * m), "the timer stops at the limit");
    }
    // Nothing but a present, an answered callback or the user restarts it: the watch ending
    // (its bound) does not, so a night of silence makes no further replacements.
    stuck.ready();
    assert!(stuck.replace(at), "and a present or the user allows the next at once");
}

/// The open window. Fields drop in order: what's native to the OS, then the surface before its
/// window. On Windows, `Drop` tears down `a11y`, swap-chain waits/tracking, video layers, `alpha`,
/// and `surface` first so the DXGI swap chain drops before `native`'s DirectComposition `Handover`
/// and `window` (`HWND`).
pub(in crate::window) struct Win {
    /// The OS accessibility adapter, which goes before the window it answers for.
    pub(in crate::window) a11y: Option<crate::a11y::Adapter>,
    #[cfg_attr(
        not(any(
            target_os = "macos",
            all(unix, not(target_os = "ios"), not(target_os = "android"))
        )),
        allow(dead_code)
    )]
    pub(in crate::window) native: Native,
    pub(in crate::window) first_frame: FirstFrame,
    /// The surface it draws into. None only while `Host::reattach` replaces it: the old surface
    /// has to go before the new one is made (a DX12 surface takes the window's one
    /// DirectComposition target, `Dx12SwapchainKind::DxgiFromVisual`) and before the device it
    /// drew with.
    pub(in crate::window) surface: Option<wgpu::Surface<'static>>,
    pub(in crate::window) config: wgpu::SurfaceConfiguration,
    /// Whether the surface's last configuration took. False after a refused one, and for a lost
    /// device: no drawable can be taken from it (`acquire`), and its next frame replaces the
    /// surface and the device it drew with (`Host::reattach`).
    pub(in crate::window) surface_ok: bool,
    /// Monotonic swap-chain configuration generation (`0` when no GPU surface is attached).
    /// Stored directly on `Win` so moving `wgpu::Surface` into `Win` preserves its generation.
    pub(in crate::window) swap_generation: u64,
    /// How many times in a row a frame tried to replace that surface and device, and the wait
    /// between tries (`SurfaceRetries`).
    pub(in crate::window) surface_retries: SurfaceRetries,
    /// Rex: a surface that stopped giving drawables, or whose frames stopped being shown
    /// (`SurfaceWatch`).
    pub(in crate::window) watch: SurfaceWatch,
    pub(in crate::window) window: Arc<Window>,
    /// When to redraw after a frame that had no drawable, or the next frame of motion when no
    /// display link paces it (macOS) (`Backoff`).
    pub(in crate::window) backoff: Backoff,
    /// When a hidden launcher renders the changes it hasn't yet.
    pub(in crate::window) hidden_pace: HiddenPace,
    pub(in crate::window) cursor: crate::cursor::os::OsCursor,
    pub(in crate::window) pointer_grab: crate::window::pointer_lock::WindowPointerGrab,
    pub(in crate::window) alpha: Option<crate::render::surface_alpha::AlphaSurface>,
    /// The pass that fades the content outside the arcs a Wayland client-side frame leaves its
    /// bottom corners (`surface::corners`), once a surface here composites alpha.
    pub(in crate::window) corners: Option<crate::render::csd_corners::CsdCorners>,
    /// The frame a due timer asked for, until the window draws it, and whether only it asked
    /// (`TimerFrame`).
    pub(in crate::window) timer_frame: TimerFrame,
    /// Whether only its loops asked for the next frame (`LoopFrame`).
    pub(in crate::window) loop_frame: LoopFrame,
    /// What its last frames changed, so the next redraws only that (`damage`).
    pub(in crate::window) damage: damage::Damage,
    /// The last frame presented, while the window rests.
    pub(in crate::window) presented: Option<Presented>,
    /// A frame asked for while other windows covered it, still to draw (`CoveredDraw`).
    #[cfg(target_os = "windows")]
    pub(in crate::window) covered_draw: CoveredDraw,
    /// Its next frame (`redraw`).
    pub(in crate::window) redraw: std::cell::Cell<Redraw>,
    /// `1 s` TTL-cached monitor refresh rate, invalidated on move, resize, scale, or display change.
    pub(in crate::window) display_hz: std::cell::Cell<DisplayHzEntry>,
}

#[cfg(target_os = "macos")]
impl Drop for Win {
    fn drop(&mut self) {
        // Cancel any active AppKit user-attention request (e.g. a critical Dock bounce) and any
        // pending off-thread Metal completion wake, and invalidate the surface generation before
        // native views/observers and the surface drop.
        self.native.attention.cancel();
        self.native.slot_wake.detach_surface(self.surface.as_ref());
    }
}

#[cfg(all(unix, not(target_os = "macos"), not(target_os = "ios"), not(target_os = "android")))]
impl Drop for Win {
    fn drop(&mut self) {
        // Detach and tear down hosted X11 child windows or Wayland subsurfaces strictly before
        // `window` (and its parent `wl_surface` or X11 host window) drops.
        self.native.native_views.detach_all();
    }
}

#[cfg(target_os = "windows")]
impl Drop for Win {
    fn drop(&mut self) {
        // Drain and join any off-thread CPU GDI present worker, detach hosted native view HWNDs
        // back to their parking window while `window` is still live, then release the
        // accessibility adapter, swap-chain waits/tracking, video layers, and GPU surfaces before
        // `native` (which owns the DirectComposition `Handover`) and `window` (`HWND`) drop.
        self.shutdown_cpu_presenter();
        self.native.native_views.detach_all();
        self.a11y.take();
        self.native.compositor_pace.stop();
        self.native.slot.reset();
        self.native.dxgi_present.reset();
        #[cfg(feature = "media")]
        self.native.video_layers.release(None);
        self.alpha.take();
        self.surface.take();
    }
}

/// Maps [`Attention`](crate::window::Attention) to winit's non-focus-stealing attention hint on
/// platforms without a direct attention backend (`Informational` -> `Informational`,
/// `Critical` -> `Critical`, `None` -> `None` to clear).
#[cfg(any(not(any(target_os = "windows", target_os = "macos")), test))]
pub(in crate::window) const fn user_attention_for_flash(
    attention: Option<crate::window::Attention>,
) -> Option<winit::window::UserAttentionType> {
    match attention {
        Some(crate::window::Attention::Informational) => {
            Some(winit::window::UserAttentionType::Informational)
        }
        Some(crate::window::Attention::Critical) => {
            Some(winit::window::UserAttentionType::Critical)
        }
        None => None,
    }
}

impl Win {
    /// Drains, detaches the worker-owned memory DC, and joins any active Win32 CPU present worker
    /// strictly before `DestroyWindow` (fast-close `destroy_window_now`, fast-exit
    /// `destroy_own_windows`, and `Win::drop`).
    #[cfg(target_os = "windows")]
    pub(crate) fn shutdown_cpu_presenter(&mut self) {
        self.native.mode.shutdown_cpu_presenter();
    }

    /// Consumes any pending off-thread Win32 CPU `BitBlt` failure wake so `WakeEvent::App`
    /// schedules a full synchronous recovery redraw even if `WM_PAINT` swallowed `InvalidateRect`.
    #[cfg(target_os = "windows")]
    pub(in crate::window) fn take_cpu_present_failed_wake(&mut self) -> bool {
        self.native.mode.take_cpu_present_failed_wake()
    }

    /// Clears this window's cached monitor refresh rate so the next `display_hz` query re-samples
    /// the OS (called on move, resize, scale-factor change, and `WM_DISPLAYCHANGE`).
    pub(in crate::window) fn invalidate_display_hz(&mut self) {
        #[cfg(target_os = "windows")]
        if self.reset_cpu_pacing() {
            self.request_redraw();
        }
        let mut entry = self.display_hz.get();
        let _ = entry.step(DisplayHzEvent::Invalidate);
        self.display_hz.set(entry);
        #[cfg(target_os = "windows")]
        {
            let hz = self.cached_display_hz();
            self.native.compositor_pace.on_display_changed(hz);
        }
    }

    /// Returns this window's monitor refresh rate in Hz using a `1 s` (`DISPLAY_HZ_TTL`) cache
    /// invalidated on move, resize, scale-factor change, or display change, avoiding per-frame
    /// `GetMonitorInfoW` + `EnumDisplaySettingsExW` queries.
    pub(in crate::window) fn cached_display_hz(&self) -> Option<f64> {
        let now = crate::time::now();
        let scale_bits = self.window.scale_factor().to_bits();
        let mut entry = self.display_hz.get();
        if let DisplayHzOutcome::Hit(hz) = entry.step(DisplayHzEvent::Query {
            now,
            scale_bits,
            monitor_check: None,
        }) {
            return hz;
        }
        let monitor = self.window.current_monitor();
        let hz = monitor
            .as_ref()
            .and_then(|m| m.refresh_rate_millihertz())
            .map(|mhz| mhz as f64 / 1000.0);
        let monitor_id = platform_monitor_id(monitor.as_ref());
        let _ = entry.step(DisplayHzEvent::Sampled {
            hz,
            scale_bits,
            monitor_id,
            now,
        });
        self.display_hz.set(entry);
        hz
    }

    /// Current swap-chain configuration generation (`0` when no GPU surface is attached).
    #[inline]
    pub(in crate::window) fn swap_generation(&self) -> u64 {
        if self.surface.is_some() {
            self.swap_generation
        } else {
            0
        }
    }

    /// Advances `swap_generation` after a GPU surface is attached or reconfigured.
    #[inline]
    pub(in crate::window) fn bump_swap_generation(&mut self) -> u64 {
        let next = super::configure::next_generation();
        self.swap_generation = next;
        next
    }

    /// Windows: its next frame waits for room in the swap chain, and comes when there is (`slot`).
    pub(in crate::window) fn waits_for_slot(&self) -> bool {
        #[cfg(target_os = "windows")]
        return self.native.slot.waiting();
        #[cfg(not(target_os = "windows"))]
        false
    }

    /// Asks for a frame: now, or at the turn's end while the window paints (`Redraw`).
    #[cfg_attr(feature = "frame-profile", track_caller)]
    pub(in crate::window) fn request_redraw(&self) {
        self.redraw_step(RedrawEvent::Ask(crate::time::now()));
    }

    /// Advances `Redraw`, enforcing opt-in desktop `FrameCap` pacing on Windows and Linux.
    pub(in crate::window) fn advance_redraw(&self, event: RedrawEvent) -> (Redraw, RedrawEffect) {
        #[cfg(any(
            target_os = "windows",
            all(
                unix,
                not(target_os = "macos"),
                not(target_os = "ios"),
                not(target_os = "android")
            )
        ))]
        {
            self.advance_redraw_capped(event)
        }
        #[cfg(not(any(
            target_os = "windows",
            all(
                unix,
                not(target_os = "macos"),
                not(target_os = "ios"),
                not(target_os = "android")
            )
        )))]
        {
            self.redraw.get().step(event)
        }
    }

    #[cfg_attr(feature = "frame-profile", track_caller)]
    /// Rex: when the loop must turn to see whether the paint the system still owes the window
    /// has waited long enough to paint itself (`Redraw::deadline`).
    pub(in crate::window) fn redraw_deadline(&self) -> Option<crate::time::Instant> {
        self.redraw.get().deadline()
    }

    pub(in crate::window) fn redraw_step(&self, event: RedrawEvent) {
        let (next, effect) = self.advance_redraw(event);
        self.redraw.set(next);
        #[cfg(feature = "frame-profile")]
        if matches!(event, RedrawEvent::Ask(_)) || effect != RedrawEffect::None {
            crate::frame::live_log::asked(std::panic::Location::caller());
        }
        if effect == RedrawEffect::Request {
            self.window.request_redraw();
        }
    }

    /// Matches the drawable to the window's size; false when it already did or when the reported
    /// size is zero or exceeds the texture limit (keeping the previous drawable until a valid size
    /// arrives). A surface that refuses the new size is marked so its next frame replaces it
    /// (`Host::reattach`) rather than drawing into a surface wgpu has no presentation for.
    pub(in crate::window) fn resize_surface(
        &mut self,
        gpu: Option<&Gpu>,
        size: winit::dpi::PhysicalSize<u32>,
        meter: &mut crate::frame::surface_stats::SurfaceMeter,
    ) -> bool {
        let max_dim = super::max_surface_dim(gpu);
        let (width, height) = super::drawable_size(
            Some((self.config.width, self.config.height)),
            (size.width, size.height),
            max_dim,
        );
        #[cfg(x11)]
        if size.width > 0 && size.height > 0 && size.width <= max_dim && size.height <= max_dim {
            self.native.x11_pending_resize.clear();
        }
        if (self.config.width, self.config.height) == (width, height) {
            return false;
        }
        self.config.width = width;
        self.config.height = height;
        self.damage.reset();
        #[cfg(any(
            target_os = "windows",
            all(
                unix,
                not(target_os = "macos"),
                not(target_os = "ios"),
                not(target_os = "android")
            )
        ))]
        {
            self.arm_frame_cap_urgent();
            self.on_settle_pace_display_changed();
        }
        // No surface: `Host::reattach` is between the old one and the new, and takes this size
        // from the window itself; or the CPU renderer draws it, whose buffer follows this size.
        let (Some(surface), Some(gpu)) = (&self.surface, gpu) else {
            return true;
        };
        let configured = super::configure(surface, gpu, &self.config);
        // DX12 `configure` calls `ResizeBuffers` on the same swap chain, preserving its waitable
        // semaphore and count; only a failed configure drops the swap chain.
        #[cfg(target_os = "windows")]
        {
            self.native.slot.reconfigured(configured.is_ok());
            let hz = self.cached_display_hz();
            self.native.compositor_pace.on_surface_reconfigured(hz);
        }
        #[cfg(target_os = "macos")]
        if configured.is_ok() {
            self.note_surface_configured();
        }
        if let Err(error) = configured {
            let msg = format!("a window's surface refused its new size: {error}");
            eprintln!("rune: {msg}");
            rune_core::diagnostic::emit(
                rune_core::diagnostic::DiagnosticSubsystem::Surface,
                rune_core::diagnostic::DiagnosticSeverity::Error,
                rune_core::diagnostic::DiagnosticCode::SurfaceConfigureFailed,
                meter.name(),
                &msg,
            );
            self.surface_ok = false;
        } else {
            rune_core::diagnostic::reset_code_for_window(
                rune_core::diagnostic::DiagnosticCode::SurfaceConfigureFailed,
                meter.name(),
            );
            self.bump_swap_generation();
            meter.configured();
            if let Some(alpha) = &mut self.alpha {
                alpha.resize(&gpu.device, (width, height));
            }
            #[cfg(target_os = "macos")]
            if let Some(shadow) = &self.native.shadow {
                shadow.redraw();
            }
        }
        true
    }

    pub(in crate::window) fn focus(&self) {
        #[cfg(target_os = "macos")]
        if let Some(panel) = &self.native.panel {
            panel.request_keys();
            return;
        }
        self.window.focus_window();
    }

    /// Requests (`Some(_)`) or clears (`None`) non-focus-stealing user attention without raising,
    /// unminimizing, or requesting keyboard focus.
    pub(in crate::window) fn flash(&self, attention: Option<crate::window::Attention>) {
        #[cfg(target_os = "windows")]
        if crate::platform::win32::is_live_window(&self.window) {
            crate::platform::win32::taskbar::flash(&self.window, attention);
        }
        #[cfg(target_os = "macos")]
        self.native.attention.apply(attention);
        #[cfg(not(any(target_os = "windows", target_os = "macos")))]
        self.window
            .request_user_attention(user_attention_for_flash(attention));
    }

    /// Whether this window is backed by an adopted macOS `NSPanel`.
    pub(in crate::window) fn is_panel(&self) -> bool {
        #[cfg(target_os = "macos")]
        return self.native.panel.is_some();
        #[cfg(not(target_os = "macos"))]
        false
    }

    /// Whether the native window is currently minimized. Adopted macOS panels never minimize,
    /// avoiding a `isMiniaturized` query on winit's hidden source `NSWindow`.
    pub(in crate::window) fn is_minimized_native(&self) -> bool {
        !self.is_panel() && self.window.is_minimized() == Some(true)
    }

    /// Whether the native window is currently maximized. Adopted macOS panels never maximize,
    /// avoiding winit's borderless `is_zoomed` style-mask mutation on the hidden source `NSWindow`.
    pub(in crate::window) fn is_maximized(&self) -> bool {
        if self.is_panel() {
            return false;
        }
        #[cfg(target_os = "macos")]
        {
            crate::window::chrome::mac::is_maximized(&self.window)
        }
        #[cfg(not(target_os = "macos"))]
        {
            self.window.is_maximized()
        }
    }

    /// Reconciles the macOS full-screen watch against the live window's winit and AppKit flags.
    #[cfg(target_os = "macos")]
    pub(in crate::window) fn sync_full_screen(&self) {
        if self.is_panel() {
            return;
        }
        let winit_full_screen = self.window.fullscreen().is_some();
        let style_mask_full_screen =
            crate::window::chrome::mac::style_mask_full_screen(&self.window);
        self.native
            .full_screen
            .sync(winit_full_screen, style_mask_full_screen);
    }

    /// Current macOS full-screen transition phase. Adopted panels always stay `Windowed`.
    #[cfg(target_os = "macos")]
    pub(in crate::window) fn full_screen_state(&self) -> crate::window::chrome::full_screen::State {
        if self.is_panel() {
            return crate::window::chrome::full_screen::State::Windowed;
        }
        self.native.full_screen.state()
    }

    /// Whether the native window is currently full screen. Adopted macOS panels never enter
    /// full screen. On macOS this reads the window's transition watch so full-screen state flips
    /// at AppKit's `WillEnter` / `WillExit` notifications instead of waiting for winit's `DidExit`.
    pub(in crate::window) fn is_full_screen(&self) -> bool {
        #[cfg(target_os = "macos")]
        {
            crate::window::chrome::full_screen::window_is_full_screen(
                self.native.full_screen.state(),
                self.is_panel(),
            )
        }
        #[cfg(not(target_os = "macos"))]
        {
            !self.is_panel() && self.window.fullscreen().is_some()
        }
    }

    /// Carries out a titlebar action (`Drag` or `DoubleClick`) on the window's live native
    /// target. Adopted macOS panels drag the `NSPanel` directly and ignore `DoubleClick` so
    /// neither `miniaturize:` nor `zoom:` (nor winit's borderless `setStyleMask:` / frame
    /// fallback) can reach winit's hidden source `NSWindow`.
    pub(in crate::window) fn titlebar_action(&self, action: crate::runtime::TitlebarAction) {
        match crate::window::chrome::titlebar_target(action, self.is_panel()) {
            crate::window::chrome::TitlebarTarget::DragPanel => {
                #[cfg(target_os = "macos")]
                if let Some(panel) = &self.native.panel {
                    panel.drag_window();
                }
            }
            crate::window::chrome::TitlebarTarget::DragWindow => {
                self.window.drag_window().ok();
            }
            crate::window::chrome::TitlebarTarget::DoubleClickWindow => {
                crate::window::chrome::titlebar_double_click(&self.window);
            }
            crate::window::chrome::TitlebarTarget::Ignore => {}
        }
    }

    /// Carries out a titlebar action while fencing `TitlebarAction::DoubleClick` in `rt`'s press
    /// machine so clicks whose native timestamps precede the end of a blocking toggle (macOS
    /// `NSWindow::zoom:`) are dropped instead of replaying queued drags and zooms.
    pub(in crate::window) fn run_titlebar_action(
        &self,
        rt: &mut crate::runtime::RuntimeCore,
        action: crate::runtime::TitlebarAction,
    ) {
        rt.run_titlebar_action_with(action, |a| self.titlebar_action(a));
    }

    /// Maximizes or restores this window. Adopted macOS panels ignore it.
    pub(in crate::window) fn toggle_maximized(&self) {
        if self.is_panel() {
            return;
        }
        crate::window::chrome::toggle_maximized(&self.window);
    }

    /// Triggers macOS standard window zoom (`performZoom:` / `zoom:`), or toggles maximized state
    /// on other desktop platforms. Adopted macOS panels ignore it.
    pub(in crate::window) fn zoom(&self) -> bool {
        if self.is_panel() {
            return false;
        }
        #[cfg(target_os = "macos")]
        {
            crate::window::chrome::mac::zoom(&self.window)
        }
        #[cfg(not(target_os = "macos"))]
        {
            crate::window::chrome::toggle_maximized(&self.window);
            true
        }
    }

    /// Restores a maximized window before applying an explicit outer frame on non-macOS/non-Win32
    /// desktop platforms.
    #[cfg(all(not(target_os = "macos"), not(target_os = "windows")))]
    pub(in crate::window) fn unmaximize(&self) {
        if self.is_maximized() {
            self.window.set_maximized(false);
        }
    }

    /// Sets this window's full-screen state (`true` to enter, `false` to exit). Adopted macOS
    /// panels ignore it.
    pub(in crate::window) fn set_full_screen(&self, full_screen: bool) {
        if self.is_panel() {
            return;
        }
        #[cfg(target_os = "windows")]
        let changing = full_screen != self.is_full_screen();
        #[cfg(target_os = "windows")]
        if changing {
            // Cloak with DWM transitions disabled until the resized frame lands so DWM never
            // composes the classic frame, a transition ghost, or a stale-size swap chain.
            self.native
                .cloak
                .hold_transition(&self.window, crate::time::now() + READY_FALLBACK);
        }
        crate::window::chrome::set_full_screen(&self.window, full_screen);
        #[cfg(target_os = "windows")]
        if changing {
            self.request_redraw();
        }
    }

    /// Takes this window full screen or brings it back. Adopted macOS panels ignore it.
    pub(in crate::window) fn toggle_full_screen(&self) {
        #[cfg(target_os = "macos")]
        {
            if let Some(target) = crate::window::chrome::full_screen::toggle_target(
                self.native.full_screen.state(),
                self.is_panel(),
            ) {
                self.set_full_screen(target);
            }
        }
        #[cfg(not(target_os = "macos"))]
        {
            if self.is_panel() {
                return;
            }
            self.set_full_screen(!self.is_full_screen());
        }
    }

    /// Starts an interactive OS/compositor window resize from `edge`, returning whether the
    /// platform accepted the resize request. Ignored on macOS and on adopted panels.
    pub(in crate::window) fn drag_resize_window(&self, edge: crate::ResizeEdge) -> bool {
        if self.is_panel() {
            return false;
        }
        #[cfg(not(target_os = "macos"))]
        {
            self.window.drag_resize_window(edge.into()).is_ok()
        }
        #[cfg(target_os = "macos")]
        {
            let _ = edge;
            false
        }
    }
}

#[cfg(test)]
#[path = "win_tests.rs"]
mod tests;

/// Rex, debug builds only: `RUNE_TEST_STUCK_SURFACE=<secs>` makes the window's surface give no
/// drawable from that many seconds after the first frame until the surface is replaced (or, with
/// `RUNE_TEST_ASLEEP=<secs>`, for that many seconds whatever is replaced, as a display asleep
/// does). A lab check uses it (Rex's `scripts/stuck-surface-check.py`).
#[cfg(debug_assertions)]
pub(in crate::window) static TEST_STUCK_OVER: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

#[cfg(debug_assertions)]
pub(in crate::window) fn stuck_for_test() -> bool {
    use std::sync::OnceLock;
    use std::sync::atomic::Ordering;
    static START: OnceLock<Option<(std::time::Instant, Duration)>> = OnceLock::new();
    let Some((start, after)) = *START.get_or_init(|| {
        std::env::var("RUNE_TEST_STUCK_SURFACE").ok()?.parse::<u64>().ok().map(|s| (std::time::Instant::now(), Duration::from_secs(s)))
    }) else {
        return false;
    };
    static SAID: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    static ASLEEP: OnceLock<Option<Duration>> = OnceLock::new();
    let asleep = ASLEEP.get_or_init(|| std::env::var("RUNE_TEST_ASLEEP").ok()?.parse::<u64>().ok().map(Duration::from_secs));
    let elapsed = start.elapsed();
    let stuck = match asleep {
        Some(asleep) => elapsed >= after && elapsed < after + *asleep,
        None => !TEST_STUCK_OVER.load(Ordering::Relaxed) && elapsed >= after,
    };
    if stuck && !SAID.swap(true, Ordering::Relaxed) {
        eprintln!("rune: test: the surface is stuck now");
    }
    stuck
}
