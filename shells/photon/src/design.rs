//! The design tokens as data, GPUI-free (`docs/spec/photon-design-language.md` §3): the web
//! base (`design/tokens.json`) merged with the Photon overlay (`design/photon.tokens.json`) by
//! `build.rs`. Colours are packed sRGB (`0xRRGGBBAA`), lengths points at form scale 1.0,
//! durations milliseconds, curves cubic-bezier numbers. Any shell can read this module; mapping it
//! onto a toolkit (GPUI colours, pixels, animations, fonts) is `theme.rs`'s job and nothing else's.

use quasar_client_core::art_accent::{self, ArtAccent};

use crate::device::Form;

/// The dark theme (the default) and every theme-independent token.
pub mod tokens {
    include!(concat!(env!("OUT_DIR"), "/tokens.rs"));

    /// The light theme's colours and lengths, under the same names.
    pub mod light {
        include!(concat!(env!("OUT_DIR"), "/tokens_light.rs"));
    }
}

/// Which token set a surface reads. Dark is the default; session surfaces are dark in every
/// theme (§1.3).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Appearance {
    #[default]
    Dark,
    Light,
}

/// The person's theme (Account > Appearance): follow the system, or always dark or light. Dark
/// until the person picks another (design language §7). It governs the browse surfaces; session
/// surfaces are dark whatever it says (§3.1).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[cfg_attr(feature = "automation", derive(serde::Serialize))]
#[cfg_attr(feature = "automation", serde(rename_all = "snake_case"))]
pub enum ThemeChoice {
    System,
    #[default]
    Dark,
    Light,
}

impl ThemeChoice {
    /// Every choice, in the order Account lists them.
    pub const ALL: [ThemeChoice; 3] = [ThemeChoice::System, ThemeChoice::Dark, ThemeChoice::Light];

    /// The appearance this choice draws in when the system's is `system`.
    pub fn resolve(self, system: Appearance) -> Appearance {
        match self {
            ThemeChoice::System => system,
            ThemeChoice::Dark => Appearance::Dark,
            ThemeChoice::Light => Appearance::Light,
        }
    }

    /// A stable name for storage and automation: `system`, `dark`, `light`.
    pub fn name(self) -> &'static str {
        match self {
            ThemeChoice::System => "system",
            ThemeChoice::Dark => "dark",
            ThemeChoice::Light => "light",
        }
    }

    /// The choice [`ThemeChoice::name`] gives `name`.
    pub fn from_name(name: &str) -> Option<ThemeChoice> {
        ThemeChoice::ALL
            .into_iter()
            .find(|choice| choice.name() == name)
    }

    /// What Account calls it.
    pub fn label(self) -> &'static str {
        match self {
            ThemeChoice::System => "Match system",
            ThemeChoice::Dark => "Dark",
            ThemeChoice::Light => "Light",
        }
    }
}

/// The person's text size (Account > Appearance; design language §6: text at 135 % reflows
/// without truncating a primary title or control label). A multiplier on every text size the
/// views and the kit draw, never on lengths. `System` follows macOS where it says anything: the
/// body text style's point size against its 13 pt default ([`system_text_scale`]), kept between
/// 100 % and the largest step.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[cfg_attr(feature = "automation", derive(serde::Serialize))]
#[cfg_attr(feature = "automation", serde(rename_all = "snake_case"))]
pub enum TextSize {
    #[default]
    System,
    Standard,
    Large,
    Largest,
}

impl TextSize {
    /// Every choice, in the order Account lists them.
    pub const ALL: [TextSize; 4] = [
        TextSize::System,
        TextSize::Standard,
        TextSize::Large,
        TextSize::Largest,
    ];

    /// The multiplier this choice draws text at, `system` being macOS's own (1.0 when it says
    /// nothing).
    pub fn scale(self, system: f32) -> f32 {
        match self {
            TextSize::System => system.clamp(1.0, tokens::TEXT_SCALE_LARGEST),
            TextSize::Standard => 1.0,
            TextSize::Large => tokens::TEXT_SCALE_LARGE,
            TextSize::Largest => tokens::TEXT_SCALE_LARGEST,
        }
    }

    /// A stable name for storage and automation.
    pub fn name(self) -> &'static str {
        match self {
            TextSize::System => "system",
            TextSize::Standard => "standard",
            TextSize::Large => "large",
            TextSize::Largest => "largest",
        }
    }

    /// The choice [`TextSize::name`] gives `name`.
    pub fn from_name(name: &str) -> Option<TextSize> {
        TextSize::ALL.into_iter().find(|size| size.name() == name)
    }

    /// What Account calls it.
    pub fn label(self) -> &'static str {
        match self {
            TextSize::System => "Match system",
            TextSize::Standard => "100 %",
            TextSize::Large => "115 %",
            TextSize::Largest => "135 %",
        }
    }
}

/// The multiplier macOS's body text style asks for: its point size against `text-body-system`
/// (13 pt), or 1.0 for a size that is not a size.
pub fn system_text_scale(body_points: f32) -> f32 {
    if body_points.is_finite() && body_points > 0.0 {
        body_points / tokens::TEXT_BODY_SYSTEM
    } else {
        1.0
    }
}

/// The appearance a screen draws in: session surfaces (the loader, the stream, the HUD, the
/// failure card) dark in every theme, every other surface the theme's.
pub fn surface_appearance(theme: Appearance, session_surface: bool) -> Appearance {
    if session_surface {
        Appearance::Dark
    } else {
        theme
    }
}

/// The system's Increase Contrast and Reduce Transparency settings (§1.1, §3.1).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Contrast {
    pub increase: bool,
    pub reduce_transparency: bool,
}

impl Contrast {
    /// Either setting: the beam drops its bloom and thickens to 3 pt, and glass becomes its
    /// opaque surface.
    pub fn any(self) -> bool {
        self.increase || self.reduce_transparency
    }
}

/// The translucent surfaces (glass) that become opaque under either setting: the strip's and
/// the palette's glass, the launch panel over art, the HUD's bar and banner, the kit's scrim, the
/// session's touch toggles.
const GLASS_SURFACES: &[u32] = &[
    tokens::GLASS,
    tokens::GLASS_PANEL,
    tokens::GLASS_STRONG,
    tokens::GLASS_CONTROL,
    tokens::GLASS_FALLBACK,
    tokens::GLASS_TINT,
    tokens::GLASS_HUD_TINT,
    tokens::HUD_GLASS,
    tokens::HUD_GLASS_OPEN,
    tokens::HUD_BANNER_BG,
    tokens::HUD_TOAST_BG,
    tokens::SESSION_SUMMON_BG,
    tokens::TOUCH_TOGGLE_ON,
    tokens::TOUCH_TOGGLE_OFF,
];

/// The hairlines that step up to `line-contrast` (the overlay's; `line-3` holds only 2:1) under Increase Contrast.
const HAIRLINES: &[u32] = &[
    tokens::LINE_FAINT,
    tokens::LINE,
    tokens::LINE_2,
    tokens::BORDER,
    tokens::GLASS_BORDER,
];

/// What a dark colour token draws as in `appearance` with the system's `contrast` (delta 12):
/// Increase Contrast steps a hairline up to `line-contrast`; either setting makes glass its opaque
/// surface (the same colour, alpha 1); then the light value when drawn light ([`light_of`]).
pub fn paint(token: u32, appearance: Appearance, contrast: Contrast) -> u32 {
    let named = if contrast.increase && HAIRLINES.contains(&token) {
        tokens::LINE_CONTRAST
    } else {
        token
    };
    let value = match appearance {
        Appearance::Dark => named,
        Appearance::Light => light_of(named),
    };
    if contrast.any() && GLASS_SURFACES.contains(&token) {
        value | 0xff
    } else {
        value
    }
}

/// [`paint`] for a token whose dark value another token's light value is looked up by
/// (`tokens::SHADOWED`): the view names both of its values (`tokens::POP_BG`,
/// `tokens::light::POP_BG`), so the light one is its own.
pub fn paint_pair(dark: u32, light: u32, appearance: Appearance, contrast: Contrast) -> u32 {
    match appearance {
        Appearance::Light if !(contrast.increase && HAIRLINES.contains(&dark)) => {
            if contrast.any() && GLASS_SURFACES.contains(&dark) {
                light | 0xff
            } else {
                light
            }
        }
        _ => paint(dark, appearance, contrast),
    }
}

/// A dark colour token's light value (delta 12). Every view names the dark token
/// (`tokens::SURF_PANEL`); the drawing code maps it here when the surface is drawn light. A value
/// drawn as the token is maps to the token's light value; a value whose alpha the view replaced
/// (`tokens::SURF_CANVAS & 0xffff_ff00 | a`) maps to the light rgb with the view's alpha. Any
/// other value (art, a computed colour) is returned as it is. `build.rs` keeps every dark value
/// exact; a dark value two tokens share names one light value, and the tokens it shadows
/// (`tokens::SHADOWED`) are drawn with [`paint_pair`] (`distinguish`).
pub fn light_of(value: u32) -> u32 {
    if let Ok(at) = tokens::LIGHT_BY_VALUE.binary_search_by_key(&value, |&(dark, _)| dark) {
        return tokens::LIGHT_BY_VALUE[at].1;
    }
    match tokens::LIGHT_BY_RGB.binary_search_by_key(&(value >> 8), |&(dark, _)| dark) {
        Ok(at) => tokens::LIGHT_BY_RGB[at].1 << 8 | value & 0xff,
        Err(_) => value,
    }
}

