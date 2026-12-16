//! The action kit (#13, L2): the one way a view draws a registry action, and the only place an
//! action's colour is read.
//!
//! A view names the action ([`ActionId`]) and where it acts (its [`Target`]); the kit reads the
//! action's role, tone and words from the registry (`core::ui`, generated from
//! `design/semantics.json`), draws the button from the design tokens, and presses it through the
//! model's element-id dispatch (`Actions::activate`): a view passes no callback and cannot reach
//! one. What it returns ([`ActionButton`]) can be placed but not restyled.
//!
//! Route (docs/design/decisions.md, D6): buttons are hand-built here, with the toolkit used only
//! for focus handles (`Button::focus_handle_for`) and the accessibility node, as the bar, the
//! account page and the library already were. The toolkit's own `Button` reads its colours from
//! the toolkit theme, a second colour source this kit exists to remove.
//!
//! Controls that are not registry actions (Open, Continue, Back, Save, Close) take the same body
//! through [`button`] and [`disclosure`]: always neutral, never a role.
//!
//! While drawing, the kit records each action control's element id, action, role, words and ink
//! (`theme::record_action`, snapshot and automation builds): the guardrail tests and the automation
//! element export read what was drawn, not a second table.

use std::rc::Rc;

use gpui::{prelude::*, App, FontWeight, SharedString};
use quasar_client_core::ui::{ActionId, LabelContext, Role, TargetKind, Tone};
use uuid::Uuid;

use super::game_view::panel_control;
use super::library_view::{control_expanded, ringed};
use super::{Cb, Ui};
use crate::elements;
use crate::glyphs::Glyph;
use crate::model::account;
use crate::theme::PointerHover as _;
use crate::theme::{self, color, len, metrics, text_len, tokens};

/// How a control is shaped and where it sits, beyond what its action says. Views set these on
/// the target; none of them is a colour or a role.
#[derive(Debug, Clone, Default)]
pub struct Shape {
    tall: bool,
    glass: bool,
    cycle: Option<Rc<Vec<String>>>,
}

/// The shape options every target takes.
macro_rules! shape_options {
    () => {
        /// At the Play pair's size (`PLAY_H`, `PLAY_MIN_W`): a card's buttons.
        pub fn tall(mut self) -> Self {
            self.shape.tall = true;
            self
        }

        /// A neutral control over a session surface (the loader, the stage): on the glass's
        /// control fill and hairline, so it reads over any art. A destructive one is unchanged.
        pub fn glass(mut self) -> Self {
            self.shape.glass = true;
            self
        }

        /// In a modal panel whose Tab and Shift-Tab walk `cycle` (element ids, in order).
        pub fn cycle(mut self, cycle: &Rc<Vec<String>>) -> Self {
            self.shape.cycle = Some(Rc::clone(cycle));
            self
        }
    };
}

/// Where an action acts: the control's element id, and what the action is pressed for.
pub trait Target {
    /// The kind of target the action must take (the registry's `target`).
    const KIND: TargetKind;
    /// The drawn control's element id.
    fn element_id(&self) -> SharedString;
    /// Which of the action's labels this place shows.
    fn words(&self) -> LabelContext {
        LabelContext::Default
    }
    /// Its state: (enabled, pending).
    fn state(&self) -> (bool, bool) {
        (true, false)
    }
    /// Its size and place.
    fn shape(&self) -> Shape {
        Shape::default()
    }
}

/// An action on what is on screen, drawn as the control `element`.
#[derive(Debug, Clone)]
pub struct At {
    element: SharedString,
    words: LabelContext,
    enabled: bool,
    pending: bool,
    shape: Shape,
}

impl At {
    pub fn new(element: impl Into<SharedString>) -> Self {
        At {
            element: element.into(),
            words: LabelContext::Default,
            enabled: true,
            pending: false,
            shape: Shape::default(),
        }
    }

    /// The action's words in `context` (a card's "Launch again", the device card's "Sign out of
    /// this Mac").
    pub fn words(mut self, context: LabelContext) -> Self {
        self.words = context;
        self
    }

