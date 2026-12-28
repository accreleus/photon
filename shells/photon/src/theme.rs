//! The design tokens (`crate::design`: the web base plus the Photon overlay, GPUI-free) mapped
//! onto GPUI and the toolkit: colours, pixels, animation curves and durations, and the bundled
//! faces. Nothing here is a hand-picked value; this is the only place GPUI meets the tokens.
//!
//! The toolkit's components read a [`gpui_ui_kit::Theme`] (colours) and a
//! [`gpui_ui_kit::DesignSystem`] (radii, spacing, type sizes) from app globals. [`install`] builds
//! both from the token values and sets them, so a kit button is the repo's accent colour and a
//! kit card has the repo's panel radius, not a stock theme's.

use quasar_client_core::timing::Duration;
use std::borrow::Cow;
use std::path::{Path, PathBuf};

use gpui::{
    canvas, px, rgba, App, Bounds, BoxShadow, Corners, Hsla, IntoElement, Pixels, Point, Rgba,
    SharedString, Size, Styled as _,
};
use gpui_ui_kit::accessibility::AccessibilityTree;
use gpui_ui_kit::{DesignSystem, DesignSystemState, Theme, ThemeState, ThemeVariant};

pub use crate::design::tokens;
/// Glass (§3.1 level 3) with the real backdrop blur: `theme::glass(GlassLevel::Surface, radii)`.
/// The one way a view draws glass; see `crate::glass` for its contract.
pub use crate::glass::{glass, glass_faded, GlassLevel};

/// The launch loader's measures (§3.2 Loader, Failure card, Toast): the stage's dimming, the
/// track, the block and card widths. Named here with the tokens rather than written into the view.
pub mod loader {
    use super::tokens;

    /// The bottom-left block (heading, status line, actions).
    pub const STATUS_W: f32 = tokens::LOADER_STATUS_W;
    /// The failure card.
    pub const CARD_W: f32 = tokens::LOADER_CARD_W;
    /// The app log tail's height before it scrolls (`.failure-log-tail-pre`: 14rem).
    pub const LOG_MAX_H: f32 = tokens::LOADER_LOG_MAX_H;
    /// A toast (§3.2: at most 420 pt wide).
    pub const TOAST_W: f32 = tokens::LOADER_TOAST_W;
    /// The stage under the loader: the art at 40 % luminance, i.e. `surf-canvas` laid over it at
    /// the rest.
    pub const STAGE_DIM: f32 = 1.0 - tokens::LOADER_STAGE_LUMINANCE;
    /// The track's gap between its four segments (§3.2: 4 pt).
    pub const TRACK_GAP: f32 = tokens::S1;
    /// A segment not reached yet: at least 3:1 against the dimmed stage under it.
    pub const TRACK_PENDING: u32 = tokens::LOADER_TRACK_PENDING;
    /// The active segment's glint: its share of the segment.
    pub const GLINT_SHARE: f32 = tokens::LOADER_GLINT_SHARE;
}

/// The views' own measures, by role. Every value is a token (`design/photon.tokens.json`, or a
/// combination of tokens), so other shells read the same numbers; no view writes a number
/// (`scripts/check/check-photon-view-literals.py`).
pub mod metrics {
    use super::tokens;

    /// The macOS title bar's leading room: clear of the traffic lights.
    pub const TITLE_INSET: f32 = tokens::TITLE_INSET;
    /// A quiet (ghost) kit button's side padding (`control_padding_x`, set from `S3` in
    /// `install`): a Details disclosure row pulls back by it so its label sits on the content edge.
    pub const QUIET_INSET: f32 = tokens::S3;
    /// A form panel (add server, sign in): `.auth-card`'s 35rem.
    pub const FORM_PANEL_W: f32 = tokens::FORM_PANEL_W;
    /// A text field's own text and its placeholder, at every place that has one (`kit::field`).
    pub const FIELD_TEXT: f32 = tokens::FIELD_TEXT;
    /// The session's notice column (capture hint, toasts over the stream).
    pub const SESSION_NOTICE_W: f32 = tokens::SESSION_NOTICE_W;
    /// A status dot (settings line, hero status).
    pub const DOT: f32 = tokens::S2;
    /// The verdict's dot, and how far down it sits to centre on the first line.
    pub const VERDICT_DOT: f32 = tokens::VERDICT_DOT;
    pub const VERDICT_DOT_NUDGE: f32 = tokens::VERDICT_DOT_NUDGE;
    /// The stage's Play (§3.2: 44 pt on desktop), its least width (`.gp-play`) and the pill's
    /// corner radius (half its height).
    pub const PLAY_H: f32 = tokens::PLAY_H;
    pub const PLAY_MIN_W: f32 = tokens::PLAY_MIN_W;
    pub const PLAY_RADIUS: f32 = tokens::R_MD;
    /// A button's label, primary or secondary (council round 3: the two differed in size and
    /// weight; the fill alone carries the emphasis). The kit's buttons set theirs from
    /// `typography.base_size`, which `install` sets from the same `T_BASE`. Play itself keeps its
    /// `t-lg` 500 (§3.2).
    pub const BUTTON_LABEL: f32 = tokens::T_BASE;
    /// A skeleton's text line, and its width as a share of the tile.
    pub const SKELETON_LINE_H: f32 = tokens::S3;
    pub const SKELETON_LINE_SHARE: f32 = tokens::SKELETON_LINE_SHARE;
    /// A skeleton's pulse: its dimmest opacity.
    pub const SKELETON_DIM: f32 = tokens::SKELETON_DIM;
    /// The library's search field: its width in the strip of filters, and its least on the
    /// Search page.
    pub const SEARCH_W: f32 = tokens::LIBRARY_SEARCH_W;
    pub const SEARCH_MIN_W: f32 = tokens::STRIP_SEARCH_W;
    /// A tile's hover Play glyph.
    pub const TILE_PLAY_GLYPH: f32 = tokens::S7 - tokens::S1;
    /// A library tile's Play disc, and how far down the cover its centre sits.
    pub const TILE_PLAY_SIZE: f32 = tokens::TILE_PLAY_SIZE;
    pub const TILE_PLAY_AT: f32 = tokens::TILE_PLAY_AT;
    /// A tile's heart, from the cover's corner, and its opacity when not a favourite.
    pub const TILE_CHROME_INSET: f32 = tokens::TILE_CHROME_INSET;
    pub const HEART_OFF_OPACITY: f32 = tokens::HEART_OFF_OPACITY;
    /// A tile's caption chip, from the cover's corner, and the room it leaves on both sides.
    pub const TILE_CAPTION_INSET: f32 = tokens::S2;
    pub const TILE_CAPTION_ROOM: f32 = tokens::S2 + tokens::S2;
    /// A cover's height over its width (2:3), and the placeholder initials' size on a library
    /// tile and a rail tile.
    pub const COVER_RATIO: f32 = tokens::COVER_RATIO;
    pub const RAIL_COVER_GLYPH: f32 = tokens::RAIL_COVER_GLYPH;
    /// A rail tile's text column's side padding.
    pub const RAIL_TILE_PX: f32 = tokens::RAIL_TILE_PX;
    /// A segmented control's segment: vertical padding and corner radius.
    pub const SEGMENT_PY: f32 = tokens::SEGMENT_PY;
    pub const SEGMENT_RADIUS: f32 = tokens::SEGMENT_RADIUS;
    /// A palette key cap.
    pub const KEYCAP_W: f32 = tokens::S6;
    pub const KEYCAP_H: f32 = tokens::KEYCAP_H;
    /// The palette (§3.2: 640 pt wide) and how far below the window's top it sits.
    pub const PALETTE_W: f32 = tokens::PALETTE_W;
    pub const PALETTE_TOP: f32 = tokens::PALETTE_TOP;
    pub const PALETTE_COVER_W: f32 = tokens::PALETTE_COVER_W;
    pub const PALETTE_COVER_H: f32 = tokens::PALETTE_COVER_H;
    pub const PALETTE_COVER_GLYPH: f32 = tokens::PALETTE_COVER_GLYPH;
    /// The most of a palette row that the text behind its title takes; more ends in "…".
    pub const PALETTE_META_SHARE: f32 = tokens::PALETTE_META_SHARE;
    /// The palette's entrance: how far it settles, and how lit its first frame is.
    pub const PALETTE_RISE: f32 = tokens::PALETTE_RISE;
    pub const PALETTE_FIRST_LIGHT: f32 = tokens::PALETTE_FIRST_LIGHT;
    /// The game page's reading measure (About) and its body leading.
    pub const READING_W: f32 = tokens::READING_W;
    pub const BODY_LEADING: f32 = tokens::BODY_LEADING;
    /// A caption line's leading (the loader's status line keeps its room).
    pub const CAPTION_LEADING: f32 = tokens::CAPTION_LEADING;
    /// A genre chip's vertical padding.
    pub const CHIP_PY: f32 = tokens::CHIP_PY;
    /// A control that cannot be used now, and an option row that is off.
    pub const DISABLED_OPACITY: f32 = tokens::DISABLED_OPACITY;
    pub const OFF_OPACITY: f32 = tokens::OFF_OPACITY;
    /// A gradient straight down (the fades under a status block, the stage's top fade).
    pub const DOWN: f32 = tokens::DOWN_ANGLE;
    /// The launch-options panel (`LaunchOptions.css`): a footer button's least width and height,
    /// the close button, an option row's glyph.
    pub const OPTION_BUTTON_MIN_W: f32 = tokens::OPTION_BUTTON_MIN_W;
    pub const OPTION_BUTTON_H: f32 = tokens::S8;
    pub const OPTION_CLOSE: f32 = tokens::S7;
    pub const OPTION_GLYPH: f32 = tokens::S5;
    /// The launch-options panel's type: tags, row names, specs, glyphs, verdict and notices.
    pub const OPTION_TAG_TEXT: f32 = tokens::OPTION_TAG_TEXT;
    pub const OPTION_NAME_TEXT: f32 = tokens::OPTION_NAME_TEXT;
    pub const OPTION_SPEC_TEXT: f32 = tokens::OPTION_SPEC_TEXT;
    pub const OPTION_GLYPH_TEXT: f32 = tokens::OPTION_GLYPH_TEXT;
    pub const OPTION_SPEC_LINE: f32 = tokens::OPTION_SPEC_LINE;
    pub const OPTION_VERDICT_TEXT: f32 = tokens::OPTION_VERDICT_TEXT;
    pub const OPTION_VERDICT_LINE: f32 = tokens::OPTION_VERDICT_LINE;
    pub const OPTION_NOTICE_TEXT: f32 = tokens::OPTION_NOTICE_TEXT;
    /// The launch-options panel's size (`.gp-sheet-panel`: `min(1000px, 100%)` by
    /// `min(620px, 100%)`), and its codec and frame-rate columns' widths (the resolution column
    /// takes the rest: the web client's `1fr 1fr 1.6fr`).
    pub const PANEL_W: f32 = tokens::OPTIONS_PANEL_W;
    pub const PANEL_H: f32 = tokens::OPTIONS_PANEL_H;
    pub const CODEC_COL_W: f32 = tokens::OPTIONS_COL_W;
    pub const FPS_COL_W: f32 = tokens::OPTIONS_COL_W;
    /// The Account page (U10): its section list's width, the card's widest measure, a storage
    /// row's bar, a dialog's width, a picker's list before it scrolls, the profile's avatar.
    pub const ACCOUNT_NAV_W: f32 = tokens::ACCOUNT_NAV_W;
    pub const ACCOUNT_CARD_MAX_W: f32 = tokens::ACCOUNT_CARD_MAX_W;
    pub const ACCOUNT_BAR_W: f32 = tokens::ACCOUNT_BAR_W;
    pub const ACCOUNT_DIALOG_W: f32 = tokens::ACCOUNT_DIALOG_W;
    /// Standard and wide modal dialog widths (matching the toolkit's Md/Lg presets) and max height
    /// (45 rem at scale 1.0, matching the toolkit dialog's cap).
    pub const DIALOG_MD_W: f32 = tokens::DIALOG_MD_W;
    pub const DIALOG_LG_W: f32 = tokens::DIALOG_LG_W;
    pub const DIALOG_MAX_H: f32 = tokens::DIALOG_MAX_H;
    pub const ACCOUNT_LIST_MAX_H: f32 = tokens::ACCOUNT_LIST_MAX_H;
    pub const ACCOUNT_AVATAR: f32 = tokens::ACCOUNT_AVATAR;
}

