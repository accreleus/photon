//! Couch mode (design language §7.4, owner answer 4): macOS's controller and full screen mode,
//! which runs the TV layout of §4 over the same model and views. GPUI-free; the view applies
//! what these rules decide.
//!
//! - **On or off, for the run.** App state, not a preference: a launch always starts with it off,
//!   so nothing kept between runs (and no e2e run) depends on it.
//! - **Entering** lays every screen out as the TV form ([`Couch::layout`]: scale 1.93, 6 fixed
//!   columns, the overscan margins, the 4 pt ring), draws it dark ([`Couch::theme`]: TV is dark
//!   only) and puts the window in full screen.
//! - **Leaving** gives back the device's own form and the person's theme (neither was changed:
//!   both are read through these rules, never overwritten), and the window it found: a window
//!   that was not in full screen when Couch mode began leaves the full screen Couch mode entered
//!   (through U11's full screen follow, so a session's launch full screen is never confused with
//!   it). A full screen the person had before stays.
//! - **Ways in and out.** View > Couch Mode and its chord ([`SHORTCUT`]), Account > Appearance's
//!   switch, and the pilot's `couch` act toggle it. A controller's Home (Guide) button enters it
//!   ([`guide`]); Back at Home's root, in Couch mode, offers "Leave Couch mode" (the TV form's
//!   Back there asks nothing and exits to the system; a desktop app must not quit from a stray
//!   Back).
//! - **An Apple TV** is the TV form already: Couch mode is never entered there (the toggles do
//!   nothing and Account hides its switch), Home goes to Home's page as it does in Couch mode
//!   ([`guide`]'s `tv`), and Back at the root leaves the app for the system
//!   (`AppModel::back_leaves_app`, which the tvOS host reads).
//!
//! **The Home button rule.** GameController reports the Guide button (`buttonHome`, W3C 16) as a
//! plain press on macOS 11 and later; a long-press is not exposed separately, and macOS keeps the
//! press for its own gesture (Launchpad) unless the app opts out per button. So a press is the
//! trigger, read only by the UI's controller poll. While a session is on screen the UI does not
//! read pads at all: the session's pads go through core's `InputRouter`, Guide reaches the game as
//! W3C 16 and the HUD keeps its own summon (Start held), so Home never leaves or enters Couch
//! mode mid-session. Outside a session: Home enters Couch mode; in Couch mode it goes to Home's
//! page (a console's Home), or does nothing before sign-in.

use crate::design::ThemeChoice;
use crate::device::Form;

/// View > Couch Mode's chord (⌃⌘C on the Mac), mapped per platform by `platform::keys`.
pub const SHORTCUT: crate::platform::keys::Chord = crate::platform::keys::Chord::Couch;
/// View > Couch Mode's item, checked while it is on.
pub const MENU_ITEM: &str = "Couch Mode";
/// The prompt Back at Home's root offers in Couch mode, and its two buttons.
pub const LEAVE_TITLE: &str = "Leave Couch mode?";
pub const LEAVE_BODY: &str =
    "Photon goes back to its desktop layout and the window it had before Couch mode.";
pub const LEAVE_BUTTON: &str = "Leave Couch mode";
pub const STAY_BUTTON: &str = "Stay";

/// Couch mode for this run.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Couch {
    on: bool,
    /// Couch mode put the window in full screen (it was windowed when Couch mode began): leaving
    /// takes it out again.
    entered_fullscreen: bool,
}

/// What a change of Couch mode asks of the window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Change {
    /// Couch mode is on after the change.
    pub on: bool,
    /// The view toggles the window's full screen once (through U11's follow, as a person's
    /// toggle).
    pub toggle_fullscreen: bool,
}

impl Couch {
    /// Couch mode is on.
    pub fn on(&self) -> bool {
        self.on
    }

