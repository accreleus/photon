//! Touch as game input on a phone or a tablet: the on-screen control pad, direct touch on the
//! picture as a trackpad, and the split layout (the stream above, the pad below) a half-folded
//! iPhone Duo takes, or any phone when the person asks for it.
//!
//! GPUI-free and platform-free: positions are window points, contacts are the platform's pointer
//! ids, and what comes out is core's own input shapes ([`GamepadSnapshot`] for the pad, which the
//! platform feeds to core's `InputRouter` as one more controller; [`RawInput`] for the trackpad,
//! routed like a desktop's pointer). The forms are the model's (`Form::Phone`, `Form::Pad`): no
//! platform code here.
//!
//! # The touch pad
//!
//! A virtual controller (left and right sticks, the d-pad, A/B/X/Y, LB/RB, LT/RT, L3 and R3,
//! View and Menu, a HUD button) drawn over the picture, or in the bottom half of a split layout.
//! It shows by itself while a session is on screen on a phone or tablet and no physical
//! controller is connected, and hides when one connects; the person can force it on or off
//! ([`PadChoice`]). Each finger is one contact: a stick follows its finger until it lifts
//! (wherever it goes, past a small dead zone), a button's finger slides among the buttons (off
//! them it lets go, onto another it presses that one), and the d-pad follows its finger over its
//! four directions and the diagonals. Several fingers at once are several contacts (a stick and a
//! button together); a finger on a control another holds waits, and takes it over when that one
//! lifts.
//!
//! # Direct touch (the trackpad)
//!
//! Touches on the picture, outside the pad's controls, drive the game's mouse as a laptop's
//! trackpad would (relative, so a small screen reaches the whole picture): one finger moving
//! moves the pointer; a one-finger tap is a left click; a two-finger tap is a right click; two
//! fingers moving scroll. A drag with the button held (tap-and-drag) is not done yet.
//!
//! # The split layout
//!
//! [`Posture::HalfFolded`]: the host found the fold (UIKit's division reserved region, iOS 27.1)
//! and the screen is half folded. The stream takes the part above the fold (aspect-fit), the pad
//! the part below it, and nothing interactive is laid in the fold band. The same layout is
//! available on any phone held upright through [`TouchPrefs::split`], so it can be used (and
//! checked) without a foldable.

use quasar_client_core::timing::{Duration, Instant};

use quasar_client_core::input::{GamepadButton, GamepadSnapshot, InputPlatform, RawInput};

use super::hud::Dock;
use super::platform::Rect;
use crate::design::tokens;
use crate::device::Form;

/// The id the on-screen pad reports to core's router: stable for the app's life, and not a
/// `GCController` address (those are heap pointers, never this).
pub const TOUCH_PAD_ID: u64 = 0x7068_6f74_6f6e;

/// The smallest touch target, points (Apple's HIG: 44 × 44).
pub const MIN_TARGET: f64 = 44.0;

/// How far a finger may travel and still be a tap, points.
pub const TAP_SLOP: f64 = 10.0;

/// How long a tap may last.
pub const TAP_MAX: Duration = Duration::from_millis(300);

/// Pointer motion per point of finger travel (before core's stream scaling).
pub const TRACKPAD_GAIN: f64 = 1.5;

/// Scroll per point of two-finger travel, in the precise (trackpad) units core takes.
pub const SCROLL_GAIN: f64 = 2.0;

/// How long the HUD's rest pill is along its edge, points: a generous estimate (its figures, End
/// session and its chevron measure about 300 pt), what the overlay keeps clear before the pill
/// has been laid out, and the least it keeps after ([`hud_rest_clear`]).
pub const HUD_REST_LEN: f64 = 340.0;

/// The room around the summon button, and between the pad's controls and what they keep clear
/// of (the fold band, the HUD's pill), points.
pub const PAD_GAP: f64 = 8.0;

/// The forgiveness round a control's target a touch may land in and still be its, points.
pub const HIT_SLACK: f64 = 8.0;

/// A stick's radial dead zone, a share of its reach: a resting thumb's wobble moves nothing, and
/// the rest of the reach is rescaled so full deflection is still 1.
pub const STICK_DEAD_ZONE: f64 = 0.08;

/// The overlay's unit (its sticks' radius is two): the largest and the smallest it is laid at,
/// and the step it shrinks by while the controls do not fit (`PadLayout::overlay_avoiding`).
const OVERLAY_UNIT_MAX: f64 = 40.0;
const OVERLAY_UNIT_MIN: f64 = MIN_TARGET / 2.0 + 2.0;
const OVERLAY_UNIT_STEP: f64 = 2.0;

/// The split panel (`PadLayout::panel`): its margin, a share of its shorter side within bounds;
/// the gaps between the top band's two rows and under them.
const PANEL_MARGIN_SHARE: f64 = 0.03;
const PANEL_MARGIN: (f64, f64) = (8.0, 16.0);
const PANEL_ROW_GAP: f64 = 4.0;
const PANEL_BODY_GAP: f64 = 8.0;
/// The panel the body's controls are drawn for (an upright phone's lower half: its width and the
/// body's height under the top band), and how far they scale from it.
const PANEL_REF_W: f64 = 402.0;
const PANEL_REF_BODY_H: f64 = 270.0;
const PANEL_SCALE: (f64, f64) = (0.5, 1.3);
/// The body's controls at the reference size: the sticks' and the d-pad's radii, the face
/// diamond's spread (centre to button) and its buttons' drawn radius, each with its least.
const PANEL_LEFT_STICK_R: f64 = 38.0;
const PANEL_RIGHT_STICK_R: f64 = 46.0;
const PANEL_DPAD_R: f64 = 40.0;
const PANEL_FACE_SPREAD: f64 = 36.0;
const PANEL_FACE_SPREAD_MIN: f64 = 32.0;
const PANEL_FACE_DRAWN: f64 = 17.0;
const PANEL_FACE_DRAWN_MIN: f64 = 14.0;
/// Where the sticks sit: across the panel and down the body, as shares; the d-pad across (it
/// rests on the bottom margin, as the face diamond does).
const PANEL_LEFT_STICK_AT: (f64, f64) = (0.2, 0.25);
const PANEL_RIGHT_STICK_AT: (f64, f64) = (0.58, 0.31);
const PANEL_DPAD_X: f64 = 0.36;

/// The drawn radius of the pad's small round buttons (View, Menu, the HUD's gear, L3 and R3),
/// points: drawn smaller than their 44 pt targets, in the manner of a console's own small buttons.
pub const SMALL_DRAWN: f64 = 16.0;

/// The drawn half extents of a shoulder or trigger pill, points.
pub const SHOULDER_DRAWN: (f64, f64) = (21.0, 13.0);

/// What the screen is doing at its fold, as the host last said.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum Posture {
    /// No fold, or open flat, or closed: the normal layouts.
    #[default]
    Flat,
    /// Half folded across, with the fold band from `fold_top` to `fold_bottom` (window points,
    /// from the top): nothing interactive belongs in it, and the session splits at it.
    HalfFolded { fold_top: f64, fold_bottom: f64 },
    /// Half folded with the fold running top to bottom, its band from `fold_left` to
    /// `fold_right` (window points, from the leading edge): no split (the halves side by side
    /// are no stream-over-controls layout), but nothing interactive is laid in the band and a
    /// touch on it is no game input.
    FoldedUpright { fold_left: f64, fold_right: f64 },
}

impl Posture {
    /// The fold band running top to bottom, `left..right`, when there is one ([`fold_band`]).
    pub fn upright_band(self) -> Option<(f64, f64)> {
        match self {
            Posture::FoldedUpright {
                fold_left,
                fold_right,
            } => fold_band(fold_left, fold_right),
            _ => None,
        }
    }