    /// Not pressable.
    pub fn enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }

    /// In flight: its pending words ("Ending…"), not pressable.
    pub fn pending(mut self, pending: bool) -> Self {
        self.pending = pending;
        self
    }

    shape_options!();
}

impl Target for At {
    const KIND: TargetKind = TargetKind::None;

    fn element_id(&self) -> SharedString {
        self.element.clone()
    }

    fn words(&self) -> LabelContext {
        self.words
    }

    fn state(&self) -> (bool, bool) {
        (self.enabled, self.pending)
    }

    fn shape(&self) -> Shape {
        self.shape.clone()
    }
}

/// A row target: the row's id and the control's element id there.
macro_rules! row_target {
    ($(#[$doc:meta])* $name:ident, $kind:ident) => {
        $(#[$doc])*
        #[derive(Debug, Clone)]
        pub struct $name {
            id: Uuid,
            element: SharedString,
            words: LabelContext,
            pending: bool,
            shape: Shape,
        }

        impl $name {
            pub fn new(id: Uuid, element: impl Into<SharedString>) -> Self {
                $name {
                    id,
                    element: element.into(),
                    words: LabelContext::Default,
                    pending: false,
                    shape: Shape::default(),
                }
            }

            /// The row this acts on.
            pub fn id(&self) -> Uuid {
                self.id
            }

            /// The action's words in `context` (a confirm dialog's).
            pub fn words(mut self, context: LabelContext) -> Self {
                self.words = context;
                self
            }

            /// In flight on this row: its pending words, not pressable.
            pub fn pending(mut self, pending: bool) -> Self {
                self.pending = pending;
                self
            }

            shape_options!();
        }

        impl Target for $name {
            const KIND: TargetKind = TargetKind::$kind;

            fn element_id(&self) -> SharedString {
                self.element.clone()
            }

            fn words(&self) -> LabelContext {
                self.words
            }

            fn state(&self) -> (bool, bool) {
                (!self.pending, self.pending)
            }

            fn shape(&self) -> Shape {
                self.shape.clone()
            }
        }
    };
}

row_target!(
    /// One device row (Account > Devices).
    DeviceRow,
    Device
);
row_target!(
    /// One saved server row.
    ServerRow,
    Server
);

/// A control that is not a registry action (Open, Continue, Back, Save, Close): drawn as the
/// control `element`, always neutral. What it is called, and how prominent, the caller says to
/// [`button`] and [`disclosure`]; a role it cannot, so it can never be destructive.
#[derive(Debug, Clone)]
pub struct Plain {
    element: SharedString,
    enabled: bool,
    shape: Shape,
}

impl Plain {
    pub fn new(element: impl Into<SharedString>) -> Self {
        Plain {
            element: element.into(),
            enabled: true,
            shape: Shape::default(),
        }
    }

    /// Not pressable.
    pub fn enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }

    shape_options!();
}

/// A drawn action control: placed by a view, never restyled.
pub struct ActionButton(gpui::Div);

impl IntoElement for ActionButton {
    type Element = <gpui::Div as IntoElement>::Element;

    fn into_element(self) -> Self::Element {
        self.0.into_element()
    }
}

/// How an action looks: the tokens its role and tone resolve to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Style {
    pub fill: u32,
    pub line: Option<u32>,
    pub ink: u32,
    pub hover_fill: Option<u32>,
    pub hover_line: Option<u32>,
}

/// The style an action resolves to. A destructive action is drawn in the danger colour whatever
/// its tone; a neutral one by its tone ([`tone_style`]).
pub fn style(id: ActionId) -> Style {
    let spec = id.spec();
    match spec.role() {
        Role::Destructive => Style {
            fill: tokens::DANGER_BG,
            line: Some(tokens::DANGER_LINE),
            ink: tokens::DANGER_TEXT,
            hover_fill: None,
            hover_line: Some(tokens::DANGER),
        },
        Role::Neutral => tone_style(spec.tone(), false),
    }
}

