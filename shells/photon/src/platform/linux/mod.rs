//! The Linux backend of the platform layer (`crate::platform`), for the `photon` binary's Linux
//! window host (`linux_app.rs`, GPUI's Wayland and X11 platform through `gpui_linux`). Compiled
//! with `cfg(photon_linux)`: Linux without the `platform-stub` feature.
//!
//! What Linux has today:
//!
//! - the form: a desktop computer (`Form::Desktop`, "this computer"), in a desktop window whose
//!   title strip is the app's own (`platform::desktop_window`);
//! - list file I/O: `platform::unix_fs` (`O_NOFOLLOW`, 0600 and 0700,
//!   `renameat2(RENAME_NOREPLACE)`), in the XDG base directories (`platform::app_dirs`);
//! - keyboard shortcuts: Ctrl as the primary modifier, F11 for full screen, Alt+arrows for back and
//!   forward (`platform::keys`, `Os::Linux`);
//! - glass: no blur, so every surface is `glass-fallback`, the plain tint;
//! - game input ([`Input`], `input`, `wayland_input`): on Wayland, this backend's own `wl_pointer`
//!   and `wl_keyboard` from the seat; a click on the picture locks the pointer
//!   (`zwp_pointer_constraints_v1`, oneshot), hides the cursor, inhibits the compositor's shortcuts
//!   and sends unaccelerated relative motion (`zwp_relative_pointer_v1`), buttons, scroll and evdev
//!   keys through core's router (`InputPlatform::Linux`); ⌃⌥⇧Z, focus loss or the compositor
//!   ending the lock release it. Without pointer constraints, capture sends absolute motion;
//! - gamepads ([`Gamepads`], `gamepad`): gilrs over evdev, read at core's cadence into core's
//!   snapshots (W3C buttons, analog triggers, the sticks), for the session and for the UI;
//! - video ([`Video`], `video_host`): on Wayland, a `wl_subsurface` below GPUI's window surface
//!   (`docs/spec/linux-video-spike.md`, path A), made on this backend's own connection on GPUI's
//!   display (`wayland`), which core's engine presents the decoder's dmabufs into; the media
//!   engine is core's GStreamer one (`gstreamer-linux`, VA-API or NVDEC, hardware only), so the
//!   library offers Launch ([`DeviceInfo::decoders`]);
//! - audio ([`audio()`], `audio`): the output devices from core's device provider (PipeWire's or
//!   PulseAudio's), chosen through core's `SetAudioOutput`; the microphone needs no permission
//!   (Linux has none to ask) and captures from the default source;
//! - secure storage ([`SecureVault`], `vault`): the Secret Service (`org.freedesktop.secrets`,
//!   KWallet or GNOME Keyring) through oo7, never prompting; without a usable one, a 0600 file
//!   under `$XDG_DATA_HOME/photon[-dev]/`, with a logged warning naming why;
//! - the wake assertion ([`WakeAssertion`], `wake`): `org.freedesktop.ScreenSaver.Inhibit` while a
//!   stream plays (KDE's PowerDevil and GNOME honour it for the display's power too), or the
//!   portal's idle `Inhibit` where there is no ScreenSaver service;
//! - device facts ([`DeviceInfo`]): the OS from `/etc/os-release` (the host's in a Flatpak),
//!   and the window's display (pixel size, scale, refresh) from GPUI ([`follow_display`]);
//! - accessibility ([`reduce_motion`], [`high_contrast`], [`system_text_scale`], `settings`): the
//!   settings portal (`org.freedesktop.appearance`, and GNOME's interface keys, which Plasma keeps
//!   in step), read at start-up and when the window becomes active, defaults without it;
//! - menus ([`install_menus`]): none, by design; the command palette covers them.
//!
//! What Linux does not have yet. Each is an explicit "not yet" here, never the stub's, so the unit
//! that brings it replaces it in this file (or a module beside it, as `macos/` has):
//!
//! - video on X11 (path C of the spike, the CPU-copy fallback, selected at runtime and logged):
//!   on an X11 session no surface is made and a session shows no picture;
//! - the picture's HUD room read back from the compositor ([`Video`]'s `applied_picture`), for
//!   the automation driver;
//! - game input on X11 (XInput2 raw motion and a pointer grab): off Wayland only the pads and the
//!   automation driver's input reach the router; the cursor is not put back where the lock took it
//!   (Wayland's `set_cursor_position_hint`), and the shortcuts inhibitor is asked for only with a
//!   lock;
//! - HDR and VRR in the device facts: not reported (unknown, never guessed);
//! - the PyroWave decoder ([`pyrowave_decoder`]): none, so WebRTC only;

