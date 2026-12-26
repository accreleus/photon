//! The hidden `<textarea>` that connects browser IMEs to GPUI.
//!
//! IMEs (software keyboards, composition engines) decide what backspace,
//! autocorrect, and suggestions mean by inspecting the focused editable
//! element's value and selection. This module owns that element and keeps a
//! window of the document's text mirrored into it, so IME edits arrive as
//! interpretable events instead of operations against an empty field.
//!
//! The element's value and selection are only ever written by [`sync`],
//! reached through [`ImeMirror::schedule_sync`]: every write is observed by
//! the IME and makes the browser restart the IME's input connection, so
//! writes must be coalesced to at most one per browser event-loop turn,
//! landing only after the current gesture's events have all dispatched.
//! Keeping the element and its write path private to this module makes that
//! discipline a compile-time guarantee rather than a convention.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gpui::{Autocapitalize, TextInputAction, TextInputConfiguration};
use wasm_bindgen::JsCast;

use crate::secure_mirror::{
    ElementKind, PASSWORD_ATTRIBUTES, autocomplete, stand_in, still_as_blur_left_it,
    sync_writes_element, window_is_here,
};
use crate::window::WebWindowInner;

/// UTF-16 code units of document text mirrored on each side of the
/// selection.
///
/// There is no demand-driven protocol to size this against: an IME's
/// context requests (e.g. Android's `getTextBeforeCursor`) are answered by
/// the browser from the element's current state, invisibly to the page, so
/// the window must be provisioned ahead of time. The lower bound is what
/// IMEs actually read — sentence-scale context, on the order of a hundred
/// units. The upper bound is that the window size is a per-keystroke cost,
/// not a one-time cost: every imported edit diffs the element's full value
/// against the stored mirror, and every rebuild writes the full window into
/// the element and re-snapshots it across the browser–IME boundary, all on
/// the main thread between frames. An IME that would read further than the
/// window simply sees text truncated at the window's edge — the same thing
/// it sees near the start of any short field — so oversizing buys nothing.
const CONTEXT_CHARS: usize = 512;

/// The element is left alone until the selection gets this close to the
/// mirrored window's edge (unless it desynchronizes outright). Must exceed
/// the span an IME plausibly reads or edits around the caret within a
/// single gesture (a long word plus autocorrect lookback); beyond that,
/// recentering lazily is strictly better, because every recenter is an
/// element write and therefore an IME restart.
const MIN_EDGE_CHARS: usize = 64;

/// The hidden `<textarea>` IMEs edit, plus the bookkeeping that relates it
/// to the document.
///
/// The element and every value/selection write on it are private to this
/// module; other code interacts through read accessors, focus and
/// virtual-keyboard control, and [`ImeMirror::schedule_sync`].
pub(crate) struct ImeMirror {
    element: web_sys::HtmlTextAreaElement,
    /// PHOTON (W7): the two elements' parent, which hears their events, and the document that
    /// makes the second one.
    container: web_sys::HtmlElement,
    document: web_sys::Document,
    /// PHOTON (W7): the `<input type="password">` the browser's text input works on while a
    /// secure text field has focus (`secure_mirror.rs`). It is made when one takes focus and
    /// removed when it leaves, so the page has no password field at any other time.
    password: RefCell<Option<web_sys::HtmlInputElement>>,
    /// The mirror text most recently synced to (or observed in) the hidden
    /// element. `input` events diff the element's new value against this to
    /// recover what edit the IME performed.
    text: RefCell<String>,
    /// The element's selection (in element-local UTF-16 offsets) as of the
    /// last sync or imported edit. Gives IME edits their position relative
    /// to the caret; deliberately element-local, never document
    /// coordinates, which go stale in a collaborative document.
    selection: Cell<(u32, u32)>,
    /// Document offset where the mirror window starts — as a *hint only*.
    /// It is never trusted for edits: every use first re-verifies the
    /// stored window text against the document at this alignment, so a
    /// stale hint costs a window rebuild instead of a misplaced edit.
    window_hint: Cell<usize>,
    /// Whether a coalesced sync is already scheduled for the next task.
    /// Multiple sync requests within one gesture must collapse into a
    /// single element write after the gesture: keyboards sample the field
    /// between writes, and a mid-gesture barrage desynchronizes their word
    /// model.
    sync_scheduled: Cell<bool>,
    /// Whether the `selectionchange` import saw an element selection move
    /// it could not apply (the app selection changed underneath). Sync
    /// normally defers to a pending import when the element's live
    /// selection has moved; a rejected import means no import is coming,
    /// so the next sync must reassert the app's state instead of waiting.
    selection_import_rejected: Cell<bool>,
    /// PHOTON (W7): the password element is still as the window's loss of focus left it:
    /// emptied, and not written to since by a sync or an imported edit
    /// (`secure_mirror::replaces_whole_field`).
    as_blur_left_it: Cell<bool>,
}

