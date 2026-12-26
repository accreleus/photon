//! What the macOS window host hands the app model (`model::Platform`): the video surface and its
//! display link ([`Video`]), game input behind the event monitor, the cursor lock and the pads
//! ([`Input`]), the device facts ([`DeviceInfo`]), and what glass needs of the window around each
//! paint ([`GlassBackdrops`]). Moved out of the binary's `app.rs` unchanged.

use quasar_client_core::timing::{Duration, Instant};
use std::any::Any;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

use objc2::rc::Retained;
use objc2::MainThreadMarker;
use objc2_app_kit::NSView;
use quasar_client_core::input::VideoGeometry;
use quasar_client_core::input_capture::CaptureState;
use quasar_client_core::media_candidate::NativeSurface;
use quasar_client_core::player::InputSink;

use super::display_link::DisplayLink;
use super::macos_input::CursorLock;
use super::video_host::VideoHost;
use crate::device::{Decoders, DeviceFacts, Form};
use crate::game_input::{GameInput as RoutedInput, InputSlot, KeyRepeats, Waiting};
use crate::input_trace::Traced;
#[cfg(feature = "automation")]
use crate::model::platform::{Injected, Synthetic};
use crate::model::{Device, GameInput, Rect, VideoSurface};
use crate::platform::apple_gamepad as gamepad;

impl Video {
    /// The surface over the window's video host.
    pub fn new(host: Rc<RefCell<VideoHost>>) -> Self {
        Video { host }
    }
}

impl Input {
    /// Game input over the window's video host; `window_key`: the window is key now.
    pub fn new(video: Rc<RefCell<VideoHost>>, window_key: bool) -> Self {
        Input {
            video,
            slot: InputSlot::default(),
            window_key: Cell::new(window_key),
            repeats: KeyRepeats::default(),
            gamepads: RefCell::new(gamepad::Gamepads::default()),
            notify: RefCell::new(None),
            attached: RefCell::new(None),
            video_busy_reported: Cell::new(false),
            #[cfg(feature = "automation")]
            synthetic_pads: RefCell::new(Vec::new()),
        }
    }

    /// The event monitor's keys, for `view::install_held_shortcuts`.
    pub fn repeats(&self) -> &KeyRepeats {
        &self.repeats
    }

    /// Redraw the view from outside a GPUI callback (the event monitor, through game input).
    pub fn set_notify(&self, notify: Rc<dyn Fn()>) {
        *self.notify.borrow_mut() = Some(notify);
    }
}

impl GlassBackdrops {
    /// Glass over GPUI's view; the video host is given once it exists ([`Self::set_video`]).
    pub fn new(gpui_view: Retained<NSView>) -> Self {
        GlassBackdrops {
            gpui_view,
            video: RefCell::new(None),
            region: Cell::new(None),
            readable: Cell::new(None),
        }
    }

    pub fn set_video(&self, video: Rc<RefCell<VideoHost>>) {
        *self.video.borrow_mut() = Some(video);
    }

    /// The video host, once given.
    pub fn video(&self) -> Option<Rc<RefCell<VideoHost>>> {
        self.video.borrow().clone()
    }
}

/// The video `NSView` and its display link.
pub struct Video {
    host: Rc<RefCell<VideoHost>>,
}

impl VideoSurface for Video {
    fn set_visible(&self, visible: bool) {
        self.host.borrow().set_visible(visible);
    }

    fn show_at(&self, rect: Rect, scale: f64) -> Option<NativeSurface> {
        let Ok(mut video) = self.host.try_borrow_mut() else {
            return None;
        };
        video.set_visible(true);
        let size = video.place(crate::view::bounds(rect), scale)?;
        Some(NativeSurface::metal_layer(
            video.layer_ptr(),
            size.width,
            size.height,
        ))
    }

    fn fit_picture(&self, region: Rect, fitted: Rect) {
        if let Ok(video) = self.host.try_borrow() {
            video.fit_picture(crate::view::bounds(region), crate::view::bounds(fitted));
        }
    }

    fn applied_picture(&self) -> Option<Rect> {
        self.host
            .try_borrow()
            .ok()
            .and_then(|video| video.applied_box())
            .map(crate::view::rect)
    }

    fn replace_layer(&self) -> Box<dyn Any> {
        Box::new(self.host.borrow_mut().replace_layer())
    }

    fn forget_placement(&self) -> bool {
        // Busy (re-entered from its own callback): the model asks again at its next refresh.
        let Ok(mut video) = self.host.try_borrow_mut() else {
            return false;
        };
        video.forget_placement();
        true
    }

    fn display_link(&self, fps: f32, tick: Box<dyn Fn()>) -> Box<dyn Any> {
        let video = self.host.borrow();
        Box::new(DisplayLink::start(
            video.gpui_view(),
            fps,
            Box::new(move |_| tick()),
        ))
    }
}

