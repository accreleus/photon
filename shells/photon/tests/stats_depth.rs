//! The connection line of the detailed statistics (#356), at every text size, on a top and a bottom
//! dock:
//!
//! - it takes no room of its own in a window of 1120 x 700 points: the line stands under the readings,
//!   where the server's verdict beside them leaves some, and the shelf is as deep as without it;
//! - it is whole above the shelf's edge there, without scrolling ([`line_end`]);
//! - it ends inside the width of the HUD in every [`Place`], where the readings may run past the edge.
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
    px, size, AnyWindowHandle, App, AppContext as _, Bounds, Context, HeadlessAppContext,
    IntoElement, Pixels, Platform as _, Render, Window,
};
use photon::design::tokens;
use photon::device::Form;
use photon::elements;
use photon::model::hud::Dock;
use photon::model::room;
use photon::screens::{self, Actions, Focus, Screen, Ui};
use photon::theme::Layout;
use quasar_client_core::relay::{
    ConnectionDetails, IcePath, RelaySummary, RelayTransport, TcpRelaysOff, Unusable,
};
use quasar_client_core::session_view::connection;

struct View {
    screen: Screen,
    ui: Ui,
    layout: Layout,
}

impl Render for View {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        photon::theme::forget_placed();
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

/// Where the HUD is laid out.
#[derive(Debug, Clone, Copy)]
struct Place {
    name: &'static str,
    form: Form,
    window: (f32, f32),
    /// The safe area at the left and at the right.
    sides: f32,
    /// The HUD keeps to a pane this wide at the left of the safe area (a screen folded upright).
    pane: Option<f32>,
    /// The HUD is in the on-screen pad's pane, and its region is inside the safe area.
    split: bool,
}

const WINDOW: Place = Place {
    name: "window",
    form: Form::Mac,
    window: (1120.0, 700.0),
    sides: 0.0,
    pane: None,
    split: false,
};
/// An iPhone held landscape: the sensor housing's inset is at both sides.
const PHONE: Place = Place {
    name: "phone",
    form: Form::Phone,
    window: (852.0, 393.0),
    sides: 59.0,
    ..WINDOW
};
const PLACES: [Place; 7] = [
    WINDOW,
    Place {
        name: "narrowest window",
        window: (720.0, 700.0),
        ..WINDOW
    },
    Place {
        name: "stacked",
        window: (400.0, 700.0),
        ..WINDOW
    },
    Place {
        name: "pad",
        form: Form::Pad,
        window: (1194.0, 834.0),
        ..WINDOW
    },
    PHONE,
    Place {
        name: "phone, pane",
        pane: Some(560.0),
        ..PHONE
    },
    Place {
        name: "phone, split",
        split: true,
        ..PHONE
    },
];

impl Place {
    /// The HUD's left and right edge in the window.
    fn edges(&self) -> (f32, f32) {
        let right = self.window.0 - self.sides;
        (
            self.sides,
            self.pane.map_or(right, |width| self.sides + width),
        )
    }