impl ImeMirror {
    pub(crate) fn new(
        document: &web_sys::Document,
        body: &web_sys::HtmlElement,
        touch_input: bool,
    ) -> anyhow::Result<Self> {
        // A textarea rather than an input: single-line inputs silently strip
        // newlines from assigned values, which would make the mirror text
        // disagree with what was written into it.
        let element: web_sys::HtmlTextAreaElement = document
            .create_element("textarea")
            .map_err(|e| anyhow::anyhow!("Failed to create textarea element: {e:?}"))?
            .dyn_into()
            .map_err(|e| anyhow::anyhow!("Created element is not a textarea: {e:?}"))?;
        Self::hide(&element);
        // PHOTON (W7): the elements share a parent, which is where their events are heard
        // (they all bubble), whichever of the two has focus.
        let container: web_sys::HtmlElement = document
            .create_element("div")
            .map_err(|e| anyhow::anyhow!("Failed to create the input container: {e:?}"))?
            .dyn_into()
            .map_err(|e| anyhow::anyhow!("Created container is not an element: {e:?}"))?;
        let style = container.style();
        style.set_property("position", "fixed").ok();
        style.set_property("top", "0").ok();
        style.set_property("left", "0").ok();
        style.set_property("width", "0").ok();
        style.set_property("height", "0").ok();
        container
            .append_child(&element)
            .map_err(|e| anyhow::anyhow!("Failed to append input to its container: {e:?}"))?;
        body.append_child(&container)
            .map_err(|e| anyhow::anyhow!("Failed to append input to body: {e:?}"))?;
        Self::focus_element(&element);
        // The element must stay focused to receive hardware-key and IME
        // events, but on touch-first devices a focused *editable* element
        // invites the browser to summon the virtual keyboard on the next
        // user gesture — including a scroll. Suppress the virtual keyboard
        // until an editable tap, without disabling hardware IME composition.
        if touch_input {
            element
                .set_attribute("inputmode", "none")
                .map_err(|error| anyhow::anyhow!("Failed to configure input mode: {error:?}"))?;
        }

        let this = Self {
            element,
            container,
            document: document.clone(),
            password: RefCell::new(None),
            text: RefCell::new(String::new()),
            selection: Cell::new((0, 0)),
            window_hint: Cell::new(0),
            sync_scheduled: Cell::new(false),
            selection_import_rejected: Cell::new(false),
            as_blur_left_it: Cell::new(false),
        };
        // Until an input handler asks otherwise, the element is an IME
        // conduit, not a form field: browser-side text assistance would
        // mutate it behind the app's back.
        this.apply_configuration(&TextInputConfiguration::default());
        Ok(this)
    }

