//! The glass blur as GPUI's Metal renderer draws it (headless, as the snapshots are): hard black
//! and white stripes under a glass panel come out smooth inside it and stay hard outside; under
//! Reduce Transparency the panel is solid and nothing is blurred.
//!
//! Needs `--features snapshots` (gpui's `test-support`). A plain `main`, one process per case: the
//! Mac platform must be created on the main thread (`tests/keyboard.rs`).

// A test harness: printing its report is the point.
#![allow(clippy::print_stdout, clippy::print_stderr)]
#![cfg(all(photon_macos, feature = "snapshots"))]

use std::sync::Arc;

use gpui::{
    div, prelude::*, px, size, AnyWindowHandle, Context, Corners, HeadlessAppContext,
    Platform as _, PlatformHeadlessRenderer, Render, Window,
};
use gpui_macos::metal_renderer::MetalHeadlessRenderer;
use photon::design::{Appearance, Contrast};
use photon::glass::{glass, GlassLevel};
use photon::theme::{self, Drawing};

/// Stripes with a glass panel at x 100..300, y 50..150 (points). `clipped`: the panel sits in an
/// `overflow_hidden` parent that ends at x 200.
struct Stripes {
    clipped: bool,
}

impl Render for Stripes {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let stripes = (0..100).map(|i| {
            div()
                .w(px(4.0))
                .h_full()
                .bg(gpui::rgb(if i % 2 == 0 { 0x000000 } else { 0xffffff }))
        });
        let panel = glass(GlassLevel::Surface, Corners::all(px(0.0)))
            .absolute()
            .w(px(200.0))
            .h(px(100.0));
        let placed = if self.clipped {
            div()
                .absolute()
                .left(px(100.0))
                .top(px(50.0))
                .w(px(100.0))
                .h(px(100.0))
                .overflow_hidden()
                .child(panel.left_0().top_0())
        } else {
            div()
                .absolute()
                .size_full()
                .child(panel.left(px(100.0)).top(px(50.0)))
        };
        div()
            .size_full()
            .relative()
            .flex()
            .children(stripes)
            .child(placed)
    }
}

/// The stripes drawn with `contrast`: the image (2x pixels).
fn draw(contrast: Contrast) -> image::RgbaImage {
    draw_stripes(contrast, false)
}

fn draw_stripes(contrast: Contrast, clipped: bool) -> image::RgbaImage {
    let platform = gpui_macos::MacPlatform::new(true);
    let text_system = platform.text_system();
    drop(platform);
    let mut cx = HeadlessAppContext::with_platform(text_system, Arc::new(()), || {
        Ok(MetalHeadlessRenderer::try_new().map(|renderer| {
            let renderer: Box<dyn PlatformHeadlessRenderer> = Box::new(renderer);
            renderer
        }))
    });
    theme::draw_in(Drawing {
        appearance: Appearance::Dark,
        contrast,
        reduce_motion: true,
    });
    let handle = cx
        .open_window(size(px(400.0), px(200.0)), move |_, app| {
            app.new(|_| Stripes { clipped })
        })
        .expect("window");
    let any: AnyWindowHandle = handle.into();
    cx.update_window(any, |_, window, app| {
        let _ = window.draw(app);
        window.render_to_image()
    })
    .expect("update")
    .expect("image")
}

/// The luminance range along row `y` over `xs` (2x pixels).
fn spread(image: &image::RgbaImage, y: u32, xs: std::ops::Range<u32>) -> f32 {
    let values: Vec<f32> = xs
        .map(|x| {
            let p = image.get_pixel(x, y);
            (u32::from(p[0]) + u32::from(p[1]) + u32::from(p[2])) as f32 / 3.0
        })
        .collect();
    values.iter().copied().fold(f32::MIN, f32::max)
        - values.iter().copied().fold(f32::MAX, f32::min)
}

