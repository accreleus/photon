//! Turning GDK events into the core's `InputEvent`, and getting them to the policy's input sink.
//!
//! This module is a translator and nothing else. It decides no policy: it does not know whether
//! a stream is live (the sink drops input outside playback), it does not track what is held
//! (policy does, so it can release everything on focus loss), and it never talks to the network.
//!
//! ## Keyboard: hardware keycodes, not keyvals
//!
//! `input.md` requires **Linux evdev keycodes**. GDK reports a hardware keycode, and on both the
//! Wayland and X11 backends that number is `evdev keycode + 8` — the X11 protocol reserves
//! keycodes 0–7, and the Wayland backend keeps the same numbering so the XKB keymaps are shared.
//! So the conversion is a subtraction, and it is deliberately *not* derived from the keyval:
//! a keyval is the character the layout produced, so synthesizing from it would send `Z` when a
//! player on AZERTY presses the key evdev calls `W`, and would lose every key that produces no
//! character at all.

use std::sync::{Arc, PoisonError, RwLock};

use quasar_client_core::input::{InputEvent, BTN_EXTRA, BTN_LEFT, BTN_MIDDLE, BTN_RIGHT, BTN_SIDE};
use quasar_client_core::input_capture::{CaptureEvent, CaptureOutcome, CaptureState};
use quasar_client_core::player::InputSink;

/// The offset GDK adds to every evdev keycode. See the module docs.
const GDK_KEYCODE_OFFSET: u32 = 8;

/// The highest evdev key code (`KEY_MAX`). Anything above it is not a key this protocol can
/// carry, so it is dropped rather than sent as a number the host would have to guess about.
const EVDEV_KEY_MAX: u32 = 0x2ff;

/// CSS pixels per wheel detent.
///
/// `input.md`'s scroll unit is the browser's pixel-mode `WheelEvent` delta, where 120 ≈ one
/// detent — the host writes it to `REL_WHEEL_HI_RES` verbatim and divides by 120 for the coarse
/// `REL_WHEEL`. GTK's scroll deltas are already expressed in detents (±1.0 per wheel notch,
/// fractional for a touchpad), so one multiplication puts a notch exactly on one host detent and
/// keeps a touchpad's sub-detent motion intact.
const SCROLL_UNITS_PER_DETENT: f64 = 120.0;

/// Convert a GDK hardware keycode to its evdev code.
///
/// `None` for the reserved 0–7 range and for anything past `KEY_MAX`: a code this protocol
/// cannot express is dropped, never approximated.
pub fn evdev_from_gdk_keycode(hardware_keycode: u32) -> Option<u32> {
    let code = hardware_keycode.checked_sub(GDK_KEYCODE_OFFSET)?;
    (code > 0 && code <= EVDEV_KEY_MAX).then_some(code)
}

/// Convert a GTK gesture button number to its Linux `BTN_*` code.
///
/// GTK numbers buttons 1 = left, 2 = middle, 3 = right, then 8 and 9 for the thumb buttons every
/// browser treats as back/forward. A button with no evdev equivalent is dropped rather than
/// given a fabricated code.
pub fn button_from_gtk(button: u32) -> Option<u32> {
    match button {
        1 => Some(BTN_LEFT),
        2 => Some(BTN_MIDDLE),
        3 => Some(BTN_RIGHT),
        8 => Some(BTN_SIDE),
        9 => Some(BTN_EXTRA),
        _ => None,
    }
}

/// A GTK scroll delta as the wire's high-resolution units. Deliberately not rounded: sub-detent
/// motion is the entire reason the unit is high-resolution, and the host owns the
/// accumulate-and-quantize step.
pub fn scroll_units_from_gtk(delta: f64) -> f64 {
    delta * SCROLL_UNITS_PER_DETENT
}

