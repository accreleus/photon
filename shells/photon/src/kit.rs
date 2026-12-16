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

use super::library_view::ringed;
use super::{Cb, Ui};
use crate::elements;
use crate::glyphs::Glyph;
use crate::model::account;
use crate::platform::keys::Os;
use crate::theme::PointerHover as _;
use crate::theme::{self, color, len, metrics, text_len, tokens};

/// Where accessibility metadata is emitted for a [`pressable`] control.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum A11yScope {
    /// Register in the toolkit `AccessibilityTree`, apply native GPUI accessibility, and set
    /// `accessibility_id(id)` (all controls listed by `elements::elements`).
    #[default]
    Full,
    /// Apply native GPUI accessibility only (`.role()` and `.aria_label()`), without registering
    /// in the toolkit `AccessibilityTree` or setting `accessibility_id` (session touch-overlay
    /// controls that are not listed by `elements::elements`).
    NativeOnly,
}

/// Accessibility metadata for a [`pressable`] control.
#[derive(Debug, Clone)]
pub struct PressA11y {
    pub role: gpui_ui_kit::AriaRole,
    pub label: SharedString,
    pub selected: bool,
    pub expanded: Option<bool>,
    pub pressed: bool,
    pub scope: A11yScope,
}

impl PressA11y {
    /// A button carrying `label` in the full accessibility tree (`A11yScope::Full`).
    pub fn button(label: impl Into<SharedString>) -> Self {
        Self {
            role: gpui_ui_kit::AriaRole::Button,
            label: label.into(),
            selected: false,
            expanded: None,
            pressed: false,
            scope: A11yScope::Full,
        }
    }

    pub fn selected(mut self, selected: bool) -> Self {
        self.selected = selected;
        self
    }

    pub fn expanded(mut self, expanded: Option<bool>) -> Self {
        self.expanded = expanded;
        self
    }

    pub fn pressed(mut self, pressed: bool) -> Self {
        self.pressed = pressed;
        self
    }

    pub fn native_only(mut self) -> Self {
        self.scope = A11yScope::NativeOnly;
        self
    }
}

/// How Tab / Shift-Tab and focus work on a [`pressable`] control.
#[derive(Debug, Clone, Default)]
pub enum TabPolicy {
    /// Participates in window Tab order (`tab_stop(true)`): Tab moves focus forward
    /// (`window.focus_next`), Shift-Tab moves it backward (`window.focus_prev`).
    #[default]
    Window,
    /// Modal focus cycle (`tab_stop(true)`): Tab and Shift-Tab wrap through `cycle` (element ids
    /// in order) via `Button::focus_handle_for`.
    Cycle(Rc<Vec<String>>),
    /// Out of Tab order: no focus handle, no `track_focus_element`, no key handler.
    None,
}

/// Which Enter keystrokes activate a [`pressable`] control.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum EnterPolicy {
    /// Any `"enter"` activates the control (and stops propagation).
    #[default]
    Any,
    /// Only unmodified `"enter"` activates; `platform` (⌘) or `control` Return is left unhandled
    /// so a caller's chained `.on_key_down` (such as a tile's ⌘Return Play) receives it.
    PlainOnly,
}

/// Whether Space activates a [`pressable`] control.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SpacePolicy {
    /// `"space"` always activates the control.
    #[default]
    Activates,
    /// `"space"` activates unless it is `os`'s remote Play/Pause session-menu key
    /// (`platform::keys::session_menu_keys(os).contains(&"space")`, i.e. tvOS). When Space is the
    /// remote's menu key, it returns without pressing or stopping propagation so the session-menu
    /// binding closes the HUD.
    UnlessRemoteMenu(Os),
}

impl SpacePolicy {
    /// Session-HUD Space rule for the current OS (`Os::current()`, or the one a test set with
    /// [`SpacePolicy::set_hud_os`]).
    pub fn hud() -> Self {
        Self::UnlessRemoteMenu(hud_os())
    }

    /// Snapshot builds (tests): make [`SpacePolicy::hud`] read `os` instead of `Os::current()`
    /// for the rest of the process, so a test on a Mac can drive the HUD's sites as tvOS draws
    /// them. The first call wins.
    #[cfg(feature = "snapshots")]
    pub fn set_hud_os(os: Os) {
        let _ = HUD_OS.set(os);
    }

    /// Whether `"space"` activates the control under this policy.
    pub fn activates(self) -> bool {
        match self {
            Self::Activates => true,
            Self::UnlessRemoteMenu(os) => {
                !crate::platform::keys::session_menu_keys(os).contains(&"space")
            }
        }
    }
}

/// The OS [`SpacePolicy::hud`] reads: a test's choice ([`SpacePolicy::set_hud_os`]) in snapshot
/// builds, else this build's.
#[cfg(feature = "snapshots")]
static HUD_OS: std::sync::OnceLock<Os> = std::sync::OnceLock::new();

