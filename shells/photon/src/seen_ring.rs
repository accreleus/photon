//! The focus ring on one control, as the person last saw it.
//!
//! End session ends a session with no question. A key or a controller's button may press it only
//! where the frame the person was looking at drew the focus ring on it, and where the ring got
//! there in a way that says the person chose it: the focus moved there under a ring that shows
//! (Tab, an arrow, a controller's stick, a TV's remote, a screen reader's cursor), or an earlier
//! press asked for it. A press without that shows the ring and presses nothing, and the next one
//! presses. A click, a tap and a screen reader's own press are not asked.
//!
//! Neither [`super::Ring`] nor the toolkit's "last input was the keyboard" can answer when the press
//! arrives: the toolkit takes a key as keyboard input, and redraws a window that changed by it,
//! before any listener hears the key, and the model shows the controller's ring for the button
//! that presses. So each frame tells this record what it drew ([`SeenRing::drawn`], from
//! `screens::render`). A ring that only came on, or came back, where the focus already was does
//! not arm the control: W for the game shows the ring, and Space after it must not end the
//! session; nor does the control coming back into view with the focus left on it (the input
//! captured and released, a loader over the picture). That second case does not arise where the
//! hosts draw the ring with `view::ring`, which takes the focus off a control that is out of
//! sight; the record does not rely on it.
//!
//! One case stays open. With the ring already shown on another control, a focus that moves to this
//! one and a key that arrives before the next frame is drawn (one frame's time) find the ring on
//! this control in the frame drawn for the key, which nothing here can tell from one that was seen.
//! The same holds for a press that arrives before the frame which a controller's own press or
//! move asked for.

use std::cell::Cell;
use std::rc::Rc;

/// A key that presses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Key {
    Return,
    Space,
}