/// One form's scale profile (§3.1, "Form scale profile").
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FormScale {
    /// What type, spacing, radii and beam thickness multiply by.
    pub scale: f32,
    /// The smallest control, points.
    pub min_target: f32,
    /// The smallest row, points.
    pub min_row: f32,
    /// Page padding, side and top.
    pub pad_side: f32,
    pub pad_top: f32,
    /// Side padding below the compact width.
    pub pad_side_narrow: f32,
    /// The narrowest tile (0: fixed columns).
    pub tile_min: f32,
    pub gap: f32,
    /// Fixed tile columns (0: as many as fit).
    pub columns: u32,
}

impl FormScale {
    /// The profile `form` uses.
    pub fn of(form: Form) -> FormScale {
        match form {
            Form::Mac | Form::Desktop => tokens::FORM_DESKTOP,
            Form::Pad => tokens::FORM_PAD,
            Form::Phone => tokens::FORM_PHONE,
            Form::Tv => tokens::FORM_TV,
        }
    }

    /// A token length at this form's scale, rounded to whole points.
    pub fn len(&self, points: f32) -> f32 {
        (points * self.scale).round()
    }
}

/// The cubic-bezier `curve` at progress `t` (0–1), as CSS evaluates `cubic-bezier()`: solve the
/// curve's x for `t`, return its y.
pub fn bezier(curve: [f32; 4], t: f32) -> f32 {
    let [x1, y1, x2, y2] = curve;
    let t = t.clamp(0.0, 1.0);
    let sample = |a: f32, b: f32, s: f32| {
        let inv = 1.0 - s;
        3.0 * inv * inv * s * a + 3.0 * inv * s * s * b + s * s * s
    };
    // Bisection: x(s) is monotonic for 0 ≤ x1, x2 ≤ 1, which every Photon curve is.
    let (mut lo, mut hi) = (0.0_f32, 1.0_f32);
    for _ in 0..32 {
        let mid = 0.5 * (lo + hi);
        if sample(x1, x2, mid) < t {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    sample(y1, y2, 0.5 * (lo + hi))
}

/// How long something takes to leave when it arrived in `arriving_ms` (§1.5: 0.6 ×).
pub fn leaving_ms(arriving_ms: u64) -> u64 {
    (arriving_ms as f32 * tokens::LEAVE_FACTOR).round() as u64
}

/// A cross-fade's duration under Reduce Motion: capped at `dur-micro` (§3.1).
pub fn reduced_ms(ms: u64) -> u64 {
    ms.min(tokens::DUR_MICRO)
}

/// The beam's thickness in token points (the views draw it through the layout scale,
/// `theme::len`): 2 pt, 3 pt with the bloom off (Increase Contrast, Reduce Transparency) (§1.1).
/// The TV form's is 4 pt on its 1920 × 1080 canvas, which is `beam-w-tv` over the form's scale in
/// token points: the layout scale (`layout_scale`) brings it back to 4 canvas points.
pub fn beam_width(form: Form, high_contrast: bool) -> f32 {
    match (form, high_contrast) {
        (Form::Tv, _) => tv_points(tokens::BEAM_W_TV),
        (_, true) => tokens::BEAM_W_CONTRAST,
        (_, false) => tokens::BEAM_W,
    }
}

/// A length on the TV form's canvas (its profile's margins and gap, the beam's 4 pt) in token
/// points: over the form's scale.
pub fn tv_points(canvas: f32) -> f32 {
    canvas / tokens::FORM_TV.scale
}

/// Window points per token point for `form` in a window `width` × `height` points. The desktop
/// form draws every token at its size (1.0). The TV form is laid out for a 1920 × 1080 canvas at
/// scale 1.93 (§3.1, §4): the window is that canvas, so a token point is 1.93 canvas points and
/// the canvas is fitted into the window (its smaller ratio), as a TV fills its panel. On a
/// 1920 pt wide display the scale is 1.93 itself; Couch mode on a smaller Mac keeps the TV's
/// proportions, down to a legible floor (`tv-scale-floor`, 1.2: body text 18 pt): a window the
/// person took out of full screen and made small stays readable from the sofa (it lays out
/// fewer token points, as a smaller TV would) rather than leaving Couch mode under them.
pub fn layout_scale(form: Form, width: f32, height: f32) -> f32 {
    match form {
        Form::Tv => {
            let (width, height) = if width > 0.0 && height > 0.0 {
                (width, height)
            } else {
                (WINDOW_W, WINDOW_H)
            };
            let fit = (width / tokens::TV_CANVAS_W).min(height / tokens::TV_CANVAS_H);
            (tokens::FORM_TV.scale * fit).max(tokens::TV_SCALE_FLOOR)
        }
        Form::Mac | Form::Desktop => 1.0,
        Form::Pad | Form::Phone => FormScale::of(form).scale,
    }
}

/// The layout scale each shell applies to `form`'s frame (`theme::Layout`): [`layout_scale`] on
/// the TV form and an iPad, 1.0 on the desktop and, until its 1.13 profile is checked against the
/// strip, an iPhone (the iOS host's render keeps every token at its own size there). What turns
/// a window's points into token points for a rule written in tokens.
pub fn applied_layout_scale(form: Form, width: f32, height: f32) -> f32 {
    match form {
        Form::Tv | Form::Pad => layout_scale(form, width, height),
        Form::Mac | Form::Desktop | Form::Phone => 1.0,
    }
}

/// The window a viewport is assumed to be before anything has been laid out (the macOS window's
/// opening size, `main.rs`).
pub const WINDOW_W: f32 = 1120.0;

thread_local! {
    static WINDOW_SEEN_W: std::cell::Cell<f32> = const { std::cell::Cell::new(WINDOW_W) };
}

/// The window's width in token points for the frame being built (`theme::sync_layout` sets it;
/// [`WINDOW_W`] before any): what the library's grid is laid out for before its first layout,
/// so a narrow window's first frame already has its own column count (no shift on the next).
pub fn window_width() -> f32 {
    WINDOW_SEEN_W.with(std::cell::Cell::get)
}

/// Record the window's width (a width of a point or less is not a window yet, and is ignored).
pub fn set_window_width(width: f32) {
    if width > 1.0 {
        WINDOW_SEEN_W.with(|cell| cell.set(width));
    }
}
pub const WINDOW_H: f32 = 700.0;

/// The window width below which the strip takes its compact form: the full strip's measured
/// width (`strip-full-w`, with the search field at its widest, measured from the snapshots)
/// less what the search field can give up. Above it everything fits; the spec's 720 pt is the
/// window's minimum, so the compact form would otherwise never show on macOS.
pub fn strip_compact_below() -> f32 {
    tokens::STRIP_FULL_W - (tokens::STRIP_SEARCH_W - tokens::STRIP_SEARCH_MIN_W)
}

/// The strip's search field width in a window `viewport` wide: its widest while the strip has
/// room, shrinking to `strip-search-min-w` as the window narrows to [`strip_compact_below`].
pub fn strip_search_width(viewport: f32) -> f32 {
    let short = (tokens::STRIP_FULL_W - viewport).max(0.0);
    (tokens::STRIP_SEARCH_W - short).clamp(tokens::STRIP_SEARCH_MIN_W, tokens::STRIP_SEARCH_W)
}

/// Which page a stage leads (§3.2, "Hero / stage").
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    Home,
    Game,
}

/// The fill of a stage's secondary button (the hero's Details, beside Play) over a page in
/// `page`: the dark glass over a dark page, and over a light one the stage's scrim (council round
/// 2). The stage fades into the page under its action row, so in the light theme that glass lay
/// over the light canvas and its light text fell to 2.7:1; the scrim keeps it dark whatever the
/// fade does beneath it. The stage is drawn dark in both themes: both are its dark tokens.
pub fn stage_secondary_fill(page: Appearance) -> u32 {
    match page {
        Appearance::Dark => tokens::D_GLASS,
        Appearance::Light => tokens::STAGE_SCRIM,
    }
}

/// [`stage_secondary_fill`] under the pointer: the dark glass's hover over a dark page, and over
/// a light one the raised surface, opaque (the glass's translucent hover over the light fade
/// left its text at 1:1; PR #389 review).
pub fn stage_secondary_hover(page: Appearance) -> u32 {
    match page {
        Appearance::Dark => tokens::D_GLASS_HOVER,
        Appearance::Light => tokens::SURF_RAISED,
    }
}

/// A stage's height in a viewport `viewport_h` tall: Home 56 % of it (320–620 pt), a game page
/// 62 % (360–680 pt). A viewport not laid out yet (0) counts as the opening window.
pub fn stage_height(stage: Stage, viewport_h: f32) -> f32 {
    let viewport = if viewport_h > 0.0 {
        viewport_h
    } else {
        WINDOW_H
    };
    let (share, min, max) = match stage {
        Stage::Home => (
            tokens::STAGE_HOME,
            tokens::STAGE_HOME_MIN,
            tokens::STAGE_HOME_MAX,
        ),
        Stage::Game => (
            tokens::STAGE_GAME,
            tokens::STAGE_GAME_MIN,
            tokens::STAGE_GAME_MAX,
        ),
    };
    (viewport * share).clamp(min, max).round()
}

/// [`stage_height`] on the TV form's layout (`tv`), which keeps no floor: its share of the
/// viewport, up to the cap. A TV's viewport is its canvas (560 token points), so with notices
/// above the stage the desktop's floor (360 pt for a game) ran the stage, and the Play and heart
/// at its foot, past the screen's bottom (§4: a TV's primary action is on the first screen).
pub fn stage_height_on(stage: Stage, viewport_h: f32, tv: bool) -> f32 {
    if !tv {
        return stage_height(stage, viewport_h);
    }
    let viewport = if viewport_h > 0.0 {
        viewport_h
    } else {
        tv_points(tokens::TV_CANVAS_H)
    };
    let (share, max) = match stage {
        Stage::Home => (tokens::STAGE_HOME, tokens::STAGE_HOME_MAX),
        Stage::Game => (tokens::STAGE_GAME, tokens::STAGE_GAME_MAX),
    };
    (viewport * share).min(max).round()
}

/// How far (token points) a surface laid against the window's edges keeps from them on `form`,
/// across and down: `room` itself, or on the TV form at least the overscan margin (80 / 60 pt on
/// its canvas, §3.1). The loader's track and block, a toast and the end summary sit inside it.
pub fn edge_room(form: Form, room: f32) -> (f32, f32) {
    match form {
        Form::Tv => (
            room.max(tv_points(tokens::FORM_TV.pad_side)),
            room.max(tv_points(tokens::FORM_TV.pad_top)),
        ),
        Form::Mac | Form::Desktop | Form::Pad | Form::Phone => (room, room),
    }
}

/// How far (token points) the focus ring reaches beyond its element on the TV form: the beam's
/// offset and thickness, then its bloom. A scroll container on the TV layout keeps this much room
/// round its content (`theme::ring_room`), so a ring at its edge is never cut (a container clips
/// what overflows it); elsewhere none.
pub fn ring_reach(tv: bool, high_contrast: bool) -> f32 {
    if !tv {
        return 0.0;
    }
    let ring = tokens::BEAM_OFFSET + beam_width(Form::Tv, high_contrast);
    if high_contrast {
        ring + tokens::HAIRLINE
    } else {
        ring + tokens::BEAM_BLOOM * 2.0
    }
}

/// How far (token points) the ring's line and its outer keyline reach beyond an element, bloom
/// aside, on every form: the thickest line (Increase Contrast's, or the TV's). A scroll container
/// whose focusable content sits at its edge keeps this much room (`theme::with_ring_line_room`).
pub fn ring_line_reach() -> f32 {
    let line = beam_width(Form::Mac, true).max(beam_width(Form::Tv, true));
    tokens::BEAM_OFFSET + line + tokens::HAIRLINE
}

/// How much a focused tile `width` × `height` grows on each side on the TV form (§4: the focused
/// item lifts toward the viewer, `focus-scale-tv`): across and down, token points. None elsewhere.
pub fn focus_growth(tv: bool, width: f32, height: f32) -> (f32, f32) {
    if !tv {
        return (0.0, 0.0);
    }
    let grow = (tokens::FOCUS_SCALE_TV - 1.0) / 2.0;
    (width * grow, height * grow)
}

/// The part of a scroll container's viewport a focus move reveals into on the TV form: below the
/// strip's overscan margin (the strip is that much taller there) and above the bottom one, so a
/// revealed row never ends in the overscan. Top and bottom insets, token points; none elsewhere.
pub fn reveal_insets(tv: bool) -> (f32, f32) {
    if tv {
        let margin = tv_points(tokens::FORM_TV.pad_top);
        (margin, margin)
    } else {
        (0.0, 0.0)
    }
}

/// The box a stage draws its logo in (points) for a decoded image `width` × `height` device
/// pixels: its aspect kept inside `stage-logo-w` × `stage-logo-h`. `None` when the image is below
/// the minimum legible size (`stage-logo-min-w` × `stage-logo-min-h`): the stage sets the game's
/// name in type instead (§3.2: logo art when it is there to be read, else `t-display`).
pub fn stage_logo_box(width: f32, height: f32) -> Option<(f32, f32)> {
    if width < tokens::STAGE_LOGO_MIN_W || height < tokens::STAGE_LOGO_MIN_H {
        return None;
    }
    let w = (tokens::STAGE_LOGO_H * width / height).min(tokens::STAGE_LOGO_W);
    let h = (w * height / width).min(tokens::STAGE_LOGO_H);
    Some((w, h))
}

/// Which face a run of a mixed string is set in (§1.4): figures in mono, words in the body face.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Face {
    Word,
    Figure,
}

