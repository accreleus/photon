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

use super::library_view::{ringed, ringed_on};
use super::seen_ring::SeenRing;
use super::{Cb, Ui};
use crate::elements;
use crate::glyphs::Glyph;
use crate::model::account;
use crate::platform::keys::Os;
use crate::theme::Elevation as _;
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

std::thread_local! {
    static FINGER: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static BEHIND_KEYBOARD: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// The press now beginning is a finger's or a pen's on a touch screen, or not. For a host whose
/// toolkit turns such a tap into a mouse click before the views see it (the browser's), said as each press
/// begins; never said elsewhere, where every press is a pointer's.
pub fn press_by_finger(finger: bool) {
    FINGER.set(finger);
}

/// Whether the frame now being built has the on-screen keyboard over the whole screen: the screens
/// say it as each frame begins, for [`pressable`].
pub(super) fn set_behind_keyboard(behind: bool) {
    BEHIND_KEYBOARD.set(behind);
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
    /// [`Self::ClickStopPropagation`] for a button drawn only under a hovering pointer (a tile's
    /// Play disc at rest): a finger cannot hover, so its tap is not this button's and goes on to
    /// what is drawn there, the tile (#186).
    HoverClickStopPropagation,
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
    /// A key presses the control only where the person saw the focus ring on it
    /// ([`PressPolicy::only_under_ring`]).
    pub under_ring: Option<SeenRing>,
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
            under_ring: None,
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

    /// For a control that ends something with no question: Return and Space press it only if the
    /// frame the person saw drew the focus ring on it and the ring came there by a move or by an
    /// earlier press, as `seen` recorded. A key without that shows the ring and presses nothing;
    /// the next one presses, once that key was let go. A pointer's press and a screen reader's are
    /// not asked.
    pub fn only_under_ring(mut self, seen: SeenRing) -> Self {
        self.under_ring = Some(seen);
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

/// Advance focus on Tab / Shift-Tab in window order (`cycle: None`) or within a modal control
/// `cycle` (`cycle: Some(ids)`), shared by [`pressable`] and [`Field`].
fn advance_tab_focus(
    id: &str,
    cycle: Option<&[String]>,
    shift: bool,
    window: &mut gpui::Window,
    cx: &mut App,
) {
    match cycle {
        None => {
            if shift {
                window.focus_prev(cx);
            } else {
                window.focus_next(cx);
            }
        }
        Some(cycle) => {
            let at = cycle
                .iter()
                .position(|other| other.as_str() == id)
                .unwrap_or(0);
            let count = cycle.len().max(1);
            let next = if shift {
                (at + count - 1) % count
            } else {
                (at + 1) % count
            };
            if let Some(next) = cycle.get(next) {
                let handle =
                    gpui_ui_kit::Button::focus_handle_for(SharedString::from(next.clone()), cx);
                window.focus(&handle, cx);
            }
        }
    }
}

/// The one press, focus, key and accessibility wiring path for every control in the shell: attaches
/// `id`, registers accessibility metadata per `a11y`, wires pointer and screen reader activation,
/// focus handle, hover hook, and keyboard handling (Enter, Space / remote Play-Pause, Tab / modal
/// focus cycle) per `policy`, and returns the `Stateful<Div>` ready for callers to ring, tooltip,
/// or chain extra keys onto.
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
        if policy.cursor_pointer && theme::hovers() {
            item = item.cursor_pointer();
        }
        if let Some(hover) = policy.hover {
            item = item.hover_pointer(hover);
        }
        if let Some(click) = press.as_ref().map(Rc::clone) {
            item = match policy.pointer {
                // GPUI also makes a click of Enter or Space being released on the focused element:
                // not a pointer's, and the key's press has already been taken below.
                PointerPolicy::Click => item.on_click(move |event, window, cx| {
                    if !event.is_keyboard() {
                        click(window, cx);
                    }
                }),
                PointerPolicy::ClickStopPropagation => item.on_click(move |event, window, cx| {
                    if event.is_keyboard() {
                        return;
                    }
                    cx.stop_propagation();
                    click(window, cx);
                }),
                PointerPolicy::HoverClickStopPropagation => {
                    item.on_click(move |event, window, cx| {
                        if event.is_keyboard() || FINGER.get() {
                            return;
                        }
                        cx.stop_propagation();
                        click(window, cx);
                    })
                }
                PointerPolicy::MouseDownStopPropagation => {
                    item.on_mouse_down(gpui::MouseButton::Left, move |_, window, cx| {
                        click(window, cx);
                        cx.stop_propagation();
                    })
                }
                PointerPolicy::None => item,
            };
        }
        let handle = (!matches!(policy.tab, TabPolicy::None))
            .then(|| Button::focus_handle_for(id.clone(), cx).tab_stop(true));
        // A press asked for by a screen reader is this control's own, whatever its pointer policy.
        // Unanswered, gpui clicks the mouse at the control's middle instead, where another control
        // may be drawn: a tile's Play, so a press on the tile launched the game (#274). It moves the
        // focus to a control that is a tab stop, as `PointerPolicy::Click` does; one that is not
        // leaves the focus alone. A disabled control offers no press.
        //
        // Not while the on-screen keyboard is over the screen: gpui's mouse click then stands for
        // the press, and the keyboard stops it as it stops a mouse.
        let own = press.as_ref().filter(|_| !BEHIND_KEYBOARD.get());
        if let Some(press) = own.map(Rc::clone) {
            let handle = handle.clone();
            item = item.on_a11y_action(gpui::AccessibleAction::Click, move |_, window, cx| {
                if let Some(handle) = &handle {
                    window.focus(handle, cx);
                }
                press(window, cx);
            });
        }
        if let Some(handle) = handle {
            let key_id = id.clone();
            let key_press = press;
            let tab = policy.tab;
            let enter = policy.enter;
            let space_activates = policy.space.activates();
            let under_ring = policy.under_ring;
            // A TV remote's Select has a key-down and no key-up: nothing there may wait for one.
            let key_ups = !matches!(hud_os(), Os::TvOs);
            if let Some(ring) = under_ring.clone() {
                item = item.on_key_up(move |event: &gpui::KeyUpEvent, _, _| {
                    ring.key_up(event.keystroke.key.as_str())
                });
            }
            item = item.track_focus_element(&handle).on_key_down(
                move |event: &gpui::KeyDownEvent, window, cx| {
                    let modifiers = &event.keystroke.modifiers;
                    let presses = match event.keystroke.key.as_str() {
                        "enter" => {
                            enter == EnterPolicy::Any || !(modifiers.platform || modifiers.control)
                        }
                        "space" => space_activates,
                        _ => false,
                    };
                    let allowed = under_ring.as_ref().is_none_or(|ring| {
                        ring.key_down(
                            event.keystroke.key.as_str(),
                            presses,
                            event.is_held,
                            key_ups,
                        )
                    });
                    // A press is the key going down, not its repeats: focus can move under a key
                    // still held (a tile's Enter opens the game's page with focus on Play, #186).
                    let press = key_press.as_ref().filter(|_| !event.is_held && allowed);
                    match event.keystroke.key.as_str() {
                        "enter"
                            if enter == EnterPolicy::PlainOnly
                                && (modifiers.platform || modifiers.control) =>
                        {
                            return;
                        }
                        "enter" => {
                            if let Some(press) = press {
                                press(window, cx);
                            }
                        }
                        "space" if space_activates => {
                            if let Some(press) = press {
                                press(window, cx);
                            }
                        }
                        "tab" => match &tab {
                            TabPolicy::Window => advance_tab_focus(
                                key_id.as_ref(),
                                None,
                                modifiers.shift,
                                window,
                                cx,
                            ),
                            TabPolicy::Cycle(cycle) => advance_tab_focus(
                                key_id.as_ref(),
                                Some(cycle),
                                modifiers.shift,
                                window,
                                cx,
                            ),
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
        glass_chip(self.0.clone(), None)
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
    let policy = PressPolicy::default()
        .enabled(enabled)
        .space(SpacePolicy::hud())
        .hover(move |style| style.bg(color(fill)));
    // Ending a session asks no question: a key does it only under a ring the person saw.
    let policy = if id == ActionId::SessionEnd {
        policy.only_under_ring(ui.focus.end_ring.clone())
    } else {
        policy
    };
    let body = pressable(
        body,
        element.clone(),
        PressA11y::button(name),
        Some(press),
        policy,
        cx,
    )
    .when(theme::has_pointer(ui.form), |body| {
        body.tooltip(move |_, cx| cx.new(|_| GlyphTip(SharedString::from(tip))).into())
    });
    ActionButton(ringed(&element, tokens::R_PILL, ui, body))
}

/// Draw registry action `id` as a strip/account-menu item (e.g. `account.sign_out` in the account
/// menu). Colour, hover fill, words, the press and action recording are owned by the kit; the
/// caller gets an opaque [`ActionButton`].
pub fn action_menu_item<T: Target>(id: ActionId, target: T, ui: &Ui, cx: &mut App) -> ActionButton {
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
        Some(activate_cb(element.clone(), ui)),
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

/// Size and typography metrics for a [`button_body`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ButtonSize {
    /// Standard control (`CONTROL_H`, `S4` horizontal padding, `R_MD`, `T_BASE` medium).
    #[default]
    Standard,
    /// Tall card action (`PLAY_H`, `PLAY_MIN_W`, `S5` horizontal padding, `R_MD`, `T_BASE` medium).
    Tall,
    /// Stage pill (`PLAY_H` height without a minimum width, `S4` horizontal padding, `R_MD`,
    /// `T_BASE` medium) — game-page hero and settings controls.
    Pill,
    /// Primary stage Play (`PLAY_H`, `PLAY_MIN_W`, `S5` horizontal padding, `R_MD`, `T_LG` medium).
    Play,
    /// Compact toast primary (`CONTROL_H` fixed height, `QUIET_INSET` horizontal padding,
    /// `R_CONTROL`, `BUTTON_LABEL`, inherited weight).
    Compact,
}

/// Surface a neutral [`button_body`] sits on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ButtonSurface {
    /// Page / panel surface (`SURF_CONTROL` / `LINE_2` / `TEXT`, hover `LINE_3`).
    #[default]
    Page,
    /// Session / HUD glass surface (`GLASS_CONTROL` / `GLASS_BORDER` / `TEXT`, hover `LINE_3`).
    Glass,
    /// Dark-stage glass (`D_GLASS` / `D_GLASS_LINE` / `D_INK_STRONG`, hover `D_GLASS_HOVER` +
    /// `D_GLASS_LINE_HOVER`).
    StageGlass,
}

/// Interactive visual state of a [`button_body`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ButtonState {
    /// Active: accepts hover highlight, full opacity.
    #[default]
    Enabled,
    /// Disabled: no hover highlight, dimmed to `DISABLED_OPACITY`.
    Disabled,
    /// Busy primary (Play while `"Starting…"`): keeps the primary fill at full opacity, no hover.
    /// Primary-only: it replaces the tone's face, so a `Secondary` button never takes it.
    Busy,
    /// Off primary (Play when unavailable): muted `SURF_CONTROL` / `LINE_2` / `TEXT_2` face at
    /// full opacity, no hover. Primary-only, like `Busy`.
    Off,
}

/// Resolve the visual tokens for a neutral [`button_body`].
fn button_body_style(
    tone: Tone,
    surface: ButtonSurface,
    size: ButtonSize,
    state: ButtonState,
) -> Style {
    if state == ButtonState::Off {
        return Style {
            fill: tokens::SURF_CONTROL,
            line: Some(tokens::LINE_2),
            ink: tokens::TEXT_2,
            hover_fill: None,
            hover_line: None,
        };
    }
    match (tone, surface) {
        (Tone::Primary, _) => Style {
            // Play and Compact carry a 1 px fill-coloured border so their box height and width
            // align with adjacent bordered controls (and with Play's Off state without shifting).
            line: matches!(size, ButtonSize::Play | ButtonSize::Compact)
                .then_some(tokens::PLAY_FILL),
            ..tone_style(Tone::Primary, false)
        },
        (Tone::Secondary, ButtonSurface::Page) => tone_style(Tone::Secondary, false),
        (Tone::Secondary, ButtonSurface::Glass) => tone_style(Tone::Secondary, true),
        (Tone::Secondary, ButtonSurface::StageGlass) => Style {
            fill: tokens::D_GLASS,
            line: Some(tokens::D_GLASS_LINE),
            ink: tokens::D_INK_STRONG,
            hover_fill: Some(tokens::D_GLASS_HOVER),
            hover_line: Some(tokens::D_GLASS_LINE_HOVER),
        },
    }
}

/// The one shared visual body for buttons and pills across the shell: resolves `tone` on
/// `surface` at `size` and `state` from design tokens alone (always neutral; registry actions
/// still go through [`action_button`]). Callers append their content and wrap the body in
/// [`pressable`] and a beam ring.
pub fn button_body(
    tone: Tone,
    surface: ButtonSurface,
    size: ButtonSize,
    state: ButtonState,
) -> gpui::Div {
    debug_assert!(
        matches!(tone, Tone::Primary)
            || matches!(state, ButtonState::Enabled | ButtonState::Disabled),
        "Busy and Off are primary-only button states"
    );
    render_body(button_body_style(tone, surface, size, state), size, state)
}

/// Shared visual body renderer used by [`button_body`] and [`draw`].
fn render_body(look: Style, size: ButtonSize, state: ButtonState) -> gpui::Div {
    let body = gpui::div()
        .flex()
        .items_center()
        .justify_center()
        .gap(len(tokens::S2));
    let body = match size {
        ButtonSize::Standard => body
            .min_h(len(tokens::CONTROL_H))
            .px(len(tokens::S4))
            .rounded(len(tokens::R_MD))
            .text_size(text_len(tokens::T_BASE))
            .font_weight(FontWeight::MEDIUM)
            .whitespace_nowrap(),
        ButtonSize::Tall => body
            .min_h(len(metrics::PLAY_H))
            .min_w(len(metrics::PLAY_MIN_W))
            .px(len(tokens::S5))
            .rounded(len(tokens::R_MD))
            .text_size(text_len(tokens::T_BASE))
            .font_weight(FontWeight::MEDIUM)
            .whitespace_nowrap(),
        ButtonSize::Pill => body
            .min_h(len(metrics::PLAY_H))
            .px(len(tokens::S4))
            .rounded(len(tokens::R_MD))
            .text_size(text_len(tokens::T_BASE))
            .font_weight(FontWeight::MEDIUM),
        ButtonSize::Play => body
            .min_h(len(metrics::PLAY_H))
            .min_w(len(metrics::PLAY_MIN_W))
            .px(len(tokens::S5))
            .rounded(len(tokens::R_MD))
            .text_size(text_len(tokens::T_LG))
            .font_weight(FontWeight::MEDIUM)
            .whitespace_nowrap(),
        ButtonSize::Compact => body
            .h(len(tokens::CONTROL_H))
            .px(len(metrics::QUIET_INSET))
            .rounded(len(tokens::R_CONTROL))
            .text_size(text_len(metrics::BUTTON_LABEL))
            .whitespace_nowrap(),
    };
    let enabled = state == ButtonState::Enabled;
    body.bg(color(look.fill))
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
        .when(state == ButtonState::Disabled, |body| {
            body.opacity(metrics::DISABLED_OPACITY)
        })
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
    let size = if shape.tall {
        ButtonSize::Tall
    } else {
        ButtonSize::Standard
    };
    let state = if enabled {
        ButtonState::Enabled
    } else {
        ButtonState::Disabled
    };
    let body = render_body(look, size, state)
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

// --- surfaces ------------------------------------------------------------------------------------

/// Elevation/surface levels for cards and panels across the shell.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SurfaceLevel {
    /// Level 1 card (`account_view::card`): `surf-panel`, `line`, `r-panel`, `elevation_sm`.
    Panel,
    /// Level 2 raised panel (`kit::dialog`): `surf-raised`, `line-2`, `r-feature`, `elevation_md`.
    Raised,
    /// Level 2/3 feature card (`loader_view::failure`): `surf-raised`, `line-2`, `r-feature`,
    /// `elevation_lg`.
    Feature,
    /// Inset control card over HUD glass (`hud_view::card`): `glass-control`, `glass-border`,
    /// `r-panel`.
    GlassInset,
}

/// A card/panel surface at `level`, built solely from design tokens.
pub fn surface(level: SurfaceLevel) -> gpui::Div {
    let base = gpui::div().flex().flex_col().border_1();
    match level {
        SurfaceLevel::Panel => base
            .bg(color(tokens::SURF_PANEL))
            .border_color(color(tokens::LINE))
            .rounded(len(tokens::R_PANEL))
            .elevation_sm(),
        SurfaceLevel::Raised => base
            .bg(color(tokens::SURF_RAISED))
            .border_color(color(tokens::LINE_2))
            .rounded(len(tokens::R_FEATURE))
            .elevation_md(),
        SurfaceLevel::Feature => base
            .bg(color(tokens::SURF_RAISED))
            .border_color(color(tokens::LINE_2))
            .rounded(len(tokens::R_FEATURE))
            .elevation_lg(),
        SurfaceLevel::GlassInset => base
            .bg(color(tokens::GLASS_CONTROL))
            .border_color(color(tokens::GLASS_BORDER))
            .rounded(len(tokens::R_PANEL)),
    }
}

// --- switch --------------------------------------------------------------------------------------

/// Where the toggle track sits relative to a [`switch`]'s label.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SwitchLayout {
    /// Track first, then single-line `T_BASE` label, ringed at `R_CONTROL` (Account settings).
    Leading,
    /// `T_SM` title + `T_XS` subtitle first, then trailing track, full width, ringed at `R_PANEL`
    /// (in-stream HUD shelf).
    TrailingRow,
}

/// Specification for [`switch`].
pub struct Switch<'a> {
    pub id: &'a str,
    pub label: &'a str,
    pub subtitle: Option<&'a str>,
    pub a11y_label: &'a str,
    pub on: bool,
    pub enabled: bool,
    pub layout: SwitchLayout,
}

/// Off-state switch track and knob tokens: `LINE_3` track with `TEXT_2` knob holds ≥ 3:1
/// contrast (WCAG 1.4.11) in both dark and light themes over panels, canvases, and HUD glass.
const SWITCH_OFF_TRACK: u32 = tokens::LINE_3;
const SWITCH_OFF_KNOB: u32 = tokens::TEXT_2;

/// The one toggle switch control: on uses `PLAY_FILL`/`PLAY_INK`; off uses `LINE_3`/`TEXT_2`
/// so the knob holds ≥ 3:1 contrast against the track in both light and dark themes (WCAG 1.4.11).
/// Wired through [`pressable`].
pub fn switch(spec: &Switch<'_>, ui: &Ui, cx: &mut App) -> gpui::Div {
    use crate::theme::hud as m;

    let knob_room = len(m::SWITCH_W - m::SWITCH_H);
    let track = gpui::div()
        .flex_none()
        .w(len(m::SWITCH_W))
        .h(len(m::SWITCH_H))
        .rounded(len(tokens::R_PILL))
        .p(len(m::SWITCH_PAD))
        .bg(color(if spec.on {
            tokens::PLAY_FILL
        } else {
            SWITCH_OFF_TRACK
        }))
        .child(
            gpui::div()
                .when(spec.on, |knob| knob.ml(knob_room))
                .size(len(m::SWITCH_KNOB))
                .rounded(len(tokens::R_PILL))
                .bg(color(if spec.on {
                    tokens::PLAY_INK
                } else {
                    SWITCH_OFF_KNOB
                })),
        );

    let (body, radius, full_width) = match spec.layout {
        SwitchLayout::Leading => (
            gpui::div()
                .flex()
                .items_center()
                .gap(len(tokens::S3))
                .py(len(tokens::S1))
                .px(len(tokens::S1))
                .rounded(len(tokens::R_CONTROL))
                .when(!spec.enabled, |row| row.opacity(metrics::DISABLED_OPACITY))
                .child(track)
                .child(
                    gpui::div()
                        .text_size(text_len(tokens::T_BASE))
                        .text_color(color(tokens::TEXT))
                        .child(spec.label.to_owned()),
                ),
            tokens::R_CONTROL,
            false,
        ),
        SwitchLayout::TrailingRow => {
            let text = gpui::div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .child(
                    gpui::div()
                        .truncate()
                        .text_size(text_len(tokens::T_SM))
                        .text_color(color(tokens::TEXT))
                        .child(spec.label.to_owned()),
                )
                .children(spec.subtitle.map(|line| {
                    gpui::div()
                        .truncate()
                        .text_size(text_len(tokens::T_XS))
                        .text_color(color(tokens::TEXT_2))
                        .child(line.to_owned())
                }));
            (
                gpui::div()
                    .px(len(tokens::S3))
                    .py(len(tokens::S1))
                    .flex()
                    .items_center()
                    .gap(len(tokens::S3))
                    .when(!spec.enabled, |row| row.opacity(metrics::DISABLED_OPACITY))
                    .child(text)
                    .child(track),
                tokens::R_PANEL,
                true,
            )
        }
    };

    let id = SharedString::from(spec.id.to_owned());
    let pressed = pressable(
        gpui::div().child(body),
        id.clone(),
        PressA11y::button(spec.a11y_label.to_owned()).selected(spec.on),
        Some(activate_cb(id, ui)),
        PressPolicy::default()
            .enabled(spec.enabled)
            .enter(EnterPolicy::PlainOnly),
        cx,
    );
    ringed(spec.id, radius, ui, pressed).when(full_width, |row| row.w_full())
}

// --- segmented control ---------------------------------------------------------------------------

/// One option in a [`segmented`] control.
pub struct Segment<'a> {
    pub id: &'a str,
    pub label: &'a str,
    pub selected: bool,
    pub enabled: bool,
}

/// Wrap `control` in the HUD shelf's scroll anchor when `id` is the focused control, so a key or
/// pad move onto it scrolls the shelf just far enough to show it.
pub(super) fn hud_anchor(id: &str, ui: &Ui, control: gpui::Div) -> gpui::Stateful<gpui::Div> {
    let focused = ui.ring.focused.as_deref() == Some(id);
    if focused {
        ui.focus.hud_anchored.set(true);
    }
    control
        .id(SharedString::from(format!("{id}.anchor")))
        .anchor_scroll(focused.then(|| ui.focus.hud_anchor.clone()))
}

/// Visual density for [`segmented`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SegmentedStyle {
    /// Standard inset container (`SURF_INSET` + `GLASS_BORDER` + `S1` padding) with `✓` on the
    /// selected segment, `SEMIBOLD` weight and `S3`×`SEGMENT_PY` padding (Library, Account).
    Inset,
    /// Compact row for the in-stream HUD shelf: no inset frame/padding, no `✓`, `MEDIUM` weight,
    /// `S2`×`S1` padding, and each segment carries the HUD scroll anchor.
    CompactHud,
}

/// The one segmented control: a row of mutually exclusive options, wired through [`pressable`].
///
/// - `label`: optional inline leading caption (`T_XS`, `TEXT_3`, used by Library).
/// - `style`: [`SegmentedStyle::Inset`] (Library, Account) or [`SegmentedStyle::CompactHud`] (HUD
///   Stats).
pub fn segmented(
    segments: &[Segment<'_>],
    label: Option<&'static str>,
    style: SegmentedStyle,
    ui: &Ui,
    cx: &mut App,
) -> gpui::Div {
    let compact = style == SegmentedStyle::CompactHud;
    let mut group = gpui::div()
        .flex()
        .flex_wrap()
        .when(label.is_some(), |g| g.flex_initial().min_w_0())
        .gap(len(tokens::S1))
        .when(!compact, |g| {
            g.items_center()
                .p(len(tokens::S1))
                .rounded(len(tokens::R_PANEL))
                .bg(color(tokens::SURF_INSET))
                .border_1()
                .border_color(color(tokens::GLASS_BORDER))
        });

    let (pad_x, pad_y, weight) = if compact {
        (tokens::S2, tokens::S1, FontWeight::MEDIUM)
    } else {
        (tokens::S3, metrics::SEGMENT_PY, FontWeight::SEMIBOLD)
    };
    for seg in segments {
        let text_color = if seg.selected {
            tokens::TEXT
        } else if seg.enabled || !compact {
            tokens::TEXT_2
        } else {
            tokens::TEXT_4
        };
        let body = gpui::div()
            .px(len(pad_x))
            .py(len(pad_y))
            .rounded(len(tokens::R_CONTROL))
            .text_size(text_len(tokens::T_SM))
            .font_weight(weight)
            .whitespace_nowrap()
            .flex()
            .items_center()
            .gap(len(tokens::S1))
            .text_color(color(text_color))
            .when(seg.selected, |s| {
                s.bg(color(tokens::SURF_CONTROL))
                    .when(!compact, |s| s.child("✓"))
            })
            .when(!seg.selected && seg.enabled, |s| {
                s.hover_pointer(|style| style.text_color(color(tokens::TEXT)))
            })
            .when(!seg.enabled, |s| s.opacity(metrics::DISABLED_OPACITY))
            .child(seg.label.to_owned());
        let id = SharedString::from(seg.id.to_owned());
        let pressed = pressable(
            gpui::div().child(body),
            id.clone(),
            PressA11y::button(seg.label.to_owned()).selected(seg.selected),
            Some(activate_cb(id, ui)),
            PressPolicy::default()
                .enabled(seg.enabled)
                .enter(EnterPolicy::PlainOnly),
            cx,
        );
        let item = ringed(seg.id, tokens::R_CONTROL, ui, pressed);
        group = if compact {
            group.child(hud_anchor(seg.id, ui, item))
        } else {
            group.child(item)
        };
    }

    match label {
        Some(label) => gpui::div()
            .flex()
            .items_center()
            .max_w_full()
            .min_w_0()
            .gap(len(tokens::S2))
            .child(
                gpui::div()
                    .flex_none()
                    .text_size(text_len(tokens::T_XS))
                    .text_color(color(tokens::TEXT_3))
                    .child(label),
            )
            .child(group),
        None => group,
    }
}

// --- chips ---------------------------------------------------------------------------------------

/// The one interactive pill chip (e.g. a library genre filter): selected look (`SURF_CONTROL` +
/// `LINE_3` + `✓`) when chosen, wired through [`pressable`].
pub fn chip(id: &str, label: &str, selected: bool, ui: &Ui, cx: &mut App) -> gpui::Div {
    let body = gpui::div()
        .flex()
        .items_center()
        .gap(len(tokens::S1))
        .px(len(tokens::S3))
        .py(len(tokens::S1))
        .rounded(len(tokens::R_PILL))
        .border_1()
        .text_size(text_len(tokens::T_SM))
        .font_weight(FontWeight::SEMIBOLD)
        .whitespace_nowrap()
        .when(selected, |chip| {
            chip.bg(color(tokens::SURF_CONTROL))
                .border_color(color(tokens::LINE_3))
                .text_color(color(tokens::TEXT))
                .child("✓")
        })
        .when(!selected, |chip| {
            chip.border_color(color(tokens::LINE_2))
                .text_color(color(tokens::TEXT_2))
                .hover_pointer(|style| style.text_color(color(tokens::TEXT)))
        })
        .child(label.to_owned());
    let shared_id = SharedString::from(id.to_owned());
    let pressed = pressable(
        gpui::div().child(body),
        shared_id.clone(),
        PressA11y::button(label.to_owned()).selected(selected),
        Some(activate_cb(shared_id, ui)),
        PressPolicy::default().enter(EnterPolicy::PlainOnly),
        cx,
    );
    ringed(id, tokens::R_PILL.min(metrics::SEGMENT_RADIUS), ui, pressed)
}

/// Compact monospace readout chip (e.g. the HUD bar's codec badge). Non-interactive.
pub fn readout_chip(text: impl Into<SharedString>) -> gpui::Div {
    theme::figure(text)
        .whitespace_nowrap()
        .px(len(tokens::S1))
        .py(len(metrics::CHIP_PY))
        .rounded(len(tokens::R_CONTROL))
        .bg(color(tokens::SURF_CONTROL))
        .text_size(text_len(tokens::T_XS))
        .text_color(color(tokens::TEXT_2))
}

/// Compact HUD glass label chip (the label beside the bar and the HUD's tooltips). Non-interactive.
pub fn glass_chip(text: impl Into<SharedString>, tone: Option<NoticeTone>) -> gpui::Div {
    let ink = tone.map_or(tokens::TEXT, |t| notice_palette(t).ink);
    theme::glass(
        theme::GlassLevel::Hud,
        gpui::Corners::all(len(tokens::R_CONTROL)),
    )
    .px(len(tokens::S2))
    .py(len(tokens::S1))
    .text_size(text_len(tokens::T_XS))
    .text_color(color(ink))
    .child(text.into())
}

/// Compact outlined pill tag (e.g. Account device/session badges). Non-interactive.
pub fn outline_chip(text: impl Into<SharedString>) -> gpui::Div {
    gpui::div()
        .px(len(tokens::S2))
        .rounded(len(tokens::R_PILL))
        .border_1()
        .border_color(color(tokens::LINE_2))
        .text_size(text_len(tokens::T_XS))
        .text_color(color(tokens::TEXT_2))
        .child(text.into())
}

// --- notices -------------------------------------------------------------------------------------

/// Status tones shared across notices, banners, toasts, HUD alerts and inline status lines.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoticeTone {
    Muted,
    Info,
    Success,
    Warning,
    Danger,
}

/// The design tokens for a [`NoticeTone`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NoticePalette {
    pub ink: u32,
    pub bg: u32,
    pub line: u32,
    pub accent: u32,
    pub assertive: bool,
}

