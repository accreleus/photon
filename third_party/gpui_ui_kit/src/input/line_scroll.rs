//! How far a single-line field's text is moved to the left (Photon delta 15, issue #429).
//!
//! A text longer than its field is drawn moved, so that the caret can be seen, and cut at the
//! field's edges. There is one number for that, the offset, and everything the field draws of
//! its text is moved by it: the letters, the caret and the selection (`line.rs`). The record of
//! where each letter is (`text_place.rs`) is made from what was drawn, so a click, a drag and
//! what an input method asks follow by themselves.
//!
//! The rule for the offset ([`LineScroll::place`]):
//! - a new caret, text, width or size of the letters moves the line as little as it takes to
//!   show the caret. So does any key, press or platform edit ([`LineScroll::show_caret`]), also one that leaves
//!   the caret where it is;
//! - it is never more than what the text is longer than the field, so there is no empty room
//!   behind the text after a deletion or in a field that got wider;
//! - while nothing of that happens the person may move the line ([`LineScroll::drag`]), the
//!   caret out of sight too;
//! - "select all" leaves the line where it is ([`LineScroll::keep`]);
//! - a field without the focus shows the text from its start.
//!
//! [`Slide`] is the other rule here: which movement of a finger or a wheel is the field's, and
//! which the page's.
//!
//! This module knows nothing of gpui: `line.rs` asks it while a frame is drawn, and tells it what
//! was measured.

use std::time::Duration;
// `std::time::Instant` panics on wasm32-unknown-unknown ("time not implemented
// on this platform"); web-time aliases std on native targets.
use web_time::Instant;

/// A single-line text as it is laid out in a frame, before it is moved. Lengths in pixels.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Measured {
    /// What tells the text from another one (`text_place::fingerprint`).
    pub(crate) text: u64,
    /// The caret's index in it; `None` for a field without the focus.
    pub(crate) caret: Option<usize>,
    /// The caret's left and right side, counted from the text's start.
    pub(crate) caret_at: (f32, f32),
    /// How wide the text is with its caret.
    pub(crate) width: f32,
    /// How wide the field is inside.
    pub(crate) room: f32,
    /// The size of the letters.
    pub(crate) letters: f32,
}

/// What the offset was last chosen for.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Shown {
    text: u64,
    caret: Option<usize>,
    room: f32,
    letters: f32,
}

/// The offset, kept from frame to frame.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct LineScroll {
    offset: f32,
    /// How much longer the text is than the field: the most the offset can be.
    most: f32,
    /// `None`: the next frame shows the caret.
    shown: Option<Shown>,
    keep: bool,
}

impl LineScroll {
    /// The offset for the frame being drawn.
    pub(crate) fn place(&mut self, line: &Measured) -> f32 {
        let shown = Some(Shown {
            text: line.text,
            caret: line.caret,
            room: line.room,
            letters: line.letters,
        });
        let keep = std::mem::take(&mut self.keep);
        if self.shown != shown && !keep {
            self.offset = if line.caret.is_some() {
                let (left, right) = line.caret_at;
                // In a field narrower than the caret its left side is what shows.
                self.offset.max(right - line.room).min(left)
            } else {
                0.0
            };
        }
        self.shown = shown;
        self.most = (line.width - line.room).max(0.0);
        self.offset = self.offset.clamp(0.0, self.most);
        self.offset
    }

    /// The next frame shows the caret, wherever the line was moved to.
    pub(crate) fn show_caret(&mut self) {
        self.shown = None;
        self.keep = false;
    }

    /// The next frame leaves the line where it is, wherever the caret has gone.
    pub(crate) fn keep(&mut self) {
        self.keep = true;
    }

    /// Moves the line by `by`, to the left when it is positive, as far as its ends allow. Says
    /// whether it moved.
    pub(crate) fn drag(&mut self, by: f32) -> bool {
        let to = (self.offset + by).clamp(0.0, self.most);
        let moved = (to - self.offset).abs() > f32::EPSILON;
        self.offset = to;
        moved
    }

    /// Whether the text is longer than the field.
    pub(crate) fn is_long(&self) -> bool {
        self.most > 0.0
    }
}

