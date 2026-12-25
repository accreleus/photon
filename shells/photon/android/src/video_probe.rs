//! The video-surface probe (ADR-0008 §2, the first step of the media slice): does a surface behind
//! GPUI's window show, sized and placed by GPUI's layout, under GPUI's translucent UI, and does it
//! survive losing its surface? No server, no session, no GStreamer.
//!
//! Debug builds with the `fake-engine` feature only, and only when the launch intent carries
//! `photon.video_probe` (`photon-build.sh android --video-probe`): `1` paints moving bars with the
//! CPU, `codec` decodes one of core's H.264 fixtures with `AMediaCodec`, over and over. What to
//! look for is `tests/walk-video-surface.md`.
//!
//! The probe drives the real `platform::android::Video` as the model does, and its producer gets
//! the surface as an engine will: from the `NativeSurface` handle, one lease at a time.

use std::any::Any;
use std::ffi::c_void;
use std::mem::MaybeUninit;
use std::ptr::NonNull;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use android_activity::{ndk_sys, WindowManagerFlags};
use gpui::{
    canvas, div, prelude::*, px, rgb, rgba, AnyElement, Context, IntoElement, MouseButton, Render,
    Role, SharedString, Window,
};
use ndk::media::media_codec::{
    DequeuedInputBufferResult, DequeuedOutputBufferInfoResult, MediaCodec, MediaCodecDirection,
};
use ndk::media::media_format::MediaFormat;
use ndk::native_window::NativeWindow;
use photon::log_line;
use photon::model::{room, VideoSurface as _};
use photon::platform::android::probe::{bars_row, knows_low_latency, Clip, Feeder, Mode};
use photon::platform::android::{AndroidSurfaceTarget, Lease, Video};
use quasar_client_core::media_candidate::NativeSurface;

/// The launch intent's string extra.
const EXTRA: &str = "photon.video_probe";

const FIXTURE: &[u8] = include_bytes!("../../../../core/fixtures/decode/h264-high-1080.h264");
const FIXTURE_SIZE: (u32, u32) = (1920, 1080);
const BARS_SIZE: (u32, u32) = (640, 360);
const FPS: u32 = 30;
const FRAME: Duration = Duration::from_nanos(1_000_000_000 / FPS as u64);

/// The mode the launch intent asks for; `None`: an ordinary launch.
pub fn asked() -> Option<Mode> {
    let value = gpui_android::android::jni::launch_intent_string_extra(EXTRA)?;
    let mode = Mode::from_extra(&value);
    match mode {
        Some(mode) => {
            log_line!("photon-android: WARNING: the video probe runs instead of the app ({mode:?})")
        }
        None => log_line!("photon-android: {EXTRA} {value} ignored: it is 1, bars or codec"),
    }
    mode
}

// --- the producer --------------------------------------------------------------------------------

#[derive(Default)]
struct Stats {
    stop: AtomicBool,
    /// Frames put on a surface.
    frames: AtomicU64,
    /// Which surface it is on, from 1.
    surface: AtomicU64,
}

/// A thread that produces onto one target until told to stop.
struct Producer {
    stats: Arc<Stats>,
    thread: JoinHandle<()>,
}

impl Producer {
    fn start(mode: Mode, surface: NativeSurface) -> Option<Self> {
        let target = AndroidSurfaceTarget::resolve(surface.handle)?;
        let stats = Arc::new(Stats::default());
        let shared = Arc::clone(&stats);
        let thread = std::thread::Builder::new()
            .name("video-probe".to_owned())
            .spawn(move || produce(mode, &target, &shared))
            .map_err(|error| log_line!("photon-android: video probe: no thread: {error}"))
            .ok()?;
        Some(Producer { stats, thread })
    }
}