    /// The width the model gives the HUD: the whole region's, or a pane's inside the safe area.
    fn region(&self) -> f32 {
        let (left, right) = self.edges();
        if self.pane.is_some() || self.split {
            right - left
        } else {
            self.window.0
        }
    }
}

/// How the statistics are drawn.
#[derive(Debug, Clone, Copy)]
struct Case {
    place: Place,
    dock: Dock,
    /// Text at this many times its size.
    text: f32,
}

/// The detailed statistics as laid out: how deep the shelf is, and where each connection line is.
fn laid(
    cx: &mut HeadlessAppContext,
    Case { place, dock, text }: Case,
    verdict: Verdict,
    lines: &[String],
) -> (f64, Vec<Bounds<Pixels>>) {
    let mut screen = photon::fixtures::all()
        .into_iter()
        .find(|fixture| fixture.name == "hud-shelf-stats-detailed")
        .expect("the detailed statistics fixture")
        .screen;
    let Screen::Session(session) = &mut screen else {
        panic!("the detailed statistics are a session's");
    };
    session.room.hud_span = place.pane.map(|width| (0.0, f64::from(width)));
    let hud = session.hud.as_mut().expect("a HUD");
    hud.prefs.dock = dock;
    hud.below = place.split;
    hud.region_w = Some(f64::from(place.region()));
    hud.connection = lines.to_vec();
    if verdict == Verdict::WordOnly {
        let verdict = hud.verdict.as_mut().expect("a verdict");
        verdict.reason.clear();
        verdict.rows.clear();
    }
    let (width, height) = place.window;
    let layout = Layout {
        scale: photon::design::applied_layout_scale(place.form, width, height),
        ..Layout::DESKTOP
    }
    .with_text(text);
    let measured: Rc<Cell<Option<f64>>> = Default::default();
    let seen = Rc::clone(&measured);
    let window: AnyWindowHandle = cx
        .open_window(size(px(width), px(height)), move |_, app: &mut App| {
            let mut actions = Actions::inert();
            actions.shelf_fit = Some(Rc::new(move |_, depth, _| seen.set(Some(depth))));
            let mut chrome = screens::Chrome::macos();
            chrome.safe_area.left = px(place.sides);
            chrome.safe_area.right = px(place.sides);
            let ui = Ui {
                actions,
                focus: Focus::new(app),
                chrome,
                form: place.form,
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
    let placed = lines
        .iter()
        .map(|line| {
            photon::theme::placed(&elements::hud_connection(line))
                .unwrap_or_else(|| panic!("{}: \"{line}\" was not drawn", place.name))
        })
        .collect();
    let depth = measured.get().expect("the shelf reported its depth");
    (depth, placed)
}

/// How deep a shelf would be that ends under the connection line. The heading and the verdict beside
/// the line can be deeper than it, so it is measured with [`BELOW`] more lines of text under it,
/// which make its column the deepest, and those are taken off again.
fn line_end(cx: &mut HeadlessAppContext, case: Case, lines: &[String]) -> f64 {
    let mut with_below = |count: usize| {
        let mut lines = lines.to_vec();
        let last = lines.last_mut().expect("a connection line");
        last.push_str(&"\n.".repeat(count));
        laid(cx, case, Verdict::WordOnly, &lines).0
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

/// Enough lines to be deeper than the heading, whose buttons stack at the largest text size.
const BELOW: usize = 30;

/// Layout rounding, in points.
const ROUNDING: f64 = 0.5;

const TEXT: [f32; 3] = [1.0, tokens::TEXT_SCALE_LARGE, tokens::TEXT_SCALE_LARGEST];

fn main() {
    let platform = gpui_macos::MacPlatform::new(true);
    let text_system = platform.text_system();
    drop(platform);
    let mut cx = HeadlessAppContext::with_platform(text_system, Arc::new(()), || Ok(None));
    cx.update(|app| {
        photon::theme::install(app);
        photon::theme::set_viewport(size(px(WINDOW.window.0), px(WINDOW.window.1)), app);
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
    // The longest second line, after the shortest path: the widest row of two that a phone would
    // still take for one if its side insets were forgotten.
    let widest = connection::lines(&ConnectionDetails {
        path: Some(IcePath::Direct),
        relays: RelaySummary {
            unusable: Some(Unusable::Addresses),
            ..Default::default()
        },
        failed: false,
    });
    assert_eq!((longest.len(), both.len(), widest.len()), (1, 2, 2));

    let cases = [
        ("longest", &longest),
        ("two lines", &both),
        ("longest second line", &widest),
    ];

    let mut failures = Vec::new();
    for dock in [Dock::Bottom, Dock::Top] {
        // A shelf of this content is drawn whole; a deeper one scrolls.
        let room = room::room_max(dock) * f64::from(WINDOW.window.1) - f64::from(tokens::HUD_BAR_H);
        for text in TEXT {
            for (what, lines) in cases {
                let case = Case {
                    place: WINDOW,
                    dock,
                    text,
                };
                let (without, _) = laid(&mut cx, case, Verdict::Whole, &[]);
                let (with, _) = laid(&mut cx, case, Verdict::Whole, lines);
                let line_end = line_end(&mut cx, case, lines);
                let name = format!("{dock:?}, text x{text}, {what}");
                println!(
                    "{name}: {without:.1} points deep without, {with:.1} with; the line ends at \
                     {line_end:.1} of {room:.1}"
                );
                if (with - without).abs() > ROUNDING {
                    failures.push(format!(
                        "{name}: the line makes the shelf {:.1} deeper",
                        with - without
                    ));
                }
                if line_end > room {
                    failures.push(format!(
                        "{name}: the line ends {:.1} below the edge",
                        line_end - room
                    ));
                }
            }
        }
    }
    for place in PLACES {
        for dock in [Dock::Bottom, Dock::Top] {
            for text in TEXT {
                for (what, lines) in cases {
                    let case = Case { place, dock, text };
                    let (_, placed) = laid(&mut cx, case, Verdict::Whole, lines);
                    let (left, right) = place.edges();
                    let start = placed.iter().map(|at| f32::from(at.left()));
                    let start = start.fold(f32::INFINITY, f32::min);
                    let end = placed.iter().map(|at| f32::from(at.right()));
                    let end = end.fold(0.0, f32::max);
                    let name = format!("{}, {dock:?}, text x{text}, {what}", place.name);
                    println!(
                        "{name}: across {start:.1} to {end:.1}, the HUD {left:.1} to {right:.1}"
                    );
                    if start < left || end > right {
                        failures.push(format!(
                            "{name}: the line ends {:.1} past the HUD's edge",
                            end - right
                        ));
                    }
                    // A pane is inside the safe area already: taken off twice, the longest line would
                    // have no room for one row there.
                    let row = f32::from(placed[0].size.height);
                    if (place.pane.is_some() || place.split)
                        && lines.len() == 1
                        && row > tokens::T_XS * text * 2.0
                    {
                        failures.push(format!("{name}: wraps with room for it"));
                    }
                }
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