    /// Turn it on with the window in full screen (`window_fullscreen`) or not. `None` when it was
    /// on already.
    pub fn enter(&mut self, window_fullscreen: bool) -> Option<Change> {
        if self.on {
            return None;
        }
        self.on = true;
        self.entered_fullscreen = !window_fullscreen;
        Some(Change {
            on: true,
            toggle_fullscreen: !window_fullscreen,
        })
    }

    /// Turn it off; the window is in full screen now or not. Only a full screen Couch mode
    /// entered is left, and only while the window is still in it. `None` when it was off.
    pub fn leave(&mut self, window_fullscreen: bool) -> Option<Change> {
        if !self.on {
            return None;
        }
        self.on = false;
        let leave = std::mem::take(&mut self.entered_fullscreen) && window_fullscreen;
        Some(Change {
            on: false,
            toggle_fullscreen: leave,
        })
    }

    /// On if off, off if on (the menu item, its chord, the Account switch).
    pub fn toggle(&mut self, window_fullscreen: bool) -> Change {
        let change = if self.on {
            self.leave(window_fullscreen)
        } else {
            self.enter(window_fullscreen)
        };
        change.unwrap_or(Change {
            on: self.on,
            toggle_fullscreen: false,
        })
    }

    /// Couch mode put the window in full screen, and leaving it will take it out.
    pub fn entered_fullscreen(&self) -> bool {
        self.on && self.entered_fullscreen
    }

    /// The person left full screen themselves while in Couch mode (the green button, ⌃⌘F): the
    /// window is theirs now, and leaving Couch mode does not touch it.
    pub fn window_left_fullscreen(&mut self) {
        self.entered_fullscreen = false;
    }

    /// The form the screens are laid out in: the TV form in Couch mode, else the device's own.
    /// The device's words ("this Mac") never change: only the layout does.
    pub fn layout(&self, device: Form) -> Form {
        // Only a desktop takes the TV layout: never a phone or a tablet.
        if self.on && device.is_desktop() {
            Form::Tv
        } else {
            device
        }
    }

    /// The theme the browse surfaces are drawn in: dark in Couch mode (the TV form is dark
    /// only), else the person's. The person's choice is kept as it was.
    pub fn theme(&self, chosen: ThemeChoice) -> ThemeChoice {
        if self.on {
            ThemeChoice::Dark
        } else {
            chosen
        }
    }
}

/// What a controller's Home (Guide) press does where it lands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Guide {
    /// Turn Couch mode on.
    Enter,
    /// Couch mode is on and the frame is up: go to Home's page.
    GoHome,
    /// Nothing (Couch mode is on and there is no Home to go to yet).
    Nothing,
}

/// The Home button rule (module docs). The UI's poll never runs while a session is on screen,
/// so a session never reaches here; `frame` is the signed-in frame being up. `tv`: the device is
/// an Apple TV, already the TV form, where Couch mode is never entered and Home acts as it does
/// in Couch mode (if the system lets the app have the press at all).
pub fn guide(couch: &Couch, frame: bool, tv: bool) -> Guide {
    match (couch.on() || tv, frame) {
        (false, _) => Guide::Enter,
        (true, true) => Guide::GoHome,
        (true, false) => Guide::Nothing,
    }
}