    /// The fold band running across, `top..bottom`, when there is one ([`fold_band`]).
    pub fn across_band(self) -> Option<(f64, f64)> {
        match self {
            Posture::HalfFolded {
                fold_top,
                fold_bottom,
            } => fold_band(fold_top, fold_bottom),
            _ => None,
        }
    }
}

/// A fold band from `start` to `end` (window points) is one to lay out round when it has some
/// width and lies off the window's leading edge: the one rule the strip, the touch layer and
/// the Account page read a fold by.
fn fold_band(start: f64, end: f64) -> Option<(f64, f64)> {
    (end > start && start > 0.0).then_some((start, end))
}

/// Whether the on-screen pad shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PadChoice {
    /// While no physical controller is connected.
    #[default]
    Auto,
    Shown,
    Hidden,
}

impl PadChoice {
    /// The HUD's Controls toggle: Auto, then On, then Off, then Auto again.
    pub fn next(self) -> PadChoice {
        match self {
            PadChoice::Auto => PadChoice::Shown,
            PadChoice::Shown => PadChoice::Hidden,
            PadChoice::Hidden => PadChoice::Auto,
        }
    }

    /// What the toggle says.
    pub fn label(self) -> &'static str {
        match self {
            PadChoice::Auto => "Auto",
            PadChoice::Shown => "On",
            PadChoice::Hidden => "Off",
        }
    }

    /// The preference's stored word.
    pub fn key(self) -> &'static str {
        match self {
            PadChoice::Auto => "auto",
            PadChoice::Shown => "on",
            PadChoice::Hidden => "off",
        }
    }

    pub fn parse(key: &str) -> Option<PadChoice> {
        match key {
            "auto" => Some(PadChoice::Auto),
            "on" => Some(PadChoice::Shown),
            "off" => Some(PadChoice::Hidden),
            _ => None,
        }
    }
}

/// The person's touch settings (this device's, not synced).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TouchPrefs {
    pub pad: PadChoice,
    /// "Split screen: stream on top, controls below" on a phone held upright, without a fold.
    pub split: bool,
}

/// Whether touch is game input on `form` at all (phones and tablets).
pub fn touch_form(form: Form) -> bool {
    matches!(form, Form::Phone | Form::Pad)
}

/// Whether the pad shows: a touch form, a session on screen, and the person's choice (by default
/// only while no physical controller is connected, in the split layout as in the normal one).
pub fn pad_shown(form: Form, prefs: TouchPrefs, physical_pads: usize) -> bool {
    if !touch_form(form) {
        return false;
    }
    match prefs.pad {
        PadChoice::Shown => true,
        PadChoice::Hidden => false,
        PadChoice::Auto => physical_pads == 0,
    }
}

/// How the session screen is divided.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SessionSplit {
    /// Where the stream goes (aspect-fit inside it).
    pub video: Rect,
    /// The fold band (nothing interactive), `top..bottom`.
    pub fold: (f64, f64),
    /// The pad's region.
    pub pad: Rect,
}

/// The split's HUD is the controller's: it is drawn in the pad's pane, not over the picture
/// (owner, from a real iPhone Duo: over the picture the bar covered the game's own UI while the
/// pane above the pad's top row stood empty). It rests in a strip along the pane's top edge,
/// just under the fold (or the split's line), on a top dock whatever the person's dock, and the
/// picture keeps the whole upper half.
impl SessionSplit {
    /// Where the pad's panel is laid ([`PadLayout::panel`]): the pad's pane less the HUD's strip
    /// along its top edge ([`SessionSplit::hud_strip`]), so no control's target is under the
    /// resting pill or the summoned bar.
    pub fn panel(&self, scale: f64) -> Rect {
        let strip = self.hud_strip(scale);
        let top = strip.y + strip.height;
        Rect {
            y: top,
            height: self.pad.y + self.pad.height - top,
            ..self.pad
        }
    }

    /// How deep the HUD may be drawn in the pad's pane, window points: the pane less the room the
    /// touch toggles keep at its foot while it is summoned (`touch_view`'s toggles, at the layout
    /// `scale`), so an open section grows into the pane the pad has left (the pad steps aside
    /// while the HUD is summoned) and never over a control. At least the strip
    /// ([`SessionSplit::hud_strip`]), so the bar always shows.
    pub fn hud_room(&self, scale: f64) -> f64 {
        let toggles = f64::from(tokens::TOUCH_TOGGLE_H + 2.0 * tokens::TOUCH_TOGGLE_INSET) * scale;
        (self.pad.height - toggles).max(self.hud_strip(scale).height)
    }

    /// The strip across the pad's pane at its top edge the HUD rests in: the pane's whole width
    /// and the rest pill's depth drawn at the layout `scale`, with [`PAD_GAP`] round it
    /// ([`hud_rest_clear_at`] on a top dock).
    pub fn hud_strip(&self, scale: f64) -> Rect {
        let pill = hud_rest_clear_at(self.pad, Dock::Top, None, None, scale);
        let bottom = (pill.y + pill.height).min(self.pad.y + self.pad.height);
        Rect {
            height: (bottom - self.pad.y).max(0.0),
            ..self.pad
        }
    }
}

/// The split layout for the session's `area` (window points: the session screen inside the safe
/// area, so neither half reaches under the status bar or the home indicator) with `posture`, or
/// `None` for the normal full-bleed one. A screen half folded across splits at its fold (window
/// points too), whatever the form; the person's split setting splits a phone held upright
/// (taller than wide) at the area's middle.
pub fn session_split(
    form: Form,
    area: Rect,
    posture: Posture,
    prefs: TouchPrefs,
) -> Option<SessionSplit> {
    if !touch_form(form) || area.width <= 0.0 || area.height <= 0.0 {
        return None;
    }
    let (top, bottom) = (area.y, area.y + area.height);
    let (fold_top, fold_bottom) = match posture {
        Posture::HalfFolded {
            fold_top,
            fold_bottom,
        } if fold_top > top && fold_bottom >= fold_top && fold_bottom < bottom => {
            (fold_top, fold_bottom)
        }
        _ if prefs.split && form == Form::Phone && area.height > area.width => {
            let middle = (top + area.height / 2.0).round();
            (middle, middle)
        }
        _ => return None,
    };
    Some(SessionSplit {
        video: Rect {
            x: area.x,
            y: top,
            width: area.width,
            height: fold_top - top,
        },
        fold: (fold_top, fold_bottom),
        pad: Rect {
            x: area.x,
            y: fold_bottom,
            width: area.width,
            height: bottom - fold_bottom,
        },
    })
}

/// One control on the pad.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Control {
    LeftStick,
    RightStick,
    Dpad,
    Button(GamepadButton),
    /// Summons the HUD (the app's, not the game's).
    Hud,
}