use quasar_client_core::timing::Duration;
use std::any::Any;
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use gpui::{Bounds, Pixels, Window};
use quasar_client_core::capability::{DisplayInfo, OsInfo};
use quasar_client_core::media_candidate::NativeSurface;

use crate::device::{Decoders, DeviceFacts, Form, HardwareProbe, PyroWaveDecoder};
use crate::model::{Device, Rect, VideoSurface};

pub mod audio;
pub mod gamepad;
pub mod input;
pub mod settings;
pub mod vault;
pub mod video_host;
pub mod wake;
pub mod wayland;
pub mod wayland_input;

pub use video_host::VideoHost;
pub use wayland::WaylandClient;

pub use super::unix_fs as fs;

/// Secure storage ([`vault`]): the Secret Service's default collection, items named as the
/// Keychain's; without one (no bus, no service, a locked collection) a 0600 file in the data
/// directory, with a warning that says why.
pub use vault::{secure_vault, LinuxVault as SecureVault};

/// Game input ([`input`]): core's router fed from the window's seat on Wayland ([`wayland_input`]:
/// the pointer locked, relative motion, evdev keys, the compositor's shortcuts inhibited while
/// captured), and the pads.
pub use input::Input;

/// Gamepads ([`gamepad`]): gilrs over evdev, one `GamepadSnapshot` per connected pad, as
/// `apple_gamepad` reads GameController.
pub use gamepad::{connected_count as connected_gamepads, Gamepads};

/// The backend's name, for logs.
pub const NAME: &str = "linux";

// --- video and frame pacing ----------------------------------------------------------------------

/// The video surface: the window's [`VideoHost`] (a Wayland subsurface below GPUI's surface, which
/// core's engine presents into), or none on a window that is not a Wayland one (X11: not yet, so
/// a session there shows no picture and says so once in the log).
///
/// Its display link is a timer on GPUI's executors at the rate asked for (the stream's), not the
/// surface's frame callbacks: on Linux the engine presents each frame on arrival from its own
/// thread (`wayland_present`), and the compositor paces the picture, so the tick only drives the
/// model's per-frame work (`PresentTick` is a no-op in core's Linux tail). A frame-callback link
/// would tie that work to GPUI's redraws, which video no longer causes.
pub struct Video {
    host: Option<Rc<RefCell<VideoHost>>>,
    foreground: gpui::ForegroundExecutor,
    background: gpui::BackgroundExecutor,
}

impl Video {
    /// The surface over `host`, `None` when the window has no Wayland surface.
    pub fn new(host: Option<Rc<RefCell<VideoHost>>>, cx: &gpui::App) -> Self {
        Video {
            host,
            foreground: cx.foreground_executor().clone(),
            background: cx.background_executor().clone(),
        }
    }

    /// The window's video host and the Wayland client under it, for `linux_app.rs` (or `None` off
    /// Wayland). Game input binds its seat on the same client ([`WaylandClient`]).
    pub fn host(&self) -> Option<&Rc<RefCell<VideoHost>>> {
        self.host.as_ref()
    }

    /// The window's Wayland client (this backend's connection on GPUI's display), off Wayland
    /// `None`.
    pub fn wayland(&self) -> Option<Rc<WaylandClient>> {
        self.host
            .as_ref()
            .map(|host| Rc::clone(host.borrow().wayland()))
    }
}