/// The in-stream HUD's measures (U8, `hud-v3-reference.html`).
pub mod hud {
    use super::tokens;

    /// The shelf's depth on a top or bottom dock, and its width on a left or right one.
    pub const SHELF_H: f32 = tokens::HUD_SHELF_H;
    pub const SHELF_W: f32 = tokens::HUD_SHELF_W;
    /// The fade at a shelf edge with more content past it (it scrolls).
    pub const SHELF_FADE: f32 = tokens::S5;
    /// What a top or bottom shelf adds to its content's depth: its padding above and below, the
    /// hairline between it and the bar, and the glass's border at each end.
    pub const SHELF_CHROME: f32 = tokens::HUD_SHELF_CHROME;
    /// Less scroll than this (half a hairline) is layout rounding, not more to see.
    pub const SCROLL_SLACK: f32 = tokens::HAIRLINE / 2.0;
    /// How much sooner than the readout the bar's chord reminder is cut in a narrow window: in
    /// effect wholly before it.
    pub const HINT_SHRINK: f32 = 1000.0;
    /// A Display column's width in the shelf.
    pub const SHELF_COL_W: f32 = tokens::HUD_SHELF_COL_W;
    /// A Detailed stats reading's name, so three columns of readings leave the server's verdict
    /// a readable width (council round 2).
    pub const READING_LABEL_W: f32 = tokens::HUD_READING_LABEL_W;
    /// An alert banner's width.
    pub const BANNER_W: f32 = tokens::HUD_BANNER_W;
    /// How far the pill and the bar sit from the picture's edge.
    pub const EDGE_INSET: f32 = tokens::HUD_EDGE_INSET;
    /// The bar's depth on a top or bottom dock (its controls' line, one row, never wrapped):
    /// `model::room` reserves exactly this much.
    pub const BAR_H: f32 = tokens::HUD_BAR_H;
    /// The rest radius: the pill's inward corners (`REST_RADIUS`, the icon buttons' own).
    pub const RADIUS: f32 = tokens::R_FEATURE;
    /// A figure (13 pt mono, §6) and its unit.
    pub const FIGURE: f32 = tokens::T_SM;
    pub const UNIT: f32 = tokens::T_XS;
    /// The connection glyph's bars: width, gap, and the step between their heights.
    pub const SIGNAL_BAR_W: f32 = tokens::S1 - tokens::HAIRLINE;
    pub const SIGNAL_STEP: f32 = tokens::S1;
    /// A stat card's number: a step down from the page headings, so four fit the compact shelf.
    pub const CARD_VALUE: f32 = tokens::T_LG;
    /// The bar's icon buttons, their 16 pt line icons and the icons' stroke, and the bar's width
    /// on a side dock. A button is its 28 pt slot less the beam's offset on each side, so its
    /// focus ring (offset and beam, the contrast beam included) stays inside the bar's 36 pt
    /// depth rather than being cut by the bar's edge (council round 2).
    pub const ICON_BUTTON: f32 = tokens::HUD_GLYPH_BUTTON;
    pub const ICON: f32 = tokens::HUD_ICON;
    pub const ICON_STROKE: f32 = tokens::HUD_ICON_STROKE;
    pub const SIDE_W: f32 = tokens::HUD_SIDE_W;
    /// A switch row's switch: the track, its inset, and the knob inside it.
    pub const SWITCH_W: f32 = tokens::HUD_SWITCH_W;
    pub const SWITCH_H: f32 = tokens::HUD_SWITCH_H;
    pub const SWITCH_PAD: f32 = tokens::HAIRLINE * 2.0;
    pub const SWITCH_KNOB: f32 = tokens::HUD_SWITCH_H - SWITCH_PAD * 2.0;
    /// The kicker's letter spacing (§1.4: uppercase, tracking .08 em).
    pub const KICKER_TRACKING: f32 = tokens::KICKER_TRACKING;
    /// A stat card's sparkline: its depth, its line, and the share of its colour the area under
    /// it takes (the web client's `.stat-card svg`, `.spark`, `.area`).
    pub const SPARK_H: f32 = tokens::HUD_SPARK_H;
    pub const SPARK_STROKE: f32 = tokens::HUD_ICON_STROKE;
    pub const SPARK_AREA: f32 = tokens::HUD_SPARK_AREA;
    /// A Switch game tile's cover (the library's cover aspect) and the gap under it.
    pub const GAME_TILE_W: f32 = tokens::HUD_GAME_TILE_W;
    pub const GAME_TILE_H: f32 = tokens::HUD_GAME_TILE_H;
    pub const GAME_NAME_W: f32 = tokens::HUD_GAME_NAME_W;
    /// The ring round the playing cover in Switch game's row, and its gap to the cover.
    pub const GAME_RING: f32 = 2.0;
    pub const GAME_RING_GAP: f32 = 2.0;
}

/// A sparkline (`sparkPath`): `points` (0 to 1 across, 0 to 1 down, from
/// `model::hud::spark_points`) as a `stroke`-point line in `rgba` over the area beneath it at
/// `area` of that colour, filling its parent's width and `height` points. Vector paths, no image.
pub fn sparkline(
    points: Vec<(f32, f32)>,
    height: f32,
    stroke: f32,
    rgba: u32,
    area: f32,
) -> gpui::Div {
    use gpui::{ParentElement as _, PathBuilder, Styled as _};
    let ink: Hsla = color(rgba).into();
    let fill = ink.opacity(area);
    let stroke = scaled(stroke);
    let painter = canvas(
        |_, _, _| (),
        move |bounds, (), window, _| {
            if points.len() < 2 {
                return;
            }
            let (w, h) = (f32::from(bounds.size.width), f32::from(bounds.size.height));
            let at = |(x, y): (f32, f32)| {
                Point::new(bounds.origin.x + px(x * w), bounds.origin.y + px(y * h))
            };
            let mut under = PathBuilder::fill();
            under.move_to(at((0.0, 1.0)));
            for &point in &points {
                under.line_to(at(point));
            }
            under.line_to(at((1.0, 1.0)));
            under.close();
            if let Ok(path) = under.build() {
                window.paint_path(path, fill);
            }
            let mut line = PathBuilder::stroke(px(stroke));
            line.move_to(at(points[0]));
            for &point in &points[1..] {
                line.line_to(at(point));
            }
            if let Ok(path) = line.build() {
                window.paint_path(path, ink);
            }
        },
    )
    .size_full();
    gpui::div()
        .w_full()
        .flex_none()
        .h(len(height))
        .child(painter)
}

/// One of the HUD's line icons (`glyphs.rs`), `size` points square, its strokes `stroke` points
/// wide, in `rgba`. It is painted as a mask that the toolkit draws once and keeps, not as a path: one
/// path in a frame costs a pass over the whole window (#512).
pub fn glyph(glyph: crate::glyphs::Glyph, size: f32, stroke: f32, rgba: u32) -> gpui::Div {
    use gpui::{ParentElement as _, Styled as _};
    let ink: Hsla = color(rgba).into();
    let stroke = scaled(stroke);
    let painter = canvas(
        |_, _, _| (),
        move |bounds, (), window, cx| {
            let unit = f32::from(bounds.size.width) / crate::glyphs::BOX;
            if unit <= 0.0 {
                return;
            }
            // Round the box, in whole pixels, for the tips that lie outside it.
            let scale = window.scale_factor();
            let margin = (GLYPH_MARGIN * unit * scale).ceil() / scale;
            let (name, svg) = glyph_mask(glyph, stroke / unit, margin / unit);
            // Fails only for a drawing that does not parse, and a test parses every one.
            let _ = window.paint_svg(
                bounds.dilate(px(margin)),
                name,
                Some(svg.as_bytes()),
                gpui::TransformationMatrix::unit(),
                ink,
                cx,
            );
        },
    )
    .size_full();
    gpui::div().flex_none().size(len(size)).child(painter)
}

/// The least margin round a glyph's box in its mask, in the box's units: a stroke's outer half and
/// the tip of a sharp corner reach over the box.
const GLYPH_MARGIN: f32 = 2.0;