    /// Maps a [`TextInputConfiguration`] onto the element's text-assistance
    /// attributes. Callers must only invoke this on actual configuration
    /// changes (GPUI diffs before forwarding): mutating the focused element
    /// can restart the IME's input connection.
    pub(crate) fn apply_configuration(&self, configuration: &TextInputConfiguration) {
        let element: &web_sys::Element = self.element.as_ref();
        self.element.set_spellcheck(configuration.suggestions);
        let on_off = |enabled: bool| if enabled { "on" } else { "off" };
        element
            .set_attribute("autocomplete", on_off(configuration.suggestions))
            .ok();
        element
            .set_attribute("autocorrect", on_off(configuration.autocorrect))
            .ok();
        element
            .set_attribute(
                "autocapitalize",
                match configuration.autocapitalize {
                    Autocapitalize::None => "off",
                    Autocapitalize::Words => "words",
                    Autocapitalize::Sentences => "sentences",
                    Autocapitalize::Characters => "characters",
                },
            )
            .ok();
        let enter_key_hint = match configuration.input_action {
            TextInputAction::Unspecified => None,
            TextInputAction::Enter => Some("enter"),
            TextInputAction::Done => Some("done"),
            TextInputAction::Go => Some("go"),
            TextInputAction::Next => Some("next"),
            TextInputAction::Previous => Some("previous"),
            TextInputAction::Search => Some("search"),
            TextInputAction::Send => Some("send"),
        };
        match enter_key_hint {
            Some(hint) => element.set_attribute("enterkeyhint", hint).ok(),
            None => element.remove_attribute("enterkeyhint").ok(),
        };
        // PHOTON (W7): the password element shows the same action key.
        if let Some(password) = self.password.borrow().as_ref() {
            match enter_key_hint {
                Some(hint) => password.set_attribute("enterkeyhint", hint).ok(),
                None => password.remove_attribute("enterkeyhint").ok(),
            };
        }
    }

    pub(crate) fn event_target(&self) -> &web_sys::EventTarget {
        self.container.as_ref()
    }

    /// PHOTON (W7): the hidden style both elements have.
    fn hide(element: &web_sys::HtmlElement) {
        let style = element.style();
        style.set_property("position", "fixed").ok();
        style.set_property("top", "0").ok();
        style.set_property("left", "0").ok();
        style.set_property("width", "1px").ok();
        style.set_property("height", "1px").ok();
        style.set_property("opacity", "0").ok();
        // Android Chrome zooms the visual viewport onto a focused text input
        // whose font is smaller than 16px; with page zoom disabled the user
        // can never zoom back out, so keep the hidden IME input at 16px.
        style.set_property("font-size", "16px").ok();
    }

    /// PHOTON (W7): the element the browser's text input works on now.
    fn field(&self) -> Field {
        match self.password.borrow().as_ref() {
            Some(password) => Field::Password(password.clone()),
            None => Field::Text(self.element.clone()),
        }
    }

    /// PHOTON (W7): whether the element stands for a secure text field.
    pub(crate) fn is_secure(&self) -> bool {
        self.password.borrow().is_some()
    }

    /// PHOTON (W7): have the browser's text input work on the right kind of element for the
    /// focused text input: the `<textarea>` for an ordinary field, and for a secure text field
    /// an `<input type="password">`, which the browser masks, keeps its suggestions and its
    /// learning away from, and lets a password manager recognise. The password element is
    /// emptied and removed when the secure field is left. Focus stays with whichever element
    /// is in use.
    pub(crate) fn set_kind(&self, kind: ElementKind) {
        let had_focus = self.is_focused();
        match kind {
            ElementKind::Password { new } => {
                let existing = self.password.borrow().clone();
                let password = match existing {
                    Some(password) => password,
                    None => {
                        let Some(password) =
                            self.document
                                .create_element("input")
                                .ok()
                                .and_then(|element| {
                                    element.dyn_into::<web_sys::HtmlInputElement>().ok()
                                })
                        else {
                            log::error!("failed to create the password input");
                            return;
                        };
                        for (name, value) in PASSWORD_ATTRIBUTES {
                            password.set_attribute(name, value).ok();
                        }
                        // The software keyboard and editability are as the other element's.
                        if let Some(mode) = self.element.get_attribute("inputmode") {
                            password.set_attribute("inputmode", &mode).ok();
                        }
                        if let Some(hint) = self.element.get_attribute("enterkeyhint") {
                            password.set_attribute("enterkeyhint", &hint).ok();
                        }
                        password.set_read_only(self.element.read_only());
                        Self::hide(&password);
                        if self.container.append_child(&password).is_err() {
                            log::error!("failed to add the password input to the page");
                            return;
                        }
                        *self.password.borrow_mut() = Some(password.clone());
                        password
                    }
                };
                password
                    .set_attribute("autocomplete", autocomplete(new))
                    .ok();
                if had_focus {
                    Self::focus_element(&password);
                }
            }
            ElementKind::Text => {
                let Some(password) = self.password.borrow_mut().take() else {
                    return;
                };
                password.set_value("");
                if had_focus {
                    Self::focus_element(&self.element);
                }
                password.remove();
            }
        }
    }

