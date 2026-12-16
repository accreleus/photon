//! The iOS and tvOS backend of the platform layer (`crate::platform`), for the Swift host in
//! `apple-mobile/`. Compiled with `cfg(photon_apple_mobile)` (the `ios` and `tvos` targets).
//!
//! What the host supplies today:
//!
//! - video: the host's `CAMetalLayer` view under GPUI's, placed and shown through
//!   [`PhotonHost`]'s callbacks ([`Video`]); frame pacing: the host's `CADisplayLink`, which runs
//!   [`run_display_link`] once per frame while the model's link is on;
//! - game input: GameController pads (`platform::apple_gamepad`, shared with macOS) through core's
//!   input router while a session holds input, and to the UI's controller poll otherwise
//!   ([`Input`], [`Gamepads`]). On tvOS UIKit navigates with a controller too while the host lets
//!   its events through ([`set_controllers_to_system`]); the UI's poll then leaves those buttons
//!   to it; touch on iOS and iPadOS (`model::touch`): the on-screen pad as one more controller
//!   after the connected ones, and direct touch on the picture as a trackpad through the same
//!   router (relative motion, clicks, scrolling);
//! - the wake assertion: `UIApplication.isIdleTimerDisabled`, through [`PhotonSystem`]'s
//!   callback, held while a stream plays ([`WakeAssertion`]);
//! - accessibility: Reduce Motion, Increase Contrast and Reduce Transparency, and (iOS) the
//!   Dynamic Type size, pushed by the host at start-up and on every change ([`set_accessibility`]);
//! - device facts: what the host reads from `UIDevice` and `UIScreen` ([`DeviceInfo`]);
//! - secure storage: the app's own Keychain (`platform::keychain`, shared with macOS); list file
//!   I/O: `platform::unix_fs`.
//!
//! What iOS and tvOS do not have yet. Each is an explicit "not yet" here, never the stub's, so a
//! port replaces it in this file:
//!
//! - a hardware keyboard and a pointer (iPadOS) as game input: GPUI on iOS gives key names, not
//!   the platform keycodes core's router maps ([`Input`]);
//! - audio and mic devices: no choice of either ([`audio`]); the host's `AVAudioSession`
//!   (`.playback`) is what lets a stream's sound play at all;
//! - menus: none ([`install_menus`]);
//! - glass: no blur, so every surface is `glass-fallback`, the plain tint ([`blur_available`]);
//! - the PyroWave decoder: none, so WebRTC only ([`pyrowave_decoder`]).

use quasar_client_core::timing::{Duration, Instant};
use std::any::Any;
use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::rc::Rc;
use std::sync::Arc;

use gpui::{Bounds, Pixels, Window};
use quasar_client_core::input::{GamepadSnapshot, VideoGeometry};
use quasar_client_core::media_candidate::NativeSurface;
use quasar_client_core::player::InputSink;

use crate::device::{Decoders, DeviceFacts, Form};
use crate::game_input::{GameInput as RoutedInput, InputSlot};
use crate::input_trace::Traced;
use crate::model::{Device, GameInput, Rect, VideoSurface};

pub use super::keychain::{secure_vault, SecureVault};
pub use super::unix_fs as fs;

/// The backend's name, for logs.
pub const NAME: &str = "apple-mobile";

// --- video and frame pacing --------------------------------------------------------------------

