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
//! While drawing, the kit records each action control's element id, action, role, words and ink
//! (`theme::record_action`, snapshot and automation builds): the guardrail tests and the automation
//! element export read what was drawn, not a second table.

use gpui::{prelude::*, App, FontWeight, SharedString};
use quasar_client_core::ui::{ActionId, LabelContext, Role, TargetKind, Tone};
use uuid::Uuid;

use super::library_view::{control, ringed};
use super::Ui;
use crate::theme::PointerHover as _;
use crate::theme::{self, color, len, metrics, text_len, tokens};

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
}

/// An action on what is on screen, drawn as the control `element`.
#[derive(Debug, Clone, Copy)]
pub struct At {
    element: &'static str,
    words: LabelContext,
    enabled: bool,
    pending: bool,
}

impl At {
    pub fn new(element: &'static str) -> Self {
        At {
            element,
            words: LabelContext::Default,
            enabled: true,
            pending: false,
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
}

impl Target for At {
    const KIND: TargetKind = TargetKind::None;

    fn element_id(&self) -> SharedString {
        SharedString::from(self.element)
    }

    fn words(&self) -> LabelContext {
        self.words
    }

    fn state(&self) -> (bool, bool) {
        (self.enabled, self.pending)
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
            pending: bool,
        }

        impl $name {
            pub fn new(id: Uuid, element: impl Into<SharedString>) -> Self {
                $name {
                    id,
                    element: element.into(),
                    pending: false,
                }
            }

            /// The row this acts on.
            pub fn id(&self) -> Uuid {
                self.id
            }

            /// In flight on this row: its pending words, not pressable.
            pub fn pending(mut self, pending: bool) -> Self {
                self.pending = pending;
                self
            }
        }

        impl Target for $name {
            const KIND: TargetKind = TargetKind::$kind;

            fn element_id(&self) -> SharedString {
                self.element.clone()
            }

            fn state(&self) -> (bool, bool) {
                (!self.pending, self.pending)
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
/// its tone; a neutral one in the Play pair (primary) or the quiet control (secondary).
pub fn style(id: ActionId) -> Style {
    let spec = id.spec();
    match (spec.role(), spec.tone()) {
        (Role::Destructive, _) => Style {
            fill: tokens::DANGER_BG,
            line: Some(tokens::DANGER_LINE),
            ink: tokens::DANGER_TEXT,
            hover_fill: None,
            hover_line: Some(tokens::DANGER),
        },
        (Role::Neutral, Tone::Primary) => Style {
            fill: tokens::PLAY_FILL,
            line: None,
            ink: tokens::PLAY_INK,
            hover_fill: Some(tokens::TEXT),
            hover_line: None,
        },
        (Role::Neutral, Tone::Secondary) => Style {
            fill: tokens::SURF_CONTROL,
            line: Some(tokens::LINE_2),
            ink: tokens::TEXT,
            hover_fill: None,
            hover_line: Some(tokens::LINE_3),
        },
    }
}

/// The ink a glyph or a menu item drawing action `id` takes: the danger colour for a destructive
/// action, else `neutral` (the HUD's bar ink, the menu's). For controls that are not buttons (the
/// HUD's End session glyph, the account menu's Sign out item), which take their shape from their
/// own row.
pub fn ink(id: ActionId, neutral: u32) -> u32 {
    match id.spec().role() {
        Role::Destructive => tokens::DANGER_TEXT,
        Role::Neutral => neutral,
    }
}

/// The hover fill such a control takes: [`ink`]'s counterpart.
pub fn hover_fill(id: ActionId, neutral: u32) -> u32 {
    match id.spec().role() {
        Role::Destructive => tokens::DANGER_BG,
        Role::Neutral => neutral,
    }
}

/// The action's words at `target`, with `{this}` filled in for the form ("this Mac").
pub fn label(id: ActionId, words: LabelContext, ui: &Ui) -> String {
    id.spec().label_in(words).replace("{this}", ui.form.noun())
}

/// Record that the control `element` drew action `id` with `label` in `ink` (snapshot and
/// automation builds): what the guardrails and the element export read.
pub fn record(element: &str, id: ActionId, label: &str, ink: u32) {
    theme::record_ink(element, ink);
    theme::record_action(element, id, label);
}

/// Draw action `id` acting on `target`.
pub fn action_button<T: Target>(id: ActionId, target: T, ui: &Ui, cx: &mut App) -> ActionButton {
    debug_assert_eq!(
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
    let look = style(id);
    record(&element, id, &label, look.ink);
    let body = gpui::div()
        .flex()
        .items_center()
        .justify_center()
        .min_h(len(tokens::CONTROL_H))
        .px(len(tokens::S4))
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
        .child(label.clone());
    ActionButton(ringed(
        &element,
        tokens::R_MD,
        ui,
        control(&element, &label, body, false, enabled, ui, cx),
    ))
}