/// Words that are the unit of the figure before them: "20 Mbps", "42 h", "3 days".
const FIGURE_UNITS: &[&str] = &[
    "bps", "kbps", "mbps", "gbps", "fps", "hz", "ms", "s", "sec", "min", "mins", "h", "hr", "hour",
    "hours", "day", "days", "week", "weeks", "month", "months", "year", "years", "kb", "mb", "gb",
    "%",
];

/// Punctuation that opens and closes a reading but is not part of it.
const LEADING: &str = "([\"'“‘";
const TRAILING: &str = ",.;:!?)]\"'”’";

/// A word of the string is a figure when a digit opens it ("60", "1080p", "1920×1080", "(12.5"),
/// or when it is the unit of the figure before it. "H.264" and "AV1" are names, not readings.
fn is_figure(word: &str, after_figure: bool) -> bool {
    let bare = word.trim_matches(|c: char| !c.is_alphanumeric() && c != '%');
    let opens_with_digit = word
        .trim_start_matches(|c: char| !c.is_alphanumeric())
        .starts_with(|c: char| c.is_ascii_digit());
    opens_with_digit || (after_figure && FIGURE_UNITS.contains(&bare.to_lowercase().as_str()))
}

/// A string split into runs of one face each, as (face, byte length) covering it whole: numbers
/// and their units in [`Face::Figure`], everything else, every space included (so a figure and
/// its unit are set a word space apart, not a mono one), in [`Face::Word`]. "1920×1080 · 20 Mbps
/// at 60 fps" is figure, word, figure, word, figure, word, figure.
pub fn face_runs(text: &str) -> Vec<(Face, usize)> {
    let mut runs: Vec<(Face, usize)> = Vec::new();
    let mut push = |face: Face, len: usize| {
        if len == 0 {
            return;
        }
        match runs.last_mut() {
            Some((last, total)) if *last == face => *total += len,
            _ => runs.push((face, len)),
        }
    };
    let mut after_figure = false;
    for (at, word) in text.split(' ').enumerate() {
        if at > 0 {
            push(Face::Word, 1);
        }
        let face = if !word.is_empty() && is_figure(word, after_figure) {
            Face::Figure
        } else {
            Face::Word
        };
        after_figure = face == Face::Figure;
        if face == Face::Figure {
            // Punctuation around a reading is prose: "(12.5 h)," keeps its brackets and comma in
            // the body face.
            let core = word
                .trim_start_matches(|c: char| LEADING.contains(c))
                .trim_end_matches(|c: char| TRAILING.contains(c));
            let lead = word.len() - word.trim_start_matches(|c: char| LEADING.contains(c)).len();
            push(Face::Word, lead);
            push(Face::Figure, core.len());
            push(Face::Word, word.len() - lead - core.len());
        } else {
            push(face, word.len());
        }
    }
    runs
}

/// The beam's colour (§1.1, §3.1): the subject's art accent, else the brand's `beam-fallback`.
pub fn beam(accent: Option<ArtAccent>, appearance: Appearance) -> u32 {
    match (accent, appearance) {
        (Some(accent), Appearance::Dark) => accent.beam(art_accent::Theme::Dark).to_rgba(1.0),
        (Some(accent), Appearance::Light) => accent.beam(art_accent::Theme::Light).to_rgba(1.0),
        (None, Appearance::Dark) => tokens::BEAM_FALLBACK,
        (None, Appearance::Light) => tokens::light::BEAM_FALLBACK,
    }
}

