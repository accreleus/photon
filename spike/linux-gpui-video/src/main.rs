//! Photon Linux video spike: how decoded frames reach the screen under GPUI on Linux.
//!
//! ```text
//! photon-linux-video-spike --mode a|b|c --clip FILE.mp4 [--seconds 20] [--warmup 3]
//!                          [--size 1920x1080] [--windowed] [--out report.json]
//! ```
//!
//! A fullscreen GPUI window (the pinned fork's `gpui_linux`, Wayland) with an opaque top bar and a
//! translucent HUD over the picture, so each mode proves UI-over-video as well as the picture.
//! At the end it prints one JSON report (stats.rs says what each figure means) and quits.

mod draw;
mod pipeline;
mod stats;
mod wayland;

use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{
    canvas, div, point, prelude::*, px, rgb, rgba, size, App, Application, Bounds, Context,
    SharedString, Window, WindowBackgroundAppearance, WindowBounds, WindowOptions,
};
use gst::prelude::*;
use parking_lot::Mutex;
use raw_window_handle::{HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle};

use crate::draw::{Upload, VideoDraw};
use crate::pipeline::Tail;
use crate::stats::{now_ns, Stats};
use crate::wayland::{VideoSubsurface, Wl};

/// The newest decoded frame, latest wins.
pub struct Frame {
    pub sample: gst::Sample,
    pub decoded_ns: u64,
    pub seq: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    A,
    B,
    C,
}

#[derive(Clone)]
struct Args {
    mode: Mode,
    clip: PathBuf,
    seconds: u64,
    warmup: u64,
    size: (u32, u32),
    windowed: bool,
    out: Option<PathBuf>,
    /// `true`: GPUI redraws at every display refresh (`request_animation_frame`). `false` (the
    /// default): GPUI redraws when a video frame arrives (modes B and C) or the HUD changes (4 Hz),
    /// as a real client would.
    ui_every_refresh: bool,
}

fn parse_args() -> Args {
    let mut args = Args {
        mode: Mode::A,
        clip: PathBuf::from("1080p60.mp4"),
        seconds: 20,
        warmup: 3,
        size: (1920, 1080),
        windowed: false,
        out: None,
        ui_every_refresh: false,
    };
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--mode" => {
                args.mode = match it.next().as_deref() {
                    Some("a") => Mode::A,
                    Some("b") => Mode::B,
                    Some("c") => Mode::C,
                    other => panic!("--mode a|b|c, not {other:?}"),
                }
            }
            "--clip" => args.clip = it.next().expect("--clip FILE").into(),
            "--seconds" => args.seconds = it.next().unwrap().parse().unwrap(),
            "--warmup" => args.warmup = it.next().unwrap().parse().unwrap(),
            "--size" => {
                let s = it.next().unwrap();
                let (w, h) = s.split_once('x').unwrap();
                args.size = (w.parse().unwrap(), h.parse().unwrap());
            }
            "--windowed" => args.windowed = true,
            "--out" => args.out = Some(it.next().unwrap().into()),
            "--ui" => {
                args.ui_every_refresh = match it.next().as_deref() {
                    Some("display") => true,
                    Some("video") => false,
                    other => panic!("--ui display|video, not {other:?}"),
                }
            }
            other => panic!("unknown argument {other}"),
        }
    }
    args
}

struct Baseline {
    wall_ns: u64,
    cpu_ns: u64,
    gpu_self: std::collections::BTreeMap<String, u64>,
    gpu_compositor: std::collections::BTreeMap<String, u64>,
    rc6_ms: Option<u64>,
}

fn baseline(compositor: Option<u32>) -> Baseline {
    Baseline {
        wall_ns: now_ns(),
        cpu_ns: stats::cpu_ns(),
        gpu_self: stats::drm_engine_ns(std::process::id()),
        gpu_compositor: compositor.map(stats::drm_engine_ns).unwrap_or_default(),
        rc6_ms: stats::rc6_ms(),
    }
}