/// The one mapping from a [`NoticeTone`] to its design tokens.
pub const fn notice_palette(tone: NoticeTone) -> NoticePalette {
    match tone {
        NoticeTone::Muted => NoticePalette {
            ink: tokens::TEXT_2,
            bg: tokens::SURF_CONTROL,
            line: tokens::LINE_2,
            accent: tokens::TEXT_3,
            assertive: false,
        },
        NoticeTone::Info => NoticePalette {
            ink: tokens::INFO_TEXT,
            bg: tokens::INFO_BG,
            line: tokens::INFO_LINE,
            accent: tokens::INFO,
            assertive: false,
        },
        NoticeTone::Success => NoticePalette {
            ink: tokens::SUCCESS_TEXT,
            bg: tokens::SUCCESS_BG,
            line: tokens::SUCCESS_LINE,
            accent: tokens::SUCCESS,
            assertive: false,
        },
        NoticeTone::Warning => NoticePalette {
            ink: tokens::WARNING_TEXT,
            bg: tokens::WARNING_BG,
            line: tokens::WARNING_LINE,
            accent: tokens::WARNING,
            assertive: true,
        },
        NoticeTone::Danger => NoticePalette {
            ink: tokens::DANGER_TEXT,
            bg: tokens::DANGER_BG,
            line: tokens::DANGER_LINE,
            accent: tokens::DANGER,
            assertive: true,
        },
    }
}