/// Where in its gesture a movement is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Phase {
    Started,
    Moved,
    Ended,
}

/// One movement of a finger, a trackpad or a wheel.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Movement {
    pub(crate) x: f32,
    pub(crate) y: f32,
    pub(crate) phase: Phase,
    /// Counted in pixels: a finger or a trackpad. A wheel with notches is not.
    pub(crate) smooth: bool,
    /// The pointer is over a field whose text is longer than it.
    pub(crate) over: bool,
}

/// After this long without a movement a gesture that has ended is over, with what the system
/// adds to it (a flick that runs on). So is one whose start was not told, as a browser's wheel
/// and a sideways finger on iOS are: there is no end to wait for.
const QUIET: Duration = Duration::from_millis(100);

#[derive(Clone, Copy, Debug)]
struct Gesture {
    ours: bool,
    /// Its start was told, so its end will be.
    started: bool,
    ended: bool,
    last: Instant,
}

/// Whose a gesture is, the field's or the page's. The first movement decides, once: the field
/// takes one that begins on it and goes sideways. The field keeps what it took until the finger
/// is lifted and what runs on has stopped, also at the text's end and when the finger strays
/// off the field: a page that scrolls up and down would else take the rest and turn it into its
/// own direction (#395). What began as the page's never moves the text. Where the start is not
/// told, a rest ends the gesture (`QUIET`), and the next movement decides anew.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Slide {
    gesture: Option<Gesture>,
    /// A gesture has started, and nothing has moved yet.
    starting: bool,
}

impl Slide {
    /// Whether `movement` is the field's.
    pub(crate) fn takes(&mut self, movement: &Movement, now: Instant) -> bool {
        let sideways = movement.x.abs() > movement.y.abs();
        if !movement.smooth {
            return movement.over && sideways;
        }
        if movement.phase == Phase::Started {
            self.gesture = None;
            self.starting = true;
        }
        let over = |gesture: &Gesture| {
            (gesture.ended || !gesture.started) && now.duration_since(gesture.last) >= QUIET
        };
        if self.gesture.as_ref().is_some_and(over) {
            self.gesture = None;
        }
        if self.gesture.is_none() {
            let still = movement.x == 0.0 && movement.y == 0.0;
            if still {
                return false;
            }
            self.gesture = Some(Gesture {
                ours: movement.over && sideways,
                started: std::mem::take(&mut self.starting),
                ended: false,
                last: now,
            });
        }
        let Some(gesture) = &mut self.gesture else {
            return false;
        };
        gesture.last = now;
        gesture.ended |= movement.phase == Phase::Ended;
        gesture.ours
    }

    /// A press: whatever was running is over.
    pub(crate) fn stop(&mut self) {
        *self = Self::default();
    }
}

#[cfg(test)]
mod tests {
    use super::{LineScroll, Measured, Movement, Phase, QUIET, Slide};
    use std::time::Duration;
    use web_time::Instant;

    /// The caret's width.
    const CARET: f32 = 1.5;

    /// `letters` letters of 10 px each, the caret before letter `caret`, in a field `room` wide.
    fn line(letters: u16, caret: u16, room: f32) -> Measured {
        let left = f32::from(caret) * 10.0;
        Measured {
            text: u64::from(letters),
            caret: Some(usize::from(caret)),
            caret_at: (left, left + CARET),
            width: f32::from(letters) * 10.0 + CARET,
            room,
            letters: 14.0,
        }
    }

    #[test]
    fn a_text_that_fits_is_not_moved() {
        let mut scroll = LineScroll::default();
        for caret in [0, 4, 9] {
            assert_eq!(scroll.place(&line(9, caret, 100.0)), 0.0);
            assert!(!scroll.is_long());
            assert!(!scroll.drag(30.0));
        }
    }