impl VideoSurface for Video {
    fn set_visible(&self, visible: bool) {
        if let Some(Ok(mut host)) = self.host.as_ref().map(|host| host.try_borrow_mut()) {
            host.set_visible(visible);
        }
    }

    fn show_at(&self, rect: Rect, scale: f64) -> Option<NativeSurface> {
        let Some(host) = self.host.as_ref() else {
            static SAID: std::sync::Once = std::sync::Once::new();
            SAID.call_once(|| {
                crate::log_line!(
                    "photon: no video surface on this window (not Wayland): a session shows no \
                     picture here yet"
                );
            });
            return None;
        };
        host.try_borrow_mut().ok()?.show_at(rect, scale)
    }

    fn fit_picture(&self, region: Rect, fitted: Rect) {
        if let Some(Ok(host)) = self.host.as_ref().map(|host| host.try_borrow()) {
            host.fit_picture(region, fitted);
        }
    }

    fn forget_placement(&self) -> bool {
        match self.host.as_ref() {
            None => true,
            // Busy (re-entered from its own callback): the model asks again at its next refresh.
            Some(host) => match host.try_borrow_mut() {
                Ok(mut host) => {
                    host.forget_placement();
                    true
                }
                Err(_) => false,
            },
        }
    }

    fn replace_layer(&self) -> Box<dyn Any> {
        match self.host.as_ref() {
            Some(host) => Box::new(host.borrow_mut().replace_layer()),
            None => Box::new(()),
        }
    }

    /// `tick` every `1 / fps` seconds on the UI thread until the handle (the task) is dropped.
    fn display_link(&self, fps: f32, tick: Box<dyn Fn()>) -> Box<dyn Any> {
        let period = Duration::from_secs_f32(1.0 / fps.max(1.0));
        let background = self.background.clone();
        Box::new(self.foreground.spawn(async move {
            loop {
                background.timer(period).await;
                tick();
            }
        }))
    }
}

// --- device facts --------------------------------------------------------------------------------

/// A desktop computer.
pub struct DeviceInfo;

/// The name this shell reports itself as, beside `photon-gpui-macos` and the GTK shell's
/// `photon-linux`.
const CLIENT_NAME: &str = "photon-gpui-linux";

impl Device for DeviceInfo {
    /// The distribution and version (`/etc/os-release`), the architecture, and the window's
    /// display as GPUI last reported it ([`follow_display`]): unmeasured before the window has
    /// one, never guessed.
    fn facts(&self) -> Option<DeviceFacts> {
        Some(DeviceFacts {
            client_name: CLIENT_NAME.to_owned(),
            os: os_info(&std::fs::read_to_string(os_release_path()).unwrap_or_default()),
            display: *DISPLAY
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        })
    }

    /// Core's GStreamer engine (`gstreamer-linux`): what this machine decodes in hardware for the
    /// Wayland dmabuf tail (VA only, as a session decodes), asked of the engine by decoding
    /// (`wayland_hardware_decode_support`) when the report is built, on the worker.
    fn decoders(&self) -> Decoders {
        Decoders::Hardware(HardwareProbe(
            quasar_client_core::media_gstreamer::linux::wayland_hardware_decode_support,
        ))
    }

    fn pyrowave_decoder(&self) -> PyroWaveDecoder {
        pyrowave_decoder()
    }

    fn form(&self) -> Form {
        Form::Desktop
    }
}

/// The window's display, as [`follow_display`] last read it.
static DISPLAY: std::sync::Mutex<Option<DisplayInfo>> = std::sync::Mutex::new(None);

/// Read the display `window` is on from GPUI, for the capability report: at the window's
/// creation and whenever it becomes active (`linux_app.rs`). Cheap: GPUI's cached output.
pub fn follow_display(window: &Window, cx: &gpui::App) {
    let Some(display) = window.display(cx) else {
        return;
    };
    let size = display.bounds().size;
    let info = display_info(
        (f32::from(size.width), f32::from(size.height)),
        window.scale_factor(),
        is_wayland(window),
        display.refresh_interval(),
    );
    let mut current = DISPLAY
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if *current != Some(info) {
        crate::log_line!(
            "photon: display {}x{} px at scale {}, refresh {}",
            info.width,
            info.height,
            info.device_pixel_ratio,
            info.refresh_hz
                .map_or_else(|| "unknown".to_owned(), |hz| format!("{hz} Hz"))
        );
        *current = Some(info);
    }
}