/// How a neutral control of `tone` looks: the Play pair (primary) or the quiet control
/// (secondary), the latter on the glass's fill and hairline when `glass`.
pub fn tone_style(tone: Tone, glass: bool) -> Style {
    match (tone, glass) {
        (Tone::Primary, _) => Style {
            fill: tokens::PLAY_FILL,
            line: None,
            ink: tokens::PLAY_INK,
            hover_fill: Some(tokens::TEXT),
            hover_line: None,
        },
        (Tone::Secondary, false) => Style {
            fill: tokens::SURF_CONTROL,
            line: Some(tokens::LINE_2),
            ink: tokens::TEXT,
            hover_fill: None,
            hover_line: Some(tokens::LINE_3),
        },
        (Tone::Secondary, true) => Style {
            fill: tokens::GLASS_CONTROL,
            line: Some(tokens::GLASS_BORDER),
            ink: tokens::TEXT,
            hover_fill: None,
            hover_line: Some(tokens::LINE_3),
        },
    }
}

/// The ink a glyph or a menu item drawing action `id` takes: the danger colour for a destructive
/// action, else `neutral` (the HUD's bar ink, the menu's). Private to the kit so views cannot
/// build action controls outside the kit's opaque constructors.
fn ink(id: ActionId, neutral: u32) -> u32 {
    match id.spec().role() {
        Role::Destructive => tokens::DANGER_TEXT,
        Role::Neutral => neutral,
    }
}

/// The hover fill such a control takes: [`ink`]'s counterpart. Private to the kit.
fn hover_fill(id: ActionId, neutral: u32) -> u32 {
    match id.spec().role() {
        Role::Destructive => tokens::DANGER_BG,
        Role::Neutral => neutral,
    }
}

/// The action's words in `words`, with `{this}` filled in for the form ("this Mac").
pub fn label(id: ActionId, words: LabelContext, ui: &Ui) -> String {
    id.spec().label_in(words).replace("{this}", ui.form.noun())
}

/// Record that the control `element` drew action `id` with `label` in `ink` (snapshot and
/// automation builds): what the guardrails and the element export read. Private to the kit.
fn record(element: &str, id: ActionId, label: &str, ink: u32) {
    theme::record_ink(element, ink);
    theme::record_action(element, id, label);
}

/// Whether `element` matches a UUID-parameterised id built by the same constructor that produced
/// `sample` using `Uuid::nil()`. Deriving the prefix and suffix from the constructor keeps this
/// guard in lockstep with the real element ids.
fn matches_uuid_template(element: &str, sample: &str) -> bool {
    let nil = uuid::Uuid::nil().to_string();
    let Some((prefix, suffix)) = sample.split_once(&nil) else {
        return false;
    };
    element
        .strip_prefix(prefix)
        .and_then(|rest| rest.strip_suffix(suffix))
        .is_some_and(|mid| uuid::Uuid::parse_str(mid).is_ok())
}

/// Reject any attempt to draw a registered action (by id, known destructive element id, or
/// destructive label) through a neutral plain-button constructor.
fn assert_not_registered_action(element: &str, label: &str) {
    for &id in ActionId::ALL {
        assert!(
            element != id.as_str(),
            "plain kit button cannot carry registered action element id {element:?}; use kit::action_button"
        );
    }
    let nil = uuid::Uuid::nil();
    let reserved_destructive_element = element == elements::SESSION_END
        || element == elements::FRAME_SIGN_OUT
        || element == elements::REMOVE_CONFIRM
        || element == account::CONFIRM_OK
        || matches_uuid_template(element, &elements::server_remove(nil))
        || matches_uuid_template(element, &account::device_id(nil, "revoke"))
        || matches_uuid_template(element, &account::device_id(nil, "sign-out"))
        || matches_uuid_template(element, &account::session_id(nil, "end"));
    assert!(
        !reserved_destructive_element,
        "plain kit button cannot carry destructive action element id {element:?}; use kit::action_button"
    );

    let trimmed = label.trim().to_lowercase();
    for &id in ActionId::ALL {
        if id.spec().role() != Role::Destructive {
            continue;
        }
        for raw in id.spec().labels() {
            if let Some((prefix, _)) = raw.split_once("{this}") {
                let prefix = prefix.trim().to_lowercase();
                assert!(
                    !trimmed.starts_with(&prefix),
                    "plain kit button cannot carry destructive action {id}'s label {label:?}; use kit::action_button"
                );
            } else {
                assert!(
                    trimmed != raw.trim().to_lowercase(),
                    "plain kit button cannot carry destructive action {id}'s label {label:?}; use kit::action_button"
                );
            }
        }
    }
}