/// Normalized absolute pointer position over the video rectangle.
///
/// `input.md`'s `ma` message is `0.0..1.0` across the streamed surface. Positions outside the
/// rectangle are clamped rather than dropped, so a drag that leaves the picture still ends at
/// the edge the player aimed at instead of freezing wherever the last inside-sample happened to
/// be.
pub fn absolute_motion(x: f64, y: f64, width: f64, height: f64) -> Option<InputEvent> {
    if width <= 0.0 || height <= 0.0 {
        return None;
    }
    Some(InputEvent::MouseMoveAbsolute {
        x: (x / width).clamp(0.0, 1.0),
        y: (y / height).clamp(0.0, 1.0),
    })
}

/// The video rectangle inside a `ContentFit::Contain` stage: `(x, y, width, height)`.
///
/// `Contain` scales the frame to fit without cropping, so unless the stage happens to match the
/// stream's aspect ratio there are bars on two sides. `aspect` is width/height of the *stream*.
/// `None` when either the stage or the aspect ratio is degenerate.
pub fn contained_rect(
    stage_width: f64,
    stage_height: f64,
    aspect: f64,
) -> Option<(f64, f64, f64, f64)> {
    if stage_width <= 0.0 || stage_height <= 0.0 || !aspect.is_finite() || aspect <= 0.0 {
        return None;
    }
    let stage_aspect = stage_width / stage_height;
    if stage_aspect > aspect {
        // Stage is wider than the stream: bars on the left and right.
        let width = stage_height * aspect;
        Some(((stage_width - width) / 2.0, 0.0, width, stage_height))
    } else {
        // Stage is taller: bars top and bottom.
        let height = stage_width / aspect;
        Some((0.0, (stage_height - height) / 2.0, stage_width, height))
    }
}

/// Normalized position over the *video*, not over the widget that letterboxes it.
///
/// `input.md`'s `ma` message is `0.0..1.0` across the streamed surface, and the streamed surface is
/// the video rectangle. Dividing by the widget's own size instead — which is what this did before —
/// puts the pointer in the wrong place on every session whose stream aspect differs from the
/// window's, which is most of them once the window is resized at all: a 16:9 stream in a 4:3 window
/// reports the cursor up to 12% of the height away from where the player is pointing, and clicks
/// land somewhere else entirely.
///
/// A position inside a letterbox bar is clamped to the edge of the video rather than dropped, for
/// the same reason a position outside the widget is: a drag that leaves the picture should end at
/// the edge the player aimed at, not freeze at the last inside-sample.
pub fn absolute_motion_contained(
    x: f64,
    y: f64,
    stage_width: f64,
    stage_height: f64,
    aspect: Option<f64>,
) -> Option<InputEvent> {
    let Some(aspect) = aspect else {
        // No stream yet, or a paintable with no intrinsic size. The widget *is* the video as far as
        // anything here can tell.
        return absolute_motion(x, y, stage_width, stage_height);
    };
    let (left, top, width, height) = contained_rect(stage_width, stage_height, aspect)?;
    absolute_motion(x - left, y - top, width, height)
}

/// The policy's input sink, shared by every producer and swapped when the player is replaced.
///
/// The sink itself is not clonable and is bound to one `Player`, but its consumers — the GTK
/// event controllers on the session page and the gamepad thread — are set up once and outlive
/// any single server connection. Parking it here means a server switch re-points every producer
/// at the new player atomically, instead of leaving a controller holding a sink into a player
/// that has been torn down.
///
/// The lock is taken for the length of one `send`, never across anything that blocks; the sink's
/// whole purpose is that it does not wait on the policy lock.
#[derive(Clone, Default)]
pub struct SharedInput {
    sink: Arc<RwLock<Option<InputSink>>>,
}

impl SharedInput {
    pub fn new() -> Self {
        SharedInput::default()
    }

    /// Point every producer at a new player's sink, or at nothing.
    pub fn set(&self, sink: Option<InputSink>) {
        *self.sink.write().unwrap_or_else(PoisonError::into_inner) = sink;
    }