/// A glyph's drawing with strokes `stroke` wide and `margin` round its box, both in the box's units,
/// and the name the toolkit keeps its mask by. Written once for each, since a frame may show many
/// icons. Both widths go in steps of a 64th: the toolkit never drops a mask, and the couch layout's
/// scale takes any value while its window is resized.
fn glyph_mask(
    glyph: crate::glyphs::Glyph,
    stroke: f32,
    margin: f32,
) -> (SharedString, SharedString) {
    const STEPS: f32 = 64.0;
    type Key = (crate::glyphs::Glyph, [u16; 2]);
    type Masks = std::collections::HashMap<Key, (SharedString, SharedString)>;
    thread_local! {
        static MASKS: std::cell::RefCell<Masks> = std::cell::RefCell::default();
    }
    let steps = [stroke, margin].map(|width| (width * STEPS).round() as u16);
    MASKS.with_borrow_mut(|masks| {
        masks
            .entry((glyph, steps))
            .or_insert_with(|| {
                let [stroke, margin] = steps.map(|width| f32::from(width) / STEPS);
                let name = format!("photon-glyph/{glyph:?}/{stroke}/{margin}");
                (name.into(), glyph.svg(stroke, margin).into())
            })
            .clone()
    })
}

/// A [`glyph`] where a character of text would stand: `size` is the text's, and it grows with the
/// person's text size as the character would.
pub fn text_glyph(glyph: crate::glyphs::Glyph, size: f32, rgba: u32) -> gpui::Div {
    let text = layout().text;
    self::glyph(glyph, size * text, hud::ICON_STROKE * text, rgba)
}

/// Figures (§1.4): Geist Mono, tabular, for every number read as a reading.
pub fn figure(text: impl Into<SharedString>) -> gpui::Div {
    use gpui::{ParentElement as _, Styled as _};
    gpui::div()
        .font_family(SharedString::from(tokens::FACE_FIGURE))
        .child(text.into())
}

/// A line that mixes words and readings (§1.4): "1920×1080 · 20 Mbps at 60 fps", "Last played
/// 3 days ago". Its numbers and their units are set in `figure_face` (Geist Mono), its words in
/// the body face, all at `text`'s weight and colour, in one text element so it wraps and
/// truncates as one. Size comes from the parent.
pub fn mixed(
    text: impl Into<SharedString>,
    figure_face: &'static str,
    ink: u32,
    weight: gpui::FontWeight,
) -> gpui::StyledText {
    let text: SharedString = text.into();
    let ink: gpui::Hsla = color(ink).into();
    let runs = crate::design::face_runs(&text)
        .into_iter()
        .map(|(face, len)| {
            let mut font = match face {
                crate::design::Face::Figure => gpui::font(figure_face),
                crate::design::Face::Word => gpui::Font::default(),
            };
            font.weight = weight;
            gpui::TextRun {
                len,
                font,
                color: ink,
                background_color: None,
                underline: None,
                strikethrough: None,
            }
        })
        .collect();
    gpui::StyledText::new(text).with_runs(runs)
}

/// A kicker (§1.4): `t-xs`, weight 600, uppercase, `text-3`, in the heading face.
pub fn kicker(text: impl Into<SharedString>) -> gpui::Div {
    type_role(TypeRole::Kicker, text)
}

/// Where a box `size` wide sits centred in a span `span` wide.
pub fn centred(span: f32, size: f32) -> f32 {
    (span - size) / 2.0
}

/// Where a box `size` wide sits centred on the point `share` of the way along `span`.
pub fn centred_at(span: f32, share: f32, size: f32) -> f32 {
    span * share - size / 2.0
}

/// A percentage (0–100) as a fraction of a whole.
pub fn fraction(percent: u8) -> f32 {
    f32::from(percent.min(100)) / 100.0
}

/// What the screen being built is drawn in: its appearance, the system's contrast settings, and
/// whether motion is reduced (§3.1). [`sync`] sets it before a frame is built; every `color`
/// call in the frame reads it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Drawing {
    pub appearance: crate::design::Appearance,
    pub contrast: crate::design::Contrast,
    pub reduce_motion: bool,
}

// UI thread only: GPUI builds, lays out and paints a window there, so a frame's every `color`
// call (a list's rows laid out after `render` returned included) sees what `sync` set for it.
thread_local! {
    static DRAWING: std::cell::Cell<Drawing> = const {
        std::cell::Cell::new(Drawing {
            appearance: crate::design::Appearance::Dark,
            contrast: crate::design::Contrast {
                increase: false,
                reduce_transparency: false,
            },
            reduce_motion: false,
        })
    };
}

/// Draw what is built from now on as `drawing` says (until the next call).
pub fn draw_in(drawing: Drawing) {
    DRAWING.with(|cell| cell.set(drawing));
}

/// Build an art surface that is dark in every theme (the stage, §1.2, and the strip while it
/// sits clear over one): every `color` call `build` makes draws dark, with the frame's contrast
/// and motion settings, and the beam it draws is the dark one (`Ui::beam`). What it builds must
/// resolve its colours while it is built (the views' own elements do; a kit component that
/// reads the kit's theme when it is laid out would not).
pub fn dark_surface<R>(build: impl FnOnce() -> R) -> R {
    let frame = drawing();
    // The page's own appearance, for what a dark surface blends into ([`page_color`]); the
    // outermost surface's page is kept when surfaces nest.
    let page = PAGE.with(|page| page.replace(Some(page.get().unwrap_or(frame.appearance))));
    draw_in(Drawing {
        appearance: crate::design::Appearance::Dark,
        ..frame
    });
    let built = build();
    draw_in(frame);
    PAGE.with(|cell| cell.set(page));
    built
}

// UI thread only, as `DRAWING`: the appearance of the page under the dark surface being built,
// `None` outside one.
thread_local! {
    static PAGE: std::cell::Cell<Option<crate::design::Appearance>> =
        const { std::cell::Cell::new(None) };
}

/// A colour token in the page's appearance, even inside [`dark_surface`]: what a dark surface
/// fades into at its edge (the stage's bottom fade into the canvas, light in the light theme).
pub fn page_color(token: u32) -> Rgba {
    let drawing = drawing();
    let appearance = PAGE
        .with(std::cell::Cell::get)
        .unwrap_or(drawing.appearance);
    rgba(crate::design::paint(token, appearance, drawing.contrast))
}

/// The page's appearance, even inside [`dark_surface`]: what a dark surface lies over.
pub fn page_appearance() -> crate::design::Appearance {
    PAGE.with(std::cell::Cell::get)
        .unwrap_or_else(|| drawing().appearance)
}

/// [`page_color`] with its alpha cleared: the far stop of a fade into the page.
pub fn page_clear(token: u32) -> Rgba {
    page_color(token & 0xffff_ff00)
}

/// What the screen being built is drawn in.
pub fn drawing() -> Drawing {
    DRAWING.with(std::cell::Cell::get)
}

/// Whether the screen being built moves (§3.1, reduced motion: no scale, no travel, no glint).
/// For the view code that has no `App` to ask; `cx.reduce_motion()` says the same.
pub fn motion_reduced() -> bool {
    drawing().reduce_motion
}

/// A colour token's value as the screen being built draws it (`design::paint`): the dark token
/// the view names, with the system's contrast settings applied, mapped to its light value when
/// the surface is drawn light. A value whose alpha the view replaced keeps that alpha.
pub fn paint(token: u32) -> u32 {
    let drawing = drawing();
    crate::design::paint(token, drawing.appearance, drawing.contrast)
}

/// A colour token as GPUI's `Rgba`, in the appearance the screen is drawn in ([`paint`]).
pub fn color(token: u32) -> Rgba {
    rgba(paint(token))
}

/// A colour token named by both of its values, for a token whose dark value another token's
/// light value is looked up by (`tokens::SHADOWED`, `design::paint_pair`):
/// `color_pair(tokens::POP_BG, tokens::light::POP_BG)`.
pub fn color_pair(dark: u32, light: u32) -> Rgba {
    let drawing = drawing();
    rgba(crate::design::paint_pair(
        dark,
        light,
        drawing.appearance,
        drawing.contrast,
    ))
}

/// A colour that is already the drawing appearance's (the beam and the glow, which
/// `design::beam` and `design::glow` make per appearance): drawn as it is, never mapped again.
pub fn raw(value: u32) -> Rgba {
    rgba(value)
}

// UI thread only, as `DRAWING`: the layout scale of the frame being built (window points per
// token point). 1.0 on the desktop form; Couch mode's TV form sets it (`set_layout`).
thread_local! {
    static LAYOUT: std::cell::Cell<Layout> = const {
        std::cell::Cell::new(Layout { scale: 1.0, tv: false, text: 1.0 })
    };
}

/// How the frame being built is laid out: its scale (window points per token point) and whether
/// it is the TV form's layout (6 fixed columns, the overscan margins, no hover; Couch mode).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Layout {
    pub scale: f32,
    pub tv: bool,
    /// The person's text size on top of `scale` (Account > Appearance, `design::TextSize`): text
    /// only, never lengths. 1.0 on the TV form, which has its own type scale.
    pub text: f32,
}

impl Layout {
    /// The desktop form: every token at its own size.
    pub const DESKTOP: Layout = Layout {
        scale: 1.0,
        tv: false,
        text: 1.0,
    };

    /// The layout `form` takes in a window `width` × `height` points (`design::layout_scale`).
    pub fn of(form: crate::device::Form, width: f32, height: f32) -> Layout {
        Layout {
            scale: crate::design::layout_scale(form, width, height),
            tv: form == crate::device::Form::Tv,
            text: 1.0,
        }
    }

    /// This layout with text drawn at `text` times its size (the TV form keeps its own).
    pub fn with_text(self, text: f32) -> Layout {
        Layout {
            text: if self.tv { 1.0 } else { text },
            ..self
        }
    }
}

/// Whether the frame being built for `form` has a pointer that hovers: the desktop forms, outside
/// the TV layout (Couch mode, §4). Touch has none (a tap hovers and never leaves), nor has the
/// Siri Remote, so hover-only affordances such as tooltips are left out there.
pub fn has_pointer(form: crate::device::Form) -> bool {
    form.is_desktop() && !layout().tv
}

thread_local! {
    static HOVERS: std::cell::Cell<bool> = const { std::cell::Cell::new(true) };
}

/// Whether what is built from now on shows that the pointer is over it (until the next call). Set
/// for every frame; not for the page and the strip behind the open account menu, which take no
/// press then (`screens::framed`).
pub fn set_hovers(hovers: bool) {
    HOVERS.with(|cell| cell.set(hovers));
}

/// Whether a control built now shows that the pointer is over it: not on the TV form's layout
/// (Couch mode, §4: no hover, no pointer), and see [`set_hovers`].
pub fn hovers() -> bool {
    !layout().tv && HOVERS.with(std::cell::Cell::get)
}

/// What `build` makes shows that the pointer is over it, whatever [`set_hovers`] said last.
pub fn hovering<R>(build: impl FnOnce() -> R) -> R {
    let before = HOVERS.with(|cell| cell.replace(true));
    let built = build();
    set_hovers(before);
    built
}

