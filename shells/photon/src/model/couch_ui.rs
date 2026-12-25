//! Couch mode on the model (`model::couch` holds the rules): the toggles, the Home button, the
//! prompt Back at Home's root opens, and the window's full screen. GPUI-free.

use super::couch::{self, Guide};
use super::nav::Route;
use super::{AppModel, FocusTarget};
use crate::elements;

impl AppModel {
    /// How many controller inputs the UI has acted on, Couch mode's changes counted too: the
    /// view hides Couch mode's pointer again whenever it moves.
    pub fn pad_inputs(&self) -> u64 {
        self.pad_inputs
    }

    /// Couch mode is on (`model::couch`).
    pub fn couch_on(&self) -> bool {
        self.couch.on()
    }

    /// The form the screens are laid out in: the TV form in Couch mode, else the device's own.
    /// The words stay the device's ([`AppModel::form`]).
    pub fn layout_form(&self) -> crate::device::Form {
        self.couch.layout(self.form())
    }

    /// The screens are laid out as the TV form: on an Apple TV, or in Couch mode.
    pub fn tv_layout(&self) -> bool {
        self.layout_form() == crate::device::Form::Tv
    }

    /// How the library's grid chooses its columns: the TV form's six on a TV and in Couch mode,
    /// a phone's stretched columns on a phone.
    pub fn grid_fit(&self) -> super::grid::Fit {
        match self.layout_form() {
            crate::device::Form::Tv => super::grid::Fit::Tv,
            crate::device::Form::Phone => super::grid::Fit::Phone,
            _ => super::grid::Fit::Fill,
        }
    }

    /// View > Couch Mode, its chord, Account > Appearance's switch and the pilot's `couch` act:
    /// on if off, off if on. Returns whether Couch mode is on now.
    pub fn toggle_couch(&mut self) -> bool {
        if self.couch_held() || !self.couch_available() {
            return self.couch.on();
        }
        // Where the window is headed, not where it is: a full screen change still in flight (a
        // leave of Couch mode, a session's end) would otherwise make entering skip its own full
        // screen, and the window land windowed (the smoke-offline `couch_entered` flake).
        let change = self.couch.toggle(self.fullscreen_heading());
        self.couch_changed(change);
        change.on
    }

    /// Turn Couch mode on or off (nothing when it already is). Returns whether it changed.
    pub fn set_couch(&mut self, on: bool) -> bool {
        if self.couch_held() || !self.couch_available() {
            return false;
        }
        let heading = self.fullscreen_heading();
        let change = if on {
            self.couch.enter(heading)
        } else {
            self.couch.leave(heading)
        };
        match change {
            Some(change) => {
                self.couch_changed(change);
                true
            }
            None => false,
        }
    }

    /// A session or the launch loader (or its failure card) holds the window: Couch mode neither
    /// starts nor ends under it (View > Couch Mode is greyed with its reason; ⌃⌘C does nothing).
    /// While input is captured the chord never reaches the UI at all: core's router sends it on
    /// with every other key but ⌘Q, so nothing of Photon's acts on it.
    pub fn couch_held(&self) -> bool {
        self.screen().is_session()
    }

    /// The window's full screen as this Mac's preferences keep it: not one a launch entered
    /// (its end leaves it), nor one Couch mode entered (leaving it does), so a quit in either
    /// opens the next launch windowed.
    pub fn kept_fullscreen(&self, fullscreen: bool) -> bool {
        fullscreen && !self.launch_entered_fullscreen() && !self.couch.entered_fullscreen()
    }

    /// After a screen change, a sign-out or a route change: the keyboard goes with a field no
    /// longer on screen, and the prompt with Home's root. Whether either went.
    pub(super) fn couch_follow_screen(&mut self) -> bool {
        if self.keyboard.is_none() && !self.couch_prompt {
            return false;
        }
        let mut changed = false;
        if self.keyboard.is_some() && !self.keyboard_open() {
            self.keyboard = None;
            changed = true;
        }
        if self.couch_prompt && !self.couch_at_root() {
            self.couch_prompt = false;
            changed = true;
        }
        changed
    }

    /// The device is an Apple TV: already the TV form, so Couch mode is never entered there (its
    /// switch, chord and Home button do nothing, `couch::guide`).
    pub(super) fn device_is_tv(&self) -> bool {
        self.form() == crate::device::Form::Tv
    }

    /// A controller's Home turns Couch mode on here: not in a browser. The screens' words about it
    /// follow (Account > Appearance).
    pub(super) fn home_enters_couch(&self) -> bool {
        self.live.input.home_enters_couch()
    }

    /// Couch mode can be entered here: on a desktop only. An Apple TV is the TV form already,
    /// and an iPhone or an iPad has no TV layout to take (its switch is not drawn, and its
    /// controller's Home button and the chord do nothing).
    pub(super) fn couch_available(&self) -> bool {
        self.form().is_desktop()
    }