/// The host's video view, as callbacks into Swift. Main thread only.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PhotonHost {
    pub context: *mut c_void,
    /// Show or hide the video view.
    pub set_video_visible: extern "C" fn(*mut c_void, bool),
    /// Move the video view to this rectangle, in GPUI points (the host scales by its zoom).
    pub place_video: extern "C" fn(*mut c_void, f32, f32, f32, f32),
    /// Install a fresh `CAMetalLayer` and return the old one, retained (+1): it must outlive the
    /// runtime whose engine was given it.
    pub replace_video_layer: extern "C" fn(*mut c_void) -> *mut c_void,
    /// The current `CAMetalLayer`, unretained.
    pub video_layer: extern "C" fn(*mut c_void) -> *mut c_void,
    /// Scale the picture into the box the HUD leaves (`model::room::fitted_box`): the video
    /// view's frame (`region`, as last placed) and the fitted box, both in GPUI points. A
    /// presentation transform on the layer only: the view, the layer's bounds and the drawable
    /// keep their size.
    pub fit_video: extern "C" fn(*mut c_void, f32, f32, f32, f32, f32, f32, f32, f32),
}

thread_local! {
    /// The model's display-link tick while a session is on screen; run once per host frame.
    static TICK: RefCell<Option<Rc<dyn Fn()>>> = const { RefCell::new(None) };
}

/// Run the model's display-link tick, if its link is on. The host's `CADisplayLink` calls this
/// once per frame (`photon_mobile_request_frame`).
pub fn run_display_link() {
    if let Some(tick) = TICK.with(|tick| tick.borrow().clone()) {
        tick();
    }
}

/// Drop the model's display-link tick (the view is going away).
pub fn stop_display_link() {
    TICK.with(|tick| tick.borrow_mut().take());
}

extern "C" {
    fn CFRelease(object: *const c_void);
}

/// A layer the host handed back retained; released when the retired runtime is reaped.
struct RetainedLayer(*mut c_void);

impl Drop for RetainedLayer {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: the host returned this object with +1, and nothing else releases it.
            unsafe { CFRelease(self.0) };
        }
    }
}

/// Clears the display-link tick when the model stops the link.
struct TickHandle;

impl Drop for TickHandle {
    fn drop(&mut self) {
        stop_display_link();
    }
}

/// The host's video view as the model's video surface.
pub struct Video {
    host: PhotonHost,
    /// The backing size last handed out, so an unchanged layout reports nothing.
    size: Cell<Option<(u32, u32)>>,
}

impl Video {
    pub fn new(host: PhotonHost) -> Self {
        Video {
            host,
            size: Cell::new(None),
        }
    }
}

impl VideoSurface for Video {
    fn set_visible(&self, visible: bool) {
        (self.host.set_video_visible)(self.host.context, visible);
    }

    fn show_at(&self, rect: Rect, scale: f64) -> Option<NativeSurface> {
        (self.host.set_video_visible)(self.host.context, true);
        (self.host.place_video)(
            self.host.context,
            rect.x as f32,
            rect.y as f32,
            rect.width as f32,
            rect.height as f32,
        );
        let size = (
            (rect.width * scale).round().max(0.0) as u32,
            (rect.height * scale).round().max(0.0) as u32,
        );
        if size.0 == 0 || size.1 == 0 || self.size.replace(Some(size)) == Some(size) {
            return None;
        }
        Some(NativeSurface::metal_layer(
            (self.host.video_layer)(self.host.context) as u64,
            size.0,
            size.1,
        ))
    }

    /// The picture follows the room the HUD leaves, as on macOS, so what is drawn agrees with
    /// the box game input maps touches through (`video_placed(fitted)`). Called on every
    /// placement; the host applies only a change.
    fn fit_picture(&self, region: Rect, fitted: Rect) {
        (self.host.fit_video)(
            self.host.context,
            region.x as f32,
            region.y as f32,
            region.width as f32,
            region.height as f32,
            fitted.x as f32,
            fitted.y as f32,
            fitted.width as f32,
            fitted.height as f32,
        );
    }

    /// The next [`VideoSurface::show_at`] hands the surface out again even at the same size, so
    /// the next session's engine is given it (the model asks when a session ends).
    fn forget_placement(&self) -> bool {
        self.size.set(None);
        true
    }

    fn replace_layer(&self) -> Box<dyn Any> {
        self.size.set(None);
        Box::new(RetainedLayer((self.host.replace_video_layer)(
            self.host.context,
        )))
    }

