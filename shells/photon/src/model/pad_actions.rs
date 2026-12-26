//! What a controller's X, Y and Menu / Start do, and how a pad drives the two forms before the
//! frame (Add a server, Sign in). Spec §4's controller map; the pad-to-input mapping itself is
//! [`super::ui_input`]. No GPUI: the view reads which element has focus and hands its id here.
//!
//! - **X** plays the focused game: a library or Home tile, a More like this tile, the hero, or the
//!   game page's own controls. Nothing anywhere else, and nothing on a build that cannot play
//!   (a browse-only build offers no Play to press). A tile plays as its Play does (the server's
//!   own pick); the game page plays what its settings line says, as P does.
//! - **Y** goes to Search: the strip's search field, which opens the palette (as ⌘3 and ⌘K).
//! - **Menu / Start** is the focused game's actions. The app has no tile menu to open, so this is
//!   the one tile action A and X do not already cover: the favourite heart. A opens the game's
//!   page (Details), X plays, Menu / Start toggles the heart; on the game page it is the same
//!   heart. Nothing on anything that is not a game.
//! - **The forms** (Saved servers and its remove confirmation, Add a server, Sign in) are one column of their fields and buttons: the d-pad or stick moves focus
//!   (Up and Left go to the previous control, Down and Right to the next), A presses a button, or
//!   puts the cursor in a field (typing on a keyboard goes on working), B goes back as the form's
//!   Back does. There is no on-screen keyboard (couch mode, later).

use quasar_client_core::player::AuthenticationState;
use uuid::Uuid;

use super::spatial::Direction;
use super::ui_input::UiInput;
use super::{AppModel, FocusTarget, UiCommand};
use crate::elements::{self, Target};
use crate::screens::{AddStep, Screen};

impl AppModel {
    /// The game the focused element `id` stands for: a tile (its open, its heart, its Play), the
    /// Home hero, or a control of the game page on screen.
    fn pad_game(&self, id: &str) -> Option<Uuid> {
        match Target::parse(id)? {
            Target::Open(app_id)
            | Target::Launch(app_id)
            | Target::Favourite(app_id)
            | Target::HomeTile(_, app_id)
            | Target::HomeTileLaunch(_, app_id) => Some(app_id),
            Target::Fixed(elements::HOME_HERO_LAUNCH | elements::HOME_HERO_OPEN) => {
                self.featured_app()
            }
            Target::Fixed(
                elements::GAME_LAUNCH
                | elements::GAME_FAVOURITE
                | elements::GAME_SETTINGS_CHANGE
                | elements::GAME_SETTINGS_RETRY
                | elements::GAME_SETTINGS_RECOMMENDED,
            ) => self.game_on_screen().ok(),
            _ => None,
        }
    }

    /// X on the focused element `focused`: Play its game. Whether anything happened.
    pub fn pad_play(&mut self, focused: &str) -> bool {
        // A browse-only build has no Play to press: never on a target that cannot play.
        if !self.can_play || !self.frame_showing() || self.palette_open() {
            return false;
        }
        let Some(app_id) = self.pad_game(focused) else {
            return false;
        };
        let on_the_stage = matches!(
            Target::parse(focused),
            Some(Target::Fixed(
                elements::HOME_HERO_LAUNCH | elements::HOME_HERO_OPEN
            ))
        );
        let on_its_page = self.game_on_screen().is_ok_and(|page| page == app_id);
        // Its Cancel gives focus back to the control X was pressed on (#106): the tile (never its
        // Play, drawn only on a focused or hovered tile), the stage, or the page's Play.
        let pressed = if on_its_page && !on_the_stage {
            elements::GAME_LAUNCH.to_owned()
        } else {
            super::game::pressed_control(focused)
        };
        let played = self.pressing_play(Some(pressed), |model| {
            if on_the_stage {
                // Play, or Continue playing a live session (U9).
                model.hero_play()
            } else if on_its_page {
                model.game_play(app_id)
            } else {
                // A tile: the person's default for the game (owner review 2026-11-25).
                model.tile_play(app_id)
            }
        });
        match played {
            Ok(()) => true,
            Err(refused) => {
                crate::log_line!("photon: the controller's Play did nothing: {refused}");
                false
            }
        }
    }

    /// Menu / Start on the focused element `focused`: the game's actions (its favourite heart).
    /// Whether anything happened.
    pub fn pad_game_actions(&mut self, focused: &str) -> bool {
        if !self.frame_showing() || self.palette_open() {
            return false;
        }
        let Some(app_id) = self.pad_game(focused) else {
            return false;
        };
        match self.toggle_favourite(app_id) {
            Ok(()) => true,
            Err(refused) => {
                crate::log_line!("photon: the controller's favourite did nothing: {refused}");
                false
            }
        }
    }