    #[test]
    fn the_line_moves_only_as_far_as_the_caret_needs() {
        let mut scroll = LineScroll::default();
        // At the end of twenty letters: the last 100 px are in view.
        assert_eq!(scroll.place(&line(20, 20, 100.0)), 101.5);
        // Back to a letter that is in view already.
        assert_eq!(scroll.place(&line(20, 12, 100.0)), 101.5);
        // Out at the left, then out at the right.
        assert_eq!(scroll.place(&line(20, 9, 100.0)), 90.0);
        assert_eq!(scroll.place(&line(20, 18, 100.0)), 90.0);
        assert_eq!(scroll.place(&line(20, 19, 100.0)), 91.5);
        assert_eq!(scroll.place(&line(20, 0, 100.0)), 0.0);
    }

    #[test]
    fn no_empty_room_is_left_behind_a_text_that_got_shorter_or_a_field_that_got_wider() {
        let mut scroll = LineScroll::default();
        scroll.place(&line(20, 20, 100.0));
        assert_eq!(scroll.place(&line(15, 15, 100.0)), 51.5);
        assert_eq!(scroll.place(&line(15, 15, 140.0)), 11.5);
        assert_eq!(scroll.place(&line(15, 15, 200.0)), 0.0);
    }

    #[test]
    fn letters_of_another_size_keep_the_caret_in_sight() {
        let mut scroll = LineScroll::default();
        scroll.place(&line(20, 20, 100.0));
        // The same text and caret, a third larger and back.
        let larger = Measured {
            caret_at: (270.0, 270.0 + CARET),
            width: 270.0 + CARET,
            letters: 18.9,
            ..line(20, 20, 100.0)
        };
        assert_eq!(scroll.place(&larger), 171.5);
        assert!(scroll.drag(-60.0));
        assert_eq!(scroll.place(&larger), 111.5, "a dragged one stays");
        assert_eq!(scroll.place(&line(20, 20, 100.0)), 101.5);
    }

    #[test]
    fn a_dragged_line_stays_until_something_shows_the_caret() {
        let mut scroll = LineScroll::default();
        let end = line(20, 20, 100.0);
        scroll.place(&end);
        assert!(scroll.drag(-60.0));
        assert_eq!(scroll.place(&end), 41.5, "the caret is out of sight");
        assert_eq!(scroll.place(&end), 41.5, "and nothing brings it back");
        assert!(scroll.drag(-600.0));
        assert_eq!(scroll.place(&end), 0.0, "no further than the start");
        assert!(!scroll.drag(-1.0));
        scroll.show_caret();
        assert_eq!(scroll.place(&end), 101.5);
    }

    #[test]
    fn select_all_leaves_the_line_where_it_is() {
        let mut scroll = LineScroll::default();
        scroll.place(&line(20, 3, 100.0));
        scroll.show_caret();
        scroll.keep();
        assert_eq!(scroll.place(&line(20, 20, 100.0)), 0.0);
        assert_eq!(
            scroll.place(&line(20, 20, 100.0)),
            0.0,
            "in later frames too"
        );
        // The next key shows the caret again.
        scroll.show_caret();
        assert_eq!(scroll.place(&line(20, 20, 100.0)), 101.5);
    }

    #[test]
    fn a_field_without_the_focus_shows_the_start_and_can_be_dragged() {
        let mut scroll = LineScroll::default();
        scroll.place(&line(20, 20, 100.0));
        let unfocused = Measured {
            caret: None,
            width: 200.0,
            ..line(20, 20, 100.0)
        };
        assert_eq!(scroll.place(&unfocused), 0.0);
        assert!(scroll.drag(40.0));
        assert_eq!(scroll.place(&unfocused), 40.0);
        // Another text in it: from its start.
        assert_eq!(
            scroll.place(&Measured {
                text: 1,
                ..unfocused
            }),
            0.0
        );
    }