    /// PHOTON (W7): empty the element in use and what is remembered of it: what it held
    /// belonged to another field.
    pub(crate) fn clear(&self) {
        let field = self.field();
        if !field.value().is_empty() {
            field.set_value("");
        }
        self.text.borrow_mut().clear();
        self.selection.set((0, 0));
        self.selection_import_rejected.set(false);
        // Emptied while the window is away, it stays so until the window is here again.
        self.as_blur_left_it.set(self.window_is_away());
    }

    /// PHOTON (W7): the window lost focus or the page was hidden (the browser's `blur` and
    /// `visibilitychange` said so): the app keeps nothing in the password element meanwhile.
    /// The event empties it; the document is asked only whether it then counts as emptied
    /// while away (`clear`).
    pub(crate) fn empty_while_away(&self) {
        if self.is_secure() {
            self.clear();
        }
    }

    /// PHOTON (W7): whether the window is away, asked of the document now and not kept
    /// (`secure_mirror::window_is_here`): it is here only while the document has the focus,
    /// the page is shown and the element in use is the active one.
    pub(crate) fn window_is_away(&self) -> bool {
        let document_has_focus = self.document.has_focus().unwrap_or(true);
        let page_shown = js_sys::Reflect::get(&self.document, &"visibilityState".into())
            .ok()
            .and_then(|state| state.as_string())
            .is_none_or(|state| state == "visible");
        !window_is_here(document_has_focus, page_shown, self.is_focused())
    }

    /// PHOTON (W7): `secure_mirror::still_as_blur_left_it`, for an edit whose event is
    /// `trusted` or not.
    pub(crate) fn is_as_blur_left_it(&self, trusted: bool) -> bool {
        let emptied = self.as_blur_left_it.get();
        still_as_blur_left_it(emptied, emptied && self.window_is_away(), trusted)
    }

    pub(crate) fn focus(&self) {
        Self::focus_element(self.field().html());
    }

    fn focus_element(element: &web_sys::HtmlElement) {
        // The hidden mirror is not a scroll target: revealing its caret can
        // pan Android Chrome's visual viewport when the keyboard opens.
        let options = web_sys::FocusOptions::new();
        options.set_prevent_scroll(true);
        if let Err(error) = element.focus_with_options(&options) {
            log::warn!("Failed to focus IME mirror: {error:?}");
        }
    }

    pub(crate) fn is_focused(&self) -> bool {
        let field = self.field();
        let element: &web_sys::Element = field.html().as_ref();
        web_sys::window()
            .and_then(|window| window.document())
            .and_then(|document| document.active_element())
            .is_some_and(|active| &active == element)
    }

    pub(crate) fn blur(&self) {
        self.field().html().blur().ok();
    }

    pub(crate) fn virtual_keyboard_enabled(&self) -> bool {
        self.element.get_attribute("inputmode").as_deref() != Some("none")
    }

    pub(crate) fn set_read_only(&self, read_only: bool) {
        self.element.set_read_only(read_only);
        if let Some(password) = self.password.borrow().as_ref() {
            password.set_read_only(read_only);
        }
    }

    pub(crate) fn set_virtual_keyboard_enabled(&self, enabled: bool) {
        if let Err(error) = self
            .element
            .set_attribute("inputmode", if enabled { "text" } else { "none" })
        {
            log::warn!("Failed to configure input mode: {error:?}");
        }
        if let Some(password) = self.password.borrow().as_ref() {
            password
                .set_attribute("inputmode", if enabled { "text" } else { "none" })
                .ok();
        }
    }