    /// The host's `CADisplayLink` runs at the screen's rate; `fps` is not applied: the engine
    /// presents each decoded frame itself, and the tick only paces the model.
    fn display_link(&self, _fps: f32, tick: Box<dyn Fn()>) -> Box<dyn Any> {
        let tick: Rc<dyn Fn()> = Rc::from(tick);
        TICK.with(|slot| *slot.borrow_mut() = Some(tick));
        Box::new(TickHandle)
    }
}

// --- device facts --------------------------------------------------------------------------------

/// What the host read of the device, and what the screens call it.
pub struct DeviceInfo {
    facts: DeviceFacts,
    form: Form,
}

impl DeviceInfo {
    pub fn new(facts: DeviceFacts, form: Form) -> Self {
        DeviceInfo { facts, form }
    }
}

impl Device for DeviceInfo {
    fn facts(&self) -> Option<DeviceFacts> {
        Some(self.facts.clone())
    }

    fn form(&self) -> Form {
        self.form
    }

    /// With core's GStreamer engine linked (feature `media-gstreamer-apple-mobile`): VideoToolbox.
    /// What that claims is core's, not this file's: the H.264 floor up front (HEVC is withheld on
    /// iOS and tvOS until a decode proves it, `CodecMap::videotoolbox_floor`), then, in the report
    /// the worker builds, the real fixture decodes through `vtdec_hw` (`vtdec` on the simulator)
    /// after `VTIsHardwareDecodeSupported` (core's `tvos_probe`, iOS and tvOS alike). HEVC is
    /// advertised only with Photon's patched `applemedia` (tvOS) and a decode that proved it.
    ///
    /// Debug builds with the fake engine (`fake-engine`) say VideoToolbox too, so a Launch is
    /// offered: the fake engine plays whatever it is assigned with synthetic frames. With
    /// `--seed` the report only reaches the canned control plane; a fake-engine build signed in
    /// to a real server sends it there too (a debug build's claim, never a release's).
    ///
    /// Without either, nothing is decodable (`NoMediaEngine`), rather than claiming VideoToolbox's
    /// codecs for a build that cannot play them.
    fn decoders(&self) -> Decoders {
        if quasar_client_core::server_player::platform_has_media_engine()
            || cfg!(feature = "fake-engine")
        {
            Decoders::VideoToolbox
        } else {
            Decoders::Nothing
        }
    }

    fn pyrowave_decoder(&self) -> crate::device::PyroWaveDecoder {
        pyrowave_decoder()
    }
}

// --- game input and gamepads ---------------------------------------------------------------------

pub use super::apple_gamepad::{connected_count as connected_gamepads, Gamepads};

thread_local! {
    /// tvOS: controller events also reach UIKit, which navigates with them as with the remote
    /// (the host's `GCEventViewController.controllerUserInteractionEnabled`). The view decides it
    /// each frame ([`set_controllers_to_system`]) and the host applies it; while it is on, the
    /// UI's poll leaves UIKit's buttons alone (`apple_gamepad::without_system_navigation`).
    static CONTROLLERS_TO_SYSTEM: Cell<bool> = const { Cell::new(true) };
}

/// tvOS: whether controller events pass through UIKit (it navigates with A, B, Menu, the d-pad
/// and the left stick). Off while a session has the pads, so the game alone gets them.
pub fn set_controllers_to_system(on: bool) {
    CONTROLLERS_TO_SYSTEM.with(|cell| cell.set(on));
}

/// What [`set_controllers_to_system`] last said (on until it is first called).
pub fn controllers_to_system() -> bool {
    CONTROLLERS_TO_SYSTEM.with(Cell::get)
}