/// Game input on macOS: core's router behind the event monitor, the cursor lock and the pads.
pub struct Input {
    video: Rc<RefCell<VideoHost>>,
    /// The current runtime's game input, or its sink until its view is in a window
    /// (`attach_input`). Its `InputSink` shares the player's media engine, so it goes with the
    /// runtime, first (the model detaches it before retiring), never outliving the layer the
    /// engine was given.
    slot: InputSlot<Traced<InputSink>>,
    /// The window is key: input flows only then.
    window_key: Cell<bool>,
    /// Whether the key event the monitor heard last is a repeat.
    repeats: KeyRepeats,
    /// What the pad poll reads, and the controllers its last poll saw.
    gamepads: RefCell<gamepad::Gamepads>,
    /// Redraw the view from outside a GPUI callback (the event monitor, through game input).
    notify: RefCell<Option<Rc<dyn Fn()>>>,
    /// Start the pad poll once game input is built (`attach_input`), which can happen in a
    /// layout, where the model is out of reach.
    attached: RefCell<Option<Rc<dyn Fn()>>>,
    /// `attach_input` found the video view busy and said so; said once.
    video_busy_reported: Cell<bool>,
    /// The automation driver's pads: fed with every poll, beside the real ones, until removed.
    #[cfg(feature = "automation")]
    synthetic_pads: RefCell<Vec<quasar_client_core::input::GamepadSnapshot>>,
}

impl Input {
    /// Run `f` on the game input, if there is one and nothing else is using it right now.
    pub fn with_input<R>(
        &self,
        f: impl FnOnce(&mut RoutedInput<Traced<InputSink>>) -> R,
    ) -> Option<R> {
        self.slot.with_input(f)
    }

    /// Build game input for the current runtime once its view is in a window, which the pointer
    /// lock needs. Called at install and on every layout; until a window turns up the sink waits,
    /// and the first miss is logged.
    fn attach_input(&self) {
        let window = match self.video.try_borrow() {
            Ok(video) => video.gpui_view().window(),
            Err(_) => {
                if self.slot.is_awaiting() && !self.video_busy_reported.replace(true) {
                    crate::log_line!(
                        "photon: the session view is busy; game input waits for the next layout"
                    );
                }
                return;
            }
        };
        let built = self.slot.try_attach(window, |sink, window| {
            let mtm = MainThreadMarker::new()?;
            Some(RoutedInput::attach(
                sink,
                Box::new(CursorLock::new(window, mtm)),
                self.window_key.get(),
                self.notify.borrow().clone(),
            ))
        });
        match built {
            Ok(true) => {
                // The pad poll waits on the model; nothing else would start it until the next
                // published state.
                let attached = self.attached.borrow().clone();
                if let Some(attached) = attached {
                    attached();
                }
            }
            Ok(false) => {}
            Err(Waiting::First) => crate::log_line!(
                "photon: the session view is not in a window yet; game input waits for the next \
                 layout"
            ),
            Err(Waiting::Again | Waiting::Taken) => {}
        }
    }
}

impl GameInput for Input {
    fn on_attached(&self, attached: Rc<dyn Fn()>) {
        *self.attached.borrow_mut() = Some(attached);
    }

    fn install(&self, sink: InputSink) {
        self.slot.await_window(Traced::new(sink));
        self.attach_input();
    }

    fn detach(&self) {
        self.slot.detach();
    }