    /// The TV's Back (the remote's Menu, a controller's B) has nothing left to do in the app: the
    /// first screen (the saved servers, or the address form when there are none) or Home with
    /// nothing to go back to, and nothing over either (a dialog, a menu, the palette, the
    /// keyboard, a toast). On an Apple TV the host then hands the press to the system, which
    /// takes the person out of the app (tvOS's own rule; Couch mode's prompt is the Mac's
    /// equivalent, `couch_back`). Never in a session.
    pub fn back_leaves_app(&self) -> bool {
        use crate::screens::{AddStep, Screen};
        if self.keyboard.is_some()
            || self.couch_prompt
            || self.palette_open()
            || self.account_menu
            || self.toast_shown()
            || self.game.options.is_some()
            || self.account.dialog.is_some()
        {
            return false;
        }
        match self.screen() {
            Screen::Servers(servers) => servers.confirm_remove.is_none(),
            Screen::AddServer(add) => {
                matches!(add.step, AddStep::Entry { .. }) && !add.has_saved_servers
            }
            Screen::Frame(_) => {
                self.history.current() == Route::Home && !self.history.can_go_back()
            }
            _ => false,
        }
    }

    /// The frame shows Home with nothing to go back to.
    fn couch_at_root(&self) -> bool {
        self.couch.on()
            && self.frame_showing()
            && self.history.current() == Route::Home
            && !self.history.can_go_back()
    }

    fn couch_changed(&mut self, change: couch::Change) {
        self.couch_prompt = false;
        self.edits += 1;
        self.pad_inputs += 1;
        if !change.on {
            self.keyboard_drop();
        }
        crate::log_line!(
            "photon: couch mode {} (window full screen {}, headed {}; toggle asked: {})",
            if change.on { "on" } else { "off" },
            self.window_fullscreen,
            self.fullscreen_heading(),
            change.toggle_fullscreen
        );
        if change.toggle_fullscreen {
            // Through U11's follow, as the person's own toggle: a session's launch full screen
            // never undoes it, and its end never leaves it.
            self.hud_fullscreen();
        }
        // The TV form has no pointer: the ring shows from the start, as after a controller's move.
        self.pad_focus = change.on;
        self.ensure_ui_pad_poll();
    }

    /// The window left full screen. In Couch mode, one that left by the person's hand (no
    /// change of Couch mode's or a launch's in flight) is theirs from now on.
    pub(super) fn couch_window_left_fullscreen(&mut self) {
        if self.couch.on() && !self.fullscreen_changing() {
            self.couch.window_left_fullscreen();
        }
    }

    /// A controller's Home (Guide) press, outside a session (`model::couch::guide`).
    pub(super) fn couch_guide(&mut self) {
        // Something over the page has the pad: Home waits until it is closed.
        let over = self.palette_open()
            || self.account_menu
            || self.couch_prompt
            || self.toast_shown()
            || self.game.options.is_some()
            || self.account.dialog.is_some();
        if over {
            return;
        }
        match couch::guide(&self.couch, self.frame_showing(), self.device_is_tv()) {
            Guide::Enter => {
                if self.home_enters_couch() {
                    self.set_couch(true);
                }
            }
            Guide::GoHome => {
                self.couch_prompt = false;
                self.navigate(Route::Home);
            }
            Guide::Nothing => {}
        }
    }

    /// Back with the prompt open closes it (it is the top layer). Whether Back was taken here.
    pub(super) fn couch_prompt_back(&mut self) -> bool {
        if self.couch_prompt {
            self.couch_stay();
            return true;
        }
        false
    }

    /// Back at Home's root in Couch mode, once nothing over the page was left to close, opens the
    /// prompt instead of doing nothing. Whether Back was taken here.
    pub(super) fn couch_back(&mut self) -> bool {
        if couch::back_offers_leave(&self.couch, self.couch_at_root()) {
            self.couch_prompt = true;
            self.edits += 1;
            self.want_focus = Some(FocusTarget::Element(elements::COUCH_LEAVE.to_owned()));
            return true;
        }
        false
    }

    /// The "Leave Couch mode" prompt is open over Home.
    pub fn couch_prompt_open(&self) -> bool {
        self.couch_prompt && self.couch.on() && self.frame_showing()
    }

    /// The prompt's Leave Couch mode.
    pub fn couch_leave(&mut self) {
        self.set_couch(false);
        self.focus_nav();
    }

    /// The prompt's Stay (and B or Escape on it): closed, focus back on the nav item.
    pub fn couch_stay(&mut self) {
        if std::mem::take(&mut self.couch_prompt) {
            self.edits += 1;
            self.focus_nav();
        }
    }
}
