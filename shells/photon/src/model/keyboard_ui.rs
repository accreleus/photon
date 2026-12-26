//! The on-screen keyboard on the model (`model::keyboard` holds the grid's rules): it opens on a
//! text field a controller's A presses, in Couch mode and on the desktop alike (council round 1:
//! a pad has no keys to type with), and on the palette's field when Y opens it; in Couch mode a
//! click or the pilot's press opens it too. Every change
//! goes to the field through the call a keystroke on it makes, and Done submits where Return
//! would. GPUI-free.

use zeroize::Zeroizing;

use super::keyboard::{Field, Input, Keyboard, KeyboardView, Outcome};
use super::ui_input::UiInput;
use super::{AppModel, FocusTarget};
use crate::elements::{self, ElementKind};

impl AppModel {
    /// The text field `id` on the screen now, enabled, as the keyboard takes it.
    fn keyboard_field(&self, id: &str) -> Option<Field> {
        elements::elements(&self.screen())
            .into_iter()
            .find(|element| element.id == id && element.enabled)
            .and_then(|element| match element.kind {
                ElementKind::TextField | ElementKind::SecureField => Some(Field {
                    secure: element.kind == ElementKind::SecureField,
                    label: element.label,
                    id: element.id,
                }),
                _ => None,
            })
    }

    /// What the field `id` holds now. Wiped when dropped: it may be a password.
    fn field_text(&self, id: &str) -> Zeroizing<String> {
        Zeroizing::new(match id {
            elements::ADD_SERVER_ADDRESS => self.fields.address.clone(),
            elements::SIGN_IN_EMAIL => self.fields.email.clone(),
            elements::SIGN_IN_PASSWORD => self.password.to_string(),
            elements::LIBRARY_SEARCH => self.library.choices.query.clone(),
            elements::PALETTE_SEARCH => self
                .library
                .palette
                .as_ref()
                .map(|palette| palette.query.clone())
                .unwrap_or_default(),
            // The rename dialog starts from its draft (the device's name as it stands).
            super::account::RENAME_FIELD => match &self.account.dialog {
                Some(super::account::DialogState::Rename { draft, .. }) => draft.clone(),
                _ => String::new(),
            },
            // Account's passwords: what is typed there so far (from the keyboard too), so the
            // first key does not wipe it.
            super::account::PASSWORD_CURRENT => self.account.password.current.to_string(),
            super::account::PASSWORD_NEW => self.account.password.new.to_string(),
            super::account::PASSWORD_CONFIRM => self.account.password.confirm.to_string(),
            // Described `text` settings start from their current draft or saved value.
            other => match super::account::described::parse_press(other) {
                Some(super::account::described::Press::Main(binding)) => {
                    self.described_text(binding)
                }
                _ => String::new(),
            },
        })
    }

    /// In the TV layout (an Apple TV, Couch mode), A or Select on a text field opens the keyboard
    /// on it instead of the caret. Whether it
    /// did (the press is then the keyboard's).
    pub(super) fn keyboard_open_on(&mut self, id: &str) -> bool {
        self.tv_layout() && self.keyboard_open_for_pad(id)
    }

    /// A controller's press: on a text field it opens the keyboard on it in either form (a pad
    /// has no keys to type with on the desktop either: sign-in, the server address, search).
    /// Whether it did.
    pub(super) fn keyboard_open_for_pad(&mut self, id: &str) -> bool {
        let Some(field) = self.keyboard_field(id) else {
            return false;
        };
        let text = self.field_text(id);
        self.keyboard = Some(Keyboard::open(field, &text));
        self.pad_focus = true;
        self.edits += 1;
        // Its key context (arrows, Return, Escape, typing) is the view's dialog handle.
        self.want_focus = Some(FocusTarget::Dialog);
        true
    }

    /// A controller's A on the element `id` (the view's `UiCommand::Activate`): a text field
    /// opens the on-screen keyboard on it, Couch mode or not; the strip's search field opens the
    /// palette with the keyboard on its field; anything else is pressed as a click would.
    pub fn pad_activate(&mut self, id: &str) -> Result<(), String> {
        if self.keyboard_open_for_pad(id) {
            return Ok(());
        }
        self.activate(id)?;
        if id == elements::FRAME_SEARCH && self.palette_open() {
            self.keyboard_open_for_pad(elements::PALETTE_SEARCH);
        }
        Ok(())
    }

    /// The keyboard is open on a field still on screen.
    pub fn keyboard_open(&self) -> bool {
        self.keyboard_view().is_some()
    }

    /// The keyboard as drawn, while it is open on a field still on screen.
    pub fn keyboard_view(&self) -> Option<KeyboardView> {
        let keyboard = self.keyboard.as_ref()?;
        self.keyboard_field(&keyboard.field().id)?;
        Some(keyboard.view())
    }