/// A hover style only where there is a pointer to hover with ([`hovers`]), so a stray mouse never
/// lights what the ring does not.
pub trait PointerHover: gpui::InteractiveElement + Sized {
    fn hover_pointer(
        self,
        style: impl FnOnce(gpui::StyleRefinement) -> gpui::StyleRefinement,
    ) -> Self {
        if hovers() {
            self.hover(style)
        } else {
            self
        }
    }

    /// The same, while the pointer is over the element's `group`.
    fn group_hover_pointer(
        self,
        group: impl Into<gpui::SharedString>,
        style: impl FnOnce(gpui::StyleRefinement) -> gpui::StyleRefinement,
    ) -> Self {
        if hovers() {
            self.group_hover(group, style)
        } else {
            self
        }
    }
}

impl<E: gpui::InteractiveElement + Sized> PointerHover for E {}

/// Lay out what is built from now on as `layout` says (until the next call). The app sets it at
/// the top of every render, before anything reads a length.
pub fn set_layout(layout: Layout) {
    LAYOUT.with(|cell| cell.set(layout));
}

/// The window's width in token points for the frame being built (`design::window_width`).
pub fn window_width() -> f32 {
    crate::design::window_width()
}

/// How the frame being built is laid out.
pub fn layout() -> Layout {
    LAYOUT.with(std::cell::Cell::get)
}

/// The room (token points) a scroll container on the TV layout keeps round its content for the
/// focus ring and its bloom (`design::ring_reach`; the larger, blooming form): 0 elsewhere.
pub fn ring_room() -> f32 {
    crate::design::ring_reach(layout().tv, false)
}

/// [`ring_room`] on both opposing edges of a scroll container.
pub fn ring_room_both() -> f32 {
    2.0 * ring_room()
}

/// Half of `span` (`span / 2.0`), for view geometry without a float literal.
pub fn half(span: f64) -> f64 {
    span / 2.0
}

/// `container` with [`ring_room`] round its content, outside its place in the layout: as much
/// padding inside as margin taken back outside, so the content sits where it did and a ring at
/// its edge is drawn inside the container's clip. Nothing on the desktop form.
pub fn with_ring_room<E: gpui::Styled>(container: E) -> E {
    let room = ring_room();
    if room == 0.0 {
        container
    } else {
        container.m(-len(room)).p(len(room))
    }
}

/// `container`, a scroll container whose focusable rows sit at its edges, with room round its
/// content for the ring's line on every form (`design::ring_line_reach`), taken outside its place
/// in the layout as [`with_ring_room`] does: the rows stay where they were, and the container's
/// clip no longer cuts the ring. For the ring's line only: the bloom reaches further (up to 24 pt)
/// and is cut at this room's edge, so that the room fits in the gap beside the container. A
/// `max_h` counts the padding ([`ring_line_room_both`]).
pub fn with_ring_line_room<E: gpui::Styled>(container: E) -> E {
    let room = len(crate::design::ring_line_reach());
    container.m(-room).p(room)
}

/// The room [`with_ring_line_room`] adds inside a container on both opposing edges.
pub fn ring_line_room_both() -> f32 {
    2.0 * crate::design::ring_line_reach()
}

/// A token length (points at scale 1.0) in window points for the frame being built.
pub fn scaled(points: f32) -> f32 {
    let scale = layout().scale;
    if scale == 1.0 {
        points
    } else {
        points * scale
    }
}

/// A window length (a measured bound or a scroll offset) in token points: what the model's
/// geometry, laid out in token points, is compared with.
pub fn unscaled(window: Pixels) -> f32 {
    f32::from(window) / layout().scale
}

/// A text size token as GPUI pixels at the frame's layout scale and the person's text size
/// (`Layout::text`). Every `text_size` in the views reads it, so text grows and lengths do not.
pub fn text_len(token: f32) -> Pixels {
    px(scaled(token) * layout().text)
}

/// A length token as GPUI pixels at the frame's layout scale (CSS px map to points one to one
/// on the desktop form).
pub fn len(token: f32) -> Pixels {
    px(scaled(token))
}