    /// Y: go to Search, the strip's field (it opens the palette; one already open stays).
    pub(super) fn pad_focus_search(&mut self) {
        self.account_menu = false;
        if !self.palette_open() {
            self.open_palette();
        }
        // Y is the pad's: Search is typed with the on-screen keyboard, open at once (desktop
        // and Couch mode alike).
        self.keyboard_open_for_pad(crate::elements::PALETTE_SEARCH);
    }

    // --- the forms before the frame ----------------------------------------------------------

    /// A screen before the frame is what the window shows: saved servers, add a server, sign in.
    pub(super) fn form_showing(&self) -> bool {
        match self.runtime() {
            None => true,
            Some(runtime) => !matches!(
                runtime.snapshot().state.authentication,
                AuthenticationState::SignedIn { .. }
            ),
        }
    }

    /// One controller input on a form: focus walks the column of its fields and buttons, A presses,
    /// B goes back. Nothing else means anything here.
    pub(super) fn form_ui_input(&mut self, input: UiInput) {
        self.pad_focus = true;
        match input {
            UiInput::Move(Direction::Up | Direction::Left) => {
                self.ui_commands.push(UiCommand::Move(Direction::Up));
            }
            UiInput::Move(Direction::Down | Direction::Right) => {
                self.ui_commands.push(UiCommand::Move(Direction::Down));
            }
            UiInput::Activate => self.ui_commands.push(UiCommand::Activate),
            UiInput::Back => {
                self.form_back();
            }
            UiInput::PreviousSection
            | UiInput::NextSection
            | UiInput::Play
            | UiInput::FocusSearch
            | UiInput::GameActions
            | UiInput::Guide => {}
        }
    }

    /// Escape on a form. The same Back as B, except that a sign-in in flight keeps its screen
    /// (the view also ignores Escape while a field has focus: there it is the field's). Returns
    /// whether it did anything.
    pub fn form_escape(&mut self) -> bool {
        if matches!(self.screen(), Screen::SignIn(sign_in) if sign_in.signing_in) {
            return false;
        }
        self.form_back()
    }

    /// B on a form: what its Back does: the certificate dialog's and the LAN warning's Back, the
    /// address form's way to the saved servers (when there are some), the sign-in's Change
    /// server. Escape is the same call from a form's buttons (`form_escape`), and the dialogs'
    /// own Escape is their Back. Returns whether there was anything to go back from.
    pub fn form_back(&mut self) -> bool {
        match self.screen() {
            Screen::Servers(servers) if servers.confirm_remove.is_some() => self.cancel_remove(),
            Screen::AddServer(add) => match add.step {
                AddStep::Review(_) | AddStep::LanWarning { .. } => self.back(),
                AddStep::Entry { .. } if add.has_saved_servers => self.change_server(),
                AddStep::Checking { .. } | AddStep::OtherServer { .. } => {
                    return self.cancel_held_launch();
                }
                AddStep::Entry { .. } => return false,
            },
            Screen::SignIn(_) => self.change_server(),
            _ => return false,
        }
        true
    }

    /// A on the focused element `id` of a form: a button is pressed as its click does; a field
    /// takes the cursor (the view moves focus to it), the checkbox toggles.
    pub(super) fn form_activate(&mut self, id: &str) -> Result<(), String> {
        match Target::parse(id) {
            Some(Target::ServerOpen(server)) => {
                self.open_server(server);
                return Ok(());
            }
            Some(Target::ServerRemove(server)) => {
                self.ask_remove(server);
                return Ok(());
            }
            _ => {}
        }
        match id {
            elements::SERVERS_ADD => self.add_server(),
            elements::REMOVE_CONFIRM => self.confirm_remove(),
            elements::REMOVE_CANCEL => self.cancel_remove(),
            elements::ADD_SERVER_ADDRESS => self.want_focus = Some(FocusTarget::Address),
            elements::SIGN_IN_EMAIL => self.want_focus = Some(FocusTarget::Email),
            elements::SIGN_IN_PASSWORD => self.want_focus = Some(FocusTarget::Password),
            elements::SIGN_IN_REMEMBER => self.remember_changed(!self.remember_password),
            elements::ADD_SERVER_SUBMIT => self.submit_address(),
            elements::ADD_SERVER_CANCEL_LAUNCH => {
                self.cancel_held_launch();
            }
            elements::ADD_SERVER_SWITCH => self.switch_for_launch(),
            elements::ADD_SERVER_DETAILS => {
                self.toggle_entry_details();
            }
            elements::ADD_SERVER_SAVED_SERVERS | elements::SIGN_IN_CHANGE_SERVER => {
                self.change_server();
            }
            elements::CERTIFICATE_TRUST => self.trust_certificate(),
            elements::CERTIFICATE_BACK | elements::LAN_BACK => self.back(),
            elements::LAN_ACCEPT => self.accept_lan(),
            elements::SIGN_IN_SUBMIT => self.sign_in(),
            elements::ALERT_NOT_REMEMBERED_DISMISS => self.dismiss_not_remembered(),
            other => return Err(format!("\"{other}\" is not a control of this form")),
        }
        Ok(())
    }
}