/// Draw action `id` acting on `target`.
pub fn action_button<T: Target>(id: ActionId, target: T, ui: &Ui, cx: &mut App) -> ActionButton {
    assert_eq!(
        id.spec().target(),
        T::KIND,
        "{id} takes a {:?} target",
        id.spec().target()
    );
    let element = target.element_id();
    let (enabled, pending) = target.state();
    let enabled = enabled && !pending;
    let words = if pending {
        LabelContext::Pending
    } else {
        target.words()
    };
    let label = label(id, words, ui);
    let mut look = style(id);
    let shape = target.shape();
    if shape.glass && id.spec().role() == Role::Neutral {
        look = tone_style(id.spec().tone(), true);
    }
    record(&element, id, &label, look.ink);
    draw(&element, &label, look, enabled, None, &shape, ui, cx)
}

/// Tooltip surface for [`action_glyph`].
struct GlyphTip(SharedString);

impl gpui::Render for GlyphTip {
    fn render(
        &mut self,
        _: &mut gpui::Window,
        _: &mut gpui::Context<Self>,
    ) -> impl gpui::IntoElement {
        theme::glass(
            theme::GlassLevel::Hud,
            gpui::Corners::all(len(tokens::R_CONTROL)),
        )
        .px(len(tokens::S2))
        .py(len(tokens::S1))
        .text_size(text_len(tokens::T_XS))
        .text_color(color(tokens::TEXT))
        .child(self.0.clone())
    }
}

/// Draw registry action `id` as a HUD glyph pill (e.g. `session.end` on the HUD bar/pill).
/// Colour, hover fill, words and action recording are owned by the kit; the caller gets an opaque
/// [`ActionButton`].
pub fn action_glyph<T: Target>(
    id: ActionId,
    target: T,
    glyph: Glyph,
    tip: &'static str,
    press: Cb,
    ui: &Ui,
    cx: &mut App,
) -> ActionButton {
    use gpui_ui_kit::accessibility::apply_native_accessibility;
    use gpui_ui_kit::{
        AccessibilityExt as _, AccessibilityNode, AriaProps, AriaRole, AriaState, Button,
    };

    assert_eq!(
        id.spec().target(),
        T::KIND,
        "{id} takes a {:?} target",
        id.spec().target()
    );
    let element = target.element_id();
    let (enabled, pending) = target.state();
    let enabled = enabled && !pending;
    let words = if pending {
        LabelContext::Pending
    } else {
        target.words()
    };
    let label = label(id, words, ui);
    let glyph_ink = ink(id, tokens::TEXT_2);
    record(&element, id, &label, glyph_ink);

    let name = {
        let shortcut = tip
            .strip_suffix(')')
            .and_then(|head| head.rfind('(').map(|at| &head[at + 1..]))
            .filter(|keys| !keys.is_empty() && !label.contains(*keys));
        match shortcut {
            Some(keys) => format!("{label} ({keys})"),
            None => label.clone(),
        }
    };
    let props = AriaProps::with_role(AriaRole::Button).maybe_state(!enabled, AriaState::Disabled);
    cx.register_accessible(AccessibilityNode {
        element_id: element.clone().into(),
        label: name.clone().into(),
        props: props.clone(),
    });

    let pill = gpui::div()
        .size(len(theme::hud::ICON_BUTTON))
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .rounded(len(tokens::R_PILL))
        .child(theme::glyph(
            glyph,
            theme::hud::ICON,
            theme::hud::ICON_STROKE,
            glyph_ink,
        ));
    let touch = theme::touch_target(ui.form).map(|size| size.max(theme::hud::ICON_BUTTON));
    let mut body = gpui::div()
        .id(element.clone())
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .rounded(len(tokens::R_PILL))
        .map(|body| match touch {
            Some(size) => body
                .size(len(size))
                .my(-len(theme::centred(size, theme::hud::ICON_BUTTON))),
            None => body.size(len(theme::hud::ICON_BUTTON)),
        })
        .when(!enabled, |body| body.opacity(metrics::DISABLED_OPACITY))
        .child(pill)
        .when(theme::has_pointer(ui.form), |body| {
            body.tooltip(move |_, cx| cx.new(|_| GlyphTip(SharedString::from(tip))).into())
        });
    if enabled {
        let handle = Button::focus_handle_for(element.clone(), cx).tab_stop(true);
        let key_press = Rc::clone(&press);
        let fill = hover_fill(id, tokens::GLASS_CONTROL);
        let remote_space =
            crate::platform::keys::session_menu_keys(crate::platform::keys::Os::current())
                .contains(&"space");
        body = body
            .track_focus_element(&handle)
            .cursor_pointer()
            .hover_pointer(move |style| style.bg(color(fill)))
            .on_click(move |_, window, cx| press(window, cx))
            .on_key_down(move |event: &gpui::KeyDownEvent, window, cx| {
                match event.keystroke.key.as_str() {
                    "enter" => key_press(window, cx),
                    "space" if !remote_space => key_press(window, cx),
                    "tab" if event.keystroke.modifiers.shift => window.focus_prev(cx),
                    "tab" => window.focus_next(cx),
                    _ => return,
                }
                cx.stop_propagation();
            });
    }
    let body = apply_native_accessibility(body, name, &props).accessibility_id(element.clone());
    ActionButton(ringed(&element, tokens::R_PILL, ui, body))
}