/// The room's glow (§1.2): a radial light in `glow` (the subject's art accent, else the brand's),
/// at alpha .11, centred on the top-left corner of the element it is laid in, reaching
/// `glow-radius` (60 %) of that element's width. GPUI has no radial gradient, so it is a soft
/// circular shadow of a point: the same falloff, drawn by the shadow shader in one primitive.
/// Lay it as the first child of a `relative()` container, over the container's background.
pub fn glow_layer(accent: Option<quasar_client_core::art_accent::ArtAccent>) -> impl IntoElement {
    let glow: Hsla = raw(crate::design::glow(accent, drawing().appearance)).into();
    canvas(
        |_, _, _| (),
        move |bounds, (), window, _| {
            let reach = bounds.size.width * tokens::GLOW_RADIUS;
            let spread = reach * 0.5;
            window.paint_drop_shadows(
                Bounds::new(bounds.origin, Size::default()),
                Corners::all(spread),
                &[BoxShadow {
                    color: glow,
                    offset: Point::default(),
                    blur_radius: spread,
                    spread_radius: spread,
                    inset: false,
                }],
            );
        },
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

/// The system's Increase Contrast and Reduce Transparency settings (a GPUI global the macOS app
/// keeps current): either drops the beam's bloom, thickens it to 3 pt (§1.1) and makes glass
/// opaque; Increase Contrast also steps hairlines up to `line-contrast` (§3.1, `design::paint`).
#[derive(Debug, Clone, Copy, Default)]
pub struct HighContrast(pub crate::design::Contrast);

impl gpui::Global for HighContrast {}

/// The system's contrast settings.
pub fn contrast(cx: &App) -> crate::design::Contrast {
    cx.try_global::<HighContrast>()
        .map(|on| on.0)
        .unwrap_or_default()
}

/// Whether either contrast setting is on (the beam's 3 pt, bloomless form).
pub fn high_contrast(cx: &App) -> bool {
    contrast(cx).any()
}

/// What the beam looks like this frame: its colour (the subject's art accent, else the brand's),
/// its thickness, and whether it blooms.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Beam {
    pub rgba: u32,
    pub width: f32,
    pub bloom: bool,
}

impl Beam {
    /// The beam for `accent` on `form` in `appearance`, with the system's contrast setting.
    pub fn new(
        accent: Option<quasar_client_core::art_accent::ArtAccent>,
        form: crate::device::Form,
        high_contrast: bool,
        appearance: crate::design::Appearance,
    ) -> Beam {
        Beam {
            rgba: crate::design::beam(accent, appearance),
            width: crate::design::beam_width(form, high_contrast),
            bloom: !high_contrast,
        }
    }
}

/// The appearance the frame is drawn in now (the kit theme's variant, which [`sync`] keeps to
/// it): the person's theme on browse surfaces, dark on session surfaces. The beam reads it.
pub fn appearance(cx: &App) -> crate::design::Appearance {
    match cx
        .try_global::<ThemeState>()
        .map(|state| state.theme.variant)
    {
        Some(ThemeVariant::Light) => crate::design::Appearance::Light,
        _ => crate::design::Appearance::Dark,
    }
}

/// The person's theme (Account > Appearance), a GPUI global. Unset, the default choice
/// ([`ThemeChoice::Dark`], design language §7).
///
/// [`ThemeChoice::Dark`]: crate::design::ThemeChoice::Dark
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Preference(pub crate::design::ThemeChoice);

impl gpui::Global for Preference {}

/// The person's theme.
pub fn preference(cx: &App) -> crate::design::ThemeChoice {
    cx.try_global::<Preference>()
        .map(|preference| preference.0)
        .unwrap_or_default()
}

/// Set the person's theme (the global, only when it changed). It asks for no redraw: the app
/// calls it at the top of its render, before [`sync`] reads it in the same frame, and the act
/// that changed the choice (Account > Appearance) already redraws the view.
pub fn set_preference(cx: &mut App, choice: crate::design::ThemeChoice) {
    if preference(cx) != choice {
        cx.set_global(Preference(choice));
    }
}

/// The system's appearance as a window reports it (light unless macOS says dark).
pub fn system_appearance(window: &gpui::Window) -> crate::design::Appearance {
    match window.appearance() {
        gpui::WindowAppearance::Dark | gpui::WindowAppearance::VibrantDark => {
            crate::design::Appearance::Dark
        }
        gpui::WindowAppearance::Light | gpui::WindowAppearance::VibrantLight => {
            crate::design::Appearance::Light
        }
    }
}

/// Settle what the frame about to be built draws in, and return it: the person's theme resolved
/// against the system's appearance `system`, dark when the screen is a session surface
/// (`Screen::is_session`). Every `color` call in the frame then draws in it, and the kit's theme
/// is swapped to match (only when the appearance changed, so a frame that changes nothing sets
/// no global). Call it at the top of every render that builds `screens::render`.
pub fn sync(
    cx: &mut App,
    system: crate::design::Appearance,
    session_surface: bool,
) -> crate::design::Appearance {
    let theme = preference(cx).resolve(system);
    let drawing = Drawing {
        appearance: crate::design::surface_appearance(theme, session_surface),
        contrast: contrast(cx),
        reduce_motion: cx.reduce_motion(),
    };
    draw_in(drawing);
    let kit = KitDrawing(drawing.appearance, drawing.contrast);
    if cx.try_global::<KitDrawing>() != Some(&kit) || cx.try_global::<ThemeState>().is_none() {
        cx.set_global(ThemeState {
            theme: std::sync::Arc::new(kit_theme(drawing.appearance, drawing.contrast)),
            follow_system: false,
        });
        cx.set_global(kit);
    }
    drawing.appearance
}

/// What the kit's theme was last built for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct KitDrawing(crate::design::Appearance, crate::design::Contrast);

impl gpui::Global for KitDrawing {}

// The elements the ring was drawn on since `take_rings` last ran: the snapshot renderer's
// one-ring assertion. Recorded only in a snapshot build, so nothing grows in the app.
#[cfg(feature = "snapshots")]
thread_local! {
    static RINGS: std::cell::RefCell<std::collections::BTreeSet<String>> = Default::default();
}

/// The ids the beam's ring has been drawn on since the last call, and forget them.
#[cfg(feature = "snapshots")]
pub fn take_rings() -> std::collections::BTreeSet<String> {
    RINGS.with(|rings| std::mem::take(&mut *rings.borrow_mut()))
}

// The colour token each action control was drawn in since the last `take_inks`, by element id
// (snapshot builds only): `tests/destructive.rs` asserts a destructive action is never drawn
// neutral on any form.
#[cfg(feature = "snapshots")]
thread_local! {
    static INKS: std::cell::RefCell<std::collections::BTreeMap<String, u32>> = Default::default();
}

/// Record that the control `id` was drawn in the colour token `ink` (snapshot builds only).
pub fn record_ink(id: &str, ink: u32) {
    #[cfg(feature = "snapshots")]
    INKS.with(|inks| inks.borrow_mut().insert(id.to_owned(), ink));
    #[cfg(not(feature = "snapshots"))]
    let _ = (id, ink);
}

/// The colour tokens action controls were drawn in since the last call, by id, and forget them.
#[cfg(feature = "snapshots")]
pub fn take_inks() -> std::collections::BTreeMap<String, u32> {
    INKS.with(|inks| std::mem::take(&mut *inks.borrow_mut()))
}

// The registry action each kit control drew since the last `take_actions`, by element id, with
// its words (automation and snapshot builds): the automation element export and the kit's
// guardrail tests read what was drawn (#13).
#[cfg(any(feature = "automation", feature = "snapshots"))]
thread_local! {
    static ACTIONS: std::cell::RefCell<
        std::collections::BTreeMap<String, (quasar_client_core::ui::ActionId, String)>,
    > = Default::default();
}

/// Record that the control `id` drew `action` with `label` (automation and snapshot builds).
pub fn record_action(id: &str, action: quasar_client_core::ui::ActionId, label: &str) {
    #[cfg(any(feature = "automation", feature = "snapshots"))]
    ACTIONS.with(|actions| {
        actions
            .borrow_mut()
            .insert(id.to_owned(), (action, label.to_owned()))
    });
    #[cfg(not(any(feature = "automation", feature = "snapshots")))]
    let _ = (id, action, label);
}

/// The actions kit controls drew since the last call, by element id, and forget them.
#[cfg(any(feature = "automation", feature = "snapshots"))]
pub fn take_actions(
) -> std::collections::BTreeMap<String, (quasar_client_core::ui::ActionId, String)> {
    ACTIONS.with(|actions| std::mem::take(&mut *actions.borrow_mut()))
}

/// The action the control `id` drew in the frame drawn last, if it is a kit control.
#[cfg(any(feature = "automation", feature = "snapshots"))]
pub fn drawn_action(id: &str) -> Option<(quasar_client_core::ui::ActionId, String)> {
    ACTIONS.with(|actions| actions.borrow().get(id).cloned())
}

/// A control's laid-out bounds, and the clip it was drawn in.
#[cfg(any(feature = "automation", feature = "snapshots"))]
type Place = (gpui::Bounds<gpui::Pixels>, gpui::Bounds<gpui::Pixels>);

// Where each ringed control was laid out in the frame drawn last, by element id (automation
// builds only): the pilot's `pointer` clicks the centre of one with real mouse events, so a click
// goes through GPUI's hit test as a person's does (owner review 2026-11-26: the avatar menu's
// Account settings did nothing for a real click while the model's act worked).
#[cfg(any(feature = "automation", feature = "snapshots"))]
thread_local! {
    static PLACED: std::cell::RefCell<std::collections::HashMap<String, Place>> =
        Default::default();
}

/// Forget where the controls were: a frame is being built (automation and snapshot builds only).
#[cfg(any(feature = "automation", feature = "snapshots"))]
pub fn forget_placed() {
    PLACED.with(|placed| placed.borrow_mut().clear());
    ACTIONS.with(|actions| actions.borrow_mut().clear());
}

/// Where the control `id` was laid out in the frame drawn last, in window coordinates.
#[cfg(any(feature = "automation", feature = "snapshots"))]
pub fn placed(id: &str) -> Option<gpui::Bounds<gpui::Pixels>> {
    PLACED.with(|placed| placed.borrow().get(id).map(|(bounds, _)| *bounds))
}

/// The clip the control `id` was drawn in, in window coordinates: every scroll container and
/// panel round it, intersected. What it draws outside this (its ring, say) is cut.
#[cfg(feature = "snapshots")]
pub fn placed_clip(id: &str) -> Option<gpui::Bounds<gpui::Pixels>> {
    PLACED.with(|placed| placed.borrow().get(id).map(|(_, clip)| *clip))
}

/// A zero-cost child that records `id`'s laid-out bounds (automation and snapshot builds only).
#[cfg(any(feature = "automation", feature = "snapshots"))]
pub(crate) fn place_marker(id: &str) -> impl IntoElement {
    use gpui::Styled as _;
    let id = id.to_owned();
    canvas(
        move |bounds, window, _| {
            let clip = window.content_mask().bounds;
            PLACED.with(|placed| placed.borrow_mut().insert(id, (bounds, clip)))
        },
        |_, _, _, _| {},
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

/// The beam's ring form (§1.1) round `child`, whose corner radius is `radius`: a `beam.width`
/// line `beam-offset` (2 pt) outside the child, with its bloom (12 pt, alpha .35) outside the
/// line. A 1 pt keyline in the canvas colour runs along both sides of the line, so the ring
/// keeps 3:1 against whatever is behind it, art included (§6: the beam is held to 3:1 against
/// the canvas for every hue; the keyline puts the canvas next to it everywhere). The ring's room
/// is kept when it is not drawn (`on` false), so focus moving never shifts the layout, and it
/// sits outside the child's box (a negative margin of the same room), as an outline does. The
/// caller adds `flex_none` when it should not stretch.
pub fn beam_ring(
    id: &str,
    on: bool,
    radius: f32,
    beam: Beam,
    child: impl IntoElement,
) -> gpui::Div {
    use gpui::ParentElement as _;
    let room = tokens::BEAM_OFFSET + beam.width;
    let shown = |line: Rgba| -> Rgba {
        if on {
            line
        } else {
            Rgba { a: 0.0, ..line }
        }
    };
    let inner = gpui::div()
        .border(px(tokens::HAIRLINE))
        .border_color(shown(color(tokens::BEAM_KEYLINE)))
        .rounded(len(radius + tokens::BEAM_OFFSET))
        .p(len(tokens::BEAM_OFFSET - tokens::HAIRLINE))
        .child(child);
    let ring = gpui::div()
        .relative()
        .m(-len(room))
        .border(len(beam.width))
        .rounded(len(radius + room))
        .border_color(shown(raw(beam.rgba)));
    #[cfg(any(feature = "automation", feature = "snapshots"))]
    let ring = ring.child(place_marker(id));
    if !on {
        return ring.child(inner);
    }
    #[cfg(feature = "snapshots")]
    RINGS.with(|rings| rings.borrow_mut().insert(id.to_owned()));
    #[cfg(not(feature = "snapshots"))]
    let _ = id;
    let outer = radius + room;
    let bloom = beam.bloom.then(|| {
        let alpha = (tokens::BEAM_BLOOM_ALPHA * 255.0).round() as u32;
        outside(
            raw(beam.rgba & 0xffff_ff00 | alpha),
            outer,
            tokens::BEAM_BLOOM,
            0.0,
            tokens::BEAM_BLOOM * 2.0,
        )
    });
    ring.children(bloom)
        .child(outside(
            color(tokens::BEAM_KEYLINE),
            outer,
            0.0,
            tokens::HAIRLINE,
            tokens::HAIRLINE,
        ))
        .child(inner)
}

/// A shadow `blur` soft and `spread` wide outside an element (corner radius `radius`), masked to
/// the four bands `reach` deep around it so it never washes over the element inside (GPUI's
/// drop shadow fills its box): the ring's bloom, and its outer keyline. Drawn with borders where
/// the renderer cannot draw shadows (`platform::draws_shadows`, [`outside_borders`]).
fn outside(rgba: Rgba, radius: f32, blur: f32, spread: f32, reach: f32) -> gpui::AnyElement {
    if crate::platform::draws_shadows() {
        outside_shadows(rgba, radius, blur, spread, reach).into_any_element()
    } else {
        outside_borders(rgba, radius, blur, spread, reach).into_any_element()
    }
}

fn outside_shadows(
    rgba: Rgba,
    radius: f32,
    blur: f32,
    spread: f32,
    reach: f32,
) -> impl IntoElement {
    let glow: Hsla = rgba.into();
    // At the frame's layout scale, read while the element is built (the paint runs later).
    let (radius, blur, spread, reach) =
        (scaled(radius), scaled(blur), scaled(spread), scaled(reach));
    canvas(
        |_, _, _| (),
        move |bounds, (), window, _| {
            let reach = px(reach);
            let shadow = BoxShadow {
                color: glow,
                offset: Point::default(),
                blur_radius: px(blur),
                spread_radius: px(spread),
                inset: false,
            };
            let (o, s) = (bounds.origin, bounds.size);
            let bands = [
                Bounds::new(
                    o - Point::new(reach, reach),
                    Size::new(s.width + reach * 2.0, reach),
                ),
                Bounds::new(
                    Point::new(o.x - reach, o.y + s.height),
                    Size::new(s.width + reach * 2.0, reach),
                ),
                Bounds::new(Point::new(o.x - reach, o.y), Size::new(reach, s.height)),
                Bounds::new(Point::new(o.x + s.width, o.y), Size::new(reach, s.height)),
            ];
            for band in bands {
                window.with_content_mask(Some(gpui::ContentMask { bounds: band }), |window| {
                    window.paint_drop_shadows(
                        bounds,
                        Corners::all(px(radius)),
                        std::slice::from_ref(&shadow),
                    );
                });
            }
        },
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

/// [`outside`] where the renderer cannot draw shadows (`platform::draws_shadows`: the wgpu
/// renderer of iOS and tvOS), with rounded border quads and no shadow at all. Two defects in the
/// pinned `gpui_wgpu` (sotf-3rdparties 233ef4e) make its shadows unusable: its WGSL `Shadow` is
/// 72 bytes while gpui's `scene::Shadow` is uploaded at 112 (the Rust struct gained
/// `element_bounds`, `element_corner_radii` and `inset`), so every shadow after the first in a
/// batch reads another one's bytes; and `fs_shadow` divides by the blur radius, so a blur of 0
/// (the keyline) is NaN. Together they drew an opaque block next to the focused control. The
/// keyline becomes a `spread`-wide border; the bloom, stacked borders whose alpha follows a
/// Gaussian edge's falloff (`blur` as sigma) out to `reach`.
fn outside_borders(
    rgba: Rgba,
    radius: f32,
    blur: f32,
    spread: f32,
    reach: f32,
) -> impl IntoElement {
    use gpui::ParentElement as _;
    // The bands' widths and the alpha at each band's middle, as a fraction of `rgba.a`: the
    // outside of a blurred straight edge, `erfc(d / (sigma * sqrt 2)) / 2`.
    fn erfc(x: f32) -> f32 {
        // Abramowitz and Stegun 7.1.26, |error| < 1.5e-7: plenty for an 8-bit alpha.
        let t = 1.0 / (1.0 + 0.327_591_1 * x);
        let poly = t
            * (0.254_829_6
                + t * (-0.284_496_7 + t * (1.421_413_7 + t * (-1.453_152 + t * 1.061_405_4))));
        poly * (-x * x).exp()
    }
    let layer = |inset: f32, width: f32, alpha: f32| {
        gpui::div()
            .absolute()
            .top(len(-inset))
            .left(len(-inset))
            .right(len(-inset))
            .bottom(len(-inset))
            .border(len(width))
            .rounded(len(radius + inset))
            .border_color(Rgba {
                a: rgba.a * alpha,
                ..rgba
            })
    };
    let root = gpui::div().absolute().top_0().left_0().size_full();
    if blur <= 0.0 {
        return root.child(layer(spread.max(reach), spread.max(reach), 1.0));
    }
    const BANDS: usize = 6;
    let width = reach / BANDS as f32;
    root.children((0..BANDS).map(|band| {
        let middle = (band as f32 + 0.5) * width;
        let alpha = 0.5 * erfc(middle / (blur * std::f32::consts::SQRT_2));
        layer((band + 1) as f32 * width, width, alpha)
    }))
}

/// GPUI's elevation shadows (`shadow_sm`, `shadow_md`, `shadow_lg`, each two `BoxShadow`s) where
/// the renderer draws them (`platform::draws_shadows`: Metal on macOS), and none on the wgpu
/// renderer of iOS and tvOS, which reads every shadow after a batch's first from the wrong bytes
/// ([`outside_borders`]), so a second shadow drew a stray block instead of a soft edge. Every view
/// lifts a surface with these, never with `shadow_*` directly.
pub trait Elevation: gpui::Styled + Sized {
    fn elevation_sm(self) -> Self {
        if crate::platform::draws_shadows() {
            self.shadow_sm()
        } else {
            self
        }
    }

    fn elevation_md(self) -> Self {
        if crate::platform::draws_shadows() {
            self.shadow_md()
        } else {
            self
        }
    }

    fn elevation_lg(self) -> Self {
        if crate::platform::draws_shadows() {
            self.shadow_lg()
        } else {
            self
        }
    }
}

impl<T: gpui::Styled> Elevation for T {}

/// The beam's underline form (§1.1): where you are, under the lit destination in the strip. A
/// `beam.width` line along the bottom of a `relative()` parent.
pub fn beam_underline(beam: Beam) -> gpui::Div {
    gpui::div()
        .absolute()
        .left_0()
        .right_0()
        .bottom_0()
        .h(len(beam.width))
        .bg(raw(beam.rgba))
}

/// The window's size this frame in token points (a GPUI global the app sets before it renders):
/// the strip's compact form keys off its width, the launch options' layout off both. Unset (tests),
/// the opening window.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Viewport {
    pub width: f32,
    pub height: f32,
}

impl gpui::Global for Viewport {}

/// Record the window's `size` (what the screens have of it) for [`compact`] and
/// [`viewport_height`], only when it changed (a global set notifies).
pub fn set_viewport(size: gpui::Size<Pixels>, cx: &mut App) {
    let viewport = Viewport {
        width: unscaled(size.width),
        height: unscaled(size.height),
    };
    if cx.try_global::<Viewport>() != Some(&viewport) {
        cx.set_global(viewport);
    }
}

/// The window's width this frame (the opening window's before the app has said).
pub fn viewport_width(cx: &App) -> f32 {
    cx.try_global::<Viewport>()
        .map_or(crate::design::WINDOW_W, |viewport| viewport.width)
}

/// The window's height this frame (the opening window's before the app has said).
pub fn viewport_height(cx: &App) -> f32 {
    cx.try_global::<Viewport>()
        .map_or(crate::design::WINDOW_H, |viewport| viewport.height)
}

/// The strip's search field width this frame (`design::strip_search_width`).
pub fn search_width(cx: &App) -> f32 {
    crate::design::strip_search_width(viewport_width(cx))
}

/// A page's side padding for `form`, in token points (§3.1, the form scale profile): the phone's
/// and the tablet's `pad-side` (window points, so over the frame's layout scale), every other
/// form's `page-pad` (the desktop's profile says the same 32 pt; the TV form's overscan margin is
/// its chrome's).
pub fn page_pad(form: crate::device::Form) -> f32 {
    use crate::device::Form;
    match form {
        Form::Phone | Form::Pad => {
            crate::design::FormScale::of(form).pad_side / layout().scale.max(f32::EPSILON)
        }
        Form::Mac | Form::Desktop | Form::Tv => tokens::PAGE_PAD,
    }
}

/// The smallest control a finger needs on `form`, in token points (§3.1, the form scale
/// profile's `min-target`, 44 pt on a phone and a tablet): `None` where a pointer or a focus ring
/// drives (the desktop's 28 pt controls, the TV form's own sizes).
pub fn touch_target(form: crate::device::Form) -> Option<f32> {
    use crate::device::Form;
    match form {
        Form::Phone | Form::Pad => {
            Some(crate::design::FormScale::of(form).min_target / layout().scale.max(f32::EPSILON))
        }
        Form::Mac | Form::Desktop | Form::Tv => None,
    }
}

/// Whether the strip takes its compact form (`design::strip_compact_below`).
pub fn compact(cx: &App) -> bool {
    let width = viewport_width(cx);
    width < crate::design::strip_compact_below()
}

/// The PHOTON wordmark, in the wordmark face (Michroma, `face-wordmark`) and nothing else.
pub fn wordmark() -> gpui::Div {
    use gpui::ParentElement as _;
    gpui::div()
        .font_family(SharedString::from(tokens::FACE_WORDMARK))
        .text_size(text_len(tokens::T_XS))
        .text_color(color(tokens::TEXT_2))
        .child("PHOTON")
}

/// A colour token with its alpha cleared: the far stop of a fade into that colour.
pub fn clear(token: u32) -> Rgba {
    color(token & 0xffff_ff00)
}

/// Low-level heading-face primitive (Sora, `face-heading`). Prefer [`type_role`] for standard
/// headings, titles and kickers; use this only for one-off heading sizes that do not fit a role.
pub fn heading(text: impl Into<SharedString>) -> gpui::Div {
    use gpui::ParentElement as _;
    gpui::div()
        .font_family(SharedString::from(tokens::FACE_HEADING))
        .child(text.into())
}

/// Semantic typography roles across Photon: each owns its face, size, weight, colour and
/// line-height/case from design tokens so views do not hand-assemble heading or caption chains.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TypeRole {
    /// Stage display headline (`FACE_HEADING`, `T_DISPLAY`, semibold, `T_DISPLAY + S1` leading,
    /// `TEXT`) — hero titles without logo art and the welcome stage headline.
    DisplayTitle,
    /// Top-of-page title (`T_H1`, normal, `TEXT`) — Library, Search and Account page titles.
    PageTitle,
    /// Setup / auth panel heading (`T_H2`, normal, `TEXT`) — Add server, Servers, Sign in,
    /// Checking server, Unencrypted connection.
    PanelHeading,
    /// Feature / profile heading (`FACE_HEADING`, `T_H2`, semibold, `TEXT`) — loader failure
    /// card title and Account identity name.
    FeatureTitle,
    /// Card / modal dialog title (`FACE_HEADING`, `T_H3`, semibold, `TEXT`) — Account section
    /// card titles and `kit::Dialog` titles.
    CardTitle,
    /// Section heading (`T_H3`, semibold, `TEXT`) — Home rail headings, Game sections, launch
    /// options title, Game placeholders, Library source headings and empty-state titles.
    SectionTitle,
    /// Item / empty-card title (`T_LG`, medium, `TEXT`) — Account device/session item titles
    /// and Account empty-block titles.
    ItemTitle,
    /// Form / control field label (`T_SM`, medium, `TEXT_2`) — `kit::Field` labels and Account
    /// setting labels.
    FieldLabel,
    /// Muted caption / hint (`T_SM`, normal, `TEXT_3`) — Account hints and setup screen notes.
    Caption,
    /// Uppercase eyebrow on page surfaces (`FACE_HEADING`, `T_XS`, semibold, uppercase,
    /// `TEXT_3`).
    Kicker,
    /// Uppercase eyebrow on glass / HUD surfaces (`FACE_HEADING`, `T_XS`, semibold, uppercase,
    /// `TEXT_2`).
    GlassKicker,
}

/// Render `text` in a semantic [`TypeRole`] from design tokens.
pub fn type_role(role: TypeRole, text: impl Into<SharedString>) -> gpui::Div {
    use gpui::{FontWeight, ParentElement as _};
    match role {
        TypeRole::DisplayTitle => heading(text)
            .text_size(text_len(tokens::T_DISPLAY))
            .font_weight(FontWeight::SEMIBOLD)
            .line_height(text_len(tokens::T_DISPLAY + tokens::S1))
            .text_color(color(tokens::TEXT)),
        TypeRole::PageTitle => gpui::div()
            .text_size(text_len(tokens::T_H1))
            .text_color(color(tokens::TEXT))
            .child(text.into()),
        TypeRole::PanelHeading => gpui::div()
            .text_size(text_len(tokens::T_H2))
            .text_color(color(tokens::TEXT))
            .child(text.into()),
        TypeRole::FeatureTitle => heading(text)
            .text_size(text_len(tokens::T_H2))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(color(tokens::TEXT)),
        TypeRole::CardTitle => heading(text)
            .text_size(text_len(tokens::T_H3))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(color(tokens::TEXT)),
        TypeRole::SectionTitle => gpui::div()
            .text_size(text_len(tokens::T_H3))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(color(tokens::TEXT))
            .child(text.into()),
        TypeRole::ItemTitle => gpui::div()
            .text_size(text_len(tokens::T_LG))
            .font_weight(FontWeight::MEDIUM)
            .text_color(color(tokens::TEXT))
            .child(text.into()),
        TypeRole::FieldLabel => gpui::div()
            .text_size(text_len(tokens::T_SM))
            .font_weight(FontWeight::MEDIUM)
            .text_color(color(tokens::TEXT_2))
            .child(text.into()),
        TypeRole::Caption => gpui::div()
            .text_size(text_len(tokens::T_SM))
            .text_color(color(tokens::TEXT_3))
            .child(text.into()),
        TypeRole::Kicker => {
            let text: SharedString = text.into();
            heading(SharedString::from(text.to_uppercase()))
                .text_size(text_len(tokens::T_XS))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(color(tokens::TEXT_3))
        }
        TypeRole::GlassKicker => {
            let text: SharedString = text.into();
            heading(SharedString::from(text.to_uppercase()))
                .text_size(text_len(tokens::T_XS))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(color(tokens::TEXT_2))
        }
    }
}

/// A stage title set in type (§3.2: `t-display`, 600, when there is no logo art).
pub fn display_title(text: impl Into<SharedString>) -> gpui::Div {
    type_role(TypeRole::DisplayTitle, text)
}

/// A duration token (milliseconds) as a `Duration`.
pub fn ms(token: u64) -> Duration {
    Duration::from_millis(token)
}

/// A curve token as a GPUI easing function.
pub fn easing(curve: [f32; 4]) -> impl Fn(f32) -> f32 + 'static {
    move |t| crate::design::bezier(curve, t)
}

/// `photon-out`, the curve for anything arriving (§1.5).
pub fn ease_out() -> impl Fn(f32) -> f32 + 'static {
    easing(tokens::EASE_OUT)
}

/// The curve for anything leaving, over [`crate::design::leaving_ms`] of the arriving duration.
pub fn ease_in() -> impl Fn(f32) -> f32 + 'static {
    easing(tokens::EASE_IN)
}