impl Control {
    /// The label drawn on the control.
    pub fn label(self) -> &'static str {
        match self {
            Control::LeftStick | Control::RightStick | Control::Dpad => "",
            Control::Hud => "HUD",
            Control::Button(button) => match button {
                GamepadButton::South => "A",
                GamepadButton::East => "B",
                GamepadButton::West => "X",
                GamepadButton::North => "Y",
                GamepadButton::LeftShoulder => "LB",
                GamepadButton::RightShoulder => "RB",
                GamepadButton::LeftTrigger => "LT",
                GamepadButton::RightTrigger => "RT",
                GamepadButton::Back => "View",
                GamepadButton::Start => "Menu",
                GamepadButton::LeftStick => "L3",
                GamepadButton::RightStick => "R3",
                GamepadButton::DpadUp => "Up",
                GamepadButton::DpadDown => "Down",
                GamepadButton::DpadLeft => "Left",
                GamepadButton::DpadRight => "Right",
                GamepadButton::Guide => "Guide",
            },
        }
    }

    /// The accessibility name.
    pub fn name(self) -> &'static str {
        match self {
            Control::LeftStick => "Left stick",
            Control::RightStick => "Right stick",
            Control::Dpad => "Directional pad",
            Control::Hud => "Show the HUD",
            Control::Button(GamepadButton::Back) => "View",
            Control::Button(GamepadButton::Start) => "Menu",
            Control::Button(GamepadButton::LeftStick) => "Left stick click",
            Control::Button(GamepadButton::RightStick) => "Right stick click",
            other => other.label(),
        }
    }

    /// A stable element id fragment.
    pub fn key(self) -> &'static str {
        match self {
            Control::LeftStick => "left-stick",
            Control::RightStick => "right-stick",
            Control::Dpad => "dpad",
            Control::Hud => "hud",
            Control::Button(button) => match button {
                GamepadButton::South => "a",
                GamepadButton::East => "b",
                GamepadButton::West => "x",
                GamepadButton::North => "y",
                GamepadButton::LeftShoulder => "l1",
                GamepadButton::RightShoulder => "r1",
                GamepadButton::LeftTrigger => "l2",
                GamepadButton::RightTrigger => "r2",
                GamepadButton::Back => "view",
                GamepadButton::Start => "menu",
                GamepadButton::LeftStick => "l3",
                GamepadButton::RightStick => "r3",
                _ => "button",
            },
        }
    }

    /// Round (sticks, the d-pad, the face buttons) or a pill (shoulders, View, Menu, HUD).
    pub fn round(self) -> bool {
        matches!(
            self,
            Control::LeftStick
                | Control::RightStick
                | Control::Dpad
                | Control::Button(
                    GamepadButton::South
                        | GamepadButton::East
                        | GamepadButton::West
                        | GamepadButton::North
                )
        )
    }
}

/// A control's place: its centre and its half extents (a round control's are equal: its radius),
/// which are its touch target; and the half extents it is drawn at, centred on the same point and
/// never larger than the target (a small control keeps a whole 44 pt target round it). Drawn equal
/// both ways it is a circle, else a pill.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Placed {
    pub control: Control,
    pub cx: f64,
    pub cy: f64,
    pub half_w: f64,
    pub half_h: f64,
    pub draw_w: f64,
    pub draw_h: f64,
}

impl Placed {
    /// A control drawn as big as its target.
    pub fn new(control: Control, cx: f64, cy: f64, half_w: f64, half_h: f64) -> Placed {
        Placed {
            control,
            cx,
            cy,
            half_w,
            half_h,
            draw_w: half_w,
            draw_h: half_h,
        }
    }

    /// The same control drawn at `draw_w` × `draw_h` half extents (at most its target's).
    pub fn drawn_at(self, draw_w: f64, draw_h: f64) -> Placed {
        Placed {
            draw_w: draw_w.min(self.half_w),
            draw_h: draw_h.min(self.half_h),
            ..self
        }
    }

    /// The box the control is drawn in.
    pub fn drawn(&self) -> Rect {
        Rect {
            x: self.cx - self.draw_w,
            y: self.cy - self.draw_h,
            width: self.draw_w * 2.0,
            height: self.draw_h * 2.0,
        }
    }

    /// The button that summons the HUD while neither the HUD nor the pad shows one (the HUD's
    /// rest set to "Only when summoned" and the pad off): a pill at the top middle of `region`,
    /// so a player with touch alone can always reach the HUD. On a screen folded upright (its
    /// fold `band`, window points) it goes to the middle of the wider pane instead, so neither
    /// it nor the forgiveness round it ([`HIT_SLACK`]) lies on the fold.
    pub fn summon(region: Rect, band: Option<(f64, f64)>) -> Placed {
        let half_w = MIN_TARGET * 0.75;
        let mut cx = region.x + region.width / 2.0;
        if let Some(band) = band {
            let room = HIT_SLACK + half_w;
            if cx + room > band.0 && cx - room < band.1 {
                let pane = wider_pane(region, band);
                cx = ((pane.0 + pane.1) / 2.0)
                    .clamp(pane.0 + room, (pane.1 - room).max(pane.0 + room));
            }
        }
        Placed::new(
            Control::Hud,
            cx,
            region.y + PAD_GAP + MIN_TARGET / 2.0,
            half_w,
            MIN_TARGET / 2.0,
        )
        .drawn_at(SMALL_DRAWN, SMALL_DRAWN)
    }

    pub fn bounds(&self) -> Rect {
        Rect {
            x: self.cx - self.half_w,
            y: self.cy - self.half_h,
            width: self.half_w * 2.0,
            height: self.half_h * 2.0,
        }
    }

    /// Whether `(x, y)` lands on the control (a round one by its circle, a pill by its box), with
    /// `slack` points of forgiveness around it.
    pub fn hit(&self, x: f64, y: f64, slack: f64) -> bool {
        let (dx, dy) = (x - self.cx, y - self.cy);
        if self.control.round() {
            dx.hypot(dy) <= self.half_w + slack
        } else {
            dx.abs() <= self.half_w + slack && dy.abs() <= self.half_h + slack
        }
    }
}

/// Where the pad's controls go.
#[derive(Debug, Clone, PartialEq)]
pub struct PadLayout {
    pub region: Rect,
    pub controls: Vec<Placed>,
}

impl PadLayout {
    /// The pad over the whole picture (`region`, inside the safe area), thumbs at the lower
    /// corners: a landscape phone or a tablet. The middle of the picture stays clear for direct
    /// touch.
    pub fn overlay(region: Rect) -> PadLayout {
        PadLayout::overlay_avoiding(region, None, None)
    }

    /// [`PadLayout::overlay`] on a screen folded upright, its fold band `left..right` (window
    /// points): nothing is laid on the band (View, HUD and Menu, which sit at the top middle, go
    /// to either side of it; any other control on it goes to its own side).
    pub fn overlay_beside(region: Rect, band: Option<(f64, f64)>) -> PadLayout {
        PadLayout::overlay_avoiding(region, band, None)
    }

    /// [`PadLayout::overlay_beside`] keeping `clear` free too (the HUD's rest pill, which is drawn
    /// over the pad: [`hud_rest_clear`]). Laid out at the largest size at which every control is
    /// a whole target inside the region, apart from the others, off the band and out of `clear`;
    /// on a region too small for that at any size (smaller than any phone's), the arrangement
    /// with the fewest faults, where [`PadLayout::hit`] still gives every control its own centre.
    pub fn overlay_avoiding(
        region: Rect,
        band: Option<(f64, f64)>,
        clear: Option<Rect>,
    ) -> PadLayout {
        // Round the pill first (the region whole, the controls that meet it moved out of it);
        // failing that, beside it (the strip along its edge taken off the region).
        let mut regions = vec![region];
        if let Some(strip) = clear.and_then(|clear| beside(region, clear)) {
            regions.push(strip);
        }
        let mut best: Option<(usize, PadLayout)> = None;
        for within in regions {
            // Grows with the region (a tablet's pad is bigger) but never below the 44 pt target.
            let mut unit = (within.height.min(within.width * 0.6) / 10.0)
                .clamp(OVERLAY_UNIT_MIN, OVERLAY_UNIT_MAX);
            loop {
                for own_row in [false, true] {
                    for clicks in [Clicks::Beside, Clicks::Along] {
                        let layout = PadLayout {
                            region,
                            ..overlay_at(within, unit, own_row, clicks, band, clear)
                        };
                        let faults = layout.faults(band, clear);
                        if faults == 0 {
                            return layout;
                        }
                        if best.as_ref().is_none_or(|(least, _)| faults < *least) {
                            best = Some((faults, layout));
                        }
                    }
                }
                if unit <= OVERLAY_UNIT_MIN {
                    break;
                }
                unit = (unit - OVERLAY_UNIT_STEP).max(OVERLAY_UNIT_MIN);
            }
        }
        best.map_or_else(
            || PadLayout {
                region,
                ..overlay_at(region, OVERLAY_UNIT_MIN, true, Clicks::Beside, band, clear)
            },
            |(_, layout)| layout,
        )
    }