/// Whether `window` is a Wayland one (else X11).
fn is_wayland(window: &Window) -> bool {
    use raw_window_handle::{HasDisplayHandle as _, RawDisplayHandle};
    window
        .display_handle()
        .is_ok_and(|handle| matches!(handle.as_raw(), RawDisplayHandle::Wayland(_)))
}

/// The display's pixel size, scale and refresh from GPUI's numbers: its `bounds` (logical), the
/// window's `scale` (fractional) and its refresh interval. GPUI divides a Wayland output's
/// pixels by the output's integer `wl_output.scale`, which KWin and Mutter set to the fractional
/// scale rounded up, so its pixels are the bounds times that; an X11 screen's bounds are its
/// pixels over the window's scale. X11 reports no refresh (a screen spans every monitor).
fn display_info(
    bounds: (f32, f32),
    scale: f32,
    wayland: bool,
    refresh: Option<Duration>,
) -> DisplayInfo {
    let scale = if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    };
    let to_pixels = if wayland { scale.ceil() } else { scale };
    DisplayInfo {
        width: (bounds.0 * to_pixels).round().max(0.0) as u32,
        height: (bounds.1 * to_pixels).round().max(0.0) as u32,
        device_pixel_ratio: f64::from(scale),
        refresh_hz: refresh
            .filter(|interval| !interval.is_zero())
            .map(|interval| (1.0 / interval.as_secs_f64() * 100.0).round() / 100.0),
        hdr: None,
        vrr: None,
    }
}

/// Where the OS is described: in a Flatpak (`/.flatpak-info`) `/etc/os-release` is the runtime's,
/// and the host's is `/run/host/os-release`.
fn os_release_path() -> &'static str {
    if std::path::Path::new("/.flatpak-info").exists()
        && std::path::Path::new("/run/host/os-release").exists()
    {
        "/run/host/os-release"
    } else {
        "/etc/os-release"
    }
}

/// `{ name, version, arch }` from `/etc/os-release`'s text: its `NAME` and `VERSION_ID`, or plain
/// "Linux" rather than a guess.
fn os_info(release: &str) -> OsInfo {
    let mut name = None;
    let mut version = None;
    for line in release.lines() {
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let value = value.trim().trim_matches('"').to_owned();
        match key.trim() {
            "NAME" => name = Some(value),
            "VERSION_ID" => version = Some(value),
            _ => {}
        }
    }
    OsInfo {
        name: name.unwrap_or_else(|| "Linux".to_owned()),
        version: version.unwrap_or_default(),
        arch: std::env::consts::ARCH.to_owned(),
    }
}

// --- wake/sleep ----------------------------------------------------------------------------------

/// The display-sleep assertion ([`wake`]): `org.freedesktop.ScreenSaver.Inhibit` on the session
/// bus, or the portal's idle `Inhibit` where that is absent; each take its own hold, refused
/// (and said) with neither.
pub use wake::WakeAssertion;

// --- menus, audio, accessibility -----------------------------------------------------------------

/// Menus: none, by design. GPUI's Linux platform has no menu bar to install them in, and none is
/// planned: the command palette (Ctrl-K: the games and the app's routes) covers what a menu bar
/// would offer, with the window's own controls, the shortcut sheet and the chords for the rest
/// (`screens::menus` lists the items each binding runs). The automation driver's `menu` runs the
/// items from the model's menu state, so they stay testable without a menu bar.
pub fn install_menus(_: &mut gpui::App, _: Vec<gpui::Menu>) {}

/// The microphone and the outputs (the `audio` module): core's device provider over PipeWire or
/// PulseAudio; no capture permission exists on Linux, so the microphone is never asked for.
pub fn audio() -> Arc<dyn crate::model::audio::Audio> {
    Arc::new(audio::LinuxAudio)
}