fn produce(mode: Mode, target: &Arc<AndroidSurfaceTarget>, stats: &Stats) {
    let clip = match Clip::parse(FIXTURE) {
        Ok(clip) => clip,
        Err(error) => {
            log_line!("photon-android: video probe: the fixture: {error}");
            return;
        }
    };
    let mut feeder = Feeder::new(FPS);
    let (width, height) = match mode {
        Mode::Bars => BARS_SIZE,
        Mode::Codec => FIXTURE_SIZE,
    };
    target.set_picture(width, height);
    while !stats.stop.load(Ordering::Relaxed) && target.is_live() {
        // Short, so a stop is seen while there is no surface.
        let Some(lease) = target.acquire(Duration::from_millis(100)) else {
            continue;
        };
        let surface = lease.generation();
        stats.surface.store(surface, Ordering::Relaxed);
        log_line!("photon-android: video probe: {mode:?} on surface {surface}");
        let ended = match mode {
            Mode::Bars => paint(&lease, stats),
            Mode::Codec => {
                feeder.restart();
                decode(&lease, stats, &clip, &mut feeder)
            }
        };
        let gone = !lease.is_current();
        // Everything is off the window here: `paint` and `decode` have returned.
        drop(lease);
        let frames = stats.frames.load(Ordering::Relaxed);
        match ended {
            Ok(()) => log_line!(
                "photon-android: video probe: off surface {surface}, {frames} frames so far"
            ),
            // A surface that went under a call is what losing one looks like.
            Err(error) if gone => log_line!(
                "photon-android: video probe: off surface {surface} ({error}), {frames} frames so far"
            ),
            Err(error) => {
                log_line!("photon-android: video probe FAILED on surface {surface}: {error}");
                return;
            }
        }
    }
}

/// Whether to put another frame on the lease's surface.
fn goes_on(lease: &Lease, stats: &Stats) -> bool {
    !stats.stop.load(Ordering::Relaxed) && lease.is_current()
}

/// Moving bars, painted by the CPU. The surface takes no codec afterwards: the lock connects it to
/// the CPU for good.
fn paint(lease: &Lease, stats: &Stats) -> Result<(), String> {
    let window: NonNull<ndk_sys::ANativeWindow> = lease.window().cast();
    let format = ndk_sys::AHardwareBuffer_Format::AHARDWAREBUFFER_FORMAT_R8G8B8A8_UNORM.0 as i32;
    // SAFETY: the lease keeps the window valid for this whole function.
    let status = unsafe {
        ndk_sys::ANativeWindow_setBuffersGeometry(
            window.as_ptr(),
            BARS_SIZE.0 as i32,
            BARS_SIZE.1 as i32,
            format,
        )
    };
    if status != 0 {
        return Err(format!("ANativeWindow_setBuffersGeometry: {status}"));
    }
    let mut row = Vec::new();
    let mut due = Instant::now();
    while goes_on(lease, stats) {
        let mut buffer = MaybeUninit::<ndk_sys::ANativeWindow_Buffer>::uninit();
        // SAFETY: as above; `buffer` is filled when the status is 0.
        let status = unsafe {
            ndk_sys::ANativeWindow_lock(window.as_ptr(), buffer.as_mut_ptr(), std::ptr::null_mut())
        };
        if status != 0 {
            return Err(format!("ANativeWindow_lock: {status}"));
        }
        // SAFETY: just filled.
        let buffer = unsafe { buffer.assume_init() };
        let frame = stats.frames.load(Ordering::Relaxed);
        if buffer.format == format {
            let (width, height) = (buffer.width as usize, buffer.height as usize);
            for y in 0..height {
                bars_row(frame, y, width, height, &mut row);
                // SAFETY: a locked RGBA buffer is `stride` pixels of 4 bytes by `height` rows, and
                // `row` is `width` (at most `stride`) pixels.
                unsafe {
                    let line = buffer.bits.cast::<u8>().add(y * buffer.stride as usize * 4);
                    std::ptr::copy_nonoverlapping(row.as_ptr(), line, row.len());
                }
            }
        }
        // SAFETY: locked above, by this thread.
        let status = unsafe { ndk_sys::ANativeWindow_unlockAndPost(window.as_ptr()) };
        if status != 0 {
            return Err(format!("ANativeWindow_unlockAndPost: {status}"));
        }
        if buffer.format != format {
            return Err(format!("the buffer has format {}", buffer.format));
        }
        count(stats);
        due = wait_until(due + FRAME);
    }
    Ok(())
}

