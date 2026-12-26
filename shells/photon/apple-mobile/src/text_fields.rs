//! The focused text field as gpui-ios's native text input takes it: which one it is, its accessible
//! name, and the system keyboard for it. Whether it is a secure one is not said here: gpui-ios asks
//! the kit (`gpui_ui_kit::secure_text_input`). Host-testable (`tests/text_fields.rs`).

use gpui::{AnyElement, App, Window};
use gpui_ios::{FocusedTextField, KeyboardType, TextFieldTraits};
use photon::elements::{self, Keyboard};
use photon::screens::{self, Screen, Ui};
use photon::view;

/// The text field `id` of `screen`, or `None` when `screen` draws no such field.
pub fn focused(screen: &Screen, id: &str, incarnation: u64) -> Option<FocusedTextField> {
    let element = elements::text_fields(screen)
        .into_iter()
        .find(|element| element.id == id)?;
    let keyboard = elements::keyboard_for(screen, id)?;
    Some(FocusedTextField {
        traits: traits(keyboard),
        id: element.id,
        incarnation,
        label: element.label,
    })
}

/// The system keyboard for a field that asks for `keyboard`.
fn traits(keyboard: Keyboard) -> TextFieldTraits {
    TextFieldTraits {
        keyboard: match keyboard {
            Keyboard::Url => KeyboardType::URL,
            Keyboard::Email => KeyboardType::EmailAddress,
            Keyboard::Secure | Keyboard::Text => KeyboardType::Default,
        },
        prose: keyboard == Keyboard::Text,
    }
}

/// Counts the forms a field can be in. A form replaced by another with the same field ids (sign-in
/// for one server, then for another) makes its fields other fields (`FocusedTextField::incarnation`).
#[derive(Default)]
pub struct Forms {
    form: Option<Form>,
    count: u64,
}

type Form = (
    std::mem::Discriminant<Screen>,
    Option<std::mem::Discriminant<photon::screens::Page>>,
    String,
);

impl Forms {
    /// Draw `screen`, and name its focused text field to gpui-ios: any of them (the forms', library
    /// search, the palette, the Account page's), by the shared lookup the Edit menu uses. Whether
    /// there is one. `form_ends` is the model's count of ended forms (`AppModel::form_ends`), the
    /// one its screen's actions were made with. The one way this app draws a screen, so that no
    /// field goes unnamed.
    pub fn render(
        &mut self,
        screen: &Screen,
        ui: &Ui,
        form_ends: u64,
        window: &mut Window,
        cx: &mut App,
    ) -> (AnyElement, bool) {
        let incarnation = self.incarnation(screen);
        let field = view::focused_text_field(screen, &ui.focus, window, cx)
            .and_then(|id| focused(screen, &id, incarnation));
        let has_focus = field.is_some();
        gpui_ios::set_focused_text_field(window, field);
        gpui_ios::set_text_form(window, form_ends);
        (screens::render(screen, ui, cx), has_focus)
    }

    /// The count for what `screen` shows.
    pub fn incarnation(&mut self, screen: &Screen) -> u64 {
        let form = (
            std::mem::discriminant(screen),
            match screen {
                Screen::Frame(frame) => Some(std::mem::discriminant(&frame.page)),
                _ => None,
            },
            match screen {
                Screen::SignIn(sign_in) => sign_in.server.clone(),
                _ => String::new(),
            },
        );
        if self.form.as_ref() != Some(&form) {
            self.form = Some(form);
            self.count += 1;
        }
        self.count
    }
}
