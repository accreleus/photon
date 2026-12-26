//! `?fixture=NAME` (feature `fixtures`): one of photon's fixed screen states, drawn as the macOS
//! snapshot renderer draws it (`shells/photon/src/snapshot.rs`), with no control plane. For the
//! measurements and the browser checks.

use gpui::{App, Context, FocusHandle, IntoElement, Render, Window};
use photon::fixtures::{self, Focused};
use photon::screens::{self, Actions, Chrome, Focus, Ring, Screen, Ui};
use photon::view;

pub struct FixtureView {
    screen: Screen,
    ui: Ui,
    focus_target: Option<FocusHandle>,
    first: bool,
}

impl Render for FixtureView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        photon::theme::sync_layout(photon::theme::Layout::DESKTOP, window, cx);
        photon::theme::set_viewport(window.viewport_size(), cx);
        photon::theme::sync(
            cx,
            photon::design::Appearance::Dark,
            self.screen.is_session(),
        );
        if let Some(target) = self.focus_target.take() {
            window.defer(cx, move |window, cx| window.focus(&target, cx));
        }
        if self.first {
            self.first = false;
            window.on_next_frame(|_, _| crate::page::ready("fixture"));
        }
        crate::foot::above(
            screens::render(&self.screen, &self.ui, cx),
            self.screen.is_session(),
            crate::foot::out_of_sight(&self.screen, window),
        )
    }
}

/// The view for fixture `name`, or `None` when there is none by that name.
pub fn view(name: &str, cx: &mut App) -> Option<FixtureView> {
    let fixture = fixtures::all().into_iter().find(|f| f.name == name)?;
    let appearance = photon::theme::sync(
        cx,
        photon::design::Appearance::Dark,
        fixture.screen.is_session(),
    );
    let focused = fixture.focused;
    let screen = fixture.screen.clone();
    let ui = Ui {
        actions: Actions::inert(),
        focus: Focus::new(cx),
        chrome: Chrome::macos(),
        form: photon::device::Form::Desktop,
        ring: Ring {
            appearance,
            strip_faded: match focused {
                Focused::Element(id) => view::strip_faded(&screen, Some(id)),
                _ => false,
            },
            ..match focused {
                Focused::Element(id) => Ring::on(id),
                _ => Ring::none(),
            }
        },
        // No file system: the fixture art is not read, tiles draw their placeholders.
        art: Default::default(),
        keyboard: fixtures::keyboard(name),
    };
    let focus_target = match focused {
        Focused::Nothing => None,
        Focused::Address => Some(ui.focus.address.clone()),
        Focused::Email => Some(ui.focus.email.clone()),
        Focused::Remember => Some(ui.focus.remember.clone()),
        Focused::Dialog => Some(ui.focus.dialog.clone()),
        Focused::Element(id) => Some(gpui_ui_kit::Button::focus_handle_for(
            gpui::SharedString::from(id),
            cx,
        )),
    };
    Some(FixtureView {
        screen,
        ui,
        focus_target,
        first: true,
    })
}