/// Draw registry action `id` as a strip/account-menu item (e.g. `account.sign_out` in the account
/// menu). Colour, hover fill, words and action recording are owned by the kit; the caller gets an
/// opaque [`ActionButton`].
pub fn action_menu_item<T: Target>(
    id: ActionId,
    target: T,
    on_click: Cb,
    ui: &Ui,
    cx: &mut App,
) -> ActionButton {
    use gpui_ui_kit::accessibility::apply_native_accessibility;
    use gpui_ui_kit::{
        AccessibilityExt as _, AccessibilityNode, AriaProps, AriaRole, AriaState, Button,
    };

    assert_eq!(
        id.spec().target(),
        T::KIND,
        "{id} takes a {:?} target",
        id.spec().target()
    );
    let element = target.element_id();
    let (enabled, pending) = target.state();
    let enabled = enabled && !pending;
    let words = if pending {
        LabelContext::Pending
    } else {
        target.words()
    };
    let label = label(id, words, ui);
    let props = AriaProps::with_role(AriaRole::Button).maybe_state(!enabled, AriaState::Disabled);
    cx.register_accessible(AccessibilityNode {
        element_id: element.clone().into(),
        label: label.clone().into(),
        props: props.clone(),
    });
    let text = if !enabled {
        tokens::TEXT_4
    } else {
        ink(id, tokens::TEXT_3)
    };
    record(&element, id, &label, text);

    let mut item = gpui::div()
        .id(element.clone())
        .flex()
        .items_center()
        .gap(len(tokens::S2))
        .px(len(tokens::S3))
        .py(len(tokens::S2))
        .rounded(len(tokens::R_CONTROL))
        .text_size(text_len(tokens::T_SM))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(color(text))
        .relative()
        .child(label.clone());
    if enabled {
        let handle = Button::focus_handle_for(element.clone(), cx).tab_stop(true);
        let click = Rc::clone(&on_click);
        let bg = hover_fill(id, tokens::GLASS_CONTROL);
        let hover_ink = ink(id, tokens::TEXT);
        item = item
            .track_focus_element(&handle)
            .cursor_pointer()
            .hover_pointer(move |style| style.bg(color(bg)).text_color(color(hover_ink)))
            .on_click(move |_, window, cx| click(window, cx))
            .on_key_down(move |event: &gpui::KeyDownEvent, window, cx| {
                match event.keystroke.key.as_str() {
                    "enter" | "space" => on_click(window, cx),
                    "tab" if event.keystroke.modifiers.shift => window.focus_prev(cx),
                    "tab" => window.focus_next(cx),
                    _ => return,
                }
                cx.stop_propagation();
            });
    }
    let item = apply_native_accessibility(item, label, &props).accessibility_id(element.clone());
    ActionButton(ringed(&element, tokens::R_CONTROL, ui, item))
}