thread_local! {
    /// How many physical (extended-gamepad) controllers are connected, as last counted (`None`:
    /// count again). The one count for the process: kept by every game-input poll, dropped when
    /// the host says the list changed ([`controllers_changed`]), and read by the on-screen pad's
    /// Auto setting and by tvOS's choice of who gets the controllers ([`physical_pads`]).
    static PHYSICAL_PADS: Cell<Option<usize>> = const { Cell::new(None) };
}

/// A controller connected or disconnected (the host's `GCControllerDidConnect` and
/// `GCControllerDidDisconnect`): the next count walks GameController's list again, so the
/// on-screen pad hides or shows, and tvOS gives controllers to the game or to UIKit, at once
/// rather than at the next poll.
pub fn controllers_changed() {
    PHYSICAL_PADS.with(|count| count.set(None));
}

/// How many physical controllers are connected: the count the last poll kept, walked afresh only
/// before the first count or after the host said the list changed ([`controllers_changed`]), so a
/// frame's build never walks GameController's list itself.
pub fn physical_pads() -> usize {
    PHYSICAL_PADS.with(|cached| {
        cached.get().unwrap_or_else(|| {
            let count = connected_gamepads();
            cached.set(Some(count));
            count
        })
    })
}

/// No pointer to hide or lock: direct touch is relative (a trackpad) and there is no cursor; core
/// still calls the capture state `PointerLocked`, which is what makes it send relative motion.
struct NoPointer;

impl crate::game_input::PointerLock for NoPointer {
    fn lock(&mut self, _: Option<(f64, f64)>) {}
    fn unlock(&mut self) {}
}

/// Game input on iOS and tvOS: GameController pads through core's input router, as on macOS
/// (controllers play while the app is in the foreground; `set_window_key` follows the scene).
/// Touch (iOS, iPadOS): the on-screen pad joins the connected controllers ([`GameInput::set_touch_pad`])
/// and direct touch on the picture is routed as pointer input ([`GameInput::touch_pointer`]).
/// [`GameInput::captured`] stays false: there is no keyboard to release with a chord, so the
/// model shows no capture hint.
///
/// TODO(iPadOS): a hardware keyboard and pointer.
pub struct Input {
    /// The current runtime's game input, or its sink until it is attached. There is always a
    /// window here, so a sink is attached at once.
    slot: InputSlot<Traced<InputSink>>,
    /// The scene is in the foreground: pads flow only then.
    window_key: Cell<bool>,
    gamepads: RefCell<Gamepads>,
    /// The connected pads as the last poll read them: what a change of the on-screen pad is sent
    /// with, rather than walking GameController's list again for every finger move.
    last_poll: RefCell<Vec<GamepadSnapshot>>,
    /// The on-screen pad (`model::touch`), fed with the physical pads while it shows.
    touch_pad: Cell<Option<GamepadSnapshot>>,
    /// Redraw the view (game input's capture state changed, the HUD was asked for).
    notify: RefCell<Option<Rc<dyn Fn()>>>,
    /// Start the model's pad poll once game input is built.
    attached: RefCell<Option<Rc<dyn Fn()>>>,
}

impl Default for Input {
    fn default() -> Self {
        Input {
            slot: InputSlot::default(),
            window_key: Cell::new(true),
            gamepads: RefCell::new(Gamepads::default()),
            last_poll: RefCell::new(Vec::new()),
            touch_pad: Cell::new(None),
            notify: RefCell::new(None),
            attached: RefCell::new(None),
        }
    }
}

impl Input {
    /// Redraw the view from outside a GPUI callback.
    pub fn set_notify(&self, notify: Rc<dyn Fn()>) {
        *self.notify.borrow_mut() = Some(notify);
    }

    fn with_input<R>(&self, f: impl FnOnce(&mut RoutedInput<Traced<InputSink>>) -> R) -> Option<R> {
        self.slot.with_input(f)
    }

    fn attach(&self) {
        let built = self.slot.try_attach(Some(()), |sink, ()| {
            Some(RoutedInput::attach(
                sink,
                Box::new(NoPointer),
                self.window_key.get(),
                self.notify.borrow().clone(),
            ))
        });
        if let Ok(true) = built {
            let attached = self.attached.borrow().clone();
            if let Some(attached) = attached {
                attached();
            }
        }
    }