fn hud_os() -> Os {
    #[cfg(feature = "snapshots")]
    if let Some(os) = HUD_OS.get() {
        return *os;
    }
    Os::current()
}

/// How pointer presses activate a [`pressable`] control.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PointerPolicy {
    /// GPUI `.on_click`, letting propagation proceed normally.
    #[default]
    Click,
    /// GPUI `.on_click` with `cx.stop_propagation()` (nested overlay buttons such as a tile's
    /// heart and Play disc so clicking them does not open the tile).
    ClickStopPropagation,
    /// GPUI `.on_mouse_down(MouseButton::Left, ...)` with `cx.stop_propagation()` (touch HUD
    /// toggle pills over the direct-touch layer).
    MouseDownStopPropagation,
    /// No pointer press handler on the element itself (direct multi-touch controls handled by the
    /// parent `session.touch` layer's `on_pointer_*`).
    None,
}

/// Hover styling hook applied via `PointerHover::hover_pointer` while the control is enabled.
pub type HoverHook = Box<dyn FnOnce(gpui::StyleRefinement) -> gpui::StyleRefinement>;

/// Behavioural policy for [`pressable`]: every real difference between the shell's controls is an
/// explicit option rather than unified away.
pub struct PressPolicy {
    pub enabled: bool,
    pub tab: TabPolicy,
    pub enter: EnterPolicy,
    pub space: SpacePolicy,
    pub pointer: PointerPolicy,
    pub cursor_pointer: bool,
    pub hover: Option<HoverHook>,
}

impl Default for PressPolicy {
    fn default() -> Self {
        Self {
            enabled: true,
            tab: TabPolicy::Window,
            enter: EnterPolicy::Any,
            space: SpacePolicy::Activates,
            pointer: PointerPolicy::Click,
            cursor_pointer: true,
            hover: None,
        }
    }
}

impl PressPolicy {
    pub fn enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }

    pub fn tab(mut self, tab: TabPolicy) -> Self {
        self.tab = tab;
        self
    }

    pub fn cycle(mut self, cycle: &Rc<Vec<String>>) -> Self {
        self.tab = TabPolicy::Cycle(Rc::clone(cycle));
        self
    }

    pub fn enter(mut self, enter: EnterPolicy) -> Self {
        self.enter = enter;
        self
    }

    pub fn space(mut self, space: SpacePolicy) -> Self {
        self.space = space;
        self
    }

    pub fn pointer(mut self, pointer: PointerPolicy) -> Self {
        self.pointer = pointer;
        self
    }

    pub fn cursor_pointer(mut self, cursor_pointer: bool) -> Self {
        self.cursor_pointer = cursor_pointer;
        self
    }

    pub fn hover(
        mut self,
        hook: impl FnOnce(gpui::StyleRefinement) -> gpui::StyleRefinement + 'static,
    ) -> Self {
        self.hover = Some(Box::new(hook));
        self
    }
}

/// A press callback that routes through the model's element-id activation (`Actions::activate`).
/// This is the seam #85 will replace with typed `(ActionId, Target)` dispatch.
pub(super) fn activate_cb(id: SharedString, ui: &Ui) -> Cb {
    let activate = Rc::clone(&ui.actions.activate);
    Rc::new(move |window, cx| activate(&id, window, cx))
}