/// Register a live-region announcement in the toolkit accessibility tree (`Status`/`Polite` vs
/// `Alert`/`Assertive`).
pub fn announce(cx: &mut App, id: impl Into<gpui::ElementId>, label: String, polite: bool) {
    use gpui_ui_kit::{AccessibilityExt as _, AccessibilityNode, AriaLive, AriaProps, AriaRole};
    let props = if polite {
        AriaProps::with_role(AriaRole::Status).live(AriaLive::Polite)
    } else {
        AriaProps::with_role(AriaRole::Alert).live(AriaLive::Assertive)
    };
    cx.register_accessible(AccessibilityNode {
        element_id: id.into(),
        label: label.into(),
        props,
    });
}

/// A bordered inline notice box in `tone` at `T_SM` (`screens::problem`, `screens::notice`).
pub fn notice(tone: NoticeTone, message: impl Into<SharedString>) -> gpui::Div {
    notice_sized(tone, message, tokens::T_SM)
}

/// A bordered inline notice box in `tone` at an explicit text-size token (e.g. `T_BASE`).
pub fn notice_sized(tone: NoticeTone, message: impl Into<SharedString>, size: f32) -> gpui::Div {
    let look = notice_palette(tone);
    gpui::div()
        .w_full()
        .min_w_0()
        .p(len(tokens::S3))
        .rounded(len(tokens::R_SM))
        .bg(color(look.bg))
        .border_1()
        .border_color(color(look.line))
        .text_size(text_len(size))
        .text_color(color(look.ink))
        .child(message.into())
}