    /// Every connected pad, read now (and kept, with their count, for what reads them between
    /// polls).
    fn pads(&self) -> Vec<GamepadSnapshot> {
        let pads = self.gamepads.borrow_mut().poll();
        PHYSICAL_PADS.with(|count| count.set(Some(pads.len())));
        self.last_poll.replace(pads.clone());
        pads
    }
}

impl GameInput for Input {
    fn on_attached(&self, attached: Rc<dyn Fn()>) {
        *self.attached.borrow_mut() = Some(attached);
    }

    fn install(&self, sink: InputSink) {
        self.slot.await_window(Traced::new(sink));
        self.attach();
    }

    fn detach(&self) {
        self.slot.detach();
    }

    fn video_placed(&self, rect: Rect, scale: f64) {
        self.attach();
        self.with_input(|input| {
            let stream = input.geometry().stream;
            input.set_geometry(VideoGeometry {
                x: rect.x,
                y: rect.y,
                width: rect.width,
                height: rect.height,
                stream,
                backing_scale: scale,
            });
        });
    }

    fn set_window_key(&self, key: bool) {
        self.window_key.set(key);
        self.with_input(|input| input.set_window_key(key));
    }

    fn follow_core(&self, stream: Option<(u32, u32)>) {
        self.with_input(|input| {
            let mut geometry = input.geometry();
            geometry.stream = stream;
            input.set_geometry(geometry);
            input.follow_core();
            input.sync();
        });
    }

    /// Capture again (the HUD closed on a phone or tablet, `AppModel::hud_open`): touch on the
    /// picture moves the game's pointer at once. No keyboard or pointer reaches the game here yet.
    fn engage(&self) {
        self.with_input(|input| input.engage());
    }

    /// Keyboard and mouse never go to the game here (nothing routes them yet), whatever core's
    /// router says of its capture state: the model shows no capture hint.
    fn captured(&self) -> bool {
        false
    }

    fn poll_interval(&self) -> Option<Duration> {
        self.with_input(|input| input.poll_interval()).flatten()
    }

    fn poll_gamepads(&self) -> Option<Duration> {
        self.with_input(|input| {
            input.poll_interval()?;
            let pads = self.pads();
            input.gamepads_with_touch(Instant::now(), &pads, self.touch_pad.get());
            input.poll_interval()
        })
        .flatten()
    }

    /// The process's one count ([`physical_pads`]).
    fn physical_pads(&self) -> usize {
        physical_pads()
    }

    /// The on-screen pad changed: kept for every poll, and sent now with the connected pads the
    /// last poll read (core's rate cap holds back a change that comes too soon; the next poll
    /// sends it).
    fn set_touch_pad(&self, pad: Option<GamepadSnapshot>) {
        self.touch_pad.set(pad);
        self.with_input(|input| {
            if input.poll_interval().is_some() {
                let pads = self.last_poll.borrow();
                input.gamepads_with_touch(Instant::now(), &pads, pad);
            }
        });
    }

    /// Direct touch on the picture, as a trackpad: relative motion, clicks and scrolling through
    /// core's router (in macOS's units, `model::touch::TouchMouse`). Core forwards pointer input
    /// only while captured; a session captures by itself when it starts playing, and after the HUD
    /// released it the first tap captures again (that tap is the UI's, as a click on the picture
    /// is on macOS) rather than clicking in the game.
    fn touch_pointer(&self, raw: &[quasar_client_core::input::RawInput]) {
        self.with_input(|input| input.touch_pointer(raw));
    }

    fn summon_hud(&self) {
        self.with_input(|input| input.summon_hud());
    }

    fn set_pads_to_ui(&self, on: bool) {
        self.with_input(|input| input.set_pads_to_ui(on));
    }