/// The fixture, decoded onto the surface until it goes.
fn decode(lease: &Lease, stats: &Stats, clip: &Clip, feeder: &mut Feeder) -> Result<(), String> {
    let codec = MediaCodec::from_decoder_type("video/avc").ok_or("no H.264 decoder")?;
    // SAFETY: a live window, of which this takes a reference of its own.
    let window = unsafe { NativeWindow::clone_from_ptr(lease.window().cast()) };
    let mut format = MediaFormat::new();
    format.set_str("mime", "video/avc");
    format.set_i32("width", FIXTURE_SIZE.0 as i32);
    format.set_i32("height", FIXTURE_SIZE.1 as i32);
    format.set_buffer("csd-0", &clip.sps);
    format.set_buffer("csd-1", &clip.pps);
    // Not `android_get_device_api_level`: libc exports it only from API 29, and a library that
    // names a symbol Android 9 does not have does not load there. For the same reason the format's
    // keys are written out: some of the NDK's constants for them are newer symbols too.
    let low_latency = knows_low_latency(&crate::system_property(c"ro.build.version.sdk"));
    if low_latency {
        format.set_i32("low-latency", 1);
    }
    codec
        .configure(&format, Some(&window), MediaCodecDirection::Decoder)
        .map_err(|error| format!("AMediaCodec_configure: {error}"))?;
    codec
        .start()
        .map_err(|error| format!("AMediaCodec_start: {error}"))?;
    log_line!("photon-android: video probe: decoder started, low-latency key {low_latency}");
    let ended = run_codec(&codec, lease, stats, clip, feeder);
    // Off the window before the lease is dropped: the codec, then our reference.
    let stopped = codec
        .stop()
        .map_err(|error| format!("AMediaCodec_stop: {error}"));
    drop(codec);
    drop(window);
    ended.and(stopped)
}

fn run_codec(
    codec: &MediaCodec,
    lease: &Lease,
    stats: &Stats,
    clip: &Clip,
    feeder: &mut Feeder,
) -> Result<(), String> {
    let mut due = Instant::now();
    while goes_on(lease, stats) {
        if Instant::now() >= due {
            let input = codec
                .dequeue_input_buffer(Duration::ZERO)
                .map_err(|error| format!("AMediaCodec_dequeueInputBuffer: {error}"))?;
            if let DequeuedInputBufferResult::Buffer(mut buffer) = input {
                let (unit, time_us) = feeder.feed(clip);
                let space = buffer.buffer_mut();
                if space.len() < unit.data.len() {
                    return Err(format!("an input buffer of {} bytes", space.len()));
                }
                for (to, from) in space.iter_mut().zip(&unit.data) {
                    to.write(*from);
                }
                codec
                    .queue_input_buffer(buffer, 0, unit.data.len(), time_us, 0)
                    .map_err(|error| format!("AMediaCodec_queueInputBuffer: {error}"))?;
                due = (due + FRAME).max(Instant::now() - FRAME);
            }
        }
        // Also what paces this loop.
        let output = codec
            .dequeue_output_buffer(Duration::from_millis(5))
            .map_err(|error| format!("AMediaCodec_dequeueOutputBuffer: {error}"))?;
        match output {
            DequeuedOutputBufferInfoResult::Buffer(buffer) => {
                codec
                    .release_output_buffer(buffer, true)
                    .map_err(|error| format!("AMediaCodec_releaseOutputBuffer: {error}"))?;
                count(stats);
            }
            DequeuedOutputBufferInfoResult::OutputFormatChanged => {
                log_line!(
                    "photon-android: video probe: output format {}",
                    codec.output_format()
                );
            }
            DequeuedOutputBufferInfoResult::TryAgainLater
            | DequeuedOutputBufferInfoResult::OutputBuffersChanged => {}
        }
    }
    Ok(())
}

/// One more frame, said now and then.
fn count(stats: &Stats) {
    let frames = stats.frames.fetch_add(1, Ordering::Relaxed) + 1;
    if frames == 1 || frames.is_multiple_of(u64::from(FPS) * 10) {
        log_line!("photon-android: video probe: {frames} frames");
    }
}