    /// A controller input while the keyboard is open: its own (`model::keyboard`).
    pub(super) fn keyboard_ui_input(&mut self, input: UiInput) {
        let input = match input {
            UiInput::Move(direction) => Input::Move(direction),
            UiInput::Activate => Input::Press,
            UiInput::Back => Input::Back,
            UiInput::Play => Input::Space,
            UiInput::FocusSearch | UiInput::GameActions => Input::Done,
            UiInput::PreviousSection => Input::Shift,
            UiInput::NextSection => Input::Symbols,
            UiInput::Guide => Input::Close,
        };
        self.keyboard_input(input);
    }

    /// One input to the open keyboard (a controller's, or a key from the view's key context).
    pub fn keyboard_input(&mut self, input: Input) {
        // A field that left the screen (a sign-in finished, the palette closed) takes nothing.
        if !self.keyboard_open() {
            self.keyboard = None;
            return;
        }
        let Some(keyboard) = self.keyboard.as_mut() else {
            return;
        };
        let outcome = keyboard.input(input);
        let id = keyboard.field().id.clone();
        self.edits += 1;
        match outcome {
            Outcome::Moved => {}
            Outcome::Typed => {
                // A copy for the field's call, wiped once it is made (it may be a password).
                let text = Zeroizing::new(keyboard.text().to_owned());
                self.write_field(&id, &text);
            }
            Outcome::Closed => self.close_keyboard(&id, false),
            Outcome::Done => self.close_keyboard(&id, true),
        }
    }

    /// The text into the field `id`, through the call its keystroke makes.
    fn write_field(&mut self, id: &str, text: &str) {
        match id {
            elements::ADD_SERVER_ADDRESS => self.address_changed(text),
            elements::SIGN_IN_EMAIL => self.email_changed(text),
            elements::SIGN_IN_PASSWORD => self.password_changed(text),
            elements::LIBRARY_SEARCH => self.library_query_changed(text),
            elements::PALETTE_SEARCH => self.palette_query_changed(text),
            account => self.account_field_changed(account, text),
        }
    }

    /// Close the keyboard (focus back on its field, or on to the next one). For a described
    /// `text` setting, Cancel/Back (`!done`) restores the value the field had when the keyboard
    /// opened, while Done keeps and saves it (surfacing any refusal on the section status line).
    /// Other fields keep their typed text on close and submit on Done where Return would.
    fn close_keyboard(&mut self, id: &str, done: bool) {
        let keyboard = self.keyboard.take();
        let back = match id {
            elements::ADD_SERVER_ADDRESS => FocusTarget::Address,
            elements::SIGN_IN_EMAIL if done => FocusTarget::Password,
            elements::SIGN_IN_EMAIL => FocusTarget::Email,
            elements::SIGN_IN_PASSWORD => FocusTarget::Password,
            other => FocusTarget::Element(other.to_owned()),
        };
        // On a phone or a tablet the palette's field takes the focus only where a key opened the
        // palette (`view::touch_takes_focus`). Asked for here, it would raise the system's keyboard.
        let palette = id == elements::PALETTE_SEARCH && super::touch::touch_form(self.form());
        self.want_focus = (!palette).then_some(back);
        if !done {
            if let Some(super::account::described::Press::Main(_)) =
                super::account::described::parse_press(id)
            {
                if let Some(keyboard) = keyboard {
                    let initial = Zeroizing::new(keyboard.initial().to_owned());
                    self.account_field_changed(id, &initial);
                }
            }
            return;
        }
        match id {
            elements::ADD_SERVER_ADDRESS => self.submit_address(),
            elements::SIGN_IN_PASSWORD => self.sign_in(),
            // The palette's first result is selected: the d-pad walks the rows from here.
            elements::PALETTE_SEARCH => {}
            // The dialog's Save, which moves the focus on. An empty name is refused, as an empty
            // password is: the dialog stays, with the focus back in its field.
            super::account::RENAME_FIELD => {
                let _ = self.rename();
            }
            other => {
                if let Some(super::account::described::Press::Main(binding)) =
                    super::account::described::parse_press(other)
                {
                    if let Err(reason) = self.save_described_text(binding) {
                        let section = self.described_section(binding);
                        let message = match reason.as_str() {
                            "a save is still out" => {
                                "Could not save: a save is already in flight.".to_owned()
                            }
                            _ => format!("Could not save: {reason}."),
                        };
                        self.account
                            .say(section, super::account::Tone::Error, message);
                    }
                }
            }
        }
    }

    /// Leaving Couch mode closes the keyboard (the text stays as typed).
    pub(super) fn keyboard_drop(&mut self) {
        self.keyboard = None;
    }

    /// Drop the keyboard if it is open on one of `fields`: the keyboard goes with the form,
    /// and its copy of the field's text is wiped as it goes.
    pub(super) fn keyboard_drop_on(&mut self, fields: &[&str]) {
        if self
            .keyboard
            .as_ref()
            .is_some_and(|keyboard| fields.contains(&keyboard.field().id.as_str()))
        {
            self.keyboard = None;
        }
    }
}