/// Draw a control that is not a registry action, `label` in `tone`. Always neutral.
pub fn button(
    target: Plain,
    label: impl Into<SharedString>,
    tone: Tone,
    ui: &Ui,
    cx: &mut App,
) -> ActionButton {
    let label = label.into();
    assert_not_registered_action(&target.element, &label);
    let look = tone_style(tone, target.shape.glass);
    theme::record_ink(&target.element, look.ink);
    draw(
        &target.element,
        &label,
        look,
        target.enabled,
        None,
        &target.shape,
        ui,
        cx,
    )
}

/// Draw a compact ghost close/dismiss button (e.g. a toast's `×`). Always neutral, never a
/// registry action.
pub fn dismiss_button(
    target: Plain,
    glyph: impl Into<SharedString>,
    aria_label: impl Into<SharedString>,
    ui: &Ui,
    cx: &mut App,
) -> ActionButton {
    let glyph = glyph.into();
    let aria_label = aria_label.into();
    assert_not_registered_action(&target.element, &aria_label);
    assert_not_registered_action(&target.element, &glyph);
    theme::record_ink(&target.element, tokens::TEXT_2);
    let body = gpui::div()
        .flex()
        .items_center()
        .justify_center()
        .px(len(tokens::S3))
        .py(len(tokens::S2))
        .rounded(len(tokens::R_MD))
        .text_size(text_len(tokens::T_BASE))
        .font_weight(FontWeight::MEDIUM)
        .text_color(color(tokens::TEXT_2))
        .when(target.enabled, |body| {
            body.hover_pointer(|style| style.bg(color(tokens::GLASS_CONTROL)))
        })
        .when(!target.enabled, |body| {
            body.opacity(metrics::DISABLED_OPACITY)
        })
        .child(glyph);
    let pressed = control_expanded(
        &target.element,
        &aria_label,
        body,
        false,
        None,
        target.enabled,
        ui,
        cx,
    );
    ActionButton(ringed(&target.element, tokens::R_MD, ui, pressed).key_context("ToolkitButton"))
}

/// Draw a Details toggle (§3.2): a secondary control with its chevron, ▸ closed and ▾ open, and
/// `aria-expanded` saying the same to VoiceOver.
pub fn disclosure(
    target: Plain,
    label: impl Into<SharedString>,
    open: bool,
    ui: &Ui,
    cx: &mut App,
) -> ActionButton {
    let label = label.into();
    assert_not_registered_action(&target.element, &label);
    let look = tone_style(Tone::Secondary, target.shape.glass);
    theme::record_ink(&target.element, look.ink);
    draw(
        &target.element,
        &label,
        look,
        target.enabled,
        Some(open),
        &target.shape,
        ui,
        cx,
    )
}