/// A titled inline notice banner with an icon, wrapping body and optional Close button
/// (`screens::warning`). Drawn from design tokens directly (never the toolkit theme).
pub fn notice_banner(
    id: &'static str,
    tone: NoticeTone,
    title: &'static str,
    message: impl Into<SharedString>,
    on_close: Option<&'static str>,
    ui: &Ui,
    cx: &mut App,
) -> gpui::Stateful<gpui::Div> {
    use gpui_ui_kit::{AccessibilityExt as _, AccessibilityNode, AriaProps, AriaRole};

    let look = notice_palette(tone);
    let glyph = match tone {
        NoticeTone::Warning | NoticeTone::Danger => "!",
        NoticeTone::Success => "✓",
        NoticeTone::Info | NoticeTone::Muted => "i",
    };
    cx.register_accessible(AccessibilityNode {
        element_id: id.into(),
        label: title.into(),
        props: AriaProps::with_role(if look.assertive {
            AriaRole::Alert
        } else {
            AriaRole::Status
        }),
    });
    let mut banner = gpui::div()
        .id(id)
        .font_family(SharedString::from(tokens::FACE_BODY))
        .flex()
        .items_start()
        .gap(len(tokens::S3))
        .p(len(tokens::S4))
        .bg(color(look.bg))
        .border_1()
        .border_color(color(look.line))
        .rounded(len(tokens::R_CONTROL))
        .child(
            gpui::div()
                .text_size(text_len(tokens::T_LG))
                .text_color(color(look.accent))
                .child(glyph),
        )
        .child(
            gpui::div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(len(tokens::S1))
                .child(
                    gpui::div()
                        .text_size(text_len(tokens::T_BASE))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(color(tokens::TEXT))
                        .child(title),
                )
                .child(
                    gpui::div()
                        .text_size(text_len(tokens::T_BASE))
                        .text_color(color(tokens::TEXT_2))
                        .child(message.into()),
                ),
        );
    if let Some(close_id) = on_close {
        banner = banner.child(button(
            Plain::new(close_id),
            "Close",
            Tone::Secondary,
            ui,
            cx,
        ));
    }
    banner
}