struct SpikeView {
    args: Args,
    stats: Arc<Stats>,
    pipeline: gst::Pipeline,
    started: Instant,
    wl: Option<Arc<Wl>>,
    subsurface: Option<Arc<VideoSubsurface>>,
    draw: Option<Rc<VideoDraw>>,
    draw_id: Option<gpui::CustomDrawId>,
    compositor: Option<u32>,
    baseline: Option<Baseline>,
    present_error: Arc<Mutex<Option<String>>>,
    done: bool,
}

impl SpikeView {
    fn new(window: &mut Window, cx: &mut Context<Self>, args: Args) -> anyhow::Result<Self> {
        let stats = Stats::new();
        let wl = match (
            HasDisplayHandle::display_handle(window).map(|h| h.as_raw()),
            HasWindowHandle::window_handle(window).map(|h| h.as_raw()),
        ) {
            (Ok(RawDisplayHandle::Wayland(d)), Ok(RawWindowHandle::Wayland(w))) => {
                // SAFETY: GPUI's display and surface outlive this view (the process).
                Some(Arc::new(unsafe {
                    Wl::new(d.display.as_ptr(), w.surface.as_ptr(), stats.clone())?
                }))
            }
            _ => None,
        };
        let present_error = Arc::new(Mutex::new(None));
        let slot: Arc<Mutex<Option<Frame>>> = Arc::new(Mutex::new(None));
        let seq = Arc::new(AtomicU64::new(0));
        // A new frame for GPUI to draw (modes B and C): wakes the view, which redraws at the next
        // frame callback.
        let (wake_tx, wake_rx) = async_channel::bounded::<()>(1);

        let (tail, subsurface, draw) = match args.mode {
            Mode::A => {
                let wl = wl
                    .as_ref()
                    .ok_or_else(|| anyhow::anyhow!("mode A needs a Wayland session"))?;
                (Tail::DecoderDmaBuf, Some(wl.video_subsurface()?), None)
            }
            Mode::B => (
                Tail::LinearI420DmaBuf {
                    width: args.size.0,
                    height: args.size.1,
                },
                None,
                Some(Rc::new(VideoDraw::new(
                    Upload::DmaBufImport,
                    slot.clone(),
                    stats.clone(),
                    wl.clone(),
                ))),
            ),
            Mode::C => (
                Tail::SystemI420 {
                    width: args.size.0,
                    height: args.size.1,
                },
                None,
                Some(Rc::new(VideoDraw::new(
                    Upload::CpuCopy,
                    slot.clone(),
                    stats.clone(),
                    wl.clone(),
                ))),
            ),
        };

        let on_sample: Box<dyn Fn(gst::Sample, u64) + Send + Sync> = match &subsurface {
            Some(sub) => {
                let sub = sub.clone();
                let err = present_error.clone();
                Box::new(move |sample, decoded_ns| {
                    if let Err(e) = sub.present(sample, decoded_ns) {
                        err.lock().get_or_insert(format!("{e:#}"));
                    }
                })
            }
            None => {
                let slot = slot.clone();
                let stats = stats.clone();
                let wake_tx = wake_tx.clone();
                Box::new(move |sample, decoded_ns| {
                    let seq = seq.fetch_add(1, Ordering::Relaxed) + 1;
                    let mut slot = slot.lock();
                    if slot.is_some() {
                        stats.overwritten.fetch_add(1, Ordering::Relaxed);
                    }
                    *slot = Some(Frame {
                        sample,
                        decoded_ns,
                        seq,
                    });
                    drop(slot);
                    let _ = wake_tx.try_send(());
                })
            }
        };
        let pipeline = pipeline::build(&args.clip, tail, stats.clone(), on_sample)?;
        pipeline.set_state(gst::State::Playing)?;

        let draw_id = draw.as_ref().map(|d| {
            gpui::register_custom_draw(Rc::new(gpui_wgpu::WgpuCustomDrawAdapter(
                d.clone() as Rc<dyn gpui_wgpu::WgpuCustomDraw>
            )))
        });

        cx.spawn(async move |this, cx| {
            while wake_rx.recv().await.is_ok() {
                if this.update(cx, |_, cx| cx.notify()).is_err() {
                    break;
                }
            }
        })
        .detach();
        cx.spawn(async move |this, cx| loop {
            cx.background_executor()
                .timer(Duration::from_millis(250))
                .await;
            if this.update(cx, |_, cx| cx.notify()).is_err() {
                break;
            }
        })
        .detach();

        Ok(Self {
            args,
            stats,
            pipeline,
            started: Instant::now(),
            wl,
            subsurface,
            draw,
            draw_id,
            compositor: stats::compositor_pid(),
            baseline: None,
            present_error,
            done: false,
        })
    }