/// The one body every kit button is drawn as: `look`'s tokens around `label` (and, for a
/// disclosure, its chevron: `open` is `Some`), pressed through the model's element-id dispatch.
#[allow(clippy::too_many_arguments)]
fn draw(
    element: &str,
    label: &str,
    look: Style,
    enabled: bool,
    open: Option<bool>,
    shape: &Shape,
    ui: &Ui,
    cx: &mut App,
) -> ActionButton {
    let body = gpui::div()
        .flex()
        .items_center()
        .justify_center()
        .gap(len(tokens::S2))
        .min_h(len(if shape.tall {
            metrics::PLAY_H
        } else {
            tokens::CONTROL_H
        }))
        .when(shape.tall, |body| body.min_w(len(metrics::PLAY_MIN_W)))
        .px(len(if shape.tall { tokens::S5 } else { tokens::S4 }))
        .rounded(len(tokens::R_MD))
        .text_size(text_len(tokens::T_BASE))
        .font_weight(FontWeight::MEDIUM)
        .whitespace_nowrap()
        .bg(color(look.fill))
        .text_color(color(look.ink))
        .when_some(look.line, |body, line| {
            body.border_1().border_color(color(line))
        })
        .when(enabled, |body| {
            body.hover_pointer(move |style| {
                let style = match look.hover_fill {
                    Some(fill) => style.bg(color(fill)),
                    None => style,
                };
                match look.hover_line {
                    Some(line) => style.border_color(color(line)),
                    None => style,
                }
            })
        })
        .when(!enabled, |body| body.opacity(metrics::DISABLED_OPACITY))
        .when_some(open, |body, open| {
            body.child(theme::glyph(
                if open {
                    Glyph::ChevronDown
                } else {
                    Glyph::ChevronRight
                },
                tokens::HUD_ICON,
                tokens::HUD_ICON_STROKE,
                tokens::TEXT_2,
            ))
        })
        .child(label.to_owned());
    let pressed = match &shape.cycle {
        Some(cycle) => panel_control(element, label, body, false, enabled, cycle, ui, cx),
        None => control_expanded(element, label, body, false, open, enabled, ui, cx),
    };
    // The toolkit's own buttons carried this context so a form's Return (`PhotonForm`) is left
    // to the focused button; the kit's do the same.
    ActionButton(ringed(element, tokens::R_MD, ui, pressed).key_context("ToolkitButton"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_button_allows_ordinary_controls() {
        let id = uuid::Uuid::from_u128(7);
        assert_not_registered_action("add-server.submit", "Continue");
        assert_not_registered_action("remove.cancel", "Cancel");
        assert_not_registered_action("toast.dismiss", "Dismiss");
        assert_not_registered_action(&account::device_id(id, "rename"), "Rename");
        assert_not_registered_action(&account::session_id(id, "resume"), "Resume");
    }

    #[test]
    #[should_panic(expected = "registered action element id")]
    fn plain_button_rejects_registered_action_id() {
        assert_not_registered_action(ActionId::SessionEnd.as_str(), "Close");
    }

    #[test]
    #[should_panic(expected = "destructive action element id")]
    fn plain_button_rejects_destructive_element_id() {
        assert_not_registered_action(elements::FRAME_SIGN_OUT, "Leave");
    }

    #[test]
    #[should_panic(expected = "destructive action element id")]
    fn plain_button_rejects_real_device_revoke_id() {
        let id = uuid::Uuid::from_u128(42);
        assert_not_registered_action(&account::device_id(id, "revoke"), "Continue");
    }

    #[test]
    #[should_panic(expected = "destructive action element id")]
    fn plain_button_rejects_real_device_sign_out_id() {
        let id = uuid::Uuid::from_u128(42);
        assert_not_registered_action(&account::device_id(id, "sign-out"), "Continue");
    }

    #[test]
    #[should_panic(expected = "destructive action element id")]
    fn plain_button_rejects_real_session_end_id() {
        let id = uuid::Uuid::from_u128(99);
        assert_not_registered_action(&account::session_id(id, "end"), "Continue");
    }

    #[test]
    #[should_panic(expected = "destructive action element id")]
    fn plain_button_rejects_real_server_remove_id() {
        let id = uuid::Uuid::from_u128(11);
        assert_not_registered_action(&elements::server_remove(id), "Continue");
    }

    #[test]
    #[should_panic(expected = "destructive action")]
    fn plain_button_rejects_one_word_revoke_label() {
        assert_not_registered_action("custom.id", "Revoke");
    }

    #[test]
    #[should_panic(expected = "destructive action")]
    fn plain_button_rejects_one_word_remove_label() {
        assert_not_registered_action("custom.id", "Remove");
    }

    #[test]
    #[should_panic(expected = "destructive action")]
    fn plain_button_rejects_one_word_end_label() {
        assert_not_registered_action("custom.id", "End");
    }

    #[test]
    #[should_panic(expected = "destructive action")]
    fn plain_button_rejects_sign_out_of_this_device_label() {
        assert_not_registered_action("custom.id", "Sign out of this Mac");
    }
}