    fn take_hud_request(&self) -> bool {
        self.with_input(|input| input.take_hud_request())
            .unwrap_or(false)
    }

    /// Controllers drive the UI here as on macOS (focus, activate, back, the on-screen keyboard).
    fn reads_ui_pads(&self) -> bool {
        true
    }

    /// The connected pads, for the UI only (never routed to the host). On tvOS, while UIKit also
    /// navigates with them, without the buttons it navigates with.
    fn read_ui_pads(&self) -> Vec<GamepadSnapshot> {
        let pads = self.pads();
        if cfg!(target_os = "tvos") && controllers_to_system() {
            pads.into_iter()
                .map(super::apple_gamepad::without_system_navigation)
                .collect()
        } else {
            pads
        }
    }
}

// --- the wake lock -------------------------------------------------------------------------------

/// The host's system switches, as callbacks into Swift. Main thread only.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PhotonSystem {
    pub context: *mut c_void,
    /// `UIApplication.shared.isIdleTimerDisabled`: on keeps the display awake (and, on tvOS,
    /// the screensaver away, which would otherwise end a session by backgrounding the app).
    pub set_idle_timer_disabled: extern "C" fn(*mut c_void, bool),
}

thread_local! {
    static SYSTEM: Cell<Option<PhotonSystem>> = const { Cell::new(None) };
    /// The idle timer's holds: disabled while any is out.
    static IDLE_HOLDS: RefCell<crate::awake::SharedSwitch> =
        RefCell::new(crate::awake::SharedSwitch::default());
}

/// The host's switches, given once when the view is created ([`WakeAssertion`] uses them).
pub fn set_system(system: PhotonSystem) {
    SYSTEM.with(|slot| slot.set(Some(system)));
}

/// The display-sleep assertion: `UIApplication.isIdleTimerDisabled`, through [`PhotonSystem`].
/// The flag is the app's, one for every holder, so the holds are counted
/// (`awake::SharedSwitch`): the timer is disabled with the first and enabled with the last.
#[derive(Debug, Default)]
pub struct WakeAssertion;

impl crate::awake::AssertionApi for WakeAssertion {
    fn take(&mut self, _: &str) -> Result<u32, String> {
        let system = SYSTEM
            .with(Cell::get)
            .ok_or_else(|| "the host gave no idle-timer switch".to_owned())?;
        let (id, turn_on) = IDLE_HOLDS.with(|holds| holds.borrow_mut().take());
        if turn_on {
            (system.set_idle_timer_disabled)(system.context, true);
        }
        Ok(id)
    }

    fn release(&mut self, id: u32) {
        let turn_off = IDLE_HOLDS.with(|holds| holds.borrow_mut().release(id));
        if turn_off {
            if let Some(system) = SYSTEM.with(Cell::get) {
                (system.set_idle_timer_disabled)(system.context, false);
            }
        }
    }
}

/// Audio and mic devices: no choice of either (`NoAudio`).
///
/// Output: the host sets the app's `AVAudioSession` to `.playback` (mode `.moviePlayback`) at
/// launch and activates it only while a stream plays (with the idle timer, [`WakeAssertion`]), so
/// a stream's sound plays, iOS's silent switch does not mute it, and browsing leaves other apps'
/// audio alone; the route is the system's. tvOS has no output picker for an app to offer (the system's AirPlay
/// and audio settings choose it), so `NoAudio` is final there.
///
/// TODO(iOS/iPadOS): the microphone (`AVAudioSession`'s record permission and
/// `.playAndRecord`), and an output choice if one is ever wanted (U12 is macOS's so far). tvOS
/// has no microphone for an app.
pub fn audio() -> Arc<dyn crate::model::audio::Audio> {
    Arc::new(crate::model::audio::NoAudio)
}