/// An inline live-region status line (Account section status announcements: borderless text
/// coloured by `tone`, registered in both the toolkit tree and native accessibility).
pub fn status_notice(
    id: SharedString,
    tone: NoticeTone,
    assertive: bool,
    label: &str,
    content: impl IntoElement,
    cx: &mut App,
) -> gpui::AnyElement {
    use gpui_ui_kit::accessibility::apply_native_accessibility;
    use gpui_ui_kit::{AccessibilityExt as _, AccessibilityNode, AriaLive, AriaProps, AriaRole};

    let look = notice_palette(tone);
    let props = if assertive {
        AriaProps::with_role(AriaRole::Alert).live(AriaLive::Assertive)
    } else {
        AriaProps::with_role(AriaRole::Status).live(AriaLive::Polite)
    };
    cx.register_accessible(AccessibilityNode {
        element_id: id.clone().into(),
        label: label.to_owned().into(),
        props: props.clone(),
    });
    let note = gpui::div()
        .id(id)
        .text_size(text_len(tokens::T_SM))
        .text_color(color(look.ink))
        .child(content);
    apply_native_accessibility(note, label.to_owned(), &props).into_any_element()
}

// --- dialog --------------------------------------------------------------------------------------

/// Width presets for [`Dialog`], each backed by a token in `design/photon.tokens.json`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DialogSize {
    /// Account confirm / rename / picker dialogs (440 pt max).
    Sm,
    /// Standard confirmation dialogs such as remove server and Couch leave (480 pt max).
    #[default]
    Md,
    /// Wide inspection dialogs such as certificate review (640 pt max).
    Lg,
}

impl DialogSize {
    fn max_width(self) -> f32 {
        match self {
            Self::Sm => metrics::ACCOUNT_DIALOG_W,
            Self::Md => metrics::DIALOG_MD_W,
            Self::Lg => metrics::DIALOG_LG_W,
        }
    }
}

/// Where the dialog panel centres inside its full-window scrim.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum DialogPane {
    /// Whole window (default).
    #[default]
    Full,
    /// Top half above a horizontal fold at `fold_top` window points.
    Across { fold_top: f32 },
    /// Trailing half past a vertical fold at `fold_right` window points.
    Beside { fold_right: f32 },
}

/// The one modal dialog across Photon: `MODAL_SCRIM` backdrop (occluding), level-2 raised panel
/// (`surface(SurfaceLevel::Raised)`), `T_H3` heading, scrollable when shorter than the viewport,
/// and optional focus-trap / backdrop-dismiss wiring.
///
/// Implements `RenderOnce` so its `AriaRole::Dialog` `[modal]` registration happens at prepaint
/// (after the buttons built into its content/footer), matching the committed `a11y-tree` order.
#[derive(gpui::IntoElement)]
pub struct Dialog {
    id: gpui::ElementId,
    scrim_id: Option<gpui::ElementId>,
    title: SharedString,
    size: DialogSize,
    pane: DialogPane,
    safe_area: gpui::Edges<gpui::Pixels>,
    page_pad: f32,
    content: Option<gpui::AnyElement>,
    footer: Option<gpui::AnyElement>,
    close_on_backdrop: bool,
    focus_handle: Option<gpui::FocusHandle>,
    restore_focus_to: Option<gpui::FocusHandle>,
    trap_targets: Vec<gpui::FocusHandle>,
    on_close: Option<Cb>,
}

/// Construct a [`Dialog`] sized and padded for `ui`.
pub fn dialog(id: impl Into<gpui::ElementId>, title: impl Into<SharedString>, ui: &Ui) -> Dialog {
    Dialog {
        id: id.into(),
        scrim_id: None,
        title: title.into(),
        size: DialogSize::default(),
        pane: DialogPane::Full,
        safe_area: ui.chrome.safe_area,
        page_pad: theme::page_pad(ui.form),
        content: None,
        footer: None,
        close_on_backdrop: false,
        focus_handle: None,
        restore_focus_to: None,
        trap_targets: Vec::new(),
        on_close: None,
    }
}

impl Dialog {
    pub fn scrim_id(mut self, id: impl Into<gpui::ElementId>) -> Self {
        self.scrim_id = Some(id.into());
        self
    }

    pub fn size(mut self, size: DialogSize) -> Self {
        self.size = size;
        self
    }

    pub fn pane(mut self, pane: DialogPane) -> Self {
        self.pane = pane;
        self
    }

    pub fn content(mut self, element: impl IntoElement) -> Self {
        self.content = Some(element.into_any_element());
        self
    }

    pub fn footer(mut self, element: impl IntoElement) -> Self {
        self.footer = Some(element.into_any_element());
        self
    }

    pub fn close_on_backdrop(mut self, close: bool) -> Self {
        self.close_on_backdrop = close;
        self
    }

    pub fn focus_handle(mut self, handle: gpui::FocusHandle) -> Self {
        self.focus_handle = Some(handle);
        self
    }

    pub fn restore_focus_to(mut self, handle: gpui::FocusHandle) -> Self {
        self.restore_focus_to = Some(handle);
        self
    }

    pub fn trap_targets(mut self, handles: impl IntoIterator<Item = gpui::FocusHandle>) -> Self {
        self.trap_targets = handles.into_iter().collect();
        self
    }

    pub fn on_close(mut self, handler: Cb) -> Self {
        self.on_close = Some(handler);
        self
    }
}

impl gpui::RenderOnce for Dialog {
    fn render(self, _window: &mut gpui::Window, cx: &mut App) -> impl IntoElement {
        use gpui_ui_kit::{
            AccessibilityExt as _, AccessibilityNode, AriaProps, AriaRole, AriaState,
        };

        cx.register_accessible(AccessibilityNode {
            element_id: self.id.clone(),
            label: self.title.clone(),
            props: AriaProps::with_role(AriaRole::Dialog).state(AriaState::Modal),
        });

        let content_id = self.id.clone();
        let mut panel = surface(SurfaceLevel::Raised)
            .w_full()
            .max_h(len(metrics::DIALOG_MAX_H))
            .min_w_0()
            .min_h_0()
            .flex_initial()
            .overflow_hidden()
            .p(len(tokens::S6))
            .gap(len(tokens::S4))
            .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(theme::type_role(theme::TypeRole::CardTitle, self.title).flex_none());
        if let Some(content) = self.content {
            // A control at the content's edge keeps its whole ring (#223).
            panel = panel.child(theme::with_ring_line_room(
                gpui::div()
                    .id((content_id, "content"))
                    .flex_initial()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(content),
            ));
        }
        if let Some(footer) = self.footer {
            panel = panel.child(gpui::div().flex_none().child(footer));
        }
        let mut panel = panel.id(self.id);

        if let Some(handle) = self.focus_handle {
            let trap_targets = self.trap_targets;
            let on_close = self.on_close.clone();
            let restore_focus_to = self.restore_focus_to.clone();
            panel = panel.track_focus(&handle).focusable();
            if !trap_targets.is_empty() {
                let targets = trap_targets.clone();
                // Capture phase so child `kit::button`s (`TabPolicy::Window`) cannot steal Tab
                // and move focus behind the modal scrim.
                panel = panel.capture_key_down(move |event: &gpui::KeyDownEvent, window, cx| {
                    if event.keystroke.key.as_str() != "tab" {
                        return;
                    }
                    let current = targets.iter().position(|target| target.is_focused(window));
                    if let Some(index) = gpui_ui_kit::FocusTrap::cycle_index(
                        targets.len(),
                        current,
                        event.keystroke.modifiers.shift,
                    ) {
                        window.focus(&targets[index], cx);
                    }
                    cx.stop_propagation();
                });
            }
            panel = panel.on_key_down(move |event: &gpui::KeyDownEvent, window, cx| {
                let key = event.keystroke.key.as_str();
                if key == "tab" && handle.is_focused(window) {
                    cx.stop_propagation();
                    return;
                }
                if key == "escape" && handle.is_focused(window) {
                    if let Some(handler) = on_close.as_ref() {
                        cx.stop_propagation();
                        if let Some(ref restore) = restore_focus_to {
                            window.focus(restore, cx);
                        }
                        handler(window, cx);
                    }
                }
            });
        }

        let safe = self.safe_area;
        let pad = len(self.page_pad);
        let pane = gpui::div()
            .absolute()
            .flex()
            .items_center()
            .justify_center()
            .pl(pad + safe.left)
            .pr(pad + safe.right)
            .pt(safe.top)
            .pb(safe.bottom);
        let pane = match self.pane {
            DialogPane::Across { fold_top } => pane
                .top_0()
                .left_0()
                .right_0()
                .h(gpui::px(fold_top))
                .pb(len(tokens::S4)),
            DialogPane::Beside { fold_right } => pane
                .top_0()
                .bottom_0()
                .left(gpui::px(fold_right))
                .right_0()
                .pl(len(tokens::S4)),
            DialogPane::Full => pane.top_0().left_0().size_full(),
        };

        let mut scrim = gpui::div()
            .id(self
                .scrim_id
                .unwrap_or_else(|| gpui::ElementId::Name("kit.dialog.scrim".into())))
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .occlude()
            .bg(color(tokens::MODAL_SCRIM))
            .on_scroll_wheel(|_, _, _| {});
        if self.close_on_backdrop {
            if let Some(handler) = self.on_close {
                let restore = self.restore_focus_to;
                scrim = scrim.on_mouse_down(gpui::MouseButton::Left, move |_, window, cx| {
                    if let Some(ref handle) = restore {
                        window.focus(handle, cx);
                    }
                    handler(window, cx);
                });
            }
        }
        let holder = gpui::div()
            .w_full()
            .max_w(len(self.size.max_width()))
            .max_h_full()
            .flex()
            .flex_col()
            .child(panel);
        scrim.child(pane.child(holder))
    }
}