    fn video_placed(&self, rect: Rect, scale: f64) {
        self.attach_input();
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

    /// Tell game input how big the picture is, and make the cursor follow the capture state,
    /// which core can change on its own (playback ending).
    fn follow_core(&self, stream: Option<(u32, u32)>) {
        self.with_input(|input| {
            let mut geometry = input.geometry();
            geometry.stream = stream;
            input.set_geometry(geometry);
            input.follow_core();
            input.sync();
        });
    }

    fn engage(&self) {
        self.with_input(|input| input.engage());
    }

    fn release(&self) {
        self.with_input(|input| input.release());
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

    fn take_hint_recall(&self) -> bool {
        self.with_input(|input| input.take_hint_recall())
            .unwrap_or(false)
    }

    fn captured(&self) -> bool {
        self.with_input(|input| input.capture_state() != CaptureState::Released)
            .unwrap_or(false)
    }

    fn poll_interval(&self) -> Option<Duration> {
        self.with_input(|input| input.poll_interval()).flatten()
    }

    fn poll_gamepads(&self) -> Option<Duration> {
        self.with_input(|input| {
            input.poll_interval()?;
            let pads = self.pads();
            input.gamepads(Instant::now(), &pads);
            input.poll_interval()
        })
        .flatten()
    }

    /// The automation driver's keyboard, mouse and pad reports, through the router the event
    /// monitor and the pad poll feed.
    #[cfg(feature = "automation")]
    fn inject(&self, input: Synthetic) -> Option<Injected> {
        match input {
            Synthetic::Raw(raw) => self.with_input(|routed| Injected {
                disposition: Some(routed.route(raw)),
                capture: routed.capture_state(),
            }),
            Synthetic::Gamepad(pad) => {
                {
                    let mut pads = self.synthetic_pads.borrow_mut();
                    pads.retain(|known| known.id != pad.id);
                    pads.push(pad);
                }
                self.feed_pads()
            }
            Synthetic::GamepadRemoved(id) => {
                self.synthetic_pads
                    .borrow_mut()
                    .retain(|known| known.id != id);
                self.feed_pads()
            }
        }
    }

    /// This Mac reads controllers for the UI while no session is on screen.
    fn reads_ui_pads(&self) -> bool {
        true
    }

    /// The connected controllers, for the UI only: nothing read here reaches the host (no
    /// session's input exists while the UI reads them, and the router is not called).
    fn read_ui_pads(&self) -> Vec<quasar_client_core::input::GamepadSnapshot> {
        self.pads()
    }
}

impl Input {
    /// The connected pads, and the automation driver's.
    fn pads(&self) -> Vec<quasar_client_core::input::GamepadSnapshot> {
        #[allow(unused_mut)] // only the automation build adds to it
        let mut pads = self.gamepads.borrow_mut().poll();
        #[cfg(feature = "automation")]
        pads.extend(self.synthetic_pads.borrow().iter().copied());
        pads
    }

    /// One pad report now, rather than at the next poll.
    #[cfg(feature = "automation")]
    fn feed_pads(&self) -> Option<Injected> {
        self.with_input(|routed| {
            let pads = self.pads();
            routed.gamepads(Instant::now(), &pads);
            Injected {
                disposition: None,
                capture: routed.capture_state(),
            }
        })
        // No session: the pad is the UI's, read by its poll (`read_ui_pads`) as a real one is
        // (Couch mode's e2e walks the app with it).
        .or(Some(Injected {
            disposition: None,
            capture: quasar_client_core::input_capture::CaptureState::Released,
        }))
    }
}

/// `NSProcessInfo` and `NSScreen`, read on the main thread.
pub struct DeviceInfo;

impl Device for DeviceInfo {
    fn facts(&self) -> Option<DeviceFacts> {
        MainThreadMarker::new().map(super::mac_device::read)
    }

    fn form(&self) -> Form {
        Form::Mac
    }

    /// core's GStreamer + VideoToolbox engine, which this binary links.
    fn decoders(&self) -> Decoders {
        Decoders::VideoToolbox
    }

    /// core's Metal decoder on the WebTransport path (`platform::macos::pyrowave`).
    fn pyrowave_decoder(&self) -> crate::device::PyroWaveDecoder {
        super::pyrowave::decoder()
    }
}

/// What glass needs of the window around each paint (README, "Glass"): where the shown video is
/// (before), and after: GPUI's layer readable only while blurred glass is on screen, the system
/// backdrops over the picture staged for the frame's present, the scratch textures dropped when
/// idle.
pub struct GlassBackdrops {
    gpui_view: Retained<NSView>,
    video: RefCell<Option<Rc<RefCell<VideoHost>>>>,
    /// The video's region at the last read: kept when the host is busy (re-entered).
    region: Cell<Option<gpui::Bounds<gpui::Pixels>>>,
    /// What GPUI's layer was last set to (`None`: not yet, or it had no layer).
    readable: Cell<Option<bool>>,
}

/// Scratch textures held this long with no blur are dropped.
const GLASS_IDLE: Duration = Duration::from_secs(5);

impl GlassBackdrops {
    /// Before a frame paints: where the shown video is, so glass over it is backed by the
    /// system's view rather than blurred by GPUI.
    pub fn before_paint(&self) {
        if let Some(video) = self.video.borrow().as_ref() {
            if let Ok(video) = video.try_borrow() {
                self.region.set(video.shown_region());
            }
        }
        crate::glass::begin_frame();
        crate::glass::set_video_region(self.region.get());
    }

    /// After a frame painted. Answers whether the frame must paint the backdrops' present hook.
    pub fn after_paint(&self) -> bool {
        let surfaces = crate::glass::take_frame();
        let blurred = surfaces.iter().any(|surface| !surface.over_video);
        if self.readable.get() != Some(blurred) {
            // `None`: GPUI's view has no layer yet; tried again at the next paint.
            self.readable
                .set(super::glass_metal::set_readable(&self.gpui_view, blurred).map(|_| blurred));
        }
        if !blurred {
            super::glass_metal::release_idle(GLASS_IDLE);
        }
        super::backdrop_host::stage(&surfaces, self.region.get())
    }
}