/// Menus: none yet; every action is reached in the window (the palette, the shortcut sheet).
///
/// TODO(iPadOS): `UIMenuBuilder`, the menu a hardware keyboard's ⌘ hold shows.
pub fn install_menus(_: &mut gpui::App, _: Vec<gpui::Menu>) {}

/// The accessibility settings the host read (`UIAccessibility`, the preferred text size), pushed
/// at start-up and on every change ([`set_accessibility`]).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Accessibility {
    pub reduce_motion: bool,
    pub contrast: crate::design::Contrast,
    pub text_scale: f32,
}

impl Default for Accessibility {
    fn default() -> Self {
        Accessibility {
            reduce_motion: false,
            contrast: crate::design::Contrast::default(),
            text_scale: 1.0,
        }
    }
}

thread_local! {
    static ACCESSIBILITY: Cell<Accessibility> = Cell::new(Accessibility::default());
}

/// What the host read of the accessibility settings. Returns whether anything changed.
pub fn set_accessibility(settings: Accessibility) -> bool {
    let text_scale = if settings.text_scale.is_finite() && settings.text_scale > 0.0 {
        settings.text_scale
    } else {
        1.0
    };
    let settings = Accessibility {
        text_scale,
        ..settings
    };
    ACCESSIBILITY.with(|cell| cell.replace(settings)) != settings
}

/// Reduce Motion (`UIAccessibility.isReduceMotionEnabled`), as the host last said.
pub fn reduce_motion() -> bool {
    ACCESSIBILITY.with(Cell::get).reduce_motion
}

/// Increase Contrast (`UIAccessibility.isDarkerSystemColorsEnabled`) and Reduce Transparency
/// (`isReduceTransparencyEnabled`), as the host last said.
pub fn high_contrast() -> crate::design::Contrast {
    ACCESSIBILITY.with(Cell::get).contrast
}

/// The preferred text size on iOS (Dynamic Type: the body style's size against its default, 17
/// pt), as the host last said. tvOS has no text size setting: 1.0, and the TV form keeps its own
/// type scale anyway (`theme::Layout::with_text`).
pub fn system_text_scale() -> f32 {
    ACCESSIBILITY.with(Cell::get).text_scale
}

/// No drop shadows: gpui-ios renders through the pinned `gpui_wgpu` (sotf-3rdparties 233ef4e),
/// whose WGSL `Shadow` is 72 bytes while gpui uploads its `scene::Shadow` at 112, so every shadow
/// after the first in a batch reads another one's bytes, and whose shadow shader divides by the
/// blur radius (a blur of 0 is NaN). Together they drew an opaque block beside the focused
/// control. The views draw the beam's ring with borders instead and lift no surface
/// (`theme::Elevation`) until the renderer is fixed.
pub fn draws_shadows() -> bool {
    false
}

/// No blur yet: glass is drawn as `glass-fallback`, the plain tinted look (`glass::look`).
///
/// TODO(iOS/iPadOS, tvOS): gpui-ios's renderer has no custom Metal draw for the blur passes.
pub fn blur_available() -> bool {
    false
}

/// The tint alone (reached only if the blur is ever turned on before it exists here).
pub fn paint_glass(style: crate::glass::Style, painted: Bounds<Pixels>, window: &mut Window) {
    super::tint::paint_tint(style, painted, window);
}

/// The PyroWave decoder: not yet, so the launch options never offer Ultra-low latency and every
/// session streams over WebRTC (once a media engine is linked here at all).
///
/// TODO(iOS/iPadOS, tvOS): core's Metal decoder (`pyrowave::metal`) is plain Metal compute and
/// would build here, but the WebTransport media path it feeds is compiled only for macOS in core
/// (`webtransport`); the iOS and tvOS engine (`media-gstreamer-apple-mobile`) plays WebRTC only.
/// Say `Metal` here once that path builds for these targets.
pub fn pyrowave_decoder() -> crate::device::PyroWaveDecoder {
    crate::device::PyroWaveDecoder::NotYet
}