// --- card ----------------------------------------------------------------------------------------

/// The toolkit's card. It lifts itself with a shadow of its own, past `theme::Elevation`. Where the
/// renderer draws shadows wrong (`platform::draws_shadows`) that came out as a coloured rectangle
/// under one card of a list, in sight at its round corners (#536): there the card has none.
#[track_caller]
pub fn card() -> gpui_ui_kit::Card {
    use gpui_ui_kit::Card;
    Card::new().style(|card| {
        if crate::platform::draws_shadows() {
            card
        } else {
            card.shadow_none()
        }
    })
}

// --- field ---------------------------------------------------------------------------------------

/// Semantic content kind of a [`Field`]: sets its native accessibility role (macOS `AXTextField`,
/// `EmailInput`, `UrlInput`, or `AXSecureTextField` / `PasswordInput` when [`Field::password`] is
/// set) so password managers and assistive technology identify form fields.
pub use gpui_ui_kit::InputKind as FieldKind;

/// Whether the text field with keyboard focus in a window is a password field, by the kit's rule. For
/// a host's backend (`set_secure_text_input_source`).
pub use gpui_ui_kit::secure_text_input;

/// How Tab / Shift-Tab behaves when a [`Field`] has focus.
///
/// Every enabled field is a Tab stop (`tab_stop(enabled)`; a disabled one is skipped). This controls only whether
/// the field's own wrapper intercepts Tab to advance focus:
/// - [`FieldTab::PassThrough`]: do not handle Tab on the field wrapper (used when an enclosing
///   `FocusTrap` or `PhotonPalette` owns Tab).
/// - [`FieldTab::Window`]: Tab / Shift-Tab moves through window Tab order (`focus_next` /
///   `focus_prev`), as on Account card fields (described text settings and password change).
/// - [`FieldTab::Cycle`]: Tab / Shift-Tab wraps through a modal dialog's control ids via
///   `Button::focus_handle_for`, as on Account's device-rename dialog.
#[derive(Debug, Clone, Default)]
pub enum FieldTab {
    #[default]
    PassThrough,
    Window,
    Cycle(Rc<Vec<String>>),
}

/// The one single-line text field across Photon: wraps `gpui_ui_kit::Input` with design-token
/// surface/text/border/placeholder colours, platform Ctrl+A policy (`CTRL_SELECTS_ALL`), focus
/// handle wiring, accessibility name/role/kind, optional visible label above the field, optional
/// `PhotonText` / `ClearSearch` Escape-clear context, optional Tab advancement ([`FieldTab`]), and
/// optional Enter-only submit (never `Input::on_change`, which also fires on focus-out and outside
/// mouse-down).
pub struct Field {
    id: SharedString,
    value: SharedString,
    placeholder: SharedString,
    label: Option<SharedString>,
    focus_handle: Option<gpui::FocusHandle>,
    kind: FieldKind,
    password: bool,
    new_password: bool,
    enabled: bool,
    clear_on_escape: bool,
    escape_leaves_when_empty: bool,
    tab: FieldTab,
    on_change: super::TextCb,
    on_submit: Option<Cb>,
}

/// What assistive technology is told of a field beside its value: its name, and a description.
///
/// The name is the label, or the placeholder of a field that has none. A field with a label tells
/// its placeholder too while it is empty, as the screen does, and whole where the screen cuts it
/// (#391): but not one that only repeats the label, and not one without a word (a password's
/// dots). It is the description, which the platform reads after the name; `in_name`: it follows the
/// label in the name, for a platform whose backend drops the description of an element that has a
/// name (Android's).
fn told_of_a_field(
    label: Option<&SharedString>,
    placeholder: &SharedString,
    empty: bool,
    in_name: bool,
) -> (SharedString, Option<SharedString>) {
    let Some(label) = label else {
        return (placeholder.clone(), None);
    };
    let says_more = placeholder.chars().any(char::is_alphanumeric)
        && placeholder.trim().to_lowercase() != label.trim().to_lowercase();
    if !empty || !says_more {
        (label.clone(), None)
    } else if in_name {
        (format!("{label}, {placeholder}").into(), None)
    } else {
        (label.clone(), Some(placeholder.clone()))
    }
}

/// Construct a [`Field`] with its element `id`, current `value`, `placeholder`, and live
/// `on_change` callback (invoked on every keystroke via `Input::on_text_change`, never on blur).
pub fn field(
    id: impl Into<SharedString>,
    value: impl Into<SharedString>,
    placeholder: impl Into<SharedString>,
    on_change: super::TextCb,
) -> Field {
    Field {
        id: id.into(),
        value: value.into(),
        placeholder: placeholder.into(),
        label: None,
        focus_handle: None,
        kind: FieldKind::Text,
        password: false,
        new_password: false,
        enabled: true,
        clear_on_escape: false,
        escape_leaves_when_empty: false,
        tab: FieldTab::PassThrough,
        on_change,
        on_submit: None,
    }
}

impl Field {
    /// Draw a visible `T_SM` label above the input (`S1` gap) and use it as the accessible name.
    pub fn label(mut self, label: impl Into<SharedString>) -> Self {
        self.label = Some(label.into());
        self
    }

    /// Use an explicit focus handle (e.g. `ui.focus.address`/`email`/`password` owned by a form's
    /// `FocusTrap`); otherwise the kit allocates `Button::focus_handle_for(id, cx).tab_stop(true)`.
    pub fn focus_handle(mut self, handle: gpui::FocusHandle) -> Self {
        self.focus_handle = Some(handle);
        self
    }

    /// Semantic content kind (`Text`, `Email`, `Url`) for native AX / password-manager autofill.
    pub fn kind(mut self, kind: FieldKind) -> Self {
        self.kind = kind;
        self
    }

    /// Mask the field as a secure password input (`AXSecureTextField` / `PasswordInput`).
    pub fn password(mut self, password: bool) -> Self {
        self.password = password;
        self
    }

    /// A [`Self::password`] field for a password being chosen (a new one, or its confirmation)
    /// and not one there already is: where the system tells the two apart, it is told.
    pub fn new_password(mut self, new_password: bool) -> Self {
        self.new_password = new_password;
        self
    }