    pub(crate) fn remove(&self) {
        // PHOTON (W7): a password element is emptied before it goes with the rest.
        self.set_kind(ElementKind::Text);
        self.container.remove();
    }

    pub(crate) fn value(&self) -> String {
        self.field().value()
    }

    pub(crate) fn selection_start(&self) -> Option<u32> {
        self.field().selection_start().ok().flatten()
    }

    pub(crate) fn element_selection_end(&self) -> Option<u32> {
        self.field().selection_end().ok().flatten()
    }

    pub(crate) fn stored_text(&self) -> String {
        self.text.borrow().clone()
    }

    pub(crate) fn stored_selection(&self) -> (u32, u32) {
        self.selection.get()
    }

    /// Adopts the element's current value and selection as the mirror
    /// baseline without writing to the element. Used when the browser
    /// itself applied an edit (an imported IME edit, a composition commit):
    /// the element is already what the IME expects, and echoing a write
    /// back would restart the IME mid-gesture.
    pub(crate) fn adopt_element_state(&self) {
        self.as_blur_left_it.set(false);
        *self.text.borrow_mut() = self.field().value();
        let selection_start = self.selection_start().unwrap_or(0);
        let selection_end = self
            .field()
            .selection_end()
            .ok()
            .flatten()
            .unwrap_or(selection_start);
        self.selection.set((selection_start, selection_end));
    }

    /// Records that an element selection move could not be imported, so
    /// the next sync reasserts the app's state rather than deferring to an
    /// import that is no longer coming.
    pub(crate) fn reject_selection_import(&self) {
        self.selection_import_rejected.set(true);
    }