    #[test]
    fn whatever_is_done_the_caret_shows_and_no_empty_room_is_left() {
        // The same walk in every run (a xorshift from a fixed seed).
        let mut seed = 0x2545_f491_4f6c_dd1d_u64;
        let mut next = |below: u16| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            u16::try_from(seed % u64::from(below)).unwrap_or_default()
        };
        let mut scroll = LineScroll::default();
        for step in 0..20_000 {
            let letters = next(60);
            let now = line(letters, next(letters + 1), 20.0 + f32::from(next(300)));
            if next(4) == 0 {
                scroll.drag(f32::from(next(400)) - 200.0);
                scroll.show_caret();
            }
            let offset = scroll.place(&now);
            let (left, right) = now.caret_at;
            assert!(
                offset <= left && right <= offset + now.room + 0.001,
                "step {step}: the caret at {left} is out of sight at {offset}: {now:?}"
            );
            assert!(
                offset >= 0.0 && (offset == 0.0 || offset + now.room <= now.width + 0.001),
                "step {step}: empty room behind the text at {offset}: {now:?}"
            );
        }
    }

    const TICK: Duration = Duration::from_millis(16);

    /// Finger movements 16 ms apart, over the field or not, and what the field took of them.
    struct Finger {
        slide: Slide,
        now: Instant,
    }

    impl Finger {
        fn new() -> Self {
            Self {
                slide: Slide::default(),
                now: Instant::now(),
            }
        }

        fn moves(&mut self, x: f32, y: f32, phase: Phase, over: bool) -> bool {
            self.now += TICK;
            let movement = Movement {
                x,
                y,
                phase,
                smooth: true,
                over,
            };
            self.slide.takes(&movement, self.now)
        }
    }

    #[test]
    fn a_sideways_finger_is_the_fields_until_it_is_lifted() {
        let mut finger = Finger::new();
        assert!(finger.moves(12.0, 3.0, Phase::Started, true));
        assert!(finger.moves(2.0, 9.0, Phase::Moved, true), "it bends");
        assert!(finger.moves(8.0, 0.0, Phase::Moved, false), "it strays");
        finger.now += QUIET * 20;
        assert!(finger.moves(0.0, 5.0, Phase::Moved, false), "it rested");
        assert!(finger.moves(1.0, 0.0, Phase::Ended, false));
        assert!(finger.moves(6.0, 0.0, Phase::Moved, false), "it runs on");
        // The next one is decided anew.
        assert!(!finger.moves(1.0, 9.0, Phase::Started, true));
    }

    #[test]
    fn an_up_and_down_finger_is_the_pages_also_when_it_bends() {
        let mut finger = Finger::new();
        assert!(!finger.moves(3.0, 12.0, Phase::Started, true));
        assert!(!finger.moves(20.0, 1.0, Phase::Moved, true));
        assert!(!finger.moves(20.0, 1.0, Phase::Ended, true));
        assert!(!finger.moves(20.0, 1.0, Phase::Moved, true), "it runs on");
    }

    #[test]
    fn a_finger_that_comes_onto_the_field_is_not_the_fields() {
        let mut finger = Finger::new();
        assert!(!finger.moves(12.0, 0.0, Phase::Started, false));
        assert!(!finger.moves(12.0, 0.0, Phase::Moved, true));
    }

    #[test]
    fn a_start_that_has_not_moved_decides_nothing() {
        let mut finger = Finger::new();
        assert!(!finger.moves(0.0, 0.0, Phase::Started, true));
        assert!(finger.moves(9.0, 0.0, Phase::Moved, true));
        finger.now += QUIET * 20;
        assert!(
            finger.moves(9.0, 0.0, Phase::Moved, false),
            "its start was told: it goes on until its end"
        );
    }

    #[test]
    fn a_gesture_whose_start_is_not_told_is_over_after_a_rest() {
        let mut finger = Finger::new();
        assert!(finger.moves(12.0, 0.0, Phase::Moved, true));
        assert!(finger.moves(12.0, 0.0, Phase::Moved, false));
        finger.now += QUIET;
        assert!(!finger.moves(0.0, 12.0, Phase::Moved, true));
        finger.slide.stop();
        assert!(finger.moves(12.0, 0.0, Phase::Moved, true));
    }

    #[test]
    fn each_notch_of_a_wheel_is_decided_alone() {
        let mut slide = Slide::default();
        let now = Instant::now();
        for (x, y, over, ours) in [
            (1.0, 0.0, true, true),
            (0.0, 1.0, true, false),
            (1.0, 0.0, false, false),
        ] {
            let notch = Movement {
                x,
                y,
                phase: Phase::Moved,
                smooth: false,
                over,
            };
            assert_eq!(slide.takes(&notch, now), ours, "{notch:?}");
        }
    }
}
