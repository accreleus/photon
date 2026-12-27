//! The HUD's line icons as vector geometry (U8), after `docs/design/hud-v3-reference.html`'s
//! inline SVGs: an 18-unit box, 1.5-unit strokes, square ends. GPUI-free data; `theme::glyph`
//! paints a glyph's [`Glyph::svg`] at a size and stroke width taken from the tokens (`hud-icon`,
//! `hud-icon-stroke`). No icon font.

/// The side of the box every glyph is drawn in.
pub const BOX: f32 = 18.0;

/// One mark of a glyph, in box units.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Mark {
    /// An open polyline, stroked.
    Line(&'static [(f32, f32)]),
    /// A closed polygon, stroked.
    Shape(&'static [(f32, f32)]),
    /// A rounded rectangle, stroked: x, y, width, height, corner radius.
    RoundRect(f32, f32, f32, f32, f32),
    /// A circle, stroked: centre and radius.
    Ring(f32, f32, f32),
    /// A filled dot: centre and radius.
    Dot(f32, f32, f32),
    /// The lower half of a circle, stroked: centre and radius (the microphone's cradle).
    Cradle(f32, f32, f32),
    /// A closed curve, stroked: where it starts, then each cubic Bézier's two controls and end.
    Curve((f32, f32), &'static [[(f32, f32); 3]]),
    /// The same, filled.
    Solid((f32, f32), &'static [[(f32, f32); 3]]),
}

/// The HUD's glyphs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Glyph {
    /// Switch game: a 2×2 grid of games.
    Games,
    /// Controller & input: a gamepad.
    Input,
    /// Performance stats: bars.
    Stats,
    /// Display: a monitor outline.
    Display,
    /// Capture input: a pointer.
    Capture,
    Mic,
    MicOff,
    /// Full screen: four corners.
    Fullscreen,
    /// The collapse chevron, pointing up, down, left or right.
    ChevronUp,
    ChevronDown,
    ChevronLeft,
    ChevronRight,
    /// End session: out of the door.
    Exit,
    /// The strip's destinations when it is compact: a house, a grid, a magnifier, a person.
    Home,
    Library,
    Search,
    Account,
    /// A warning: a triangle with an exclamation mark (the warning toast's icon).
    Warning,
    /// The touch pad's View button: two overlapping windows (a controller's own mark).
    View,
    /// The touch pad's Menu button: three lines.
    Menu,
    /// The touch pad's HUD button: a gear.
    Settings,
    /// Not a favourite: an empty heart. This, `HeartFull` and `Close` are drawn because no font of
    /// the browser build has a character for them (#212).
    Heart,
    /// A favourite: a full heart.
    HeartFull,
    /// Close: a cross.
    Close,
}

const MIC: &[Mark] = &[
    Mark::RoundRect(6.6, 1.9, 4.8, 8.6, 2.4),
    Mark::Line(&[(4.0, 8.4), (4.0, 9.0)]),
    Mark::Line(&[(14.0, 8.4), (14.0, 9.0)]),
    Mark::Cradle(9.0, 9.0, 5.0),
    Mark::Line(&[(9.0, 14.0), (9.0, 16.1)]),
];

const MIC_OFF: &[Mark] = &[
    Mark::RoundRect(6.6, 1.9, 4.8, 8.6, 2.4),
    Mark::Line(&[(4.0, 8.4), (4.0, 9.0)]),
    Mark::Line(&[(14.0, 8.4), (14.0, 9.0)]),
    Mark::Cradle(9.0, 9.0, 5.0),
    Mark::Line(&[(9.0, 14.0), (9.0, 16.1)]),
    Mark::Line(&[(2.6, 2.6), (15.4, 15.4)]),
];

impl Glyph {
    /// The glyph's marks, in box units.
    pub fn marks(self) -> &'static [Mark] {
        match self {
            // A 2×2 grid: the games to switch to (the strip's Library glyph's shape).
            Glyph::Games => &[
                Mark::RoundRect(2.6, 2.6, 5.4, 5.4, 1.2),
                Mark::RoundRect(10.0, 2.6, 5.4, 5.4, 1.2),
                Mark::RoundRect(2.6, 10.0, 5.4, 5.4, 1.2),
                Mark::RoundRect(10.0, 10.0, 5.4, 5.4, 1.2),
            ],
            // A gamepad: its body, the d-pad's cross and two face buttons.
            Glyph::Input => &[
                Mark::RoundRect(1.6, 4.4, 14.8, 9.2, 3.4),
                Mark::Line(&[(5.4, 7.6), (5.4, 10.4)]),
                Mark::Line(&[(4.0, 9.0), (6.8, 9.0)]),
                Mark::Dot(12.0, 8.2, 0.85),
                Mark::Dot(13.4, 10.2, 0.85),
            ],
            Glyph::Stats => &[
                Mark::Line(&[(2.8, 15.0), (2.8, 9.6)]),
                Mark::Line(&[(9.0, 15.0), (9.0, 4.0)]),
                Mark::Line(&[(15.2, 15.0), (15.2, 7.2)]),
            ],
            // A monitor outline on its stand.
            Glyph::Display => &[
                Mark::RoundRect(1.8, 2.8, 14.4, 9.6, 1.6),
                Mark::Line(&[(9.0, 12.4), (9.0, 15.0)]),
                Mark::Line(&[(5.6, 15.4), (12.4, 15.4)]),
            ],
            Glyph::Capture => &[Mark::Shape(&[
                (4.6, 2.4),
                (4.6, 14.6),
                (7.9, 11.6),
                (10.1, 16.2),
                (12.1, 15.3),
                (9.9, 10.7),
                (14.4, 10.7),
            ])],
            Glyph::Mic => MIC,
            Glyph::MicOff => MIC_OFF,
            Glyph::Fullscreen => &[
                Mark::Line(&[(3.0, 6.5), (3.0, 3.5), (6.0, 3.5)]),
                Mark::Line(&[(15.0, 6.5), (15.0, 3.5), (12.0, 3.5)]),
                Mark::Line(&[(3.0, 11.5), (3.0, 14.5), (6.0, 14.5)]),
                Mark::Line(&[(15.0, 11.5), (15.0, 14.5), (12.0, 14.5)]),
            ],
            Glyph::ChevronUp => &[Mark::Line(&[(4.5, 11.0), (9.0, 6.5), (13.5, 11.0)])],
            Glyph::ChevronDown => &[Mark::Line(&[(4.5, 7.0), (9.0, 11.5), (13.5, 7.0)])],
            Glyph::ChevronLeft => &[Mark::Line(&[(11.0, 4.5), (6.5, 9.0), (11.0, 13.5)])],
            Glyph::ChevronRight => &[Mark::Line(&[(7.0, 4.5), (11.5, 9.0), (7.0, 13.5)])],
            Glyph::Home => &[
                Mark::Line(&[(2.4, 8.2), (9.0, 2.6), (15.6, 8.2)]),
                Mark::Line(&[(4.2, 7.2), (4.2, 15.4), (13.8, 15.4), (13.8, 7.2)]),
                Mark::Line(&[(7.4, 15.4), (7.4, 10.8), (10.6, 10.8), (10.6, 15.4)]),
            ],
            Glyph::Library => &[
                Mark::RoundRect(2.6, 2.6, 5.4, 5.4, 1.2),
                Mark::RoundRect(10.0, 2.6, 5.4, 5.4, 1.2),
                Mark::RoundRect(2.6, 10.0, 5.4, 5.4, 1.2),
                Mark::RoundRect(10.0, 10.0, 5.4, 5.4, 1.2),
            ],
            Glyph::Search => &[
                Mark::Ring(7.8, 7.8, 5.0),
                Mark::Line(&[(11.5, 11.5), (15.8, 15.8)]),
            ],
            Glyph::Account => &[
                Mark::Ring(9.0, 6.4, 3.0),
                Mark::Line(&[
                    (3.2, 15.6),
                    (3.6, 13.4),
                    (6.2, 11.6),
                    (11.8, 11.6),
                    (14.4, 13.4),
                    (14.8, 15.6),
                ]),
            ],
            Glyph::Exit => &[
                Mark::Line(&[(7.0, 3.0), (4.0, 3.0), (4.0, 15.0), (7.0, 15.0)]),
                Mark::Line(&[(11.0, 5.5), (14.5, 9.0), (11.0, 12.5)]),
                Mark::Line(&[(14.5, 9.0), (7.5, 9.0)]),
            ],
            Glyph::View => &[
                Mark::Line(&[
                    (4.6, 12.2),
                    (2.4, 12.2),
                    (2.4, 3.0),
                    (11.2, 3.0),
                    (11.2, 5.4),
                ]),
                Mark::RoundRect(6.6, 6.6, 9.0, 8.4, 1.2),
            ],
            Glyph::Menu => &[
                Mark::Line(&[(3.4, 5.0), (14.6, 5.0)]),
                Mark::Line(&[(3.4, 9.0), (14.6, 9.0)]),
                Mark::Line(&[(3.4, 13.0), (14.6, 13.0)]),
            ],
            // A wheel with eight teeth round a hub.
            Glyph::Settings => &[
                Mark::Ring(9.0, 9.0, 4.9),
                Mark::Ring(9.0, 9.0, 1.9),
                Mark::Line(&[(13.9, 9.0), (16.2, 9.0)]),
                Mark::Line(&[(12.46, 5.54), (14.09, 3.91)]),
                Mark::Line(&[(9.0, 4.1), (9.0, 1.8)]),
                Mark::Line(&[(5.54, 5.54), (3.91, 3.91)]),
                Mark::Line(&[(4.1, 9.0), (1.8, 9.0)]),
                Mark::Line(&[(5.54, 12.46), (3.91, 14.09)]),
                Mark::Line(&[(9.0, 13.9), (9.0, 16.2)]),
                Mark::Line(&[(12.46, 12.46), (14.09, 14.09)]),
            ],
            // Smaller than the full one by half a stroke, which lies on both sides of the line.
            Glyph::Heart => &[Mark::Curve(
                (9.0, 14.8),
                &[
                    [(7.3, 13.5), (2.8, 10.6), (2.8, 7.0)],
                    [(2.8, 4.9), (4.2, 3.5), (6.0, 3.5)],
                    [(7.3, 3.5), (8.4, 4.2), (9.0, 5.5)],
                    [(9.6, 4.2), (10.7, 3.5), (12.0, 3.5)],
                    [(13.8, 3.5), (15.2, 4.9), (15.2, 7.0)],
                    [(15.2, 10.6), (10.7, 13.5), (9.0, 14.8)],
                ],
            )],
            Glyph::HeartFull => &[Mark::Solid(
                (9.0, 15.9),
                &[
                    [(7.2, 14.6), (1.9, 11.2), (1.9, 6.9)],
                    [(1.9, 4.4), (3.7, 2.6), (5.9, 2.6)],
                    [(7.2, 2.6), (8.4, 3.3), (9.0, 4.5)],
                    [(9.6, 3.3), (10.8, 2.6), (12.1, 2.6)],
                    [(14.3, 2.6), (16.1, 4.4), (16.1, 6.9)],
                    [(16.1, 11.2), (10.8, 14.6), (9.0, 15.9)],
                ],
            )],
            Glyph::Close => &[
                Mark::Line(&[(2.9, 2.9), (15.1, 15.1)]),
                Mark::Line(&[(15.1, 2.9), (2.9, 15.1)]),
            ],
            Glyph::Warning => &[
                Mark::Shape(&[(9.0, 2.2), (16.4, 15.6), (1.6, 15.6)]),
                Mark::Line(&[(9.0, 7.0), (9.0, 10.8)]),
                Mark::Dot(9.0, 13.1, 0.9),
            ],
        }
    }

    /// The glyph as an SVG drawing: its box with `margin` round it, strokes `stroke` wide, all in the
    /// box's units. Opaque where there is ink: it is used as a mask.
    pub fn svg(self, stroke: f32, margin: f32) -> String {
        use std::fmt::Write as _;
        let (from, side) = (-margin, BOX + 2.0 * margin);
        let mut out = format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="{from} {from} {side} {side}" fill="none" stroke="black" stroke-width="{stroke}">"#
        );
        for mark in self.marks() {
            // Writing into a `String` cannot fail.
            let _ = match *mark {
                Mark::Line(points) => write!(out, r#"<polyline points="{}"/>"#, list(points)),
                Mark::Shape(points) => write!(out, r#"<polygon points="{}"/>"#, list(points)),
                Mark::RoundRect(x, y, w, h, r) => write!(
                    out,
                    r#"<rect x="{x}" y="{y}" width="{w}" height="{h}" rx="{r}"/>"#
                ),
                Mark::Ring(x, y, r) => write!(out, r#"<circle cx="{x}" cy="{y}" r="{r}"/>"#),
                Mark::Dot(x, y, r) => write!(
                    out,
                    r#"<circle cx="{x}" cy="{y}" r="{r}" fill="black" stroke="none"/>"#
                ),
                Mark::Cradle(x, y, r) => write!(
                    out,
                    r#"<path d="M{} {y}A{r} {r} 0 0 0 {} {y}"/>"#,
                    x - r,
                    x + r
                ),
                Mark::Curve(from, curves) => {
                    write!(out, r#"<path d="{}"/>"#, closed(from, curves))
                }
                Mark::Solid(from, curves) => write!(
                    out,
                    r#"<path d="{}" fill="black" stroke="none"/>"#,
                    closed(from, curves)
                ),
            };
        }
        out.push_str("</svg>");
        out
    }
}

/// `points` as SVG lists them.
fn list(points: &[(f32, f32)]) -> String {
    let points: Vec<String> = points.iter().map(|(x, y)| format!("{x},{y}")).collect();
    points.join(" ")
}

/// A closed curve as SVG path data.
fn closed((x, y): (f32, f32), curves: &[[(f32, f32); 3]]) -> String {
    let curves: String = curves
        .iter()
        .map(|curve| format!("C{}", list(curve)))
        .collect();
    format!("M{x},{y}{curves}Z")
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) const ALL: [Glyph; 24] = [
        Glyph::Games,
        Glyph::Input,
        Glyph::Stats,
        Glyph::Display,
        Glyph::Capture,
        Glyph::Mic,
        Glyph::MicOff,
        Glyph::Fullscreen,
        Glyph::ChevronUp,
        Glyph::ChevronDown,
        Glyph::ChevronLeft,
        Glyph::ChevronRight,
        Glyph::Exit,
        Glyph::Home,
        Glyph::Library,
        Glyph::Search,
        Glyph::Account,
        Glyph::Warning,
        Glyph::View,
        Glyph::Menu,
        Glyph::Settings,
        Glyph::Heart,
        Glyph::HeartFull,
        Glyph::Close,
    ];

    /// Every mark sits inside the box, so no glyph is clipped at any size.
    #[test]
    fn every_glyph_fits_its_box() {
        let inside = |x: f32, y: f32| (0.0..=BOX).contains(&x) && (0.0..=BOX).contains(&y);
        for glyph in ALL {
            assert!(!glyph.marks().is_empty(), "{glyph:?}");
            for mark in glyph.marks() {
                let fits = match *mark {
                    Mark::Line(points) | Mark::Shape(points) => {
                        points.len() >= 2 && points.iter().all(|&(x, y)| inside(x, y))
                    }
                    Mark::RoundRect(x, y, w, h, r) => {
                        inside(x, y) && inside(x + w, y + h) && r * 2.0 <= w.min(h)
                    }
                    Mark::Ring(x, y, r) | Mark::Dot(x, y, r) | Mark::Cradle(x, y, r) => {
                        inside(x - r, y - r) && inside(x + r, y + r)
                    }
                    // A curve stays within its control points; and these close.
                    Mark::Curve(from, curves) | Mark::Solid(from, curves) => {
                        curves.iter().flatten().all(|&(x, y)| inside(x, y))
                            && curves.last().is_some_and(|curve| curve[2] == from)
                    }
                };
                assert!(fits, "{glyph:?}: {mark:?}");
            }
        }
    }
}