    /// Whether the field accepts edits and Enter submission.
    pub fn enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }

    /// Attach `PhotonText` so Left/Right arrows stay in the field for caret movement inside
    /// `PhotonFrame` and Escape dispatches `ClearSearch` (calling `on_change("")`).
    pub fn clear_on_escape(mut self, clear: bool) -> Self {
        self.clear_on_escape = clear;
        self
    }

    /// With [`Field::clear_on_escape`], pass Escape on when the field is already empty, so the
    /// dialog around the field closes as it does from its buttons (#224). Off, an empty field
    /// keeps Escape (a search field on a page, where Escape would leave the page).
    pub fn escape_leaves_when_empty(mut self, leaves: bool) -> Self {
        self.escape_leaves_when_empty = leaves;
        self
    }

    /// Control whether Tab / Shift-Tab advances focus from this field ([`FieldTab`]).
    pub fn tab(mut self, tab: FieldTab) -> Self {
        self.tab = tab;
        self
    }

    /// Submit on a plain Enter going down, not on what the platform marks as its repeats (#413)
    /// (suppressed when disabled; never wired to `Input::on_change`, so blur, Tab and outside
    /// clicks never submit).
    pub fn on_submit(mut self, submit: Cb) -> Self {
        self.on_submit = Some(submit);
        self
    }

    /// Build the field element, ready to place or size (e.g. `.flex_1().min_w(...)`).
    pub fn build(self, cx: &mut App) -> gpui::Div {
        use gpui_ui_kit::{Button, Input};

        let handle = self.focus_handle.unwrap_or_else(|| {
            Button::focus_handle_for(self.id.clone(), cx).tab_stop(self.enabled)
        });
        let (name, description) = told_of_a_field(
            self.label.as_ref(),
            &self.placeholder,
            self.value.is_empty(),
            crate::platform::android(),
        );
        let escape_leaves = self.escape_leaves_when_empty && self.value.is_empty();
        let changed = Rc::clone(&self.on_change);
        // kit::field is where the toolkit Input is built
        #[allow(clippy::disallowed_methods)]
        let input = Input::new(self.id.clone())
            .focus_handle(handle)
            .value(self.value)
            .placeholder(self.placeholder)
            .aria_label(name)
            .when_some(description, Input::aria_description)
            .kind(self.kind)
            .password(self.password)
            .new_password(self.new_password)
            .disabled(!self.enabled)
            .bg_color(color(tokens::SURF_CANVAS))
            .text_color(color(tokens::TEXT))
            .border_color(color(tokens::LINE_2))
            .placeholder_color(color(tokens::TEXT_3))
            .text_size(text_len(metrics::FIELD_TEXT))
            .select_all_on_ctrl(super::CTRL_SELECTS_ALL)
            .on_text_change(move |text, window, cx| changed(text, window, cx));

        let needs_wrap = cfg!(any(feature = "automation", feature = "snapshots"))
            || self.clear_on_escape
            || !matches!(self.tab, FieldTab::PassThrough)
            || self.on_submit.as_ref().is_some_and(|_| self.enabled);

        let build_wrap = |input: Input| {
            let mut wrap = gpui::div();
            if self.clear_on_escape {
                let clear = Rc::clone(&self.on_change);
                wrap = wrap.key_context(super::TEXT_CONTEXT).on_action(
                    move |_: &super::ClearSearch, window, cx| {
                        if escape_leaves {
                            // On to Escape's next binding: the frame's `GoBack`.
                            cx.propagate();
                        } else {
                            clear("", window, cx);
                        }
                    },
                );
            }
            if !matches!(self.tab, FieldTab::PassThrough) {
                let tab_id = self.id.clone();
                let tab = self.tab;
                // `gpui_ui_kit::Input` lets Tab bubble so the host advances focus (as
                // `kit::pressable` does for every other control on the card / modal dialog).
                wrap = wrap.on_key_down(move |event: &gpui::KeyDownEvent, window, cx| {
                    if event.keystroke.key.as_str() != "tab" {
                        return;
                    }
                    match &tab {
                        FieldTab::Window => advance_tab_focus(
                            tab_id.as_ref(),
                            None,
                            event.keystroke.modifiers.shift,
                            window,
                            cx,
                        ),
                        FieldTab::Cycle(cycle) => advance_tab_focus(
                            tab_id.as_ref(),
                            Some(cycle),
                            event.keystroke.modifiers.shift,
                            window,
                            cx,
                        ),
                        FieldTab::PassThrough => return,
                    }
                    cx.stop_propagation();
                });
            }
            #[cfg(any(feature = "automation", feature = "snapshots"))]
            {
                wrap = wrap.relative().child(theme::place_marker(self.id.as_ref()));
            }
            wrap = wrap.child(input);
            // Enter-only submit: never wire the kit Input's `on_change`, which also fires on
            // focus-out and outside mouse-down (`third_party/gpui_ui_kit/src/input.rs`
            // `commit_edit`). A listener ahead of the Input's own and not `PhotonForm`'s `Submit`,
            // since an action does not know a held key's repeats: the Enter that opened a dialog
            // would save what its field starts with.
            if let Some(submit) = self.on_submit.filter(|_| self.enabled) {
                wrap = wrap.capture_key_down(move |event: &gpui::KeyDownEvent, window, cx| {
                    let keystroke = &event.keystroke;
                    if keystroke.key != "enter" || keystroke.modifiers.modified() {
                        return;
                    }
                    cx.stop_propagation();
                    if !event.is_held {
                        submit(window, cx);
                    }
                });
            }
            wrap
        };

        match self.label {
            Some(label) => {
                let container = gpui::div()
                    .flex()
                    .flex_col()
                    .gap(len(tokens::S1))
                    .child(theme::type_role(theme::TypeRole::FieldLabel, label));
                if needs_wrap {
                    container.child(build_wrap(input))
                } else {
                    container.child(input)
                }
            }
            None => build_wrap(input),
        }
    }
}

// --- row -----------------------------------------------------------------------------------------

/// Visual density and width behaviour for a [`Row`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RowDensity {
    /// Standard full-width list row (`T_BASE` title, `T_SM` subtitle, `S3` × `S2` padding).
    #[default]
    Standard,
    /// Compact HUD row (`T_SM` title, `T_XS` subtitle, `S3` × `S2` padding).
    Compact,
    /// Inline navigation row (`T_BASE` title, `S2` horizontal padding, intrinsic width — e.g.
    /// Account's compact-width "‹ Account" back row).
    Inline,
}

/// Surface a [`Row`] sits on: governs unselected ink, hover highlight, and selected fill.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RowSurface {
    /// Page / panel surface (Account): `TEXT_2` when unselected brightening to `TEXT` on hover;
    /// `TEXT` ink and `SURF_CONTROL` fill when selected.
    #[default]
    Page,
    /// Glass / HUD surface (palette, HUD glass inset): full `TEXT` ink, `GLASS_CONTROL` hover
    /// fill when pressable, and `SURF_CONTROL` fill when selected unless a beam ring marks it.
    Glass,
}

/// The one list/settings row control across Photon: title with optional subtitle, leading/trailing
/// accessories (chevron, disclosure, check, cover, metadata), optional below-row content (static
/// info rows), design-token typography and spacing ([`RowDensity`], [`RowSurface`]), and optional
/// press/focus/a11y/beam-ring wiring via [`pressable`].
pub struct Row {
    title: SharedString,
    subtitle: Option<SharedString>,
    density: RowDensity,
    surface: RowSurface,
    truncate_title: bool,
    touch_target: bool,
    leading: Option<gpui::AnyElement>,
    trailing: Vec<gpui::AnyElement>,
    below: Option<gpui::AnyElement>,
    id: Option<SharedString>,
    a11y_label: Option<SharedString>,
    selected: bool,
    semibold_selected: bool,
    enabled: bool,
    cycle: Option<Rc<Vec<String>>>,
    ring_override: Option<bool>,
    inset: Option<f32>,
}

/// Construct a [`Row`] carrying `title`. Call [`Row::pressable`] to make it interactive (wired
/// through [`pressable`] and the beam ring); without it, the row renders as a static info row.
pub fn row(title: impl Into<SharedString>) -> Row {
    Row {
        title: title.into(),
        subtitle: None,
        density: RowDensity::Standard,
        surface: RowSurface::Page,
        truncate_title: false,
        touch_target: false,
        leading: None,
        trailing: Vec::new(),
        below: None,
        id: None,
        a11y_label: None,
        selected: false,
        semibold_selected: false,
        enabled: true,
        cycle: None,
        ring_override: None,
        inset: None,
    }
}

impl Row {
    pub fn subtitle(mut self, subtitle: impl Into<SharedString>) -> Self {
        self.subtitle = Some(subtitle.into());
        self
    }

    pub fn density(mut self, density: RowDensity) -> Self {
        self.density = density;
        self
    }

    pub fn surface(mut self, surface: RowSurface) -> Self {
        self.surface = surface;
        self
    }

    pub fn truncate_title(mut self, truncate: bool) -> Self {
        self.truncate_title = truncate;
        self
    }

    pub fn touch_target(mut self, touch: bool) -> Self {
        self.touch_target = touch;
        self
    }

    pub fn leading(mut self, element: impl IntoElement) -> Self {
        self.leading = Some(element.into_any_element());
        self
    }

    /// Standard back-navigation chevron (`‹`, `T_LG`, inheriting the row's ink and hover).
    pub fn leading_chevron(self) -> Self {
        self.leading(
            gpui::div()
                .text_size(text_len(tokens::T_LG))
                .child("\u{2039}"),
        )
    }

    pub fn trailing(mut self, element: impl IntoElement) -> Self {
        self.trailing.push(element.into_any_element());
        self
    }

    /// Standard drill-in disclosure chevron (`›`, `T_LG`, `TEXT_3`).
    pub fn trailing_disclosure(self) -> Self {
        self.trailing(
            gpui::div()
                .text_size(text_len(tokens::T_LG))
                .text_color(color(tokens::TEXT_3))
                .child("\u{203a}"),
        )
    }

    /// Standard trailing selection check (`✓`, inheriting the row's ink).
    pub fn trailing_check(self) -> Self {
        self.trailing(gpui::div().flex_none().child("✓"))
    }

    /// Content stacked beneath a static info row's title and subtitle (e.g. a HUD action button).
    pub fn below(mut self, element: impl IntoElement) -> Self {
        self.below = Some(element.into_any_element());
        self
    }

    /// Wire the row as an interactive control under `id` via [`pressable`] and the beam ring.
    pub fn pressable(mut self, id: impl Into<SharedString>) -> Self {
        self.id = Some(id.into());
        self
    }

    /// Override the accessible name for a pressable row (defaults to the visible title).
    pub fn a11y_label(mut self, label: impl Into<SharedString>) -> Self {
        self.a11y_label = Some(label.into());
        self
    }

    pub fn selected(mut self, selected: bool) -> Self {
        self.selected = selected;
        self
    }

    pub fn semibold_selected(mut self, semibold: bool) -> Self {
        self.semibold_selected = semibold;
        self
    }