    /// After the warm-up, zero every counter and take the CPU/GPU baselines.
    fn start_measuring(&mut self) {
        let s = &self.stats;
        for counter in [
            &s.decoded,
            &s.submitted,
            &s.presented,
            &s.discarded,
            &s.overwritten,
            &s.ui_frames,
            &s.last_presented_ns,
        ] {
            counter.store(0, Ordering::Relaxed);
        }
        s.latency_ms.lock().clear();
        s.submit_ms.lock().clear();
        s.interval_ms.lock().clear();
        self.baseline = Some(baseline(self.compositor));
    }

    fn report(&self) -> serde_json::Value {
        let base = self.baseline.as_ref().unwrap();
        let end = baseline(self.compositor);
        let wall = end.wall_ns - base.wall_ns;
        let s = &self.stats;
        let decoded = s.decoded.load(Ordering::Relaxed);
        let presented = s.presented.load(Ordering::Relaxed);
        let refresh = s.refresh_ns.load(Ordering::Relaxed);
        serde_json::json!({
            "mode": format!("{:?}", self.args.mode),
            "ui_redraw": if self.args.ui_every_refresh { "every refresh" } else { "on video frame / HUD change" },
            "clip": self.args.clip.file_name().map(|n| n.to_string_lossy().to_string()),
            "seconds": wall as f64 / 1e9,
            "decoded": decoded,
            "submitted": s.submitted.load(Ordering::Relaxed),
            "presented": presented,
            "discarded": s.discarded.load(Ordering::Relaxed),
            "overwritten_before_draw": s.overwritten.load(Ordering::Relaxed),
            "dropped": decoded.saturating_sub(presented),
            "presented_fps": presented as f64 / (wall as f64 / 1e9),
            "ui_fps": s.ui_frames.load(Ordering::Relaxed) as f64 / (wall as f64 / 1e9),
            "refresh_hz": if refresh > 0 { 1e9 / refresh as f64 } else { 0.0 },
            "latency_decode_to_screen_ms": stats::summary(&s.latency_ms.lock()),
            "latency_decode_to_submit_ms": stats::summary(&s.submit_ms.lock()),
            "present_interval_ms": stats::summary(&s.interval_ms.lock()),
            "cpu_pct_of_one_core": (end.cpu_ns - base.cpu_ns) as f64 / wall as f64 * 100.0,
            "gpu_busy_pct_self": stats::engine_busy(&base.gpu_self, &end.gpu_self, wall),
            "gpu_busy_pct_compositor": stats::engine_busy(&base.gpu_compositor, &end.gpu_compositor, wall),
            "gpu_busy_pct_whole_intel_gpu": match (base.rc6_ms, end.rc6_ms) {
                (Some(a), Some(b)) => Some(100.0 - (b - a) as f64 * 1e6 / wall as f64 * 100.0),
                _ => None,
            },
            "error": self.present_error.lock().clone().or_else(|| self.draw.as_ref().and_then(|d| d.failure())),
        })
    }