    /// What is wrong with the layout: each control outside the region, on the fold `band`, or
    /// meeting `clear`, and each two whose targets overlap (none, laid out well).
    pub fn faults(&self, band: Option<(f64, f64)>, clear: Option<Rect>) -> usize {
        let mut faults = 0;
        for placed in &self.controls {
            let b = placed.bounds();
            faults += usize::from(!inside(b, self.region));
            faults += usize::from(band.is_some_and(|band| on_band(b, band, 0.0)));
            faults += usize::from(clear.is_some_and(|clear| meets(b, clear)));
        }
        for (i, a) in self.controls.iter().enumerate() {
            for b in &self.controls[i + 1..] {
                faults += usize::from(!apart(a, b));
            }
        }
        faults
    }

    /// The pad filling a panel of its own (`region`: the split layout's lower half, already clear
    /// of the fold), after a handheld's own face: a top band with the triggers and L3 / R3 in the
    /// corners, View and Menu in the middle and the HUD's gear under them, the bumpers under the
    /// triggers; below it the left stick high on the left with the d-pad lower and inward, the
    /// right stick inward of the right, and the face diamond at the right edge, the d-pad and
    /// the diamond resting on the panel's bottom margin. Drawn sized to the panel (a closed
    /// iPhone Duo's cover screen is the smallest); every target stays 44 pt.
    pub fn panel(region: Rect) -> PadLayout {
        let Rect {
            x,
            y,
            width: w,
            height: h,
        } = region;
        let half = MIN_TARGET / 2.0;
        let margin = (w.min(h) * PANEL_MARGIN_SHARE).clamp(PANEL_MARGIN.0, PANEL_MARGIN.1);
        let left = x + margin;
        let right = x + w - margin;
        let bottom = y + h - margin;
        let mid = x + w / 2.0;
        // The top band: two rows of 44 pt targets.
        let row1 = y + margin + half;
        let row2 = row1 + MIN_TARGET + PANEL_ROW_GAP;
        let body_top = row2 + half + PANEL_BODY_GAP;
        let body_h = bottom - body_top;
        // The body's controls are drawn for the reference panel and scale with this one, never
        // below a 44 pt target.
        let k = (w / PANEL_REF_W)
            .min(body_h / PANEL_REF_BODY_H)
            .clamp(PANEL_SCALE.0, PANEL_SCALE.1);
        let shoulder_w = half + 4.0;
        let small = |control, cx, cy| {
            Placed::new(control, cx, cy, half, half).drawn_at(SMALL_DRAWN, SMALL_DRAWN)
        };
        let shoulder = |control, cx, cy| {
            Placed::new(control, cx, cy, shoulder_w, half)
                .drawn_at(SHOULDER_DRAWN.0, SHOULDER_DRAWN.1)
        };
        let round = |control, cx, cy, r: f64| Placed::new(control, cx, cy, r, r);
        let l3_dx = shoulder_w + 6.0 + half;
        let mut controls = vec![
            shoulder(
                Control::Button(GamepadButton::LeftTrigger),
                left + shoulder_w,
                row1,
            ),
            small(
                Control::Button(GamepadButton::LeftStick),
                left + shoulder_w + l3_dx,
                row1,
            ),
            small(Control::Button(GamepadButton::Back), mid - half - 8.0, row1),
            small(
                Control::Button(GamepadButton::Start),
                mid + half + 8.0,
                row1,
            ),
            small(
                Control::Button(GamepadButton::RightStick),
                right - shoulder_w - l3_dx,
                row1,
            ),
            shoulder(
                Control::Button(GamepadButton::RightTrigger),
                right - shoulder_w,
                row1,
            ),
            shoulder(
                Control::Button(GamepadButton::LeftShoulder),
                left + shoulder_w,
                row2,
            ),
            small(Control::Hud, mid, row2),
            shoulder(
                Control::Button(GamepadButton::RightShoulder),
                right - shoulder_w,
                row2,
            ),
        ];
        // Left: the stick high and out, the d-pad low and in, on the bottom margin.
        let stick_l = (PANEL_LEFT_STICK_R * k).max(half);
        controls.push(round(
            Control::LeftStick,
            (x + w * PANEL_LEFT_STICK_AT.0).max(left + stick_l),
            (body_top + body_h * PANEL_LEFT_STICK_AT.1).max(body_top + stick_l),
            stick_l,
        ));
        let dpad = (PANEL_DPAD_R * k).max(half);
        controls.push(round(
            Control::Dpad,
            x + w * PANEL_DPAD_X,
            (bottom - dpad).max(body_top + dpad),
            dpad,
        ));
        // Right: the bigger stick inward, the face diamond at the edge, A on the bottom margin.
        let stick_r = (PANEL_RIGHT_STICK_R * k).max(half);
        controls.push(round(
            Control::RightStick,
            x + w * PANEL_RIGHT_STICK_AT.0,
            (body_top + body_h * PANEL_RIGHT_STICK_AT.1).max(body_top + stick_r),
            stick_r,
        ));
        let spread = (PANEL_FACE_SPREAD * k).max(PANEL_FACE_SPREAD_MIN);
        let face = (PANEL_FACE_DRAWN * k).clamp(PANEL_FACE_DRAWN_MIN, half);
        let diamond = (
            right - half - spread,
            (bottom - spread - half).max(body_top + spread + half),
        );
        for (button, dx, dy) in [
            (GamepadButton::North, 0.0, -spread),
            (GamepadButton::West, -spread, 0.0),
            (GamepadButton::East, spread, 0.0),
            (GamepadButton::South, 0.0, spread),
        ] {
            controls.push(
                round(
                    Control::Button(button),
                    diamond.0 + dx,
                    diamond.1 + dy,
                    half,
                )
                .drawn_at(face, face),
            );
        }
        PadLayout { region, controls }
    }

    /// The control under `(x, y)`: of the targets it lands on, the one whose centre is nearest
    /// (so a control's centre is always its own); else, with [`HIT_SLACK`] of forgiveness, the
    /// nearest.
    pub fn hit(&self, x: f64, y: f64) -> Option<Placed> {
        let nearest = |slack: f64| {
            self.controls
                .iter()
                .filter(|placed| placed.hit(x, y, slack))
                .min_by(|a, b| {
                    let da = (x - a.cx).hypot(y - a.cy);
                    let db = (x - b.cx).hypot(y - b.cy);
                    da.total_cmp(&db)
                })
        };
        nearest(0.0).or_else(|| nearest(HIT_SLACK)).copied()
    }

    pub fn get(&self, control: Control) -> Option<Placed> {
        self.controls
            .iter()
            .find(|placed| placed.control == control)
            .copied()
    }
}