/// The mean luminance along row `y` over `xs`.
fn mean(image: &image::RgbaImage, y: u32, xs: std::ops::Range<u32>) -> f32 {
    let n = xs.len() as f32;
    xs.map(|x| {
        let p = image.get_pixel(x, y);
        (u32::from(p[0]) + u32::from(p[1]) + u32::from(p[2])) as f32 / 3.0
    })
    .sum::<f32>()
        / n
}

/// The glass tint drawn opaque, as Reduce Transparency draws it: its luminance.
fn solid_tint() -> f32 {
    let rgba = photon::design::tokens::GLASS_TINT;
    (((rgba >> 24) & 0xff) + ((rgba >> 16) & 0xff) + ((rgba >> 8) & 0xff)) as f32 / 3.0
}

fn blurs_what_is_behind_it() {
    let image = draw(Contrast::default());
    let outside = spread(&image, 20, 220..420);
    // The panel spans x 200..600, y 100..300; its middle, clear of the edges' margin.
    let inside = spread(&image, 200, 300..500);
    let shows = mean(&image, 200, 300..500);
    println!("outside {outside}, inside {inside}, mean {shows}");
    assert!(outside > 200.0, "the stripes are hard outside: {outside}");
    assert!(inside < 8.0, "the stripes are blurred inside: {inside}");
    // Mid-grey stripes through a .62 tint: clearly lighter than the tint alone.
    assert!(
        shows > solid_tint() + 20.0,
        "the backdrop shows through the tint: {shows} against {}",
        solid_tint()
    );
}

fn reduce_transparency_is_solid() {
    let image = draw(Contrast {
        increase: false,
        reduce_transparency: true,
    });
    let inside = spread(&image, 200, 300..500);
    let shows = mean(&image, 200, 300..500);
    println!("inside {inside}, mean {shows}");
    assert!(
        inside < 1.0,
        "a solid panel shows nothing through: {inside}"
    );
    assert!(
        (shows - solid_tint()).abs() < 2.0,
        "the panel is the tint, opaque: {shows} against {}",
        solid_tint()
    );
}

/// Inside an `overflow_hidden` parent the glass is drawn only where the parent shows it: the
/// stripes stay hard past the parent's edge, where the unclipped panel would have blurred them.
fn an_overflow_hidden_parent_clips_the_glass() {
    let image = draw_stripes(Contrast::default(), true);
    // The parent shows x 100..200 pt (200..400 px); the panel would reach 300 pt (600 px).
    let inside = spread(&image, 200, 220..380);
    let past = spread(&image, 200, 420..580);
    println!("inside {inside}, past the clip {past}");
    assert!(inside < 8.0, "blurred inside the parent: {inside}");
    assert!(past > 200.0, "hard past the parent's edge: {past}");
}

const CASES: &[(&str, fn())] = &[
    ("blurs_what_is_behind_it", blurs_what_is_behind_it),
    (
        "an_overflow_hidden_parent_clips_the_glass",
        an_overflow_hidden_parent_clips_the_glass,
    ),
    ("reduce_transparency_is_solid", reduce_transparency_is_solid),
];

fn main() {
    let mut args = std::env::args()
        .skip(1)
        .filter(|arg| !arg.starts_with("--"));
    if let Some(name) = args.next() {
        let case = CASES
            .iter()
            .find(|(n, _)| *n == name)
            .expect("unknown case");
        (case.1)();
        return;
    }
    let exe = std::env::current_exe().expect("exe");
    let mut failed = 0;
    for (name, _) in CASES {
        let status = std::process::Command::new(&exe)
            .arg(name)
            .status()
            .expect("run case");
        println!(
            "test {name} ... {}",
            if status.success() { "ok" } else { "FAILED" }
        );
        failed += u32::from(!status.success());
    }
    println!("\n{} passed; {failed} failed", CASES.len() as u32 - failed);
    std::process::exit(i32::from(failed > 0));
}