    fn finish(&mut self, cx: &mut Context<Self>) {
        if self.done {
            return;
        }
        self.done = true;
        let report = self.report();
        let text = serde_json::to_string_pretty(&report).unwrap();
        #[allow(clippy::print_stdout)]
        {
            println!("{text}");
        }
        if let Some(out) = &self.args.out {
            let _ = std::fs::write(out, &text);
        }
        let _ = self.pipeline.set_state(gst::State::Null);
        if let Some(id) = self.draw_id {
            gpui::unregister_custom_draw(id);
        }
        cx.quit();
    }
}

impl Render for SpikeView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(wl) = &self.wl {
            wl.dispatch();
        }
        let elapsed = self.started.elapsed();
        if self.baseline.is_none() && elapsed >= Duration::from_secs(self.args.warmup) {
            self.start_measuring();
        }
        if elapsed >= Duration::from_secs(self.args.warmup + self.args.seconds) {
            self.finish(cx);
        }
        self.stats.ui_frames.fetch_add(1, Ordering::Relaxed);
        if self.args.ui_every_refresh {
            window.request_animation_frame();
        }

        let s = &self.stats;
        let hud: SharedString = format!(
            "mode {:?}  decoded {}  presented {}  dropped {}  latency p50 {:.1} ms",
            self.args.mode,
            s.decoded.load(Ordering::Relaxed),
            s.presented.load(Ordering::Relaxed),
            s.decoded
                .load(Ordering::Relaxed)
                .saturating_sub(s.presented.load(Ordering::Relaxed)),
            {
                let l = s.latency_ms.lock();
                let mut v = l.clone();
                v.sort_by(|a, b| a.partial_cmp(b).unwrap());
                v.get(v.len() / 2).copied().unwrap_or(0.0)
            }
        )
        .into();

        let draw_id = self.draw_id;
        let subsurface = self.subsurface.clone();
        div()
            .size_full()
            .relative()
            .child(
                canvas(
                    |_, _, _| {},
                    move |bounds: Bounds<gpui::Pixels>, _, window: &mut Window, _| {
                        if let Some(id) = draw_id {
                            window.paint_custom(id, bounds);
                        }
                        if let Some(sub) = &subsurface {
                            sub.place(
                                f32::from(bounds.origin.x).round() as i32,
                                f32::from(bounds.origin.y).round() as i32,
                                f32::from(bounds.size.width).round() as i32,
                                f32::from(bounds.size.height).round() as i32,
                            );
                        }
                    },
                )
                .absolute()
                .size_full(),
            )
            .child(
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .w_full()
                    .h(px(40.))
                    .bg(rgb(0x1b1d23))
                    .text_color(rgb(0xffffff))
                    .px(px(16.))
                    .flex()
                    .items_center()
                    .child(SharedString::from(format!(
                        "Photon Linux video spike: mode {:?} ({})",
                        self.args.mode,
                        match self.args.mode {
                            Mode::A => "dmabuf subsurface below GPUI",
                            Mode::B => "dmabuf imported into GPUI's wgpu frame",
                            Mode::C => "CPU copy into GPUI's wgpu frame",
                        }
                    ))),
            )
            .child(
                div()
                    .absolute()
                    .bottom(px(32.))
                    .left(px(32.))
                    .p(px(12.))
                    .rounded(px(10.))
                    .bg(rgba(0x000000b0))
                    .text_color(rgb(0xffffff))
                    .child(hud),
            )
    }
}

fn main() {
    gst::init().expect("gstreamer init");
    let args = parse_args();
    let platform = gpui_linux::current_platform(false);
    Application::with_platform(platform).run(move |cx: &mut App| {
        let bounds = Bounds {
            origin: point(px(0.), px(0.)),
            size: size(px(1280.), px(720.)),
        };
        let options = WindowOptions {
            window_bounds: Some(if args.windowed {
                WindowBounds::Windowed(bounds)
            } else {
                WindowBounds::Fullscreen(bounds)
            }),
            window_background: WindowBackgroundAppearance::Transparent,
            ..Default::default()
        };
        let args = args.clone();
        cx.open_window(options, move |window, cx| {
            cx.new(|cx| SpikeView::new(window, cx, args).expect("spike setup"))
        })
        .expect("open window");
    });
}