/// Where the bundled faces are: `Contents/Resources/Fonts` in Photon.app (staged by
/// `scripts/build/photon-macos-app.sh`), `share/photon/fonts` beside an installed `bin/photon`
/// (the Flatpak's `/app`), else the source tree's `resources/fonts` (`cargo run`, the snapshot
/// renderer, tests).
pub fn font_dir() -> PathBuf {
    let prefix = std::env::current_exe()
        .ok()
        .and_then(|exe| Some(exe.parent()?.parent()?.to_path_buf()));
    prefix
        .into_iter()
        .flat_map(|prefix| {
            [
                prefix.join("Resources/Fonts"),
                prefix.join("share/photon/fonts"),
            ]
        })
        .find(|dir| dir.is_dir())
        .unwrap_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("resources/fonts"))
}

/// The families the bundled files provide (the type tokens that name a bundled face).
pub fn bundled_faces() -> [&'static str; 3] {
    [
        tokens::FACE_HEADING,
        tokens::FACE_FIGURE,
        tokens::FACE_WORDMARK,
    ]
}

/// Load every bundled face (`FONT_FILES`) into GPUI's text system. A face that cannot be read
/// is logged and skipped: text set in it falls back to the platform face.
pub fn load_fonts(cx: &mut App) {
    // A browser has no file system: the browser host compiles the faces in
    // (`shells/photon-web/src/fonts.rs`). An Android package's files are not on one either, and its
    // host does the same (`android/src/lib.rs`).
    if cfg!(target_family = "wasm") || crate::platform::android() {
        return;
    }
    let dir = font_dir();
    let mut faces: Vec<Cow<'static, [u8]>> = Vec::new();
    for file in tokens::FONT_FILES {
        match std::fs::read(dir.join(file)) {
            Ok(bytes) => faces.push(Cow::Owned(bytes)),
            Err(error) => crate::log_line!("photon: font {file} not loaded: {error}"),
        }
    }
    if let Err(error) = cx.text_system().add_fonts(faces) {
        crate::log_line!("photon: bundled fonts not added: {error}");
    }
}