    /// Schedules a coalesced sync of the mirror for the next task.
    ///
    /// Event handlers must not write to the mirror element mid-gesture:
    /// every write (value, selection) is observed by the IME, and a
    /// sequence of writes inside one gesture desynchronizes its model of
    /// the field (every native-behaving reference — a plain textarea —
    /// performs at most one such change per gesture). Deferring to a
    /// zero-delay timeout coalesces all sync requests from one gesture into
    /// a single write that lands after the browser has finished processing
    /// the gesture's events.
    ///
    /// `sync` is deliberately nested here so that scheduling is the only
    /// way to reach it: a direct synchronous call would reintroduce the
    /// mid-gesture writes this indirection exists to prevent.
    pub(crate) fn schedule_sync(window: &Rc<WebWindowInner>) {
        if window.ime_mirror.sync_scheduled.replace(true) {
            return;
        }
        let closure = wasm_bindgen::closure::Closure::once_into_js({
            let window = Rc::clone(window);
            move || {
                window.ime_mirror.sync_scheduled.set(false);
                sync(&window);
            }
        });
        window
            .browser_window
            .set_timeout_with_callback(closure.unchecked_ref())
            .ok();

        /// Mirrors the text surrounding the selection into the hidden
        /// element.
        ///
        /// With an empty element, Gboard deletes against its private buffer
        /// (the keypress reaches the page only as an `"Unidentified"`
        /// placeholder) and its suggestion strip has no context. Mirroring
        /// a window of real text makes those operations arrive as
        /// interpretable `beforeinput` events.
        ///
        /// All offsets are UTF-16 code units on both sides: GPUI's
        /// input-handler protocol and JavaScript string indexing agree by
        /// construction.
        ///
        /// Writing to the element is a last resort: any rewrite of its
        /// value or selection makes the browser restart the IME's input
        /// connection, which resets the keyboard's state — fatal in the
        /// middle of a keyboard's multi-step edit sequence (suggestion
        /// picks arrive as delete-then-insert pairs). After an imported
        /// edit, the element already *is* a faithful — if off-center —
        /// window of the document, so this first verifies the element
        /// against the document at its current alignment and skips every
        /// write while that holds. The window is rebuilt only when the app
        /// changed independently (caret moved by tap or keybinding, remote
        /// edit inside the window) or the selection drifted too close to
        /// the window's edge to give the IME context.
        fn sync(window: &WebWindowInner) {
            if window.is_composing.get() {
                return;
            }
            let mirror = &window.ime_mirror;
            // PHOTON (W7): the password element is empty while the window is away
            // (`secure_mirror::sync_writes_element`). Once written here, it is not as the
            // window's loss of focus left it.
            let away = mirror.is_secure() && mirror.window_is_away();
            if !sync_writes_element(mirror.is_secure(), away) {
                return;
            }
            mirror.as_blur_left_it.set(false);
            // A live element selection that differs from the stored baseline
            // while the value still matches is an IME-driven selection move
            // whose `selectionchange` import hasn't dispatched yet (the event
            // is asynchronous, and this sync may run first). The element owns
            // the selection until that import runs: writing now would clobber
            // an in-progress gesture, e.g. Android's slide-on-backspace
            // growing its selection. The import reconciles the two sides and
            // schedules a fresh sync when it cannot adopt the move.
            if !mirror.selection_import_rejected.replace(false)
                && *mirror.text.borrow() == mirror.field().value()
            {
                let live_start = mirror.selection_start().unwrap_or(0);
                let live_end = mirror.element_selection_end().unwrap_or(live_start);
                if (live_start, live_end) != mirror.selection.get() {
                    return;
                }
            }
            let selection = window
                .with_input_handler(|handler| handler.selected_text_range(false))
                .flatten();
            let Some(selection) = selection else {
                if !mirror.text.borrow().is_empty() {
                    mirror.field().set_value("");
                    mirror.text.borrow_mut().clear();
                }
                mirror.selection.set((0, 0));
                return;
            };
            // The mirrored window never crosses the handler's editable
            // range: everything in the element is reachable by multi-step
            // IME edit gestures (word deletion, autocorrect rewrites), so
            // text outside the range must not be mirrored at all. The IME
            // sees the range's edges as the field's edges.
            let editable_range = window
                .with_input_handler(|handler| handler.text_input_editable_range())
                .flatten();

            if is_consistent(
                window,
                &selection.range,
                editable_range.as_ref(),
                MIN_EDGE_CHARS,
            ) {
                return;
            }

            // A caret move within the existing window (a tap into nearby
            // text) must update only the element's selection, like a native
            // tap in a plain textarea. Rewriting the value restarts the IME
            // connection, which desynchronizes the keyboard's word model
            // right when it is about to act on the tapped word.
            if move_selection_within_window(
                window,
                &selection.range,
                editable_range.as_ref(),
                MIN_EDGE_CHARS,
            ) {
                return;
            }

            let mut window_range = selection.range.start.saturating_sub(CONTEXT_CHARS)
                ..selection.range.end + CONTEXT_CHARS;
            if let Some(editable_range) = &editable_range {
                window_range.start = window_range.start.max(editable_range.start);
                window_range.end = window_range
                    .end
                    .min(editable_range.end)
                    .max(window_range.start);
            }
            let mut adjusted = None;
            let text = document_text(window, window_range.clone(), &mut adjusted);
            let window_start = adjusted.unwrap_or(window_range).start;

            if *mirror.text.borrow() != text || mirror.field().value() != text {
                mirror.field().set_value(&text);
                *mirror.text.borrow_mut() = text;
            }

            mirror.window_hint.set(window_start);
            let selection_start = selection.range.start.saturating_sub(window_start) as u32;
            let selection_end = selection.range.end.saturating_sub(window_start) as u32;
            if mirror.field().selection_start().ok().flatten() != Some(selection_start)
                || mirror.field().selection_end().ok().flatten() != Some(selection_end)
            {
                mirror
                    .field()
                    .set_selection_range(selection_start, selection_end)
                    .ok();
            }
            // Read the selection back rather than trusting the computed
            // values: the browser clamps out-of-bounds positions, and a
            // stored selection the element doesn't actually have would
            // corrupt the next diff.
            let actual_start = mirror.field().selection_start().ok().flatten();
            let actual_end = mirror.field().selection_end().ok().flatten();
            mirror.selection.set((
                actual_start.unwrap_or(selection_start),
                actual_end.unwrap_or(selection_end),
            ));
        }
    }
}