fn wait_until(due: Instant) -> Instant {
    let now = Instant::now();
    if due > now {
        std::thread::sleep(due - now);
        due
    } else {
        now
    }
}

// --- the screen ----------------------------------------------------------------------------------

/// The probe's one screen: opaque strips around a region where nothing is painted but, over the
/// video, a translucent panel, an opaque chip and text.
pub struct ProbeView {
    video: Rc<Video>,
    mode: Mode,
    /// The stand-in for a session: the region is on screen and a producer runs.
    session: bool,
    narrow: bool,
    keyboard: bool,
    awake: bool,
    producer: Option<Producer>,
    /// Producers told to stop, each with the target it was given, until its thread has ended.
    retired: Vec<(Producer, Option<Box<dyn Any>>)>,
    ticks: u64,
    _link: Box<dyn Any>,
}

impl ProbeView {
    pub fn new(mode: Mode, cx: &mut Context<Self>) -> Self {
        let video = Rc::new(Video::new(cx, crate::video::views()));
        let view = cx.weak_entity();
        let app = cx.to_async();
        // The display link is part of what is probed: the counter on screen is its ticks.
        let link = video.display_link(
            60.0,
            Box::new(move || {
                let _ = view.update(&mut app.clone(), |view: &mut ProbeView, cx| {
                    view.ticks += 1;
                    view.retired
                        .retain(|(producer, _)| !producer.thread.is_finished());
                    cx.notify();
                });
            }),
        );
        ProbeView {
            video,
            mode,
            session: true,
            narrow: false,
            keyboard: false,
            awake: false,
            producer: None,
            retired: Vec::new(),
            ticks: 0,
            _link: link,
        }
    }

    fn stop(&mut self, target: Option<Box<dyn Any>>) {
        if let Some(producer) = self.producer.take() {
            producer.stats.stop.store(true, Ordering::Relaxed);
            self.retired.push((producer, target));
        }
    }

    /// Bars to codec and back, on a new surface: one the CPU painted takes no codec.
    fn switch_mode(&mut self) {
        let old = self.video.replace_layer();
        self.stop(Some(old));
        self.mode = self.mode.other();
        log_line!("photon-android: video probe: {:?}", self.mode);
    }

    /// End the stand-in session, or start another, as the model does.
    fn switch_session(&mut self) {
        self.session = !self.session;
        log_line!("photon-android: video probe: session {}", self.session);
        if !self.session {
            self.video.set_visible(false);
            // The next one's producer may be of another kind: a surface of its own.
            let old = self.video.replace_layer();
            self.stop(Some(old));
        }
    }

    fn switch_keyboard(&mut self) {
        self.keyboard = !self.keyboard;
        if self.keyboard {
            gpui_android::show_keyboard_with_type(gpui_android::KeyboardType::Default);
        } else {
            gpui_android::hide_keyboard();
        }
    }

    /// Set or clear a window flag, as holding the screen on while a stream plays will: any one
    /// pushes the window's attributes again, its format with them.
    fn switch_awake(&mut self) {
        self.awake = !self.awake;
        let (flag, none) = (
            WindowManagerFlags::KEEP_SCREEN_ON,
            WindowManagerFlags::empty(),
        );
        let (add, remove) = if self.awake {
            (flag, none)
        } else {
            (none, flag)
        };
        if let Some(app) = gpui_android::android::jni::android_app() {
            app.set_window_flags(add, remove);
        }
        log_line!("photon-android: video probe: keep-screen-on {}", self.awake);
    }

    /// The region was laid out here: what `model::Live::place_video` does.
    fn place(&mut self, bounds: gpui::Bounds<gpui::Pixels>, scale: f64) {
        if !self.session {
            return;
        }
        let region = photon::view::rect(bounds);
        let surface = self.video.show_at(region, scale);
        let fitted = room::fitted_box(region, None, room::Insets::ZERO);
        self.video.fit_picture(region, fitted);
        if let (Some(surface), None) = (surface, &self.producer) {
            self.producer = Producer::start(self.mode, surface);
        }
    }