    /// Report one capture event to the policy (P06-040) and return its decision, or `None` when
    /// there is no player. On any release the policy sends a key-up for every held key and a
    /// zeroed pad state for each pad itself; this shell only renders the result.
    pub fn capture(&self, event: CaptureEvent) -> Option<CaptureOutcome> {
        let guard = self.sink.read().unwrap_or_else(PoisonError::into_inner);
        guard.as_ref().map(|sink| sink.capture(event))
    }

    /// The policy's current capture state; released when there is no player.
    pub fn capture_state(&self) -> CaptureState {
        let guard = self.sink.read().unwrap_or_else(PoisonError::into_inner);
        guard
            .as_ref()
            .map_or(CaptureState::Released, |sink| sink.capture_state())
    }

    /// Send one event. Silently does nothing when there is no player, and the sink itself drops
    /// input that arrives outside playback — a mouse move before the stream is up is normal, not
    /// an error.
    pub fn send(&self, event: &InputEvent) {
        let guard = self.sink.read().unwrap_or_else(PoisonError::into_inner);
        if let Some(sink) = guard.as_ref() {
            if let Err(failure) = sink.send(event) {
                // One failed sample is not worth a user-visible problem — the policy raises one
                // when the transport is actually gone — but silence would hide a broken input
                // channel entirely.
                eprintln!("photon: input send failed: {}", failure.0);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn xy(event: Option<InputEvent>) -> (f64, f64) {
        match event {
            Some(InputEvent::MouseMoveAbsolute { x, y }) => (x, y),
            other => panic!("expected an absolute move, got {other:?}"),
        }
    }

    #[test]
    fn a_stage_matching_the_stream_has_no_bars() {
        let (left, top, width, height) =
            contained_rect(1920.0, 1080.0, 16.0 / 9.0).expect("a rect");
        assert!((left - 0.0).abs() < 1e-6 && (top - 0.0).abs() < 1e-6);
        assert!((width - 1920.0).abs() < 1e-6 && (height - 1080.0).abs() < 1e-6);
    }

    #[test]
    fn a_wider_stage_puts_the_bars_left_and_right() {
        // 16:9 stream in a 2:1 window.
        let (left, top, width, height) =
            contained_rect(2000.0, 1000.0, 16.0 / 9.0).expect("a rect");
        assert!(
            (height - 1000.0).abs() < 1e-6,
            "the video should fill the height"
        );
        assert!(
            (width - 1777.777).abs() < 0.01,
            "width follows the aspect: {width}"
        );
        assert!((left - 111.111).abs() < 0.01, "bars are centred: {left}");
        assert!((top - 0.0).abs() < 1e-6);
    }

    #[test]
    fn a_taller_stage_puts_the_bars_top_and_bottom() {
        // 16:9 stream in a 4:3 window.
        let (left, top, width, height) =
            contained_rect(1600.0, 1200.0, 16.0 / 9.0).expect("a rect");
        assert!(
            (width - 1600.0).abs() < 1e-6,
            "the video should fill the width"
        );
        assert!(
            (height - 900.0).abs() < 1e-6,
            "height follows the aspect: {height}"
        );
        assert!((left - 0.0).abs() < 1e-6);
        assert!((top - 150.0).abs() < 1e-6, "bars are centred: {top}");
    }

    /// The bug: normalising over the widget instead of the video sends the host a position the
    /// player is not pointing at.
    #[test]
    fn the_centre_of_a_letterboxed_video_is_the_centre_of_the_stream() {
        let (x, y) = xy(absolute_motion_contained(
            800.0,
            600.0,
            1600.0,
            1200.0,
            Some(16.0 / 9.0),
        ));
        assert!((x - 0.5).abs() < 1e-6, "x: {x}");
        assert!((y - 0.5).abs() < 1e-6, "y: {y}");
    }

    #[test]
    fn the_top_of_the_video_is_zero_not_the_top_of_the_widget() {
        // The video starts 150 px down in a 4:3 window showing a 16:9 stream.
        let (_, at_video_top) = xy(absolute_motion_contained(
            800.0,
            150.0,
            1600.0,
            1200.0,
            Some(16.0 / 9.0),
        ));
        assert!((at_video_top - 0.0).abs() < 1e-6, "{at_video_top}");
        // Without the correction this same point would have reported 150/1200 = 0.125.
        let (_, uncorrected) = xy(absolute_motion(800.0, 150.0, 1600.0, 1200.0));
        assert!((uncorrected - 0.125).abs() < 1e-6, "{uncorrected}");
    }

    #[test]
    fn a_position_in_a_letterbox_bar_clamps_to_the_edge_of_the_video() {
        let (_, above) = xy(absolute_motion_contained(
            800.0,
            10.0,
            1600.0,
            1200.0,
            Some(16.0 / 9.0),
        ));
        assert!(
            (above - 0.0).abs() < 1e-6,
            "above the video should clamp to 0: {above}"
        );
        let (_, below) = xy(absolute_motion_contained(
            800.0,
            1190.0,
            1600.0,
            1200.0,
            Some(16.0 / 9.0),
        ));
        assert!(
            (below - 1.0).abs() < 1e-6,
            "below the video should clamp to 1: {below}"
        );
    }

    #[test]
    fn an_unknown_aspect_falls_back_to_the_widget() {
        let (x, y) = xy(absolute_motion_contained(400.0, 300.0, 800.0, 600.0, None));
        assert!((x - 0.5).abs() < 1e-6 && (y - 0.5).abs() < 1e-6);
    }

    #[test]
    fn a_degenerate_stage_or_aspect_produces_nothing() {
        assert!(contained_rect(0.0, 1080.0, 16.0 / 9.0).is_none());
        assert!(contained_rect(1920.0, 0.0, 16.0 / 9.0).is_none());
        assert!(contained_rect(1920.0, 1080.0, 0.0).is_none());
        assert!(contained_rect(1920.0, 1080.0, f64::NAN).is_none());
    }

    #[test]
    fn gdk_keycodes_convert_by_the_documented_offset() {
        // GDK 38 is evdev 30 (`KEY_A`); GDK 9 is evdev 1 (`KEY_ESC`).
        assert_eq!(evdev_from_gdk_keycode(38), Some(30));
        assert_eq!(evdev_from_gdk_keycode(9), Some(1));
    }

    #[test]
    fn codes_the_protocol_cannot_express_are_dropped_not_approximated() {
        assert_eq!(evdev_from_gdk_keycode(0), None);
        assert_eq!(evdev_from_gdk_keycode(8), None);
        assert_eq!(
            evdev_from_gdk_keycode(EVDEV_KEY_MAX + GDK_KEYCODE_OFFSET + 1),
            None
        );
    }

    #[test]
    fn thumb_buttons_map_to_back_and_forward_and_unknown_ones_are_dropped() {
        assert_eq!(button_from_gtk(1), Some(BTN_LEFT));
        assert_eq!(button_from_gtk(2), Some(BTN_MIDDLE));
        assert_eq!(button_from_gtk(3), Some(BTN_RIGHT));
        assert_eq!(button_from_gtk(8), Some(BTN_SIDE));
        assert_eq!(button_from_gtk(9), Some(BTN_EXTRA));
        assert_eq!(button_from_gtk(11), None);
    }

    #[test]
    fn one_wheel_notch_is_one_host_detent_and_fractions_survive() {
        assert!((scroll_units_from_gtk(1.0) - 120.0).abs() < f64::EPSILON);
        assert!((scroll_units_from_gtk(0.25) - 30.0).abs() < f64::EPSILON);
    }

    #[test]
    fn absolute_motion_is_normalized_and_clamped() {
        assert_eq!(
            absolute_motion(320.0, 90.0, 640.0, 360.0),
            Some(InputEvent::MouseMoveAbsolute { x: 0.5, y: 0.25 })
        );
        assert_eq!(
            absolute_motion(-20.0, 900.0, 640.0, 360.0),
            Some(InputEvent::MouseMoveAbsolute { x: 0.0, y: 1.0 })
        );
        assert_eq!(absolute_motion(1.0, 1.0, 0.0, 360.0), None);
    }
}