/// PHOTON (W7): the element the browser's text input works on: the `<textarea>`, or while a
/// secure text field has focus an `<input type="password">`. The same few calls on either.
enum Field {
    Text(web_sys::HtmlTextAreaElement),
    Password(web_sys::HtmlInputElement),
}

impl Field {
    fn html(&self) -> &web_sys::HtmlElement {
        match self {
            Self::Text(element) => element.as_ref(),
            Self::Password(element) => element.as_ref(),
        }
    }

    fn value(&self) -> String {
        match self {
            Self::Text(element) => element.value(),
            Self::Password(element) => element.value(),
        }
    }

    fn set_value(&self, value: &str) {
        match self {
            Self::Text(element) => element.set_value(value),
            Self::Password(element) => element.set_value(value),
        }
    }

    fn selection_start(&self) -> Result<Option<u32>, wasm_bindgen::JsValue> {
        match self {
            Self::Text(element) => element.selection_start(),
            Self::Password(element) => element.selection_start(),
        }
    }

    fn selection_end(&self) -> Result<Option<u32>, wasm_bindgen::JsValue> {
        match self {
            Self::Text(element) => element.selection_end(),
            Self::Password(element) => element.selection_end(),
        }
    }

    fn set_selection_range(&self, start: u32, end: u32) -> Result<(), wasm_bindgen::JsValue> {
        match self {
            Self::Text(element) => element.set_selection_range(start, end),
            Self::Password(element) => element.set_selection_range(start, end),
        }
    }
}

/// PHOTON (W7): the document's text in `range`, as the mirror compares it with the element.
/// An ordinary field's own text. A secure text field gives none, so it is stood in for
/// (`secure_mirror::stand_in`): what matters to the browser's text input there is how long the
/// text is and where the caret is, and the field's handler says both.
fn document_text(
    window: &WebWindowInner,
    range: std::ops::Range<usize>,
    adjusted: &mut Option<std::ops::Range<usize>>,
) -> String {
    if !window.ime_mirror.is_secure() {
        return window
            .with_input_handler(|handler| handler.text_for_range(range, adjusted))
            .flatten()
            .unwrap_or_default();
    }
    let length = window
        .with_input_handler(|handler| handler.text_length_utf16())
        .flatten()
        .unwrap_or(0);
    stand_in(&window.ime_mirror.text.borrow(), length, range)
}

/// Attempts to represent a changed app selection as a pure element
/// selection move within the existing mirror window.
///
/// The stored window-start hint is re-verified textually against the
/// document before use, so a stale hint (remote edit, any drift) fails
/// verification and falls through to a full window rebuild rather than
/// mispositioning the selection.
fn move_selection_within_window(
    window: &WebWindowInner,
    app_selection: &std::ops::Range<usize>,
    editable_range: Option<&std::ops::Range<usize>>,
    min_edge: usize,
) -> bool {
    let mirror = &window.ime_mirror;
    let stored_text = mirror.text.borrow().clone();
    let stored_length = stored_text.encode_utf16().count();
    if stored_length == 0 || mirror.field().value() != stored_text {
        return false;
    }
    let window_start = mirror.window_hint.get();

    // The new selection must sit inside the window with enough context
    // on both sides — except where the window is pinned to a boundary (of
    // the document or of the editable range), where less context is all
    // the context there is. This is the common case: a chat thread's
    // caret usually sits at the end of the document, where the window has
    // no right margin at all.
    // A window that leaks outside the editable range mirrors text the IME
    // must not reach, however consistent it is.
    if let Some(range) = editable_range
        && (window_start < range.start || window_start + stored_length > range.end)
    {
        return false;
    }
    let left_boundary = editable_range.map_or(0, |range| range.start);
    let Some(selection_start) = app_selection.start.checked_sub(window_start) else {
        return false;
    };
    let selection_end = selection_start + (app_selection.end - app_selection.start);
    if selection_end > stored_length {
        return false;
    }
    if selection_start < min_edge && window_start > left_boundary {
        return false;
    }

    // Verify the hint: the stored window text must still equal the
    // document at this alignment. Asking for one unit extra also
    // determines whether the window reaches the document's end, which
    // excuses a missing right margin, as does reaching the editable
    // range's end.
    let mut adjusted = None;
    let document_text = document_text(
        window,
        window_start..window_start + stored_length + 1,
        &mut adjusted,
    );
    let document_text_length = document_text.encode_utf16().count();
    let window_at_right_boundary = document_text_length == stored_length
        || editable_range.is_some_and(|range| window_start + stored_length >= range.end);
    if selection_end + min_edge > stored_length && !window_at_right_boundary {
        return false;
    }
    if !document_text.starts_with(stored_text.as_str()) || document_text_length > stored_length + 1
    {
        return false;
    }

    mirror
        .field()
        .set_selection_range(selection_start as u32, selection_end as u32)
        .ok();
    let actual_start = mirror.field().selection_start().ok().flatten();
    let actual_end = mirror.field().selection_end().ok().flatten();
    if actual_start != Some(selection_start as u32) || actual_end != Some(selection_end as u32) {
        return false;
    }
    mirror
        .selection
        .set((selection_start as u32, selection_end as u32));
    true
}