    pub fn enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }

    /// Confine Tab / Shift-Tab to modal `cycle` (with `EnterPolicy::Any`, matching panel rows).
    pub fn cycle(mut self, cycle: &Rc<Vec<String>>) -> Self {
        self.cycle = Some(Rc::clone(cycle));
        self
    }

    /// Override the beam ring for virtual-focus rows (palette, where GPUI focus stays in search).
    pub fn ring_on(mut self, on: bool) -> Self {
        self.ring_override = Some(on);
        self
    }

    /// Inset the ringed body by `x` on each side *inside* the press target, so the margin and
    /// the ring's band still take the pointer (the palette's result rows).
    pub fn inset(mut self, x: f32) -> Self {
        self.inset = Some(x);
        self
    }

    pub fn build(self, ui: &Ui, cx: &mut App) -> gpui::Div {
        let (title_size, subtitle_size) = match self.density {
            RowDensity::Compact => (tokens::T_SM, tokens::T_XS),
            RowDensity::Standard | RowDensity::Inline => (tokens::T_BASE, tokens::T_SM),
        };

        let Some(id) = self.id else {
            return gpui::div()
                .px(len(tokens::S3))
                .py(len(tokens::S2))
                .flex()
                .flex_col()
                .gap(len(tokens::S1))
                .child(
                    gpui::div()
                        .text_size(text_len(title_size))
                        .text_color(color(tokens::TEXT))
                        .when(self.truncate_title, |d| d.truncate())
                        .child(self.title),
                )
                .children(self.subtitle.map(|sub| {
                    gpui::div()
                        .text_size(text_len(subtitle_size))
                        .text_color(color(tokens::TEXT_2))
                        .child(sub)
                }))
                .children(self.below);
        };

        let inline = self.density == RowDensity::Inline;
        let ring_on = self
            .ring_override
            .unwrap_or_else(|| ui.ring.shows_on(id.as_ref()));
        let text_ink = match self.surface {
            RowSurface::Glass => tokens::TEXT,
            RowSurface::Page if self.selected => tokens::TEXT,
            RowSurface::Page => tokens::TEXT_2,
        };
        let weight = if self.selected && self.semibold_selected {
            FontWeight::SEMIBOLD
        } else {
            FontWeight::NORMAL
        };
        let selected_bg = match self.surface {
            RowSurface::Page => self.selected,
            RowSurface::Glass => self.selected && !ring_on,
        };
        let a11y_label = self.a11y_label.unwrap_or_else(|| self.title.clone());

        let mut body = gpui::div()
            .when(!inline, |row| row.w_full())
            .when(inline, |row| row.px(len(tokens::S2)))
            .when(!inline, |row| row.px(len(tokens::S3)).py(len(tokens::S2)))
            .when(self.touch_target, |row| {
                row.when_some(theme::touch_target(ui.form), |row, target| {
                    row.min_h(len(target))
                })
            })
            .rounded(len(tokens::R_CONTROL))
            .flex()
            .items_center()
            .when(inline, |row| row.gap(len(tokens::S2)))
            .when(!inline && self.surface == RowSurface::Glass, |row| {
                row.gap(len(tokens::S3))
            })
            .text_size(text_len(title_size))
            .font_weight(weight)
            .text_color(color(text_ink))
            .when(selected_bg, |row| row.bg(color(tokens::SURF_CONTROL)))
            // Modal picker rows (`cycle`) had no hover look; keep it that way.
            .when(
                self.enabled
                    && self.surface == RowSurface::Page
                    && !self.selected
                    && self.cycle.is_none(),
                |row| row.hover_pointer(|style| style.text_color(color(tokens::TEXT))),
            )
            .when(self.enabled && self.surface == RowSurface::Glass, |row| {
                row.hover_pointer(|style| style.bg(color(tokens::GLASS_CONTROL)))
            })
            .children(self.leading);

        body = match self.subtitle {
            None if inline => body.child(self.title),
            None => body.child(
                gpui::div()
                    .debug_selector(|| format!("{id}.title"))
                    .flex_1()
                    .min_w_0()
                    .when(self.truncate_title, |d| d.truncate())
                    .child(self.title),
            ),
            Some(sub) => body.child(
                gpui::div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(len(tokens::S1))
                    .child(
                        gpui::div()
                            .when(self.truncate_title, |d| d.truncate())
                            .child(self.title),
                    )
                    .child(
                        gpui::div()
                            .text_size(text_len(subtitle_size))
                            .text_color(color(tokens::TEXT_2))
                            .child(sub),
                    ),
            ),
        };
        body = body.children(self.trailing);

        let policy = match self.cycle {
            Some(cycle) => PressPolicy::default().enabled(self.enabled).cycle(&cycle),
            None => PressPolicy::default()
                .enabled(self.enabled)
                .enter(EnterPolicy::PlainOnly),
        };
        // With an inset, the press target wraps margin + ring + body, as the palette's rows
        // always have, so the margin and the ring band stay clickable.
        if let Some(x) = self.inset {
            let inner = gpui::div().mx(len(x)).flex().flex_col().child(ringed_on(
                id.as_ref(),
                ring_on,
                tokens::R_CONTROL,
                ui,
                body,
            ));
            return gpui::div().flex().flex_col().child(pressable(
                gpui::div().child(inner),
                id.clone(),
                PressA11y::button(a11y_label).selected(self.selected),
                Some(activate_cb(id.clone(), ui)),
                policy,
                cx,
            ));
        }
        let pressed = pressable(
            gpui::div().child(body),
            id.clone(),
            PressA11y::button(a11y_label).selected(self.selected),
            Some(activate_cb(id.clone(), ui)),
            policy,
            cx,
        );

        if inline {
            gpui::div()
                .flex()
                .child(ringed(id.as_ref(), tokens::R_CONTROL, ui, pressed))
        } else if self.ring_override.is_some() {
            ringed_on(
                id.as_ref(),
                ring_on,
                tokens::R_CONTROL,
                ui,
                pressed.w_full(),
            )
        } else {
            ringed(id.as_ref(), tokens::R_CONTROL, ui, pressed.w_full()).w_full()
        }
    }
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
    fn a_field_with_a_label_tells_its_placeholder_while_it_is_empty() {
        let told = |label: Option<&str>, placeholder: &str, empty, in_name| {
            let label = label.map(|label| SharedString::from(label.to_owned()));
            let placeholder = SharedString::from(placeholder.to_owned());
            let (name, more) = told_of_a_field(label.as_ref(), &placeholder, empty, in_name);
            (name.to_string(), more.map(|more| more.to_string()))
        };
        let name = |name: &str| (name.to_owned(), None);
        let (label, hint) = (Some("Time zone"), "Install default (Etc/UTC)");
        assert_eq!(
            told(label, hint, true, false),
            ("Time zone".to_owned(), Some(hint.to_owned()))
        );
        assert_eq!(
            told(label, hint, true, true),
            name("Time zone, Install default (Etc/UTC)")
        );
        for in_name in [false, true] {
            // It holds something; it says the same; there are no words in it.
            assert_eq!(told(label, hint, false, in_name), name("Time zone"));
            assert_eq!(told(label, "time zone ", true, in_name), name("Time zone"));
            assert_eq!(told(label, "••••", true, in_name), name("Time zone"));
            assert_eq!(told(label, "", true, in_name), name("Time zone"));
            // Without a label it is the name, whatever the field holds.
            assert_eq!(told(None, hint, true, in_name), name(hint));
            assert_eq!(told(None, hint, false, in_name), name(hint));
        }
    }

    #[test]
    fn off_switch_knob_meets_three_to_one_against_track_in_both_themes() {
        use crate::design::{contrast, light_of, over};
        for (surface, under) in [
            ("surf-panel", tokens::SURF_PANEL),
            ("surf-canvas", tokens::SURF_CANVAS),
            ("surf-raised", tokens::SURF_RAISED),
            (
                "hud-glass-control",
                over(
                    tokens::GLASS_CONTROL,
                    over(tokens::HUD_GLASS, tokens::SURF_CANVAS),
                ),
            ),
        ] {
            let track = over(SWITCH_OFF_TRACK, under);
            let knob = over(SWITCH_OFF_KNOB, track);
            let ratio = contrast(knob, track);
            assert!(
                ratio >= 3.0,
                "dark off-switch knob on track over {surface}: {ratio:.2}:1 < 3.0:1"
            );
        }
        let light_track = light_of(SWITCH_OFF_TRACK);
        let light_knob = light_of(SWITCH_OFF_KNOB);
        for (surface, under) in [
            ("surf-panel", tokens::light::SURF_PANEL),
            ("surf-canvas", tokens::light::SURF_CANVAS),
            ("surf-raised", tokens::light::SURF_RAISED),
        ] {
            let track = over(light_track, under);
            let knob = over(light_knob, track);
            let ratio = contrast(knob, track);
            assert!(
                ratio >= 3.0,
                "light off-switch knob on track over {surface}: {ratio:.2}:1 < 3.0:1"
            );
        }
    }

    #[test]
    #[should_panic(expected = "destructive action")]
    fn plain_button_rejects_sign_out_of_this_device_label() {
        assert_not_registered_action("custom.id", "Sign out of this Mac");
    }
}