/// The overlay at `unit` (the size its sticks and margins scale with): View, HUD and Menu in the
/// shoulders' row, or (`own_row`) in a row of their own under it; then moved off the fold `band`
/// and out of `clear`.
fn overlay_at(
    region: Rect,
    unit: f64,
    own_row: bool,
    clicks: Clicks,
    band: Option<(f64, f64)>,
    clear: Option<Rect>,
) -> PadLayout {
    let Rect {
        x,
        y,
        width: w,
        height: h,
    } = region;
    let half = MIN_TARGET / 2.0;
    let stick = unit * 2.0;
    // A face button is a whole 44 pt target however small the region.
    let face = (unit * 0.8).max(half);
    let spread = face * 2.2;
    let margin = unit * 0.6;
    let left = x + margin;
    let right = x + w - margin;
    let bottom = y + h - margin;
    let top = y + margin;
    let mut controls = Vec::new();
    // The targets keep their sizes; the drawn controls are smaller (see `small_look`).
    let pill_w = MIN_TARGET * 0.75;
    let pill = |control, cx, cy| small_look(Placed::new(control, cx, cy, pill_w, half));
    let round = |control, cx, cy, r| small_look(Placed::new(control, cx, cy, r, r));
    // Shoulders along the top corners: triggers outermost.
    let shoulder_y = top + half;
    controls.push(pill(
        Control::Button(GamepadButton::LeftTrigger),
        left + pill_w,
        shoulder_y,
    ));
    controls.push(pill(
        Control::Button(GamepadButton::LeftShoulder),
        left + pill_w * 3.0 + 8.0,
        shoulder_y,
    ));
    controls.push(pill(
        Control::Button(GamepadButton::RightTrigger),
        right - pill_w,
        shoulder_y,
    ));
    controls.push(pill(
        Control::Button(GamepadButton::RightShoulder),
        right - pill_w * 3.0 - 8.0,
        shoulder_y,
    ));
    let small_y = if own_row {
        shoulder_y + MIN_TARGET + 8.0
    } else {
        shoulder_y
    };
    // Below the shoulders' row: the thumbs' upper controls hang from it, the lower ones sit on
    // the bottom edge, inward of them.
    let below = small_y + half + 8.0;
    // Left thumb: the stick above, the d-pad below and inward; L3 inward of the stick.
    let left_stick = (left + stick, below + stick);
    controls.push(round(Control::LeftStick, left_stick.0, left_stick.1, stick));
    controls.push(round(
        Control::Dpad,
        left + stick * 2.2,
        bottom - stick * 0.75,
        stick * 0.75,
    ));
    let l3 = match clicks {
        Clicks::Beside => (left_stick.0 + stick + PAD_GAP + half, left_stick.1),
        Clicks::Along => (left_stick.0, left_stick.1 + stick + PAD_GAP + half),
    };
    controls.push(click(GamepadButton::LeftStick, l3.0, l3.1));
    // Right thumb: the face diamond above, the stick below and inward; R3 inward of the stick.
    let diamond = (right - face * 3.2, below + spread + face);
    for (button, dx, dy) in [
        (GamepadButton::North, 0.0, -spread),
        (GamepadButton::West, -spread, 0.0),
        (GamepadButton::East, spread, 0.0),
        (GamepadButton::South, 0.0, spread),
    ] {
        controls.push(round(
            Control::Button(button),
            diamond.0 + dx,
            diamond.1 + dy,
            face,
        ));
    }
    let right_stick = (right - stick * 2.2, bottom - stick * 0.75, stick * 0.75);
    controls.push(round(
        Control::RightStick,
        right_stick.0,
        right_stick.1,
        right_stick.2,
    ));
    let r3 = match clicks {
        Clicks::Beside => (
            right_stick.0 - right_stick.2 - PAD_GAP - half,
            right_stick.1,
        ),
        Clicks::Along => (
            right_stick.0,
            right_stick.1 - right_stick.2 - PAD_GAP - half,
        ),
    };
    controls.push(click(GamepadButton::RightStick, r3.0, r3.1));
    // View, HUD, Menu along the top middle, between the shoulders: the bottom middle is where
    // the thumbs' controls reach in (and where the HUD rests).
    let mid = x + w / 2.0;
    controls.push(pill(
        Control::Button(GamepadButton::Back),
        mid - pill_w * 2.4,
        small_y,
    ));
    controls.push(pill(Control::Hud, mid, small_y));
    controls.push(pill(
        Control::Button(GamepadButton::Start),
        mid + pill_w * 2.4,
        small_y,
    ));
    if let Some(band) = band {
        off_band(&mut controls, band, pill_w);
    }
    if let Some(clear) = clear {
        out_of(&mut controls, region, band, clear);
    }
    PadLayout { region, controls }
}

/// Where the overlay's L3 and R3 go: inward of their sticks, or along the thumb's reach (L3
/// under the left stick, R3 over the right one) where inward is taken.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Clicks {
    Beside,
    Along,
}

/// `region` less the strip along the edge `clear` lies nearest, up to `clear`'s far side, when
/// anything is left.
fn beside(region: Rect, clear: Rect) -> Option<Rect> {
    let (right, bottom) = (region.x + region.width, region.y + region.height);
    let gaps = [
        clear.y - region.y,
        bottom - (clear.y + clear.height),
        clear.x - region.x,
        right - (clear.x + clear.width),
    ];
    let nearest = (0..4).min_by(|a, b| gaps[*a].total_cmp(&gaps[*b]))?;
    let strip = match nearest {
        0 => Rect {
            y: clear.y + clear.height,
            height: bottom - (clear.y + clear.height),
            ..region
        },
        1 => Rect {
            height: clear.y - region.y,
            ..region
        },
        2 => Rect {
            x: clear.x + clear.width,
            width: right - (clear.x + clear.width),
            ..region
        },
        _ => Rect {
            width: clear.x - region.x,
            ..region
        },
    };
    (strip.width > 0.0 && strip.height > 0.0).then_some(strip)
}

/// L3 or R3 in the overlay: a small round button with a whole 44 pt target.
fn click(button: GamepadButton, cx: f64, cy: f64) -> Placed {
    let half = MIN_TARGET / 2.0;
    Placed::new(Control::Button(button), cx, cy, half, half).drawn_at(SMALL_DRAWN, SMALL_DRAWN)
}

/// The controls that move together (a stick with its click, the face diamond, a side's trigger
/// and bumper); every other control moves alone.
fn group(control: Control) -> u8 {
    use GamepadButton::*;
    match control {
        Control::LeftStick | Control::Button(LeftStick) => 1,
        Control::RightStick | Control::Button(RightStick) => 2,
        Control::Button(North | South | East | West) => 3,
        Control::Dpad => 4,
        Control::Hud => 5,
        Control::Button(Back) => 6,
        Control::Button(Start) => 7,
        Control::Button(LeftTrigger | LeftShoulder) => 8,
        Control::Button(RightTrigger | RightShoulder) => 9,
        Control::Button(_) => 10,
    }
}

/// How many groups there are (`group`'s keys run from 1).
const GROUPS: u8 = 10;

/// The box round a group's targets.
fn group_bounds(controls: &[Placed], key: u8) -> Option<Rect> {
    controls
        .iter()
        .filter(|placed| group(placed.control) == key)
        .map(Placed::bounds)
        .reduce(union)
}

fn shift_group(controls: &mut [Placed], key: u8, dx: f64, dy: f64) {
    for placed in controls.iter_mut().filter(|p| group(p.control) == key) {
        placed.cx += dx;
        placed.cy += dy;
    }
}