/// Whether the hidden element, at its current window alignment, is still
/// an accurate mirror of the document around the app selection with
/// enough context on both sides. When this holds, a sync must not touch
/// the element (see [`sync`] on why writes are harmful).
fn is_consistent(
    window: &WebWindowInner,
    app_selection: &std::ops::Range<usize>,
    editable_range: Option<&std::ops::Range<usize>>,
    min_edge: usize,
) -> bool {
    let mirror = &window.ime_mirror;
    let (element_selection_start, element_selection_end) = mirror.selection.get();
    let element_selection_start = element_selection_start as usize;
    let element_selection_end = element_selection_end as usize;
    let stored_text = mirror.text.borrow().clone();
    let stored_length = stored_text.encode_utf16().count();

    if stored_length == 0 {
        return false;
    }
    // The element's real selection must match what we believe it is.
    if mirror.field().selection_start().ok().flatten() != Some(element_selection_start as u32)
        || mirror.field().selection_end().ok().flatten() != Some(element_selection_end as u32)
    {
        return false;
    }
    // Enough context on both sides of the selection, unless the window
    // is pinned to a boundary of the document or of the editable range
    // (start of window at the left boundary, or window end at the right
    // boundary — the document's approximated by the stored window being
    // shorter than requested on that side).
    let app_window_start = match app_selection.start.checked_sub(element_selection_start) {
        Some(start) => start,
        None => return false,
    };
    // A window that leaks outside the editable range mirrors text the IME
    // must not reach, however consistent it is.
    if let Some(range) = editable_range
        && (app_window_start < range.start || app_window_start + stored_length > range.end)
    {
        return false;
    }
    let left_boundary = editable_range.map_or(0, |range| range.start);
    let has_left_context = element_selection_start >= min_edge || app_window_start <= left_boundary;
    let right_context = stored_length.saturating_sub(element_selection_end);
    if !has_left_context || right_context < min_edge {
        let window_end = app_window_start + stored_length;
        let at_right_boundary = if let Some(range) = editable_range {
            window_end >= range.end
        } else {
            // Verify the window genuinely reaches the end of the document
            // by asking for one unit past the stored window.
            let mut adjusted = None;
            document_text(window, window_end..window_end + 1, &mut adjusted).is_empty()
        };
        if !has_left_context || !at_right_boundary {
            return false;
        }
    }
    // The stored window must still equal the document at this alignment
    // (a remote edit inside the window invalidates it), and the element
    // must still hold exactly the stored text.
    let mut adjusted = None;
    let document_text = document_text(
        window,
        app_window_start..app_window_start + stored_length,
        &mut adjusted,
    );
    if document_text != stored_text {
        return false;
    }
    if mirror.field().value() != stored_text {
        return false;
    }
    // The element selection corresponds to the app selection end too?
    app_selection.end.checked_sub(app_window_start) == Some(element_selection_end)
}