impl Key {
    fn named(key: &str) -> Option<Key> {
        match key {
            "enter" => Some(Key::Return),
            "space" => Some(Key::Space),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Record {
    /// The last frame drew a focus ring somewhere.
    visible: bool,
    /// The last frame drew it on this control.
    on: bool,
    /// This control had the focus in the last frame, drawn or not, ring or not.
    focused: bool,
    /// The ring is on this control and a press may go through.
    armed: bool,
    /// Something asked for the ring on this control before a frame drew it there: a press that was
    /// refused, or a controller's move onto it. The next frame with the ring here arms it.
    asked: bool,
    /// The key whose press was refused, until it is let go: its repeats press nothing, whether
    /// the platform marks them or not (Android, iOS and X11 mark none).
    held: Option<Key>,
}

/// What the frames showed of the focus ring on one control. Kept from frame to frame
/// (`Focus::end_ring`); a copy shares the record.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SeenRing(Rc<Cell<Record>>);

impl SeenRing {
    fn change(&self, change: impl FnOnce(&mut Record)) {
        let mut record = self.0.get();
        change(&mut record);
        self.0.set(record);
    }

    /// A frame is drawn: with a ring at all (`visible`), with it on this control (`on`), and with
    /// the focus on this control whether the frame draws it or not (`focused`). A frame without
    /// the ring on this control forgets everything: nothing carries over to another screen,
    /// another session or another way into the menu.
    pub fn drawn(&self, visible: bool, on: bool, focused: bool) {
        let before = self.0.get();
        let on = visible && on;
        self.0.set(Record {
            visible,
            on,
            focused: focused || on,
            // It stays armed, it was asked for, or the focus came here under a ring that showed.
            armed: on && (before.armed || before.asked || (before.visible && !before.focused)),
            asked: false,
            held: before.held.filter(|_| on),
        });
    }

    /// The press is refused: if the last frame drew the ring here, the person sees it now and the
    /// next press goes through; if not, the next frame that draws it does that.
    fn refuse(record: &mut Record) {
        record.armed = record.on;
        record.asked = !record.on;
    }

    /// `key` goes down on this control; `presses`: it is one that presses here; `repeat`: the
    /// platform says it is a repeat of a key that is held; `key_ups`: the platform tells when a
    /// key is let go. Whether it may press.
    ///
    /// A key that presses nothing changes nothing: it shows the ring, and does not arm the control.
    /// While the key whose press was refused is still down, nothing presses. Where no key-up
    /// comes (a TV remote's Select has none) nothing waits for one.
    pub fn key_down(&self, key: &str, presses: bool, repeat: bool, key_ups: bool) -> bool {
        let mut record = self.0.get();
        if !presses || repeat || record.held.is_some() {
            return false;
        }
        if record.armed {
            return true;
        }
        Self::refuse(&mut record);
        record.held = Key::named(key).filter(|_| key_ups);
        self.0.set(record);
        false
    }

    /// `key` is let go on this control. Only the key whose press was refused ends the wait for it.
    pub fn key_up(&self, key: &str) {
        self.change(|record| {
            if record.held.is_some() && record.held == Key::named(key) {
                record.held = None;
            }
        });
    }

    /// The window is no longer the active one: a key that is let go now is not heard here.
    pub fn window_left(&self) {
        self.change(|record| record.held = None);
    }

    /// A controller's button would press this control: whether it may. The button is taken as it
    /// goes down and never repeats (`model::ui_input`).
    pub fn pad_press(&self) -> bool {
        let mut record = self.0.get();
        if record.armed {
            return true;
        }
        Self::refuse(&mut record);
        self.0.set(record);
        false
    }

    /// A controller's move put the focus on this control. Where the hosts carry it out before the
    /// frame (`view::GpuiHost::in_window`), that frame is the first to draw the ring at all, and
    /// it draws it here: the person chose this control as with any other move.
    pub fn pad_moved_here(&self) {
        self.change(|record| record.asked = true);
    }
}

#[cfg(test)]
mod tests {
    use super::SeenRing;

    fn key(ring: &SeenRing, name: &str) -> bool {
        ring.key_down(name, true, false, true)
    }

    /// The ring was hidden with the focus here, and the frame drawn for a key shows it.
    fn unseen() -> SeenRing {
        let ring = SeenRing::default();
        ring.drawn(false, false, true);
        ring.drawn(true, true, true);
        ring
    }

    /// The focus came here from another control under a ring that showed.
    fn chosen() -> SeenRing {
        let ring = SeenRing::default();
        ring.drawn(true, false, false);
        ring.drawn(true, true, true);
        ring
    }

    #[test]
    fn a_focus_that_moved_here_under_the_ring_lets_one_press_through() {
        // Tab, an arrow, the stick; a TV's remote from the picture, which wears no ring.
        let ring = chosen();
        assert!(key(&ring, "enter"), "one press, as before");
        assert!(ring.pad_press());
        ring.drawn(true, true, true);
        assert!(key(&ring, "space"), "and it stays so while the ring stays");
    }

    #[test]
    fn the_frame_drawn_for_the_key_is_not_one_the_person_saw() {
        let ring = unseen();
        assert!(!key(&ring, "enter"), "the first shows the ring");
        ring.key_up("enter");
        assert!(key(&ring, "enter"), "the second presses");
    }

    #[test]
    fn no_frame_at_all_is_no_ring() {
        let ring = SeenRing::default();
        assert!(!ring.pad_press());
        assert!(!ring.pad_press(), "and asking twice draws nothing");
        // The first frame ever, with the ring on it (a TV draws it always): it was asked for.
        ring.drawn(true, true, true);
        assert!(ring.pad_press());
    }

    #[test]
    fn a_key_that_presses_nothing_does_not_arm_it() {
        let ring = unseen();
        // W for the game: it shows the ring where the focus was left.
        assert!(!ring.key_down("w", false, false, true));
        ring.key_up("w");
        ring.drawn(true, true, true);
        assert!(
            !key(&ring, "space"),
            "Space after it is still the first press"
        );
        ring.key_up("space");
        assert!(key(&ring, "space"));
    }

    /// The control goes out of sight with the focus left on it and comes back: the input captured
    /// and released, a loader over the picture, a game swapped, the ring shown all the while.
    #[test]
    fn coming_back_into_view_is_not_a_move_onto_it() {
        let ring = chosen();
        for _ in 0..2 {
            ring.drawn(true, false, true);
        }
        ring.drawn(true, true, true);
        assert!(!key(&ring, "space"), "the first press after it is back");
        ring.key_up("space");
        assert!(key(&ring, "space"));

        // The same where it was never armed: W, out of sight, back.
        let ring = unseen();
        ring.drawn(true, false, true);
        ring.drawn(true, true, true);
        assert!(!ring.pad_press());
        // Out of sight and the focus gone elsewhere meanwhile: a move onto it is a move again.
        ring.drawn(true, false, false);
        ring.drawn(true, true, true);
        assert!(ring.pad_press());
    }

    #[test]
    fn the_key_that_was_refused_is_let_go_before_another_presses() {
        let ring = unseen();
        assert!(!key(&ring, "enter"));
        // Held: the platform's repeats, marked or not, with frames drawn in between.
        for marked in [true, false, false] {
            ring.drawn(true, true, true);
            assert!(
                !ring.key_down("enter", true, marked, true),
                "a repeat, marked: {marked}"
            );
        }
        // Another key in between, down and up, is not that key let go.
        assert!(!ring.key_down("w", false, false, true));
        ring.key_up("w");
        assert!(!key(&ring, "enter"), "still held");
        ring.key_up("space");
        assert!(
            !key(&ring, "space"),
            "nor does Space's release count for Return"
        );
        ring.key_up("enter");
        assert!(key(&ring, "enter"));
    }

    #[test]
    fn where_no_key_up_comes_nothing_waits_for_one() {
        // A TV remote's Select: down, and never up.
        let ring = unseen();
        assert!(
            !ring.key_down("enter", true, false, false),
            "the ring first"
        );
        assert!(
            ring.key_down("enter", true, false, false),
            "the next Select"
        );
    }

    #[test]
    fn a_marked_repeat_never_presses() {
        let ring = chosen();
        assert!(!ring.key_down("enter", true, true, true));
        assert!(key(&ring, "enter"), "the key itself does");
    }

    #[test]
    fn a_frame_without_the_ring_here_forgets() {
        let ring = chosen();
        // The ring goes away: a click, a pointer that moves. The focus stays.
        ring.drawn(false, false, true);
        ring.drawn(true, true, true);
        assert!(!key(&ring, "enter"), "it came back with this key");
        // That key is still down when the focus leaves and comes back: nothing of it is left.
        ring.drawn(true, false, false);
        ring.drawn(true, true, true);
        assert!(key(&ring, "enter"));
        // What was asked for and never drawn is forgotten too.
        ring.drawn(false, false, true);
        assert!(!ring.pad_press());
        ring.drawn(false, false, true);
        ring.drawn(true, true, true);
        assert!(
            !ring.pad_press(),
            "the asking was for a frame that did not draw it"
        );
    }

    #[test]
    fn the_window_left_with_the_key_down_does_not_wait_for_it() {
        let ring = unseen();
        assert!(!key(&ring, "enter"));
        // The key is let go in another app.
        ring.window_left();
        ring.drawn(true, true, true);
        assert!(key(&ring, "enter"));
    }

    /// The controller where its press is carried out after the frame that shows its ring (the
    /// deferred call), and where it is carried out before (`GpuiHost::in_window`).
    #[test]
    fn the_controllers_first_press_shows_the_ring_and_the_second_ends() {
        let after_the_frame = unseen();
        assert!(!after_the_frame.pad_press());
        after_the_frame.drawn(true, true, true);
        assert!(after_the_frame.pad_press());

        let before_the_frame = SeenRing::default();
        before_the_frame.drawn(false, false, true);
        assert!(!before_the_frame.pad_press());
        // Exactly one frame: it brings the ring.
        before_the_frame.drawn(true, true, true);
        assert!(before_the_frame.pad_press(), "the second, one frame later");
    }

    #[test]
    fn the_controllers_move_onto_it_needs_one_press() {
        // Before its frame, with the ring hidden until then.
        let ring = SeenRing::default();
        ring.drawn(false, false, false);
        ring.pad_moved_here();
        ring.drawn(true, true, true);
        assert!(ring.pad_press());
    }

    #[test]
    fn a_ring_drawn_elsewhere_is_not_a_ring_here() {
        let ring = SeenRing::default();
        ring.drawn(false, true, true);
        ring.drawn(false, true, true);
        assert!(!key(&ring, "enter"), "no ring is drawn while it is hidden");
    }
}