/// Reduce Motion, from the settings portal ([`settings`]): read at start-up and again when the
/// window becomes active ([`refresh_accessibility`]), off where the portal says nothing.
pub fn reduce_motion() -> bool {
    settings::current().reduce_motion
}

/// Increase Contrast, from the settings portal ([`settings`]); the default where it says nothing.
pub fn high_contrast() -> crate::design::Contrast {
    settings::current().contrast
}

/// The desktop's text size (`text-scaling-factor`, [`settings`]); 1.0 where the portal says
/// nothing. Called every frame: the cached read.
pub fn system_text_scale() -> f32 {
    settings::current().text_scale
}

/// Read the settings portal again (the window became active: the person may have changed a
/// setting meanwhile). Whether anything changed, so the caller redraws.
pub fn refresh_accessibility() -> bool {
    settings::refresh()
}

// --- drawing -------------------------------------------------------------------------------------

/// No drop shadows: GPUI's Linux platform renders through the pinned `gpui_wgpu`
/// (sotf-3rdparties 233ef4e), whose shadow pipeline draws them wrong (see `apple_mobile`'s
/// `draws_shadows`: the WGSL `Shadow`'s size against gpui's, and the divide by the blur radius).
/// The views draw the beam's ring with borders instead and lift no surface (`theme::Elevation`)
/// until the renderer is fixed.
pub fn draws_shadows() -> bool {
    false
}

/// No blur yet: glass is drawn as `glass-fallback`, the plain tinted look (`glass::look`).
///
/// TODO(Linux): a blur pass in `gpui_wgpu`, or the compositor's (KDE's `org_kde_kwin_blur`) on
/// the surfaces over the picture.
pub fn blur_available() -> bool {
    false
}

/// The tint alone (reached only if the blur is ever turned on before it exists here).
pub fn paint_glass(style: crate::glass::Style, painted: Bounds<Pixels>, window: &mut Window) {
    super::tint::paint_tint(style, painted, window);
}

/// The PyroWave decoder: not yet, so the launch options never offer Ultra-low latency and every
/// session streams over WebRTC.
///
/// TODO(Linux): core's decoder is Metal; a Vulkan compute port, with core's WebTransport path
/// built for Linux.
pub fn pyrowave_decoder() -> PyroWaveDecoder {
    PyroWaveDecoder::NotYet
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn os_release_gives_the_name_and_version() {
        let os = os_info("NAME=\"Fedora Linux\"\nVERSION_ID=44\nID=fedora\n");
        assert_eq!(
            (os.name.as_str(), os.version.as_str()),
            ("Fedora Linux", "44")
        );
        let unknown = os_info("");
        assert_eq!(
            (unknown.name.as_str(), unknown.version.as_str()),
            ("Linux", "")
        );
    }

    #[test]
    fn the_display_is_measured_in_its_own_pixels() {
        // Plasma at 125 %: KWin's wl_output.scale is 2, so GPUI's bounds are half the mode.
        let wayland = display_info(
            (960.0, 540.0),
            1.25,
            true,
            Some(Duration::from_secs_f64(1.0 / 144.01)),
        );
        assert_eq!((wayland.width, wayland.height), (1920, 1080));
        assert_eq!(wayland.device_pixel_ratio, 1.25);
        assert_eq!(wayland.refresh_hz, Some(144.01));
        // X11: the screen's pixels over the window's scale; no refresh for a whole screen.
        let x11 = display_info((1536.0, 864.0), 1.25, false, None);
        assert_eq!((x11.width, x11.height, x11.refresh_hz), (1920, 1080, None));
        // Nonsense from the platform is no scale at all, never a division by zero.
        let odd = display_info((800.0, 600.0), 0.0, true, Some(Duration::ZERO));
        assert_eq!(
            (odd.width, odd.device_pixel_ratio, odd.refresh_hz),
            (800, 1.0, None)
        );
    }
}
