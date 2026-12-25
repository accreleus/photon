//! The connection line of the detailed statistics (#356), at every text size, in a window of
//! 1120 x 700 points on a top and a bottom dock:
//!
//! - it takes no room of its own: the line stands under the readings, where the server's verdict
//!   beside them leaves some. Large text may grow the shelf, by less than a line and its gap;
//! - it is whole above the shelf's edge, without scrolling ([`line_end`]).
//!
//! And in a region too narrow for the readings, which run past its edge there, the line wraps in
//! what shows of them.
//!
//! Drawn through the real screens on gpui's headless context; the depth is the one the shelf
//! reports for the room the picture makes (`Actions::shelf_fit`).
//!
//! Needs `--features snapshots` (gpui's `test-support`). A plain `main`, as `tests/list_scroll.rs`.

// A test harness: printing its report is the point.
#![allow(clippy::print_stdout)]
#![cfg(all(photon_macos, feature = "snapshots"))]

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;

use gpui::{
    px, size, AnyWindowHandle, App, AppContext as _, Context, HeadlessAppContext, IntoElement,
    Platform as _, Render, Window,
};
use photon::design::tokens;
use photon::model::hud::Dock;
use photon::model::room;
use photon::screens::{self, Actions, Focus, Screen, Ui};
use photon::theme::Layout;
use quasar_client_core::relay::{
    ConnectionDetails, IcePath, RelaySummary, RelayTransport, TcpRelaysOff,
};
use quasar_client_core::session_view::connection;

const W: f32 = 1120.0;
const H: f32 = 700.0;

struct View {
    screen: Screen,
    ui: Ui,
    layout: Layout,
}

impl Render for View {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        photon::theme::sync_layout(self.layout, window, cx);
        screens::render(&self.screen, &self.ui, cx)
    }
}

/// What the verdict column holds.
#[derive(Clone, Copy, PartialEq)]
enum Verdict {
    /// The fixture's: its word, two lines of explanation and a measurement.
    Whole,
    /// Its word alone, which is less deep than the readings.
    WordOnly,
}

/// How the statistics are drawn.
#[derive(Debug, Clone, Copy)]
struct Case {
    dock: Dock,
    /// Text at this many times its size.
    text: f32,
    /// The width of the region the HUD is laid out for.
    region: f32,
}

/// The depth of the detailed statistics.
fn depth(
    cx: &mut HeadlessAppContext,
    Case { dock, text, region }: Case,
    verdict: Verdict,
    lines: &[String],
) -> f64 {
    let mut screen = photon::fixtures::all()
        .into_iter()
        .find(|fixture| fixture.name == "hud-shelf-stats-detailed")
        .expect("the detailed statistics fixture")
        .screen;
    let Screen::Session(session) = &mut screen else {
        panic!("the detailed statistics are a session's");
    };
    let hud = session.hud.as_mut().expect("a HUD");
    hud.prefs.dock = dock;
    hud.region_w = Some(f64::from(region));
    hud.connection = lines.to_vec();
    if verdict == Verdict::WordOnly {
        let verdict = hud.verdict.as_mut().expect("a verdict");
        verdict.reason.clear();
        verdict.rows.clear();
    }
    assert_eq!(hud.dock(), dock, "the case draws the dock it names");
    let layout = Layout::DESKTOP.with_text(text);
    let measured: Rc<Cell<Option<f64>>> = Default::default();
    let seen = Rc::clone(&measured);
    let window: AnyWindowHandle = cx
        .open_window(size(px(region), px(H)), move |_, app: &mut App| {
            let mut actions = Actions::inert();
            actions.shelf_fit = Some(Rc::new(move |_, depth, _| seen.set(Some(depth))));
            let ui = Ui {
                actions,
                focus: Focus::new(app),
                chrome: screens::Chrome::macos(),
                form: photon::device::Form::Mac,
                ring: screens::Ring::none(),
                art: Default::default(),
                keyboard: None,
            };
            app.new(|_| View { screen, ui, layout })
        })
        .expect("open the window")
        .into();
    cx.update_window(window, |_, window, app| {
        let _ = window.draw(app);
    })
    .expect("draw");
    cx.update_window(window, |_, window, _| window.remove_window())
        .expect("close the window");
    measured.get().expect("the shelf reported its depth")
}