/// Set "↵" once in the body face, before the palette's foot needs it. The platform's face has no such
/// character on a Mac, and to find a face that has it costs 2 ms the first time. The palette's first
/// frame has little to spare: with that it can come one refresh later (#512).
pub fn warm_return_sign(window: &gpui::Window) {
    let sign = SharedString::from("↵");
    let run = gpui::TextRun {
        len: sign.len(),
        font: gpui::Font::default(),
        color: gpui::black(),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let size = text_len(tokens::T_XS);
    let _ = window.text_system().shape_line(sign, size, &[run], None);
}

/// The kit's colour theme in `appearance` with the system's `contrast`, every field from a
/// design token.
///
/// The kit's theme has no field for some token groups (`line`, `glass`, `core`). Its
/// `font_family` is the body face token (the platform UI face), so the kit's text and the
/// shell's own text agree.
pub fn kit_theme(
    appearance: crate::design::Appearance,
    contrast: crate::design::Contrast,
) -> Theme {
    use tokens::*;
    let drawing = drawing();
    draw_in(Drawing {
        appearance,
        contrast,
        ..drawing
    });
    let theme = Theme {
        variant: match appearance {
            crate::design::Appearance::Dark => ThemeVariant::Dark,
            crate::design::Appearance::Light => ThemeVariant::Light,
        },

        background: color(SURF_CANVAS),
        surface: color(SURF_PANEL),
        surface_hover: color(SURF_RAISED),
        muted: color(SURF_CONTROL),
        transparent: rgba(0x0000_0000),
        // The scrim behind a modal: the glass token, a translucent chrome tint.
        overlay_bg: color(GLASS),

        text_primary: color(TEXT),
        text_secondary: color(TEXT_2),
        // The kit's placeholder colour: `text-3`, which holds 4.5:1 on the canvas, a panel and a
        // control in both themes (`text-4` does not; `design` tests).
        text_muted: color(TEXT_3),
        // The kit's "accent" is what a primary control fills with. Brand violet never fills a
        // control (spec §1.3, §3.2 Play): a primary is the neutral Play pair, its hover `text`,
        // so a form's Continue or Sign in matches Play and Try again.
        text_on_accent: color(PLAY_INK),
        icon_on_accent: color(PLAY_INK),

        accent: color(PLAY_FILL),
        accent_hover: color(TEXT),
        accent_muted: color(SURF_CONTROL),

        success: color(SUCCESS),
        warning: color(WARNING),
        error: color(DANGER),
        info: color(INFO),

        border: color(LINE_2),
        border_hover: color(LINE_3),

        font_family: SharedString::from(FACE_BODY),

        badge_primary_bg: color(ACCENT_SOFT),
        badge_primary_text: color(ACCENT_TEXT),
        badge_success_bg: color(SUCCESS_BG),
        badge_success_text: color(SUCCESS_TEXT),
        badge_warning_bg: color(WARNING_BG),
        badge_warning_text: color(WARNING_TEXT),
        badge_error_bg: color(DANGER_BG),
        badge_error_text: color(DANGER_TEXT),
        badge_info_bg: color(INFO_BG),
        badge_info_text: color(INFO_TEXT),

        alert_info_bg: color(INFO_BG),
        alert_success_bg: color(SUCCESS_BG),
        alert_warning_bg: color(WARNING_BG),
        alert_error_bg: color(DANGER_BG),

        code_text: color(TEXT),
    };
    draw_in(drawing);
    theme
}

/// The kit's geometry rules, from the length tokens. Everything the tokens do not name (animation
/// timing, audio-control geometry, layout thresholds) stays the neutral preset.
pub fn kit_design() -> DesignSystem {
    kit_design_at(1.0)
}

/// [`kit_design`] at a layout scale (Couch mode's TV form): every length the kit reads, scaled.
pub fn kit_design_at(scale: f32) -> DesignSystem {
    use tokens::*;
    let mut design = DesignSystem::neutral();
    design.corners.sm = R_SM * scale;
    design.corners.md = R_CONTROL * scale;
    design.corners.lg = R_PANEL * scale;
    design.corners.xl = R_FEATURE * scale;
    design.spacing.grid_unit = S1 * scale;
    design.spacing.control_padding_x = S3 * scale;
    design.spacing.control_padding_y = S2 * scale;
    design.spacing.control_gap = S2 * scale;
    design.spacing.section_gap = S4 * scale;
    design.spacing.card_padding = CARD_PAD * scale;
    design.interaction.min_touch_target = CONTROL_H * scale;
    design.typography.base_size = T_BASE * scale;
    design.typography.small_size = T_SM * scale;
    design.typography.large_size = T_LG * scale;
    design
}

/// What the kit's design system was last built for (its layout scale and text size, in
/// thousandths).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct KitLayout(u32, u32);

impl gpui::Global for KitLayout {}

/// The rem GPUI's numbered sizing and default text size are measured in, at scale 1.0.
const REM: f32 = 16.0;

/// Settle the frame's layout (`layout`) everywhere it is read: the thread's [`set_layout`] for
/// [`len`], the window's rem (GPUI's numbered sizing and default text) and the kit's design
/// system (its controls' sizes and type), swapped only when the scale changed. Call at the top
/// of every render that builds `screens::render`, beside [`sync`].
pub fn sync_layout(layout: Layout, window: &mut gpui::Window, cx: &mut App) {
    set_layout(layout);
    let width = f32::from(window.viewport_size().width) / layout.scale.max(f32::EPSILON);
    crate::design::set_window_width(width);
    let rem = px(REM * layout.scale);
    if window.rem_size() != rem {
        window.set_rem_size(rem);
    }
    let key = KitLayout(
        (layout.scale * 1000.0).round() as u32,
        (layout.text * 1000.0).round() as u32,
    );
    if cx.try_global::<KitLayout>() != Some(&key) {
        let mut design = kit_design_at(layout.scale);
        // The kit's controls (buttons, fields) draw their labels at the person's text size too.
        design.typography.base_size *= layout.text;
        design.typography.small_size *= layout.text;
        design.typography.large_size *= layout.text;
        cx.set_global(DesignSystemState::with_system(design));
        cx.set_global(key);
    }
}

/// macOS's text size, where it says one: the body text style's point size (`NSFont`'s
/// `preferredFontForTextStyle:`) against its 13 pt default. That is the one public reading: the
/// per-app Text size in System Settings > Accessibility > Display has no API, so where macOS
/// keeps the body style at 13 pt this is 1.0 and the person picks a size in Account. Read once
/// per run (the first frame) and kept: a change in System Settings applies at the next launch.
pub fn system_text_scale() -> f32 {
    crate::platform::system_text_scale()
}

/// Set the kit's app globals from the tokens (the dark theme until [`sync`] says otherwise).
/// Call once, before the first window draws.
pub fn install(cx: &mut App) {
    load_fonts(cx);
    cx.set_global(ThemeState {
        theme: std::sync::Arc::new(kit_theme(
            crate::design::Appearance::Dark,
            crate::design::Contrast::default(),
        )),
        follow_system: false,
    });
    cx.set_global(DesignSystemState::with_system(kit_design()));
    cx.set_global(AccessibilityTree::new());
}

#[cfg(test)]
mod tests {
    /// A field's text had 0.875 of the window's rem before it had a size of its own (#391). At the
    /// usual text size it is the same number at every display scale, so not a pixel moves.
    #[test]
    fn a_fields_text_at_the_usual_size_is_what_it_was() {
        use super::{metrics, set_layout, text_len, tokens, Layout, REM};
        use crate::device::Form;
        let windows = (640..=3840_u16).step_by(7).map(|width| {
            let width = f32::from(width);
            Layout::of(Form::Tv, width, width * 9.0 / 16.0)
        });
        let pad = Layout::of(Form::Pad, 1024.0, 768.0);
        assert!((pad.scale - tokens::FORM_PAD.scale).abs() < f32::EPSILON);
        for layout in windows.chain([pad, Layout::DESKTOP]) {
            set_layout(layout);
            let before = gpui::rems(0.875).to_pixels(gpui::px(REM * layout.scale));
            assert_eq!(text_len(metrics::FIELD_TEXT), before, "{layout:?}");
        }
        set_layout(Layout::DESKTOP.with_text(tokens::TEXT_SCALE_LARGEST));
        let largest = f32::from(text_len(metrics::FIELD_TEXT));
        set_layout(Layout::DESKTOP);
        assert!((largest - 18.9).abs() < 1e-4, "{largest}");
    }

    /// The toolkit draws every glyph's mask, and nothing of it is cut off: the mask's edge is empty,
    /// also with a stroke thicker than any that is used. `glyph` says nothing when it cannot draw.
    #[test]
    fn every_glyph_is_drawn_as_a_mask() {
        use crate::glyphs::{Glyph, BOX};
        let renderer = gpui::SvgRenderer::new(std::sync::Arc::new(()));
        let side = ((BOX + 2.0 * super::GLYPH_MARGIN) * 2.0) as usize;
        for glyph in crate::glyphs::tests::ALL {
            for stroke in [1.0, super::hud::ICON_STROKE, 2.0] {
                let (name, svg) = super::glyph_mask(glyph, stroke, super::GLYPH_MARGIN);
                let image = renderer
                    .render_single_frame(svg.as_bytes(), 1.0)
                    .unwrap_or_else(|error| panic!("{name}: {error}"));
                let pixels = image.as_bytes(0).expect("one frame");
                assert_eq!(pixels.len(), side * side * 4, "{name}");
                let alpha = |x: usize, y: usize| pixels[(y * side + x) * 4 + 3];
                let inked = (0..side * side)
                    .filter(|at| pixels[at * 4 + 3] > 200)
                    .count();
                assert!((20..side * side / 2).contains(&inked), "{name}: {inked}");
                let mut edge =
                    (0..side).flat_map(|at| [(at, 0), (at, side - 1), (0, at), (side - 1, at)]);
                assert!(edge.all(|(x, y)| alpha(x, y) == 0), "{name}");
            }
        }
        let name = |stroke, margin| super::glyph_mask(Glyph::Close, stroke, margin).0;
        assert_ne!(name(1.5, 2.0), name(1.75, 2.0));
        assert_ne!(name(1.5, 2.0), name(1.5, 2.25));
        assert_eq!(name(1.5, 2.0), name(1.501, 1.999), "no mask of its own");
    }

    /// The marks lie where the glyph's geometry has them: a point of ink and a point of none for each
    /// kind that a slip could mirror, fill or empty.
    #[test]
    fn a_mask_has_its_glyphs_marks_in_place() {
        use crate::glyphs::{Glyph, BOX};
        let renderer = gpui::SvgRenderer::new(std::sync::Arc::new(()));
        let side = BOX + 2.0 * super::GLYPH_MARGIN;
        for (glyph, ink, none) in [
            // The cradle hangs below the microphone.
            (Glyph::Mic, (12.54, 12.54), (12.54, 5.46)),
            (Glyph::ChevronLeft, (7.0, 9.0), (11.0, 9.0)),
            (Glyph::ChevronRight, (11.0, 9.0), (7.0, 9.0)),
            (Glyph::Search, (13.6, 13.6), (7.8, 7.8)),
            (Glyph::HeartFull, (9.0, 9.0), (2.0, 15.0)),
            (Glyph::Heart, (2.8, 7.0), (9.0, 9.0)),
            (Glyph::Input, (12.0, 8.2), (9.0, 9.0)),
        ] {
            let svg = super::glyph_mask(glyph, 1.5, super::GLYPH_MARGIN).1;
            let image = renderer.render_single_frame(svg.as_bytes(), 1.0).unwrap();
            let pixels = image.as_bytes(0).expect("one frame");
            let alpha = |(x, y): (f32, f32)| {
                let at = |v: f32| ((v + super::GLYPH_MARGIN) * 2.0) as usize;
                pixels[(at(y) * (side * 2.0) as usize + at(x)) * 4 + 3]
            };
            assert!(alpha(ink) > 200, "{glyph:?}: no ink at {ink:?}");
            assert_eq!(alpha(none), 0, "{glyph:?}: ink at {none:?}");
        }
    }

    /// One path in a frame costs a pass over the whole window (#512), so Photon paints nothing but
    /// the statistics' curves as one. The kit's own spinner and progress ring are not looked at.
    #[test]
    fn only_the_sparkline_paints_paths() {
        let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let needle = concat!("paint", "_path(");
        let mut folders = vec![src.clone()];
        let mut found = Vec::new();
        while let Some(folder) = folders.pop() {
            for entry in std::fs::read_dir(folder).expect("a source folder") {
                let path = entry.expect("an entry").path();
                if path.is_dir() {
                    folders.push(path);
                } else if path.extension().is_some_and(|end| end == "rs") {
                    let count = std::fs::read_to_string(&path)
                        .expect("source")
                        .matches(needle)
                        .count();
                    if count > 0 {
                        found.push((path.strip_prefix(&src).expect("below").to_owned(), count));
                    }
                }
            }
        }
        assert_eq!(found, [(std::path::PathBuf::from("theme.rs"), 2)]);
    }

    #[test]
    fn contrast_thickens_the_beam_and_drops_its_bloom() {
        use super::{tokens, Beam};
        use crate::design::Appearance::{Dark, Light};
        use crate::device::Form;
        let normal = Beam::new(None, Form::Mac, false, Dark);
        assert_eq!((normal.width, normal.bloom), (2.0, true));
        assert_eq!(normal.rgba, tokens::BEAM_FALLBACK);
        let contrast = Beam::new(None, Form::Mac, true, Dark);
        assert_eq!((contrast.width, contrast.bloom), (3.0, false));
        let tv = Beam::new(None, Form::Tv, false, Dark).width * tokens::FORM_TV.scale;
        assert!((tv - 4.0).abs() < 1e-4, "4 pt on the TV's canvas: {tv}");
        let art = quasar_client_core::art_accent::ArtAccent {
            hue: 140.0,
            chroma: 0.14,
        };
        assert_ne!(
            Beam::new(Some(art), Form::Mac, false, Dark).rgba,
            normal.rgba
        );
        // The theme is taken, not assumed.
        assert_eq!(
            Beam::new(None, Form::Mac, false, Light).rgba,
            tokens::light::BEAM_FALLBACK
        );
    }

    /// §3.2: the loader's pending track segments stay at 3:1 against the stage they sit on. The
    /// track sits on the stage's bottom fade, which ends in opaque `surf-canvas`; above it the art
    /// is dimmed to 40 % by `surf-canvas` (the darkest art gives the canvas itself). Session
    /// surfaces are dark in every theme, so the dark values are the ones drawn.
    #[test]
    fn the_loaders_pending_track_reads_on_the_dimmed_stage() {
        use super::loader::{STAGE_DIM, TRACK_PENDING};
        use super::tokens;
        use crate::design::{contrast, over};
        let dim = tokens::SURF_CANVAS & 0xffff_ff00 | (STAGE_DIM * 255.0).round() as u32;
        let black_art = over(dim, 0x0000_00ff);
        for under in [tokens::SURF_CANVAS, black_art] {
            let ratio = contrast(TRACK_PENDING, under);
            assert!(ratio >= 3.0, "pending track {ratio:.2}:1 on {under:08x}");
        }
        assert!((STAGE_DIM - 0.6).abs() < 1e-6, "art at 40 % luminance");
    }
}

/// Review (PR #385): the fixed heights that hold a line of text (they are `min_h`, so they grow
/// rather than clip) are tall enough for that line at the largest text size: the text token at
/// 135 % times GPUI's default line height (φ, 1.618). The ⌘K keycap is the one that is not: its
/// 11 pt caption needs 24 pt at 135 % and it is 18, so it grows; listed so a change shows here.
#[cfg(test)]
mod text_room_tests {
    use super::{hud, metrics, tokens};

    const PHI: f32 = 1.618;

    #[test]
    fn text_containers_hold_a_line_at_135_percent() {
        let line = |text: f32| text * tokens::TEXT_SCALE_LARGEST * PHI;
        let held = [
            (
                "PLAY_H (game page, T_BASE)",
                metrics::PLAY_H,
                tokens::T_BASE,
            ),
            (
                "PLAY_H (hero, the Play pair: T_LG)",
                metrics::PLAY_H,
                tokens::T_LG,
            ),
            ("OPTION_BUTTON_H", metrics::OPTION_BUTTON_H, tokens::T_BASE),
            (
                "CONTROL_H (Account's buttons)",
                tokens::CONTROL_H,
                tokens::T_BASE,
            ),
            ("BAR_H (the HUD's figures)", hud::BAR_H, hud::FIGURE),
            ("S9 (an on-screen key)", tokens::S9, tokens::T_LG),
            ("TOPBAR_H (the strip)", tokens::TOPBAR_H, tokens::T_SM),
        ];
        for (name, height, text) in held {
            assert!(
                height >= line(text),
                "{name}: {height} pt < {:.1} pt for a line at 135 %",
                line(text)
            );
        }
        // The keycap grows (min_h) by its shortfall instead.
        assert!(metrics::KEYCAP_H < line(tokens::T_XS));
    }
}

// The beam's allow-list over the view code (§1.1).
#[cfg(test)]
#[path = "beam_readers_tests.rs"]
mod beam_readers_tests;

// Every animation in the view code, audited against reduced motion (§3.1).
#[cfg(test)]
#[path = "motion_audit_tests.rs"]
mod motion_audit_tests;

// The kit's guardrails over the view sources (#13).
#[cfg(test)]
#[path = "guardrails_tests.rs"]
mod guardrails_tests;