/// Whether Back offers "Leave Couch mode": Couch mode is on, the frame shows Home with nothing
/// to go back to, and nothing above the page is left to close first.
pub fn back_offers_leave(couch: &Couch, at_home_root: bool) -> bool {
    couch.on() && at_home_root
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn off_at_start_with_the_devices_form_and_the_persons_theme() {
        let couch = Couch::default();
        assert!(!couch.on());
        assert_eq!(couch.layout(Form::Mac), Form::Mac);
        assert_eq!(couch.theme(ThemeChoice::Light), ThemeChoice::Light);
        assert_eq!(couch.theme(ThemeChoice::System), ThemeChoice::System);
    }

    #[test]
    fn entering_lays_out_as_the_tv_dark_and_full_screen() {
        let mut couch = Couch::default();
        let change = couch.enter(false).unwrap();
        assert_eq!(
            change,
            Change {
                on: true,
                toggle_fullscreen: true
            }
        );
        assert_eq!(couch.layout(Form::Mac), Form::Tv);
        assert_eq!(couch.theme(ThemeChoice::Light), ThemeChoice::Dark);
        assert_eq!(couch.theme(ThemeChoice::System), ThemeChoice::Dark);
        // Already on: nothing more.
        assert_eq!(couch.enter(true), None);
    }

    #[test]
    fn leaving_restores_the_form_the_theme_and_a_windowed_window() {
        let mut couch = Couch::default();
        couch.enter(false);
        let change = couch.leave(true).unwrap();
        assert_eq!(
            change,
            Change {
                on: false,
                toggle_fullscreen: true
            }
        );
        assert_eq!(couch.layout(Form::Mac), Form::Mac);
        assert_eq!(couch.theme(ThemeChoice::Light), ThemeChoice::Light);
        assert_eq!(couch.leave(false), None);
    }

    #[test]
    fn a_full_screen_the_person_had_stays_when_leaving() {
        let mut couch = Couch::default();
        let change = couch.enter(true).unwrap();
        assert!(!change.toggle_fullscreen);
        assert!(!couch.leave(true).unwrap().toggle_fullscreen);
    }

    #[test]
    fn a_full_screen_the_person_left_in_couch_mode_is_theirs() {
        let mut couch = Couch::default();
        couch.enter(false);
        couch.window_left_fullscreen();
        // Back in full screen by their own hand: leaving does not take it out.
        assert!(!couch.leave(true).unwrap().toggle_fullscreen);
        // And a window already out of full screen is never toggled.
        couch.enter(false);
        assert!(!couch.leave(false).unwrap().toggle_fullscreen);
    }

    #[test]
    fn toggle_goes_both_ways() {
        let mut couch = Couch::default();
        assert!(couch.toggle(false).on);
        assert!(!couch.toggle(true).on);
        assert!(couch.toggle(true).on);
    }

    #[test]
    fn the_home_button_enters_then_goes_home() {
        let mut couch = Couch::default();
        assert_eq!(guide(&couch, false, false), Guide::Enter);
        assert_eq!(guide(&couch, true, false), Guide::Enter);
        couch.enter(false);
        assert_eq!(guide(&couch, true, false), Guide::GoHome);
        assert_eq!(guide(&couch, false, false), Guide::Nothing);
    }

    #[test]
    fn on_a_tv_the_home_button_goes_home_and_never_enters_couch_mode() {
        let couch = Couch::default();
        assert_eq!(guide(&couch, true, true), Guide::GoHome);
        assert_eq!(guide(&couch, false, true), Guide::Nothing);
    }

    #[test]
    fn back_offers_leaving_only_at_homes_root_in_couch_mode() {
        let mut couch = Couch::default();
        assert!(!back_offers_leave(&couch, true));
        couch.enter(false);
        assert!(back_offers_leave(&couch, true));
        assert!(!back_offers_leave(&couch, false));
    }

    #[test]
    fn the_chord_is_free() {
        use crate::platform::keys::{keystroke, Chord, Os};
        // Not one of the app's other chords on any platform (held against `bind_keys` in
        // `screens` tests too).
        for os in Os::ALL {
            let ours = keystroke(SHORTCUT, os);
            assert!(ours.is_some(), "{os:?}");
            for taken in [
                Chord::Fullscreen,
                Chord::Quit,
                Chord::Hide,
                Chord::HideOthers,
                Chord::Minimize,
                Chord::Palette,
                Chord::FindGames,
                Chord::Copy,
            ] {
                assert_ne!(ours, keystroke(taken, os), "{taken:?} on {os:?}");
            }
        }
    }
}