/// The room's glow (§1.2): the art accent's glow, else the brand's `glow-fallback`, always at
/// `glow-alpha` (.11). The art's glow is one colour in both themes; the brand's is the
/// appearance's `glow-fallback`.
pub fn glow(accent: Option<ArtAccent>, appearance: Appearance) -> u32 {
    let alpha = (tokens::GLOW_ALPHA * 255.0).round() as u32;
    let opaque = match (accent, appearance) {
        (Some(accent), _) => accent.glow().to_rgba(1.0),
        (None, Appearance::Dark) => tokens::GLOW_FALLBACK,
        (None, Appearance::Light) => tokens::light::GLOW_FALLBACK,
    };
    opaque & 0xffff_ff00 | alpha
}

/// WCAG 2 relative luminance of a packed sRGB colour (alpha ignored).
pub fn luminance(rgba: u32) -> f32 {
    let channel = |shift: u32| {
        let c = ((rgba >> shift) & 0xff) as f32 / 255.0;
        if c <= 0.040_45 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * channel(24) + 0.7152 * channel(16) + 0.0722 * channel(8)
}

/// WCAG 2 contrast ratio between two opaque packed sRGB colours.
pub fn contrast(a: u32, b: u32) -> f32 {
    let (la, lb) = (luminance(a), luminance(b));
    (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
}

/// `top` (with its alpha) laid over the opaque `under`, as the compositor does: an opaque result.
pub fn over(top: u32, under: u32) -> u32 {
    let alpha = (top & 0xff) as f32 / 255.0;
    let mix = |shift: u32| {
        let a = ((top >> shift) & 0xff) as f32;
        let b = ((under >> shift) & 0xff) as f32;
        ((a * alpha + b * (1.0 - alpha)).round() as u32).min(255) << shift
    };
    mix(24) | mix(16) | mix(8) | 0xff
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The hero's Details over the stage's fade (council round 2): wherever the fade puts the
    /// page under it, from the art (the brightest, white, and the darkest) under the stage's
    /// scrim to the page's canvas itself, its text holds 4.5:1 in both themes, at rest and
    /// hovered (PR #389 review). The light theme's glass alone did not (2.7:1 over the light
    /// canvas).
    #[test]
    fn a_stage_secondary_holds_its_text_over_the_fade() {
        for (page, canvas) in [
            (Appearance::Dark, tokens::SURF_CANVAS),
            (Appearance::Light, tokens::light::SURF_CANVAS),
        ] {
            let unders = [
                over(tokens::STAGE_SCRIM, 0xffff_ffff),
                over(tokens::STAGE_SCRIM, 0x0000_00ff),
                canvas | 0xff,
            ];
            for under in unders {
                for (what, fill) in [
                    ("at rest", stage_secondary_fill(page)),
                    ("hovered", stage_secondary_hover(page)),
                ] {
                    let fill = over(fill, under);
                    let ratio = contrast(tokens::TEXT, fill);
                    assert!(
                        ratio >= 4.5,
                        "{page:?} {what} over {under:08x}: {ratio:.2}:1"
                    );
                }
            }
        }
        // What it replaced, measured in `home-loaded-light` at 2.73:1: below 4.5 here too.
        let glass = over(tokens::D_GLASS, tokens::light::SURF_CANVAS | 0xff);
        assert!(contrast(tokens::TEXT, glass) < 4.5);
    }

    /// The HUD's derived lengths agree with what they are made of: a bar glyph and its ring
    /// (the contrast beam's, the widest) fit the bar's depth with the beam's edge line kept
    /// clear; the shelf's chrome is its padding, the rule and the glass's border.
    #[test]
    fn the_hud_lengths_add_up() {
        let ring = tokens::HUD_GLYPH_BUTTON + 2.0 * (tokens::BEAM_OFFSET + tokens::BEAM_W_CONTRAST);
        assert!(
            ring + tokens::BEAM_W_CONTRAST <= tokens::HUD_BAR_H,
            "{ring}"
        );
        const { assert!(tokens::HUD_GLYPH_BUTTON <= tokens::HUD_ICON_BUTTON) };
        assert_eq!(
            tokens::HUD_SHELF_CHROME,
            2.0 * tokens::S2 + 3.0 * tokens::HAIRLINE
        );
    }

    /// The launch options' glass over its scrim, over the brightest and the darkest art, in both
    /// themes (the blur of a flat colour is that colour): its text (`text`, `text-2`) holds
    /// 4.5:1 (review of #384: the stage shows through, but never at the text's cost).
    #[test]
    fn the_launch_options_text_holds_on_its_glass_over_white_or_black_art() {
        let themes = [
            (
                tokens::DRAWER_SCRIM,
                tokens::GLASS_TINT,
                tokens::TEXT,
                tokens::TEXT_2,
            ),
            (
                tokens::light::DRAWER_SCRIM,
                tokens::light::GLASS_TINT,
                tokens::light::TEXT,
                tokens::light::TEXT_2,
            ),
        ];
        for (scrim, tint, text, text_2) in themes {
            for art in [0xffff_ffff, 0x0000_00ff] {
                let glass = over(tint, over(scrim, art));
                assert!(contrast(text, glass) >= 4.5, "text over {art:08x}");
                assert!(
                    contrast(text_2, glass) >= 4.5,
                    "text-2 over {art:08x}: {}",
                    contrast(text_2, glass)
                );
            }
        }
    }

    /// §6 (in-stream HUD): the HUD's figures at 13 pt mono hold 7:1 on the glass fallback, over
    /// whatever frame is under it (black or white, the extremes). The banner's text too.
    #[test]
    fn hud_figures_hold_seven_to_one_on_the_glass_fallback() {
        for under in [0x0000_00ff, 0xffff_ffff] {
            let glass = over(tokens::GLASS_FALLBACK, under);
            assert!(
                contrast(tokens::TEXT, glass) >= 7.0,
                "figures on glass over {under:08x}: {}",
                contrast(tokens::TEXT, glass)
            );
            // Units, kickers and notes (t-xs, `text-2` in the HUD) are text, held to 4.5:1.
            assert!(contrast(tokens::TEXT_2, glass) >= 4.5, "{under:08x}");
            let banner = over(tokens::HUD_BANNER_BG, under);
            assert!(contrast(tokens::TEXT, banner) >= 7.0, "{under:08x}");
            assert!(contrast(tokens::TEXT_2, banner) >= 4.5, "{under:08x}");
        }
        // `theme::hud::FIGURE` is `t-sm`: 13 pt.
        assert_eq!(tokens::T_SM, 13.0);
    }

    #[test]
    fn the_overlay_is_merged_into_both_themes() {
        // A ref keeps its target's dark value exactly (Play's light pair differs: `text` / white
        // on light, not `fg-strong`); an alpha override replaces only the alpha byte.
        assert_eq!(tokens::PLAY_FILL, tokens::FG_STRONG);
        assert_eq!(tokens::PLAY_INK, tokens::STATUS_GLYPH_INK);
        assert_eq!(tokens::BEAM_FALLBACK, tokens::ACCENT_TEXT);
        assert_eq!(tokens::GLOW_FALLBACK, tokens::ACCENT);
        assert_eq!(
            tokens::GLASS_FALLBACK & 0xffff_ff00,
            tokens::GLASS_STRONG & 0xffff_ff00
        );
        assert_eq!(tokens::GLASS_FALLBACK & 0xff, 230);
        assert_eq!(tokens::light::PLAY_FILL, tokens::light::TEXT);
        assert_eq!(tokens::light::PLAY_INK, 0xffff_ffff);
        assert_eq!(tokens::light::BEAM_FALLBACK, tokens::light::ACCENT_TEXT);
        assert_ne!(tokens::SURF_CANVAS, tokens::light::SURF_CANVAS);
    }

    /// Delta 12: every colour token, named by its dark value, draws its own light value, but
    /// the shadowed ones (a dark value another token's light value is looked up by); a token
    /// whose alpha the view replaced draws the light rgb at the view's alpha, unless its rgb is
    /// shadowed; anything else (art, a computed colour) is left alone.
    #[test]
    fn every_dark_token_maps_to_its_own_light_value() {
        assert!(tokens::COLOR_TOKENS.len() > 150);
        let shadowed = |list: &[(&str, &str)], name: &str| list.iter().any(|&(s, _)| s == name);
        for &(name, dark, light) in tokens::COLOR_TOKENS {
            if !shadowed(tokens::SHADOWED, name) {
                assert_eq!(light_of(dark), light, "{name}: 0x{dark:08x}");
            }
            if shadowed(tokens::RGB_SHADOWED, name) {
                continue;
            }
            for alpha in [0x00, 0x40, 0xa0] {
                if alpha != dark & 0xff {
                    assert_eq!(
                        light_of(dark & 0xffff_ff00 | alpha),
                        light & 0xffff_ff00 | alpha,
                        "{name} at alpha {alpha:#x}"
                    );
                }
            }
        }
        // A shadowed token shares its winner's dark value exactly (the dark theme is drawn as
        // the base says), and `paint_pair` draws its own light value.
        let value = |name: &str| {
            *tokens::COLOR_TOKENS
                .iter()
                .find(|&&(n, _, _)| n == name)
                .unwrap_or_else(|| panic!("no token {name}"))
        };
        for &(shadowed, winner) in tokens::SHADOWED {
            let (_, dark, light) = value(shadowed);
            assert_eq!(
                dark,
                value(winner).1,
                "{shadowed} shares {winner}'s dark value"
            );
            assert_ne!(light_of(dark), light, "{shadowed} is shadowed by {winner}");
            for appearance in [Appearance::Dark, Appearance::Light] {
                let own = if appearance == Appearance::Dark {
                    dark
                } else {
                    light
                };
                assert_eq!(
                    paint_pair(dark, light, appearance, Contrast::default()),
                    own
                );
            }
        }
        // The tokens the views name win their collisions (`light-prefers`).
        assert_eq!(light_of(tokens::PLAY_FILL), tokens::light::PLAY_FILL);
        assert_eq!(light_of(tokens::PLAY_INK), tokens::light::PLAY_INK);
        assert_eq!(light_of(tokens::GLASS_BORDER), tokens::light::GLASS_BORDER);
        assert_eq!(light_of(tokens::SURF_RAISED), tokens::light::SURF_RAISED);
        assert_eq!(light_of(tokens::INK_4), tokens::light::INK_4);
        assert_eq!(light_of(tokens::CORE), tokens::light::CORE);
        assert_eq!(light_of(tokens::LINE_2), tokens::light::LINE_2);
        assert_eq!(light_of(tokens::DANGER_TEXT), tokens::light::DANGER_TEXT);
        assert_eq!(light_of(tokens::D_DANGER), tokens::light::D_DANGER);
        // The alphas the views replace (`& 0xffff_ff00 | a`) are of tokens whose rgb is their own.
        for (name, dark, light) in [
            (
                "surf-canvas",
                tokens::SURF_CANVAS,
                tokens::light::SURF_CANVAS,
            ),
            (
                "glass-strong",
                tokens::GLASS_STRONG,
                tokens::light::GLASS_STRONG,
            ),
            (
                "glass-fallback",
                tokens::GLASS_FALLBACK,
                tokens::light::GLASS_FALLBACK,
            ),
            (
                "glow-fallback",
                tokens::GLOW_FALLBACK,
                tokens::light::GLOW_FALLBACK,
            ),
        ] {
            assert!(!shadowed(tokens::RGB_SHADOWED, name), "{name}");
            assert_eq!(
                light_of(dark & 0xffff_ff00 | 0x40),
                light & 0xffff_ff00 | 0x40
            );
        }
        // The game page's ink over the stage (`light-follows`): the light text, not white.
        assert_eq!(tokens::light::D_INK, tokens::light::TEXT);
        assert_eq!(tokens::light::D_DANGER, tokens::light::DANGER_TEXT);
        // The tables are sorted and keyed once (binary search).
        for table in [tokens::LIGHT_BY_VALUE, tokens::LIGHT_BY_RGB] {
            assert!(table.windows(2).all(|pair| pair[0].0 < pair[1].0));
        }
        // An art colour no token has passes through.
        let art = 0x1234_56ff;
        assert!(tokens::LIGHT_BY_RGB
            .iter()
            .all(|&(dark, _)| dark != art >> 8));
        assert_eq!(light_of(art), art);
    }

    /// A view that named a shadowed token (`tokens::SHADOWED`) would draw its winner's light
    /// value: no source names one through `tokens::` but as the first argument of
    /// `theme::color_pair`, which takes its light value too. Every source file but this
    /// module's tests.
    #[test]
    fn no_view_names_a_shadowed_token() {
        let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut files = vec![src];
        let mut checked = 0;
        while let Some(path) = files.pop() {
            if path.is_dir() {
                for entry in std::fs::read_dir(&path).expect("src dir") {
                    files.push(entry.expect("entry").path());
                }
                continue;
            }
            if path.extension().is_none_or(|ext| ext != "rs") {
                continue;
            }
            let text = std::fs::read_to_string(&path).expect("source");
            let text = if path.ends_with("design.rs") {
                text.split("#[cfg(test)]")
                    .next()
                    .unwrap_or_default()
                    .to_owned()
            } else {
                text
            };
            // Comments may name one.
            let text: String = text
                .lines()
                .filter(|line| !line.trim_start().starts_with("//"))
                .collect::<Vec<_>>()
                .join("\n");
            checked += 1;
            for &(shadowed, winner) in tokens::SHADOWED {
                let ident = shadowed.to_uppercase().replace('-', "_");
                let needle = format!("tokens::{ident}");
                let named = text.match_indices(&needle).any(|(at, _)| {
                    let after = text[at + needle.len()..].chars().next();
                    let whole = !after.is_some_and(|c| c.is_ascii_alphanumeric() || c == '_');
                    whole && !text[..at].trim_end().ends_with("color_pair(")
                });
                assert!(
                    !named,
                    "{}: names tokens::{ident}, shadowed by `{winner}` in the light lookup; \
                     use theme::color_pair(tokens::{ident}, tokens::light::{ident})",
                    path.display()
                );
            }
        }
        assert!(checked > 20, "only {checked} sources read");
    }

    /// §3.1: Reduce Transparency makes glass its opaque surface; Increase Contrast does that and
    /// steps every hairline up to `line-contrast`. Both themes; nothing else changes.
    #[test]
    fn contrast_settings_make_glass_opaque_and_step_hairlines_up() {
        let none = Contrast::default();
        let reduce = Contrast {
            increase: false,
            reduce_transparency: true,
        };
        let increase = Contrast {
            increase: true,
            reduce_transparency: false,
        };
        for appearance in [Appearance::Dark, Appearance::Light] {
            let drawn = |token: u32| match appearance {
                Appearance::Dark => token,
                Appearance::Light => light_of(token),
            };
            for &glass in GLASS_SURFACES {
                assert_eq!(paint(glass, appearance, none), drawn(glass));
                for contrast in [reduce, increase] {
                    let opaque = paint(glass, appearance, contrast);
                    assert_eq!(opaque, drawn(glass) | 0xff, "{glass:08x} {appearance:?}");
                }
            }
            for &line in HAIRLINES {
                assert_eq!(paint(line, appearance, none), drawn(line));
                assert_eq!(paint(line, appearance, reduce), drawn(line));
                assert_eq!(
                    paint(line, appearance, increase),
                    drawn(tokens::LINE_CONTRAST),
                    "{line:08x} {appearance:?}"
                );
            }
            for token in [
                tokens::TEXT,
                tokens::SURF_PANEL,
                tokens::LINE_3,
                tokens::ACCENT,
            ] {
                for contrast in [none, reduce, increase] {
                    assert_eq!(paint(token, appearance, contrast), drawn(token));
                }
            }
        }
        assert!(!none.any() && reduce.any() && increase.any());
    }

    #[test]
    fn a_theme_choice_resolves_against_the_system() {
        use Appearance::{Dark, Light};
        assert_eq!(ThemeChoice::default(), ThemeChoice::Dark);
        for system in [Dark, Light] {
            assert_eq!(ThemeChoice::System.resolve(system), system);
            assert_eq!(ThemeChoice::Dark.resolve(system), Dark);
            assert_eq!(ThemeChoice::Light.resolve(system), Light);
            // Session surfaces are dark whatever the theme.
            assert_eq!(surface_appearance(system, true), Dark);
            assert_eq!(surface_appearance(system, false), system);
        }
        let names: Vec<_> = ThemeChoice::ALL.iter().map(|c| c.name()).collect();
        assert_eq!(names, ["system", "dark", "light"]);
        let labels: Vec<_> = ThemeChoice::ALL.iter().map(|c| c.label()).collect();
        assert_eq!(labels, ["Match system", "Dark", "Light"]);
        for choice in ThemeChoice::ALL {
            assert_eq!(ThemeChoice::from_name(choice.name()), Some(choice));
        }
        assert_eq!(ThemeChoice::from_name("sepia"), None);
    }

    #[test]
    fn motion_tokens_are_the_specs() {
        assert_eq!(
            [
                tokens::DUR_PRESS,
                tokens::DUR_MICRO,
                tokens::DUR_FADE,
                tokens::DUR_SURFACE
            ],
            [90, 150, 250, 360]
        );
        assert_eq!(tokens::EASE_OUT, [0.2, 0.85, 0.25, 1.0]);
        assert_eq!(leaving_ms(tokens::DUR_SURFACE), 216);
        assert_eq!(reduced_ms(tokens::DUR_FADE), tokens::DUR_MICRO);
        // Nothing but the glint is slower than 360 ms (§1.5).
        const { assert!(tokens::DUR_SURFACE <= 360 && tokens::GLINT == 1200) };
    }

    #[test]
    fn curves_run_from_zero_to_one_without_overshoot() {
        for curve in [tokens::EASE_OUT, tokens::EASE_IN] {
            assert!(bezier(curve, 0.0).abs() < 1e-3);
            assert!((bezier(curve, 1.0) - 1.0).abs() < 1e-3);
            let mut last = 0.0;
            for step in 0..=100 {
                let y = bezier(curve, step as f32 / 100.0);
                assert!(
                    y >= last - 1e-4 && y <= 1.0 + 1e-4,
                    "{curve:?} at {step}: {y}"
                );
                last = y;
            }
        }
        // photon-out front-loads: past half way by a quarter of the time.
        assert!(bezier(tokens::EASE_OUT, 0.25) > 0.5);
        assert!(bezier(tokens::EASE_IN, 0.25) < 0.25);
    }

    #[test]
    fn forms_scale_and_round() {
        assert_eq!(FormScale::of(Form::Mac).scale, 1.0);
        assert_eq!(FormScale::of(Form::Mac).tile_min, 160.0);
        assert_eq!(FormScale::of(Form::Tv).columns, 6);
        assert_eq!(FormScale::of(Form::Pad).len(tokens::S4), 18.0);
        assert_eq!(beam_width(Form::Mac, false), 2.0);
        assert_eq!(beam_width(Form::Mac, true), 3.0);
        // 4 pt on the TV's canvas: token points times the canvas's scale.
        let tv = beam_width(Form::Tv, false) * tokens::FORM_TV.scale;
        assert!((tv - 4.0).abs() < 1e-4, "{tv}");
    }

    /// The TV form fits its 1920 × 1080 canvas into the window at scale 1.93 (§3.1): 1.93 on a
    /// 1920 × 1080 window, the smaller ratio otherwise; the desktop form is 1.0 at any size.
    #[test]
    fn the_tv_layout_fits_its_canvas_into_the_window() {
        assert_eq!(layout_scale(Form::Mac, 3000.0, 2000.0), 1.0);
        let full = layout_scale(Form::Tv, 1920.0, 1080.0);
        assert!((full - 1.93).abs() < 1e-4, "{full}");
        let mac = layout_scale(Form::Tv, 1512.0, 982.0);
        assert!((mac - 1.93 * 1512.0 / 1920.0).abs() < 1e-4, "{mac}");
        // A small window: no smaller than the legible floor.
        let small = layout_scale(Form::Tv, 1920.0, 540.0);
        assert!((small - 1.2).abs() < 1e-4, "{small}");
        let snapshot = layout_scale(Form::Tv, WINDOW_W, WINDOW_H);
        assert!((snapshot - 1.2).abs() < 1e-4, "{snapshot}");
        // Body text: 15 pt at 1.93 is the TV's 29 pt (§4).
        assert_eq!((tokens::T_BASE * full).round(), 29.0);
        // Not laid out yet: the opening window.
        assert_eq!(
            layout_scale(Form::Tv, 0.0, 0.0),
            layout_scale(Form::Tv, WINDOW_W, WINDOW_H)
        );
    }

    #[test]
    fn the_strip_shrinks_its_search_then_goes_compact() {
        let below = strip_compact_below();
        assert!(below > 720.0, "reachable above the window's minimum");
        assert_eq!(strip_search_width(WINDOW_W), tokens::STRIP_SEARCH_W);
        assert_eq!(strip_search_width(below), tokens::STRIP_SEARCH_MIN_W);
        let mid = strip_search_width((below + tokens::STRIP_FULL_W) / 2.0);
        assert!(mid > tokens::STRIP_SEARCH_MIN_W && mid < tokens::STRIP_SEARCH_W);
    }

    #[test]
    fn stages_take_their_share_of_the_window_within_bounds() {
        assert_eq!(stage_height(Stage::Home, 700.0), 392.0);
        assert_eq!(stage_height(Stage::Game, 700.0), 434.0);
        assert_eq!(stage_height(Stage::Home, 0.0), 392.0, "before layout");
        assert_eq!(stage_height(Stage::Home, 400.0), 320.0);
        assert_eq!(stage_height(Stage::Home, 2000.0), 620.0);
        assert_eq!(stage_height(Stage::Game, 400.0), 360.0);
        assert_eq!(stage_height(Stage::Game, 2000.0), 680.0);
    }

    /// The TV layout's stage keeps no floor, so with notices above it the game page's Play and
    /// heart (at the stage's foot, `s8` up) stay on the first screen; with none it is its share
    /// of the canvas. Elsewhere it is `stage_height`.
    #[test]
    fn a_tv_stage_ends_on_the_first_screen() {
        let canvas = tv_points(tokens::TV_CANVAS_H);
        assert_eq!(stage_height_on(Stage::Game, 400.0, false), 360.0);
        assert_eq!(
            stage_height_on(Stage::Game, canvas, true),
            (canvas * tokens::STAGE_GAME).round()
        );
        // Two notices under the strip leave the stage ~300 pt: the stage stays inside it.
        for viewport in [250.0, 300.0, 350.0] {
            for stage in [Stage::Game, Stage::Home] {
                assert!(stage_height_on(stage, viewport, true) < viewport);
            }
        }
        assert_eq!(stage_height_on(Stage::Home, 2000.0, true), 620.0);
        assert_eq!(
            stage_height_on(Stage::Home, 0.0, true),
            (canvas * tokens::STAGE_HOME).round(),
            "before layout: the canvas"
        );
    }

    /// Edge surfaces keep the TV's overscan margin (80 / 60 pt on its canvas), and their own room
    /// elsewhere.
    #[test]
    fn edge_surfaces_keep_out_of_the_overscan() {
        let (side, foot) = edge_room(Form::Tv, tokens::S6);
        assert_eq!((side * tokens::FORM_TV.scale).round(), 80.0);
        assert_eq!((foot * tokens::FORM_TV.scale).round(), 60.0);
        assert_eq!(edge_room(Form::Tv, 100.0), (100.0, 100.0));
        for form in [Form::Mac, Form::Desktop, Form::Pad, Form::Phone] {
            assert_eq!(edge_room(form, tokens::S6), (tokens::S6, tokens::S6));
        }
    }

    /// A scroll container on the TV layout keeps the whole ring (beam and bloom) inside it; none
    /// elsewhere, so the desktop's containers are as they were.
    #[test]
    fn tv_scroll_containers_keep_room_for_the_ring() {
        assert_eq!(ring_reach(false, false), 0.0);
        assert_eq!(ring_reach(false, true), 0.0);
        let reach = ring_reach(true, false);
        let beam = tokens::BEAM_OFFSET + beam_width(Form::Tv, false);
        assert!(reach >= beam + tokens::BEAM_BLOOM * 2.0);
        assert!(ring_reach(true, true) > beam, "the keyline too");
        // Within the page's own padding (80 pt on the canvas): the room is in the margin.
        assert!(reach <= tv_points(tokens::FORM_TV.pad_side));
    }

    /// The room every form keeps for the ring's line holds it and its keyline, in either contrast,
    /// and stays inside the gap between a dialog's title, content and buttons.
    #[test]
    fn the_ring_line_room_holds_the_line_on_every_form() {
        for form in [Form::Mac, Form::Desktop, Form::Pad, Form::Phone, Form::Tv] {
            for contrast in [false, true] {
                let line = tokens::BEAM_OFFSET + beam_width(form, contrast) + tokens::HAIRLINE;
                assert!(ring_line_reach() >= line, "{form:?}");
            }
        }
        assert!(ring_line_reach() < tokens::S4);
    }

    #[test]
    fn a_focused_tile_grows_by_the_tv_focus_scale() {
        assert_eq!(focus_growth(false, 100.0, 150.0), (0.0, 0.0));
        let (dx, dy) = focus_growth(true, 100.0, 150.0);
        assert!(((100.0 + 2.0 * dx) / 100.0 - tokens::FOCUS_SCALE_TV).abs() < 1e-5);
        assert!(((150.0 + 2.0 * dy) / 150.0 - tokens::FOCUS_SCALE_TV).abs() < 1e-5);
        // The growth stays inside the ring's room, so a grown tile's ring is not cut either.
        assert!(dx < ring_reach(true, false));
    }

    #[test]
    fn a_tv_reveal_keeps_out_of_the_overscan() {
        assert_eq!(reveal_insets(false), (0.0, 0.0));
        let (top, bottom) = reveal_insets(true);
        assert_eq!((top * tokens::FORM_TV.scale).round(), 60.0);
        assert_eq!(top, bottom);
    }

    #[test]
    fn every_font_file_is_bundled_and_recorded() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let record = std::fs::read_to_string(root.join("../../docs/licenses/fonts.md"))
            .expect("docs/licenses/fonts.md");
        for file in tokens::FONT_FILES {
            assert!(
                root.join("resources/fonts").join(file).is_file(),
                "{file} missing"
            );
            assert!(
                record.contains(file),
                "{file} not in docs/licenses/fonts.md"
            );
        }
        for face in [
            tokens::FACE_HEADING,
            tokens::FACE_FIGURE,
            tokens::FACE_WORDMARK,
        ] {
            assert!(
                tokens::FONT_FILES
                    .iter()
                    .any(|file| file.starts_with(&face.replace(' ', ""))),
                "no file for {face}"
            );
        }
    }

    #[test]
    fn every_art_beam_meets_three_to_one_on_the_canvas_in_both_themes() {
        // Every hue, at the chroma bounds and past them: the beam's lightness is fixed per theme,
        // so the contrast holds whatever the art (§3.1).
        for hue in 0..360 {
            for chroma in [0.0, 0.10, 0.13, 0.16, 0.19, 0.4] {
                let accent = Some(ArtAccent {
                    hue: hue as f32,
                    chroma,
                });
                let dark = contrast(beam(accent, Appearance::Dark), tokens::SURF_CANVAS);
                let light = contrast(beam(accent, Appearance::Light), tokens::light::SURF_CANVAS);
                assert!(dark >= 3.0, "dark beam at {hue}°/{chroma}: {dark:.2}");
                assert!(light >= 3.0, "light beam at {hue}°/{chroma}: {light:.2}");
            }
        }
    }

    /// §6: the ring holds 3:1 against whatever is behind it, art included. The ring's keyline
    /// (`beam-keyline`, the canvas colour, both sides of the line) puts the canvas next to the
    /// beam over any art; this samples every fixture image the app is tested with, reads its
    /// accent as the cache does, and holds that beam to 3:1 against the keyline in both themes.
    #[test]
    fn the_beam_of_every_fixture_art_meets_three_to_one_against_its_keyline() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures/fake-quasar/artwork");
        let mut sampled = 0;
        for entry in std::fs::read_dir(&dir).expect("fixture artwork") {
            let path = entry.expect("entry").path();
            let Ok(bytes) = std::fs::read(&path) else {
                continue;
            };
            let Ok(decoded) = quasar_client_core::artwork::decode(&bytes, 256) else {
                continue;
            };
            sampled += 1;
            let accent = ArtAccent::extract(decoded.width, decoded.height, &decoded.rgba);
            let dark = contrast(beam(accent, Appearance::Dark), tokens::BEAM_KEYLINE);
            let light = contrast(beam(accent, Appearance::Light), tokens::light::BEAM_KEYLINE);
            assert!(dark >= 3.0, "{}: dark {dark:.2}", path.display());
            assert!(light >= 3.0, "{}: light {light:.2}", path.display());
        }
        assert!(sampled > 0, "no fixture art under {}", dir.display());
    }

    #[test]
    fn the_glow_is_the_accents_or_the_brands_at_eleven_percent() {
        let accent = Some(ArtAccent {
            hue: 30.0,
            chroma: 0.15,
        });
        assert_eq!(glow(accent, Appearance::Dark) & 0xff, 28);
        assert_eq!(
            glow(None, Appearance::Dark),
            tokens::GLOW_FALLBACK & 0xffff_ff00 | 28
        );
        assert_eq!(
            glow(None, Appearance::Light),
            tokens::light::GLOW_FALLBACK & 0xffff_ff00 | 28
        );
        assert_ne!(glow(accent, Appearance::Dark), glow(None, Appearance::Dark));
        assert_eq!(beam(None, Appearance::Dark), tokens::BEAM_FALLBACK);
    }

    #[test]
    fn a_mixed_string_splits_into_figure_and_word_runs() {
        use Face::{Figure as F, Word as W};
        let split = |text: &str| -> Vec<(Face, String)> {
            let mut at = 0;
            face_runs(text)
                .into_iter()
                .map(|(face, len)| {
                    let run = text[at..at + len].to_owned();
                    at += len;
                    (face, run)
                })
                .collect()
        };
        let owned = |runs: &[(Face, &str)]| -> Vec<(Face, String)> {
            runs.iter().map(|(f, r)| (*f, (*r).to_owned())).collect()
        };
        assert_eq!(split("Auto"), owned(&[(W, "Auto")]));
        assert_eq!(split("H.264"), owned(&[(W, "H.264")]));
        assert_eq!(
            split("Ultra-low latency (PyroWave)"),
            owned(&[(W, "Ultra-low latency (PyroWave)")])
        );
        assert_eq!(split("today"), owned(&[(W, "today")]));
        assert_eq!(split("60 fps"), owned(&[(F, "60"), (W, " "), (F, "fps")]));
        assert_eq!(split("1080p"), owned(&[(F, "1080p")]));
        assert_eq!(
            split("1920×1080 · 20 Mbps at 60 fps"),
            owned(&[
                (F, "1920×1080"),
                (W, " · "),
                (F, "20"),
                (W, " "),
                (F, "Mbps"),
                (W, " at "),
                (F, "60"),
                (W, " "),
                (F, "fps"),
            ])
        );
        assert_eq!(
            split("Last played 3 days ago · 42 h"),
            owned(&[
                (W, "Last played "),
                (F, "3"),
                (W, " "),
                (F, "days"),
                (W, " ago · "),
                (F, "42"),
                (W, " "),
                (F, "h"),
            ])
        );
        assert_eq!(
            split("12.5 h played"),
            owned(&[(F, "12.5"), (W, " "), (F, "h"), (W, " played")])
        );
        // Punctuation around a reading is not set in mono.
        assert_eq!(
            split("(15 Mbps), 60 fps."),
            owned(&[
                (W, "("),
                (F, "15"),
                (W, " "),
                (F, "Mbps"),
                (W, "), "),
                (F, "60"),
                (W, " "),
                (F, "fps"),
                (W, "."),
            ])
        );
        // A unit with no figure before it is a word; the runs always cover the text whole.
        assert_eq!(split("Mbps"), owned(&[(W, "Mbps")]));
        for text in ["", " ", "a  b", "1  2", "Session live · 12 minutes"] {
            let covered: usize = face_runs(text).iter().map(|(_, n)| n).sum();
            assert_eq!(covered, text.len(), "{text:?}");
        }
    }

    #[test]
    fn a_logo_below_the_legible_size_is_not_drawn() {
        // 120 × 40 (the fixtures' logos) fits the logo box by height: 56 tall, 168 wide.
        let (w, h) = stage_logo_box(120.0, 40.0).expect("legible");
        assert_eq!((w.round(), h.round()), (168.0, 56.0));
        // Wide logos stop at the box's width.
        let (w, h) = stage_logo_box(800.0, 100.0).expect("legible");
        assert_eq!((w, h.round()), (tokens::STAGE_LOGO_W, 40.0));
        // Below the minimum in either side, the name is set in type instead.
        assert_eq!(stage_logo_box(45.0, 15.0), None);
        assert_eq!(stage_logo_box(400.0, tokens::STAGE_LOGO_MIN_H - 1.0), None);
        assert_eq!(stage_logo_box(tokens::STAGE_LOGO_MIN_W - 1.0, 64.0), None);
    }

    /// WCAG 2 AA for text (4.5:1) on the surface it is set on, both themes, from the packed
    /// tokens (§6). Translucent tokens are laid over their surface first.
    #[test]
    fn text_tokens_meet_four_and_a_half_to_one_on_their_surfaces() {
        let ratio = |token: u32, surface: u32| contrast(over(token, surface), surface);
        for (name, ratio) in [
            // The launch options panel: sub-lines and a disabled row's reason (TEXT_2), captions
            // and hints (TEXT_3), names (TEXT).
            (
                "TEXT_2 on SURF_PANEL",
                ratio(tokens::TEXT_2, tokens::SURF_PANEL),
            ),
            (
                "TEXT_3 on SURF_PANEL",
                ratio(tokens::TEXT_3, tokens::SURF_PANEL),
            ),
            (
                "TEXT on SURF_PANEL",
                ratio(tokens::TEXT, tokens::SURF_PANEL),
            ),
            // Kickers (TEXT_3) and body copy on the canvas; a rail tile's lines on the tile.
            (
                "TEXT_3 on SURF_CANVAS",
                ratio(tokens::TEXT_3, tokens::SURF_CANVAS),
            ),
            (
                "TEXT_2 on SURF_CANVAS",
                ratio(tokens::TEXT_2, tokens::SURF_CANVAS),
            ),
            ("TEXT_2 on INK_4", ratio(tokens::TEXT_2, tokens::INK_4)),
            ("TEXT_3 on INK_4", ratio(tokens::TEXT_3, tokens::INK_4)),
            (
                "light TEXT_2 on SURF_PANEL",
                ratio(tokens::light::TEXT_2, tokens::light::SURF_PANEL),
            ),
            (
                "light TEXT_3 on SURF_PANEL",
                ratio(tokens::light::TEXT_3, tokens::light::SURF_PANEL),
            ),
            (
                "light TEXT_3 on SURF_CANVAS",
                ratio(tokens::light::TEXT_3, tokens::light::SURF_CANVAS),
            ),
        ] {
            assert!(ratio >= 4.5, "{name}: {ratio:.2}:1");
        }
    }

    /// A disabled launch-option row dims its label (the control), not its reason: the reason is
    /// set at full opacity in `text-2` on the row, selected (`accent-soft` over the panel) or not.
    #[test]
    fn a_disabled_rows_reason_holds_four_and_a_half_to_one() {
        for (text, panel, soft) in [
            (tokens::TEXT_2, tokens::SURF_PANEL, tokens::ACCENT_SOFT),
            (
                tokens::light::TEXT_2,
                tokens::light::SURF_PANEL,
                tokens::light::ACCENT_SOFT,
            ),
        ] {
            for row in [panel, over(soft, panel)] {
                let ratio = contrast(over(text, row), row);
                assert!(ratio >= 4.5, "reason on {row:08x}: {ratio:.2}:1");
            }
        }
    }

    /// Delta 12, §6: the light theme's text (`text`, `text-2`, `text-3`) holds 4.5:1 on every
    /// light surface it is set on: the canvas, a panel, a raised surface, a control, and the
    /// glass fallback over whatever is under it (black or white art, the extremes, or the
    /// canvas). A failure here is fixed in the token (`design/photon.tokens.json`), not the test.
    #[test]
    fn light_text_meets_four_and_a_half_to_one_on_light_surfaces() {
        use tokens::light as l;
        let mut surfaces = vec![
            ("surf-canvas", l::SURF_CANVAS),
            ("surf-panel", l::SURF_PANEL),
            ("surf-raised", l::SURF_RAISED),
            ("surf-control", l::SURF_CONTROL),
        ];
        for (under, rgba) in [
            ("black", 0x0000_00ff),
            ("white", 0xffff_ffff),
            ("canvas", l::SURF_CANVAS),
        ] {
            surfaces.push((under, over(l::GLASS_FALLBACK, rgba)));
        }
        for (surface, under) in surfaces {
            for (text, ink) in [
                ("text", l::TEXT),
                ("text-2", l::TEXT_2),
                ("text-3", l::TEXT_3),
            ] {
                let ratio = contrast(over(ink, under), under);
                assert!(ratio >= 4.5, "light {text} on {surface}: {ratio:.2}:1");
            }
        }
        // Play's light pair: white on `text`.
        assert!(contrast(l::PLAY_INK, l::PLAY_FILL) >= 4.5);
    }

    /// Delta 12, §6: the light beam and the ring it draws hold 3:1 for every hue, against the
    /// ring's keyline and every light surface a ring sits on.
    #[test]
    fn the_light_beam_meets_three_to_one_on_light_surfaces() {
        use tokens::light as l;
        for hue in (0..360).step_by(5) {
            for chroma in [0.0, 0.12, 0.19, 0.4] {
                let accent = Some(ArtAccent {
                    hue: hue as f32,
                    chroma,
                });
                for accent in [accent, None] {
                    let beam = beam(accent, Appearance::Light);
                    for (surface, under) in [
                        ("beam-keyline", l::BEAM_KEYLINE),
                        ("surf-canvas", l::SURF_CANVAS),
                        ("surf-panel", l::SURF_PANEL),
                        ("surf-raised", l::SURF_RAISED),
                        ("surf-control", l::SURF_CONTROL),
                    ] {
                        let ratio = contrast(beam, under);
                        assert!(ratio >= 3.0, "{hue}°/{chroma} on {surface}: {ratio:.2}:1");
                    }
                }
            }
        }
    }

    /// §6, both themes, from the packed tokens (translucent ones laid over their surface first):
    /// - accent text (links, the lit destination, a primary badge) on the canvas and the panel,
    ///   4.5:1;
    /// - each status's text on its own `-bg` (over the panel) and on the panel, 4.5:1;
    /// - the kit input's placeholder (`kit_theme`: `text_muted`, the kit's placeholder colour, is
    ///   `text-4`) on the canvas, the panel and a control. A placeholder here names what the
    ///   field takes (an address, an email) and is the only hint on some fields, so it is text:
    ///   4.5:1;
    /// - disabled text: a disabled Play (`text-2` on `surf-control`, `play_view`) on the canvas
    ///   and the panel, 3:1 (WCAG exempts disabled controls; 3:1 keeps them readable). A kit
    ///   button disabled (`Button::disabled`: Sign in, Account's fields) is the kit's opacity .5
    ///   over the whole control, which no token reaches: Play's ink on Play's fill, both at .5
    ///   over the panel, holds 2.6:1 dark and 1.9:1 light. That is the kit's to fix (upstream);
    ///   it is held here to that floor so it does not get worse;
    /// - Increase Contrast's hairline (`line-contrast`) against the canvas and the panel, 3:1 (a
    ///   non-text boundary).
    ///
    /// A failure is fixed in the token (`design/photon.tokens.json`) or the kit mapping, not here.
    #[test]
    fn accent_status_placeholder_and_disabled_text_hold_their_ratios() {
        struct Theme {
            name: &'static str,
            canvas: u32,
            panel: u32,
            control: u32,
            accent_text: u32,
            status: [(&'static str, u32, u32); 4],
            placeholder: u32,
            text_2: u32,
            play_fill: u32,
            play_ink: u32,
            line_contrast: u32,
        }
        let themes = [
            Theme {
                name: "dark",
                canvas: tokens::SURF_CANVAS,
                panel: tokens::SURF_PANEL,
                control: tokens::SURF_CONTROL,
                accent_text: tokens::ACCENT_TEXT,
                status: [
                    ("danger", tokens::DANGER_TEXT, tokens::DANGER_BG),
                    ("success", tokens::SUCCESS_TEXT, tokens::SUCCESS_BG),
                    ("warning", tokens::WARNING_TEXT, tokens::WARNING_BG),
                    ("info", tokens::INFO_TEXT, tokens::INFO_BG),
                ],
                placeholder: tokens::TEXT_3,
                text_2: tokens::TEXT_2,
                play_fill: tokens::PLAY_FILL,
                play_ink: tokens::PLAY_INK,
                line_contrast: tokens::LINE_CONTRAST,
            },
            Theme {
                name: "light",
                canvas: tokens::light::SURF_CANVAS,
                panel: tokens::light::SURF_PANEL,
                control: tokens::light::SURF_CONTROL,
                accent_text: tokens::light::ACCENT_TEXT,
                status: [
                    (
                        "danger",
                        tokens::light::DANGER_TEXT,
                        tokens::light::DANGER_BG,
                    ),
                    (
                        "success",
                        tokens::light::SUCCESS_TEXT,
                        tokens::light::SUCCESS_BG,
                    ),
                    (
                        "warning",
                        tokens::light::WARNING_TEXT,
                        tokens::light::WARNING_BG,
                    ),
                    ("info", tokens::light::INFO_TEXT, tokens::light::INFO_BG),
                ],
                placeholder: tokens::light::TEXT_3,
                text_2: tokens::light::TEXT_2,
                play_fill: tokens::light::PLAY_FILL,
                play_ink: tokens::light::PLAY_INK,
                line_contrast: tokens::light::LINE_CONTRAST,
            },
        ];
        let on = |ink: u32, under: u32| contrast(over(ink, under), under);
        let mut failures = Vec::new();
        let mut hold = |what: String, ratio: f32, bar: f32| {
            if ratio < bar {
                failures.push(format!("{what}: {ratio:.2}:1 < {bar}:1"));
            }
        };
        for t in &themes {
            let n = t.name;
            for (surface, under) in [("canvas", t.canvas), ("panel", t.panel)] {
                hold(
                    format!("{n} accent-text on {surface}"),
                    on(t.accent_text, under),
                    4.5,
                );
                for (status, text, _) in t.status {
                    hold(
                        format!("{n} {status}-text on {surface}"),
                        on(text, under),
                        4.5,
                    );
                }
                hold(
                    format!("{n} line-contrast against {surface}"),
                    on(t.line_contrast, under),
                    3.0,
                );
                let disabled = over(t.control, under);
                hold(
                    format!("{n} disabled Play's text-2 on surf-control over {surface}"),
                    on(t.text_2, disabled),
                    3.0,
                );
            }
            for (status, text, bg) in t.status {
                let bg = over(bg, t.panel);
                hold(
                    format!("{n} {status}-text on {status}-bg"),
                    on(text, bg),
                    4.5,
                );
            }
            for (surface, under) in [
                ("canvas", t.canvas),
                ("panel", t.panel),
                ("control", over(t.control, t.panel)),
            ] {
                hold(
                    format!("{n} placeholder (text-4) on {surface}"),
                    on(t.placeholder, under),
                    4.5,
                );
            }
            // A kit button at opacity .5: its fill and its ink each half over the panel. The
            // kit's floor, not 3:1 (above).
            let half = |c: u32| c & 0xffff_ff00 | 0x80;
            let fill = over(half(t.play_fill), t.panel);
            hold(
                format!("{n} disabled kit button ink on fill (the kit's floor)"),
                contrast(over(half(t.play_ink), fill), fill),
                if n == "dark" { 2.6 } else { 1.9 },
            );
        }
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }

    #[test]
    fn the_brand_fallback_beam_meets_three_to_one() {
        assert!(contrast(tokens::BEAM_FALLBACK, tokens::SURF_CANVAS) >= 3.0);
        assert!(contrast(tokens::light::BEAM_FALLBACK, tokens::light::SURF_CANVAS) >= 3.0);
        assert!(contrast(tokens::PLAY_INK, tokens::PLAY_FILL) >= 4.5);
        assert!(contrast(tokens::light::PLAY_INK, tokens::light::PLAY_FILL) >= 4.5);
    }
}