/// How deep a shelf would be that ends under the connection line. The heading and the verdict beside
/// the line can be deeper than it, so it is measured with [`BELOW`] more lines of text under it,
/// which make its column the deepest, and those are taken off again.
fn line_end(cx: &mut HeadlessAppContext, case: Case, lines: &[String]) -> f64 {
    let mut with_below = |count: usize| {
        let mut lines = lines.to_vec();
        let last = lines.last_mut().expect("a connection line");
        last.push_str(&"\n.".repeat(count));
        depth(cx, case, Verdict::WordOnly, &lines)
    };
    let deep = with_below(BELOW);
    let line = deep - with_below(BELOW - 1);
    let size = f64::from(tokens::T_XS * case.text);
    assert!(
        (size..size * 2.0).contains(&line),
        "{case:?}: one more line of {size} points makes the shelf {line} deeper"
    );
    deep - line * BELOW as f64
}

/// Enough lines to be deeper than the heading, whose buttons stack at the largest text size, and than
/// the verdict, which has no width left in a narrow region.
const BELOW: usize = 30;

fn main() {
    let platform = gpui_macos::MacPlatform::new(true);
    let text_system = platform.text_system();
    drop(platform);
    let mut cx = HeadlessAppContext::with_platform(text_system, Arc::new(()), || Ok(None));
    cx.update(|app| {
        photon::theme::install(app);
        photon::theme::set_viewport(size(px(W), px(H)), app);
        screens::bind_keys(app);
    });

    let relay = |over, skipped| {
        connection::lines(&ConnectionDetails {
            path: Some(IcePath::Relay(Some(over))),
            relays: RelaySummary {
                udp: 1,
                tcp: 1,
                skipped,
                ..Default::default()
            },
            failed: false,
        })
    };
    // The longest path, and a path with what was left out beside it.
    let longest = relay(RelayTransport::Tcp, None);
    let both = relay(RelayTransport::Udp, Some(TcpRelaysOff::Runtime));
    assert_eq!((longest.len(), both.len()), (1, 2));

    let mut failures = Vec::new();
    for dock in [Dock::Bottom, Dock::Top] {
        for text in [1.0, tokens::TEXT_SCALE_LARGE, tokens::TEXT_SCALE_LARGEST] {
            // A shelf of this content is drawn whole; a deeper one scrolls.
            let room = room::room_max(dock) * f64::from(H) - f64::from(tokens::HUD_BAR_H);
            // Less than one line of text and the gap over it, and nothing at the usual size.
            let grows = if text == 1.0 {
                0.5
            } else {
                f64::from(tokens::T_XS * text * 2.0)
            };
            for (what, lines) in [("longest", &longest), ("two lines", &both)] {
                let case = Case {
                    dock,
                    text,
                    region: W,
                };
                let without = depth(&mut cx, case, Verdict::Whole, &[]);
                let with = depth(&mut cx, case, Verdict::Whole, lines);
                let line_end = line_end(&mut cx, case, lines);
                println!(
                    "{dock:?}, text x{text}, {what}: {without:.1} points deep without, {with:.1} \
                     with; the line ends at {line_end:.1} of {room:.1}"
                );
                if with - without >= grows {
                    failures.push(format!(
                        "{dock:?}, text x{text}, {what}: the line makes the shelf {:.1} deeper",
                        with - without
                    ));
                }
                if line_end > room {
                    failures.push(format!(
                        "{dock:?}, text x{text}, {what}: the line ends {:.1} below the edge",
                        line_end - room
                    ));
                }
            }
        }
    }
    // The longest line needs a second line of text where a short one needs one.
    let narrow = Case {
        dock: Dock::Bottom,
        text: tokens::TEXT_SCALE_LARGEST,
        region: 400.0,
    };
    let short = line_end(&mut cx, narrow, &["Connection: direct".to_owned()]);
    let long = line_end(&mut cx, narrow, &longest);
    println!("{narrow:?}: a short line ends at {short:.1}, the longest at {long:.1}");
    if long - short < f64::from(tokens::T_XS * narrow.text) {
        failures.push(format!("{narrow:?}: the longest line does not wrap"));
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