/// The one press, focus, key and accessibility wiring path for every control in the shell: attaches
/// `id`, registers accessibility metadata per `a11y`, wires pointer activation, focus handle,
/// hover hook, and keyboard handling (Enter, Space / remote Play-Pause, Tab / modal focus cycle)
/// per `policy`, and returns the `Stateful<Div>` ready for callers to ring, tooltip, or chain
/// extra keys onto.
pub fn pressable(
    body: gpui::Div,
    id: impl Into<SharedString>,
    a11y: PressA11y,
    press: Option<Cb>,
    policy: PressPolicy,
    cx: &mut App,
) -> gpui::Stateful<gpui::Div> {
    use gpui_ui_kit::accessibility::apply_native_accessibility;
    use gpui_ui_kit::{AccessibilityExt as _, AccessibilityNode, AriaProps, AriaState, Button};

    let id = id.into();
    let props = AriaProps::with_role(a11y.role)
        .maybe_state(!policy.enabled, AriaState::Disabled)
        .maybe_state(a11y.selected, AriaState::Selected(true))
        .maybe_state(
            a11y.expanded.is_some(),
            AriaState::Expanded(a11y.expanded.unwrap_or(false)),
        )
        .maybe_state(a11y.pressed, AriaState::Pressed(true));
    if a11y.scope == A11yScope::Full {
        cx.register_accessible(AccessibilityNode {
            element_id: id.clone().into(),
            label: a11y.label.clone(),
            props: props.clone(),
        });
    }

    let mut item = body.id(id.clone());
    if policy.enabled {
        if policy.cursor_pointer {
            item = item.cursor_pointer();
        }
        if let Some(hover) = policy.hover {
            item = item.hover_pointer(hover);
        }
        if let Some(click) = press.as_ref().map(Rc::clone) {
            item = match policy.pointer {
                PointerPolicy::Click => item.on_click(move |_, window, cx| click(window, cx)),
                PointerPolicy::ClickStopPropagation => item.on_click(move |_, window, cx| {
                    cx.stop_propagation();
                    click(window, cx);
                }),
                PointerPolicy::MouseDownStopPropagation => {
                    item.on_mouse_down(gpui::MouseButton::Left, move |_, window, cx| {
                        click(window, cx);
                        cx.stop_propagation();
                    })
                }
                PointerPolicy::None => item,
            };
        }
        if !matches!(policy.tab, TabPolicy::None) {
            let handle = Button::focus_handle_for(id.clone(), cx).tab_stop(true);
            let key_id = id.clone();
            let key_press = press;
            let tab = policy.tab;
            let enter = policy.enter;
            let space_activates = policy.space.activates();
            item = item.track_focus_element(&handle).on_key_down(
                move |event: &gpui::KeyDownEvent, window, cx| {
                    let modifiers = &event.keystroke.modifiers;
                    match event.keystroke.key.as_str() {
                        "enter"
                            if enter == EnterPolicy::PlainOnly
                                && (modifiers.platform || modifiers.control) =>
                        {
                            return;
                        }
                        "enter" => {
                            if let Some(press) = &key_press {
                                press(window, cx);
                            }
                        }
                        "space" if space_activates => {
                            if let Some(press) = &key_press {
                                press(window, cx);
                            }
                        }
                        "tab" => match &tab {
                            TabPolicy::Window => {
                                if modifiers.shift {
                                    window.focus_prev(cx);
                                } else {
                                    window.focus_next(cx);
                                }
                            }
                            TabPolicy::Cycle(cycle) => {
                                let at = cycle
                                    .iter()
                                    .position(|other| other.as_str() == key_id.as_ref())
                                    .unwrap_or(0);
                                let count = cycle.len().max(1);
                                let next = if modifiers.shift {
                                    (at + count - 1) % count
                                } else {
                                    (at + 1) % count
                                };
                                if let Some(next) = cycle.get(next) {
                                    let handle = Button::focus_handle_for(
                                        SharedString::from(next.clone()),
                                        cx,
                                    );
                                    window.focus(&handle, cx);
                                }
                            }
                            TabPolicy::None => return,
                        },
                        _ => return,
                    }
                    cx.stop_propagation();
                },
            );
        }
    }

    let item = apply_native_accessibility(item, a11y.label, &props);
    match a11y.scope {
        A11yScope::Full => item.accessibility_id(id),
        A11yScope::NativeOnly => item,
    }
}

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
    let body = gpui::div()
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
        .child(pill);
    let fill = hover_fill(id, tokens::GLASS_CONTROL);
    let body = pressable(
        body,
        element.clone(),
        PressA11y::button(name),
        Some(press),
        PressPolicy::default()
            .enabled(enabled)
            .space(SpacePolicy::hud())
            .hover(move |style| style.bg(color(fill))),
        cx,
    )
    .when(theme::has_pointer(ui.form), |body| {
        body.tooltip(move |_, cx| cx.new(|_| GlyphTip(SharedString::from(tip))).into())
    });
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
    let text = if !enabled {
        tokens::TEXT_4
    } else {
        ink(id, tokens::TEXT_3)
    };
    record(&element, id, &label, text);

    let item = gpui::div()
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
    let bg = hover_fill(id, tokens::GLASS_CONTROL);
    let hover_ink = ink(id, tokens::TEXT);
    let item = pressable(
        item,
        element.clone(),
        PressA11y::button(label),
        Some(on_click),
        PressPolicy::default()
            .enabled(enabled)
            .hover(move |style| style.bg(color(bg)).text_color(color(hover_ink))),
        cx,
    );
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
    let pressed = pressable(
        gpui::div().child(body),
        target.element.clone(),
        PressA11y::button(aria_label),
        Some(activate_cb(target.element.clone(), ui)),
        PressPolicy::default()
            .enabled(target.enabled)
            .enter(EnterPolicy::PlainOnly),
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
    let id = SharedString::from(element.to_owned());
    let policy = match &shape.cycle {
        Some(cycle) => PressPolicy::default().enabled(enabled).cycle(cycle),
        None => PressPolicy::default()
            .enabled(enabled)
            .enter(EnterPolicy::PlainOnly),
    };
    let pressed = pressable(
        gpui::div().child(body),
        id.clone(),
        // A modal-cycle control never says `aria-expanded`, as the panel control it replaced did
        // not; only a plain disclosure does.
        PressA11y::button(label.to_owned()).expanded(open.filter(|_| shape.cycle.is_none())),
        Some(activate_cb(id, ui)),
        policy,
        cx,
    );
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