/// Moves everything off the fold `band`: View and the HUD to its leading side and Menu to its
/// trailing one; any other group on it to the side its middle is on.
fn off_band(controls: &mut [Placed], (band_left, band_right): (f64, f64), pill_w: f64) {
    if !controls
        .iter()
        .any(|placed| on_band(placed.bounds(), (band_left, band_right), PAD_GAP))
    {
        return;
    }
    for placed in controls.iter_mut() {
        placed.cx = match placed.control {
            Control::Hud => band_left - PAD_GAP - pill_w,
            Control::Button(GamepadButton::Back) => band_left - PAD_GAP - pill_w * 3.0 - 8.0,
            Control::Button(GamepadButton::Start) => band_right + PAD_GAP + pill_w,
            _ => continue,
        };
    }
    let middle = (band_left + band_right) / 2.0;
    for key in 1..=GROUPS {
        let Some(b) = group_bounds(controls, key) else {
            continue;
        };
        if !on_band(b, (band_left, band_right), PAD_GAP) {
            continue;
        }
        let dx = if b.x + b.width / 2.0 < middle {
            band_left - PAD_GAP - (b.x + b.width)
        } else {
            band_right + PAD_GAP - b.x
        };
        shift_group(controls, key, dx, 0.0);
    }
}

/// Moves each group that meets `clear` out of it by the shortest of the four straight moves that
/// leaves it inside `region`, off `band` and apart from every other control (else the shortest
/// that keeps it inside the region).
fn out_of(controls: &mut [Placed], region: Rect, band: Option<(f64, f64)>, clear: Rect) {
    for key in 1..=GROUPS {
        let Some(b) = group_bounds(controls, key) else {
            continue;
        };
        if !meets(b, clear) {
            continue;
        }
        let mut moves = [
            (0.0, clear.y - (b.y + b.height)),
            (0.0, clear.y + clear.height - b.y),
            (clear.x - (b.x + b.width), 0.0),
            (clear.x + clear.width - b.x, 0.0),
        ];
        moves.sort_by(|a, b| (a.0.abs() + a.1.abs()).total_cmp(&(b.0.abs() + b.1.abs())));
        let fits = |dx: f64, dy: f64, strict: bool| {
            let moved = Rect {
                x: b.x + dx,
                y: b.y + dy,
                ..b
            };
            if !inside(moved, region) {
                return false;
            }
            if !strict {
                return true;
            }
            if band.is_some_and(|band| on_band(moved, band, 0.0)) {
                return false;
            }
            controls
                .iter()
                .filter(|p| group(p.control) == key)
                .all(|member| {
                    let shifted = Placed {
                        cx: member.cx + dx,
                        cy: member.cy + dy,
                        ..*member
                    };
                    controls
                        .iter()
                        .filter(|other| group(other.control) != key)
                        .all(|other| apart(&shifted, other))
                })
        };
        let chosen = moves
            .iter()
            .find(|(dx, dy)| fits(*dx, *dy, true))
            .or_else(|| moves.iter().find(|(dx, dy)| fits(*dx, *dy, false)));
        if let Some(&(dx, dy)) = chosen {
            shift_group(controls, key, dx, dy);
        }
    }
}

/// Whether two controls' targets are apart: their boxes, or (both round) their circles.
fn apart(a: &Placed, b: &Placed) -> bool {
    let (ab, bb) = (a.bounds(), b.bounds());
    let boxes = ab.x + ab.width <= bb.x
        || bb.x + bb.width <= ab.x
        || ab.y + ab.height <= bb.y
        || bb.y + bb.height <= ab.y;
    boxes
        || (a.control.round()
            && b.control.round()
            && (a.cx - b.cx).hypot(a.cy - b.cy) >= a.half_w + b.half_w)
}

fn inside(b: Rect, region: Rect) -> bool {
    b.x >= region.x - 0.5
        && b.y >= region.y - 0.5
        && b.x + b.width <= region.x + region.width + 0.5
        && b.y + b.height <= region.y + region.height + 0.5
}

/// Whether `b` (widened by `room` each side) lies on the band `left..right`.
fn on_band(b: Rect, (left, right): (f64, f64), room: f64) -> bool {
    b.x - room < right && b.x + b.width + room > left
}

/// Whether two boxes overlap (touching edges do not).
pub fn meets(a: Rect, b: Rect) -> bool {
    a.x < b.x + b.width && b.x < a.x + a.width && a.y < b.y + b.height && b.y < a.y + a.height
}

/// The box round two boxes.
pub(super) fn union(a: Rect, b: Rect) -> Rect {
    let (x, y) = (a.x.min(b.x), a.y.min(b.y));
    Rect {
        x,
        y,
        width: (a.x + a.width).max(b.x + b.width) - x,
        height: (a.y + a.height).max(b.y + b.height) - y,
    }
}

/// The wider of the two panes a fold `band` running top to bottom (window points) leaves of
/// `region`, as `left..right`: the leading one when they are as wide.
pub fn wider_pane(region: Rect, (band_left, band_right): (f64, f64)) -> (f64, f64) {
    let (lead, trail) = (
        (region.x, band_left.min(region.x + region.width)),
        (band_right.max(region.x), region.x + region.width),
    );
    if lead.1 - lead.0 >= trail.1 - trail.0 {
        lead
    } else {
        trail
    }
}

/// The pane a HUD on a top or bottom `dock` keeps to in the session `area` (window points) on a
/// screen folded upright (its fold `band`), as `left..right`: the wider one, as
/// [`Placed::summon`] chooses, so the pill and its End-session button never straddle the fold.
/// `None` on a side dock, with no fold, or with the fold outside the area.
pub fn hud_pane(area: Rect, dock: Dock, band: Option<(f64, f64)>) -> Option<(f64, f64)> {
    let band = band.filter(|(left, right)| *right > area.x && *left < area.x + area.width)?;
    dock.horizontal().then(|| wider_pane(area, band))
}

/// What the overlay keeps clear for the HUD resting on `dock` in the session `area` (window
/// points), with [`PAD_GAP`] round it: [`hud_rest_clear_at`] at scale 1 with no fold.
pub fn hud_rest_clear(area: Rect, dock: Dock, seen: Option<Rect>) -> Rect {
    hud_rest_clear_at(area, dock, seen, None, 1.0)
}

/// What the overlay keeps clear for the HUD resting on `dock` in the session `area` (window
/// points), with [`PAD_GAP`] round it: the rest pill as `hud_view` draws it at the layout `scale`
/// (window points per token point), centred on its edge (in `pane`, `left..right`, on a screen
/// folded upright: [`hud_pane`]) `hud-edge-inset` off it, one bar deep and [`HUD_REST_LEN`] long;
/// grown to cover `seen`, the pill as last laid out, when that is known. The pill is drawn over
/// the pad and takes the touches on it (its End-session button among them), so no control may
/// lie under it.
pub fn hud_rest_clear_at(
    area: Rect,
    dock: Dock,
    seen: Option<Rect>,
    pane: Option<(f64, f64)>,
    scale: f64,
) -> Rect {
    let scale = if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    };
    let inset = f64::from(tokens::HUD_EDGE_INSET) * scale;
    let depth = f64::from(if dock.horizontal() {
        tokens::HUD_BAR_H
    } else {
        tokens::HUD_SIDE_W
    }) * scale;
    let (left, width) = match pane.filter(|_| dock.horizontal()) {
        Some((left, right)) => (left, (right - left).max(0.0)),
        None => (area.x, area.width),
    };
    let across = (HUD_REST_LEN * scale).min(width);
    let down = (HUD_REST_LEN * scale).min(area.height);
    let estimate = match dock {
        Dock::Bottom | Dock::Top => Rect {
            x: left + (width - across) / 2.0,
            y: if dock == Dock::Top {
                area.y + inset
            } else {
                area.y + area.height - inset - depth
            },
            width: across,
            height: depth,
        },
        Dock::Left | Dock::Right => Rect {
            x: if dock == Dock::Left {
                area.x + inset
            } else {
                area.x + area.width - inset - depth
            },
            y: area.y + (area.height - down) / 2.0,
            width: depth,
            height: down,
        },
    };
    let pill = seen.map_or(estimate, |seen| union(estimate, seen));
    Rect {
        x: pill.x - PAD_GAP,
        y: pill.y - PAD_GAP,
        width: pill.width + PAD_GAP * 2.0,
        height: pill.height + PAD_GAP * 2.0,
    }
}