    fn line(&self) -> String {
        let (surface, frames) = self.producer.as_ref().map_or((0, 0), |producer| {
            (
                producer.stats.surface.load(Ordering::Relaxed),
                producer.stats.frames.load(Ordering::Relaxed),
            )
        });
        format!("surface {surface} · {frames} frames · {} ticks", self.ticks)
    }
}

fn button(
    id: &'static str,
    label: impl Into<SharedString>,
    cx: &mut Context<ProbeView>,
    press: fn(&mut ProbeView),
) -> AnyElement {
    let label = label.into();
    div()
        .id(id)
        .role(Role::Button)
        .aria_label(label.clone())
        .px(px(12.0))
        .py(px(10.0))
        .bg(rgb(0x2f6fed))
        .rounded(px(6.0))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |view, _, _, cx| {
                press(view);
                cx.notify();
            }),
        )
        .child(label)
        .into_any_element()
}

impl Render for ProbeView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        crate::show_behind(window, self.session);
        let safe = crate::safe_area();
        let strip = || div().bg(rgb(0x20242c));
        let side = px(if self.narrow { 96.0 } else { 20.0 });
        let view = cx.entity();
        let region = div()
            .flex_1()
            .h_full()
            .relative()
            // No fill: the video is behind this. Only its edge, so the region can be told from
            // the picture.
            .border_2()
            .border_color(rgb(0xff3b30))
            .child(
                canvas(
                    move |bounds, window, cx| {
                        let scale = f64::from(window.scale_factor());
                        view.update(cx, |view, _| view.place(bounds, scale));
                    },
                    |_, _, _, _| {},
                )
                .size_full(),
            )
            .when(!self.session, |region| region.bg(rgb(0x101216)))
            .child(
                div()
                    .absolute()
                    .left(px(24.0))
                    .right(px(24.0))
                    .top(gpui::relative(0.42))
                    .p(px(12.0))
                    .rounded(px(10.0))
                    // Half black: the video is seen through it, darker.
                    .bg(rgba(0x00000080))
                    .child("GPUI over the video")
                    .child(SharedString::from(self.line()))
                    .child(
                        div()
                            .mt(px(8.0))
                            .h(px(24.0))
                            .w(px(120.0))
                            .bg(rgb(0xffffff))
                            .text_color(rgb(0x000000))
                            .child("opaque chip"),
                    ),
            );
        div()
            .size_full()
            .flex()
            .flex_col()
            .text_color(rgb(0xffffff))
            .text_size(px(14.0))
            .child(
                strip()
                    .pt(safe.top + px(12.0))
                    .pb(px(12.0))
                    .px(px(12.0))
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .gap(px(8.0))
                    .child(button(
                        "probe.mode",
                        format!("Mode: {:?}", self.mode),
                        cx,
                        ProbeView::switch_mode,
                    ))
                    .child(button(
                        "probe.session",
                        if self.session {
                            "End session"
                        } else {
                            "Start session"
                        },
                        cx,
                        ProbeView::switch_session,
                    ))
                    .child(button("probe.size", "Resize", cx, |view| {
                        view.narrow = !view.narrow
                    }))
                    .child(button(
                        "probe.keyboard",
                        "Keyboard",
                        cx,
                        ProbeView::switch_keyboard,
                    ))
                    .child(button(
                        "probe.awake",
                        if self.awake {
                            "Awake: on"
                        } else {
                            "Awake: off"
                        },
                        cx,
                        ProbeView::switch_awake,
                    )),
            )
            .child(
                div()
                    .flex_1()
                    .flex()
                    .flex_row()
                    .child(strip().w(side + safe.left).h_full())
                    .child(region)
                    .child(strip().w(side + safe.right).h_full()),
            )
            .child(strip().h(safe.bottom + px(24.0)).w_full())
    }
}

// The lease's pointer type is core-shaped (`void*`); this is the only place that names it.
const _: fn(&Lease) -> NonNull<c_void> = Lease::window;