/// The overlay's drawn look: the shoulders as slim pills, View, Menu and the HUD as small round
/// buttons, the face buttons a little inside their targets; the sticks and the d-pad as big as
/// theirs.
fn small_look(placed: Placed) -> Placed {
    match placed.control {
        Control::Button(
            GamepadButton::LeftShoulder
            | GamepadButton::RightShoulder
            | GamepadButton::LeftTrigger
            | GamepadButton::RightTrigger,
        ) => placed.drawn_at(SHOULDER_DRAWN.0 * 1.2, SHOULDER_DRAWN.1 * 1.15),
        Control::Hud | Control::Button(GamepadButton::Back | GamepadButton::Start) => {
            placed.drawn_at(SMALL_DRAWN + 2.0, SMALL_DRAWN + 2.0)
        }
        Control::Button(_) => placed.drawn_at(placed.half_w * 0.8, placed.half_h * 0.8),
        _ => placed,
    }
}

/// A contact on the pad: the control it holds (or waits on), and where its finger is.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Grab {
    pointer: u64,
    placed: Placed,
    /// Where the finger is now.
    x: f64,
    y: f64,
    /// It holds `placed`. Not while another finger holds the same control (it waits, and takes
    /// it over when that finger lifts), nor while a button's finger is off every button.
    active: bool,
}

/// What a touch on the pad did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PadTouch {
    /// It landed on no control: the picture's (direct touch) to handle.
    Missed,
    /// The pad's state changed: send the new snapshot.
    Changed,
    /// The HUD button was pressed.
    Hud,
    /// Nothing to send.
    Same,
}

/// The pad's contacts and the state they make.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TouchPad {
    grabs: Vec<Grab>,
}

impl TouchPad {
    /// Whether a finger other than `pointer` holds `control`.
    fn held_by_other(&self, control: Control, pointer: u64) -> bool {
        self.grabs
            .iter()
            .any(|grab| grab.active && grab.pointer != pointer && grab.placed.control == control)
    }

    /// A finger went down at `(x, y)`. On a control another finger holds, it waits: tracked, so
    /// it is the pad's until it lifts, and it takes the control over when that finger lifts.
    pub fn down(&mut self, layout: &PadLayout, pointer: u64, x: f64, y: f64) -> PadTouch {
        let Some(placed) = layout.hit(x, y) else {
            return PadTouch::Missed;
        };
        let before = self.state();
        self.grabs.retain(|grab| grab.pointer != pointer);
        if placed.control == Control::Hud {
            return self.changed_since(before, PadTouch::Hud);
        }
        let active = !self.held_by_other(placed.control, pointer);
        self.grabs.push(Grab {
            pointer,
            placed,
            x,
            y,
            active,
        });
        self.changed_since(before, PadTouch::Same)
    }

    /// A finger moved: a stick or the d-pad follows it (wherever it goes); a button's finger
    /// slides among the buttons, as on a handheld's face: off them it lets go, onto another it
    /// presses that one.
    pub fn moved(&mut self, layout: &PadLayout, pointer: u64, x: f64, y: f64) -> PadTouch {
        let before = self.state();
        let Some(index) = self.grabs.iter().position(|grab| grab.pointer == pointer) else {
            return PadTouch::Missed;
        };
        let grab = self.grabs[index];
        let mut moved = Grab { x, y, ..grab };
        if let Control::Button(_) = grab.placed.control {
            match layout
                .hit(x, y)
                .filter(|placed| matches!(placed.control, Control::Button(_)))
            {
                Some(placed) => {
                    moved.placed = placed;
                    moved.active = !self.held_by_other(placed.control, pointer);
                }
                None => moved.active = false,
            }
        }
        self.grabs[index] = moved;
        if grab.active && (!moved.active || moved.placed.control != grab.placed.control) {
            self.hand_over(grab.placed.control);
        }
        self.changed_since(before, PadTouch::Same)
    }

    /// A finger lifted (or the platform cancelled it). What it held passes to a finger waiting
    /// on it, if one is still on it (as it does when a button's finger slides off, [`Self::moved`]).
    pub fn up(&mut self, pointer: u64) -> PadTouch {
        let before = self.state();
        let Some(index) = self.grabs.iter().position(|grab| grab.pointer == pointer) else {
            return PadTouch::Missed;
        };
        let gone = self.grabs.remove(index);
        if gone.active {
            self.hand_over(gone.placed.control);
        }
        self.changed_since(before, PadTouch::Same)
    }

    /// The finger that held `control` let go of it (lifted, or slid off it): it passes to a
    /// finger waiting on it, if one is still on it.
    fn hand_over(&mut self, control: Control) {
        if self
            .grabs
            .iter()
            .any(|grab| grab.active && grab.placed.control == control)
        {
            return;
        }
        if let Some(next) = self.grabs.iter_mut().find(|grab| {
            !grab.active
                && grab.placed.control == control
                && grab.placed.hit(grab.x, grab.y, HIT_SLACK)
        }) {
            next.active = true;
        }
    }

    /// What a change is judged by: the controller's state and the controls drawn held.
    fn state(&self) -> (GamepadSnapshot, Vec<Control>) {
        (self.snapshot(), self.held())
    }

    fn changed_since(&self, before: (GamepadSnapshot, Vec<Control>), same: PadTouch) -> PadTouch {
        if same == PadTouch::Same && self.state() != before {
            PadTouch::Changed
        } else {
            same
        }
    }

    /// Whether `pointer` is one of the pad's contacts.
    pub fn holds(&self, pointer: u64) -> bool {
        self.grabs.iter().any(|grab| grab.pointer == pointer)
    }

    /// Let go of everything (the pad hid, the session ended).
    pub fn clear(&mut self) -> bool {
        let had = !self.grabs.is_empty();
        self.grabs.clear();
        had
    }

    fn active(&self) -> impl Iterator<Item = &Grab> {
        self.grabs.iter().filter(|grab| grab.active)
    }

    /// The controls held now, for drawing.
    pub fn held(&self) -> Vec<Control> {
        self.active().map(|grab| grab.placed.control).collect()
    }

    /// A stick's deflection, `-1..=1` each way, y up-positive; `(0, 0)` at rest.
    pub fn stick(&self, control: Control) -> (f64, f64) {
        self.active()
            .find(|grab| grab.placed.control == control)
            .map_or((0.0, 0.0), deflection)
    }

    /// The d-pad's directions held now (none, one, or a diagonal's two), for drawing.
    pub fn dpad(&self) -> Vec<GamepadButton> {
        self.active()
            .find(|grab| grab.placed.control == Control::Dpad)
            .map_or_else(Vec::new, |grab| {
                let (dx, dy) = (grab.x - grab.placed.cx, grab.y - grab.placed.cy);
                dpad_buttons(dx, dy, grab.placed.half_w * 0.25)
            })
    }

    /// The state the pad's contacts make, as a controller.
    pub fn snapshot(&self) -> GamepadSnapshot {
        let mut pad = GamepadSnapshot::new(TOUCH_PAD_ID);
        for grab in self.active() {
            match grab.placed.control {
                Control::LeftStick => (pad.left_x, pad.left_y) = deflection(grab),
                Control::RightStick => (pad.right_x, pad.right_y) = deflection(grab),
                Control::Dpad => {
                    let (dx, dy) = (grab.x - grab.placed.cx, grab.y - grab.placed.cy);
                    for button in dpad_buttons(dx, dy, grab.placed.half_w * 0.25) {
                        pad.set(button, 1.0);
                    }
                }
                Control::Button(button) => pad.set(button, 1.0),
                Control::Hud => {}
            }
        }
        pad
    }
}

/// A stick's deflection: the finger's offset from the stick's centre over its radius, clamped to
/// the unit circle, nothing inside the [`STICK_DEAD_ZONE`] and the rest rescaled to reach 1, y
/// up-positive (GameController's sense, `GamepadSnapshot`).
fn deflection(grab: &Grab) -> (f64, f64) {
    let radius = grab.placed.half_w.max(1.0);
    let (dx, dy) = (
        (grab.x - grab.placed.cx) / radius,
        (grab.placed.cy - grab.y) / radius,
    );
    let length = dx.hypot(dy);
    if length <= STICK_DEAD_ZONE {
        return (0.0, 0.0);
    }
    let scale = (length.min(1.0) - STICK_DEAD_ZONE) / (1.0 - STICK_DEAD_ZONE) / length;
    (dx * scale + 0.0, dy * scale + 0.0)
}

/// The d-pad's directions for a finger `(dx, dy)` from its centre (screen sense, y down): eight
/// sectors, so a diagonal holds two; nothing inside the `dead` radius.
pub fn dpad_buttons(dx: f64, dy: f64, dead: f64) -> Vec<GamepadButton> {
    if dx.hypot(dy) < dead {
        return Vec::new();
    }
    // 0 is right, counter-clockwise in screen terms (up is +90°).
    let angle = (-dy).atan2(dx).to_degrees().rem_euclid(360.0);
    let sector = ((angle + 22.5) / 45.0).floor() as u32 % 8;
    use GamepadButton::{DpadDown, DpadLeft, DpadRight, DpadUp};
    match sector {
        0 => vec![DpadRight],
        1 => vec![DpadUp, DpadRight],
        2 => vec![DpadUp],
        3 => vec![DpadUp, DpadLeft],
        4 => vec![DpadLeft],
        5 => vec![DpadDown, DpadLeft],
        6 => vec![DpadDown],
        _ => vec![DpadDown, DpadRight],
    }
}

/// One finger on the picture.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Contact {
    pointer: u64,
    last: (f64, f64),
    travel: f64,
}

/// Direct touch on the picture as a trackpad: contacts in, core's raw pointer events out
/// (`RawInput` in macOS's units, which is what core's router reads: points of relative motion,
/// button numbers 0 left and 1 right, precise scroll deltas).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TouchMouse {
    contacts: Vec<Contact>,
    /// When the gesture's first finger went down.
    began: Option<Instant>,
    /// The most fingers down at once in this gesture.
    most: usize,
    /// The gesture moved past the tap slop.
    moved: bool,
}

fn button(button: i64, pressed: bool) -> RawInput {
    RawInput::Button {
        platform: InputPlatform::Macos,
        button,
        pressed,
    }
}

impl TouchMouse {
    pub fn down(&mut self, pointer: u64, x: f64, y: f64, now: Instant) -> Vec<RawInput> {
        if self.contacts.is_empty() {
            self.began = Some(now);
            self.most = 0;
            self.moved = false;
        }
        self.contacts.retain(|contact| contact.pointer != pointer);
        self.contacts.push(Contact {
            pointer,
            last: (x, y),
            travel: 0.0,
        });
        self.most = self.most.max(self.contacts.len());
        Vec::new()
    }

    pub fn moved(&mut self, pointer: u64, x: f64, y: f64) -> Vec<RawInput> {
        let count = self.contacts.len();
        let Some(contact) = self
            .contacts
            .iter_mut()
            .find(|contact| contact.pointer == pointer)
        else {
            return Vec::new();
        };
        let (dx, dy) = (x - contact.last.0, y - contact.last.1);
        contact.last = (x, y);
        contact.travel += dx.hypot(dy);
        if contact.travel > TAP_SLOP {
            self.moved = true;
        }
        if !self.moved || (dx == 0.0 && dy == 0.0) {
            return Vec::new();
        }
        // A gesture that had two fingers down scrolls until both lift: the finger left after the
        // other lifted moves nothing (it never turns into pointer motion).
        match (self.most >= 2, count) {
            (false, 1) => vec![RawInput::PointerDelta {
                dx: dx * TRACKPAD_GAIN,
                dy: dy * TRACKPAD_GAIN,
            }],
            // Two fingers scroll; each reports its own motion, so each moves half of it.
            (true, 2) => vec![RawInput::Scroll {
                platform: InputPlatform::Macos,
                dx: dx * SCROLL_GAIN / 2.0,
                dy: dy * SCROLL_GAIN / 2.0,
                precise: true,
            }],
            _ => Vec::new(),
        }
    }

    /// A finger lifted: when it was the last, a gesture that stayed put and was short is a click
    /// (one finger: left; two: right).
    pub fn up(&mut self, pointer: u64, now: Instant) -> Vec<RawInput> {
        let before = self.contacts.len();
        self.contacts.retain(|contact| contact.pointer != pointer);
        if before == self.contacts.len() || !self.contacts.is_empty() {
            return Vec::new();
        }
        let quick = self
            .began
            .take()
            .is_some_and(|began| now.saturating_duration_since(began) <= TAP_MAX);
        if self.moved || !quick {
            return Vec::new();
        }
        let number = match self.most {
            1 => 0,
            2 => 1,
            _ => return Vec::new(),
        };
        vec![button(number, true), button(number, false)]
    }

    /// The platform cancelled a contact: forget it, click nothing.
    pub fn cancel(&mut self, pointer: u64) {
        self.contacts.retain(|contact| contact.pointer != pointer);
        if self.contacts.is_empty() {
            self.began = None;
        }
        self.moved = true;
    }

    pub fn holds(&self, pointer: u64) -> bool {
        self.contacts
            .iter()
            .any(|contact| contact.pointer == pointer)
    }
}

/// A touch phase, as the view reports it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Down,
    Move,
    Up,
    Cancel,
}

/// What the session screen draws for touch.
#[derive(Debug, Clone, PartialEq)]
pub struct TouchView {
    /// The session area everything here is laid out in (window points).
    pub area: Rect,
    /// The HUD is summoned: the pad steps aside and the HUD offers the touch toggles.
    pub summoned: bool,
    /// The on-screen pad shows (the HUD aside): what the Controls toggle reads.
    pub pad_on: bool,
    /// The pad, when it shows: where its controls are and which are held.
    pub pad: Option<PadView>,
    /// The split layout, when the screen is split.
    pub split: Option<SessionSplit>,
    /// The person's settings (the HUD's toggles read them).
    pub prefs: TouchPrefs,
    /// Whether the split toggle means anything here (a phone held upright, not half folded).
    pub can_split: bool,
    /// The HUD's dock: the touch toggles keep away from it.
    pub dock: Dock,
    /// The HUD button drawn on its own while neither the HUD nor the pad offers one.
    pub summon: Option<Placed>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PadView {
    pub layout: PadLayout,
    pub held: Vec<Control>,
    pub left: (f64, f64),
    pub right: (f64, f64),
    /// The d-pad's directions held.
    pub dpad: Vec<GamepadButton>,
    /// Drawn in a panel of its own (split) rather than over the picture.
    pub panel: bool,
}

/// What a contact did, for the view.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TouchOutcome {
    /// The contact is touch input's (the view captures it, and nothing else sees it).
    pub claimed: bool,
    /// Draw again (a control's look changed, the HUD was asked for).
    pub redraw: bool,
}

#[cfg(test)]
#[path = "touch_tests.rs"]
mod tests;
