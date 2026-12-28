//! Input component
//!
//! Text input field with optional label, placeholder, and validation.
//!
//! Features:
//! - Full keyboard text editing support (self-contained)
//! - Click to focus and start editing
//! - Enter to confirm, Escape to cancel
//! - Cursor navigation and text selection
//! - Mouse drag to select text, double-click to select all
//! - Clipboard support: Cmd+C (copy), Cmd+X (cut), Cmd+V (paste), Cmd+A (select all)
//! - Emacs-style keybindings (Ctrl+A/E/K/U/W/H/D/F/B)
//! - Disabled and readonly states
//!
//! # Simple Usage
//!
//! The Input component handles all focus and keyboard events internally.
//! Just provide callbacks for changes:
//!
//! ```ignore
//! Input::new("my-input")
//!     .value(current_value)
//!     .placeholder("Enter text...")
//!     .on_change(|new_value, _window, _cx| {
//!         println!("Value changed to: {}", new_value);
//!     })
//!     .on_text_change(|text, _window, _cx| {
//!         // Called on every keystroke (optional, for live updates)
//!         println!("Current text: {}", text);
//!     })
//! ```
//!
//! # Thread-Local State Pattern
//!
//! This component uses `thread_local!` storage to persist focus handles and
//! edit state across renders. This is necessary because GPUI's `RenderOnce`
//! components are recreated on each render, but we need state to persist:
//!
//! - **Focus handles**: Must be the same instance across renders or focus is lost
//! - **Edit state**: Cursor position, text, and selection must persist during editing
//!
//! ## Memory Considerations
//!
//! The thread-local `HashMap` entries grow as new element IDs are used and are
//! never automatically cleaned up. For most applications this is fine because:
//! - Element IDs are typically static or part of a bounded set
//! - The stored data is small (`FocusHandle`, `EditState`)
//!
//! If you have dynamic element IDs (e.g., from a virtualized list), consider:
//! 1. Using a stable ID scheme that reuses IDs
//! 2. Calling `cleanup_input_state(id)` when components are removed
//!
//! ## Cleanup Function
//!
//! To manually clean up state for a removed element:
//! ```rust,ignore
//! cleanup_input_state(&element_id);
//! ```

use crate::accessibility::{
    AccessibilityExt, AccessibilityNode, AriaProps, AriaRole, AriaState, apply_accessibility_id,
    apply_native_accessibility,
};
use crate::theme::ThemeExt;
use gpui::prelude::{
    FluentBuilder, InteractiveElement, IntoElement, ParentElement, RenderOnce,
    StatefulInteractiveElement, Styled,
};
use gpui::{
    AnyElement, App, AppContext, Bounds, ClipboardItem, Context, DispatchPhase, Element, ElementId,
    ElementInputHandler, Entity, EntityInputHandler, FocusHandle, FontWeight, GlobalElementId,
    InspectorElementId, KeyDownEvent, LayoutId, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, Pixels, Render, Rgba, SharedString, Subscription, UTF16Selection, WeakEntity,
    Window, div, px,
};
use std::cell::RefCell;
use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;
use unicode_segmentation::UnicodeSegmentation;

thread_local! {
    static FOCUS_HANDLES: RefCell<HashMap<ElementId, FocusHandle>> = RefCell::new(HashMap::new());
}
thread_local! {
    static EDIT_STATES: RefCell<HashMap<ElementId, Rc<RefCell<EditState>>>> = RefCell::new(HashMap::new());
}
thread_local! {
    static FOCUS_SUBS: RefCell<HashMap<ElementId, Subscription>> = RefCell::new(HashMap::new());
}
thread_local! {
    // Cached render entities so repeated renders reuse the same GPUI entity.
    // Stored as weak references so the entities can be dropped when no longer
    // referenced by the element tree, avoiding leaked-handle panics in tests.
    static INPUT_ENTITIES: RefCell<HashMap<ElementId, WeakEntity<InputEntity>>> =
        RefCell::new(HashMap::new());
}

mod cleanup;
mod close;
#[cfg(not(feature = "bench"))]
mod edit_state;
#[cfg(feature = "bench")]
pub mod edit_state;
mod input_size;
mod line;
mod line_scroll;
mod misc;
mod platform_edit;
mod secure;
mod text_place;
mod types;

pub use cleanup::{cleanup_input_state, cleanup_stale_input_states};
pub use close::close_input_edit;
use edit_state::EditState;
pub use input_size::InputSize;
use line::{CaretAt, Line, LineState};
use misc::keystroke_to_char;
pub use misc::{clear_all_input_states, input_state_count, is_input_editing};
pub use secure::{new_password_input, secure_text_input};
use text_place::TextPlace;
pub use types::{InputTheme, InputVariant};

/// The current native text selection, expressed in Unicode scalar indices.
///
/// Callers receive only positions, never the selected text. This makes the
/// callback safe to use with password inputs and protocol traces.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InputSelection {
    pub start: usize,
    pub end: usize,
    pub reversed: bool,
}

/// Schema-style validator for [`Input`]: maps a value to an error message.
///
/// `None` means the value is valid. Validators are synchronous; report async
/// validation progress with an explicit [`Input::error`] message instead.
pub type InputValidator = Rc<dyn Fn(&str) -> Option<SharedString> + 'static>;

/// A text input component with full keyboard editing support
///
/// What a single-line field holds, for assistive technology and password
/// managers (Photon delta, `PHOTON.md` item 4). It sets the field's native role:
/// AccessKit `EmailInput` / `UrlInput` (macOS `AXTextField`), or `PasswordInput`
/// (macOS `AXTextField` with the `AXSecureTextField` subrole) for a field marked
/// [`Input::password`], whatever its kind.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum InputKind {
    /// Plain text (AccessKit `TextInput`), the default.
    #[default]
    Text,
    /// An email address, or a user name that is one.
    Email,
    /// A URL, such as a server address.
    Url,
}

impl InputKind {
    /// The AccessKit role a field of this kind has (`password`: a masked field).
    pub fn native_role(self, password: bool) -> gpui::Role {
        if password {
            return gpui::Role::PasswordInput;
        }
        match self {
            Self::Text => gpui::Role::TextInput,
            Self::Email => gpui::Role::EmailInput,
            Self::Url => gpui::Role::UrlInput,
        }
    }
}

/// The Input handles all focus and keyboard events internally.
/// Parent components only need to provide callbacks for value changes.
#[derive(gpui::IntoElement)]
pub struct Input {
    multiline: bool,
    id: ElementId,
    value: SharedString,
    placeholder: Option<SharedString>,
    label: Option<SharedString>,
    size: InputSize,
    text_size: Option<Pixels>,
    horizontal_padding: Option<gpui::Rems>,
    variant: InputVariant,
    disabled: bool,
    readonly: bool,
    password: bool,
    new_password: bool,
    kind: InputKind,
    select_all_on_ctrl: bool,
    error: Option<SharedString>,
    /// Schema-style validator: maps a value to an error message (`None` = valid).
    validator: Option<InputValidator>,
    icon_left: Option<SharedString>,
    icon_right: Option<SharedString>,
    bg_color: Option<Rgba>,
    text_color: Option<Rgba>,
    border_color: Option<Rgba>,
    placeholder_color: Option<Rgba>,
    /// Called when value is confirmed (Enter pressed)
    on_change: Option<Rc<dyn Fn(&str, &mut Window, &mut App) + 'static>>,
    /// Called when editing starts (click on input)
    on_edit_start: Option<Rc<dyn Fn(&mut Window, &mut App) + 'static>>,
    /// Called when editing ends (Enter = Some(value), Escape = None)
    on_edit_end: Option<Rc<dyn Fn(Option<String>, &mut Window, &mut App) + 'static>>,
    /// Called on every text change during editing (for live updates)
    on_text_change: Option<Rc<dyn Fn(&str, &mut Window, &mut App) + 'static>>,
    /// Called when the cursor or selected range changes. The callback exposes
    /// positions only, never the selected value.
    on_selection_change: Option<Rc<dyn Fn(InputSelection, &mut Window, &mut App) + 'static>>,
    /// Focus handle for this input
    focus_handle: Option<FocusHandle>,
    aria_label: Option<SharedString>,
    aria_description: Option<SharedString>,
    aria_role: Option<AriaRole>,
}

impl std::fmt::Debug for Input {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut debug = f.debug_struct("Input");
        debug
            .field("id", &self.id)
            .field("placeholder", &self.placeholder)
            .field("label", &self.label)
            .field("size", &self.size)
            .field("variant", &self.variant)
            .field("disabled", &self.disabled)
            .field("readonly", &self.readonly)
            .field("password", &self.password);
        if self.password {
            debug
                .field("value", &"<redacted>")
                .field("value_char_count", &self.value.chars().count());
        } else {
            debug.field("value", &self.value);
        }
        debug.finish_non_exhaustive()
    }
}

impl Input {
    /// Create a new input
    pub fn new(id: impl Into<ElementId>) -> Self {
        Self {
            multiline: false,
            id: id.into(),
            value: "".into(),
            placeholder: None,
            label: None,
            size: InputSize::default(),
            text_size: None,
            horizontal_padding: None,
            variant: InputVariant::default(),
            disabled: false,
            readonly: false,
            password: false,
            new_password: false,
            kind: InputKind::Text,
            select_all_on_ctrl: false,
            error: None,
            validator: None,
            icon_left: None,
            icon_right: None,
            bg_color: None,
            text_color: None,
            border_color: None,
            placeholder_color: None,
            on_change: None,
            on_edit_start: None,
            on_edit_end: None,
            on_text_change: None,
            on_selection_change: None,
            focus_handle: None,
            aria_label: None,
            aria_description: None,
            aria_role: None,
        }
    }

    /// Enables wrapping multiline composition with Enter submit and Shift-Enter newline.
    ///
    /// In this mode `on_change` runs only on Enter, never on focus loss.
    pub fn multiline(mut self, enabled: bool) -> Self {
        self.multiline = enabled;
        self
    }

    /// Use Control+A to select all text.
    ///
    /// Disabled by default to preserve Emacs line navigation. Browser apps
    /// can enable this for Windows and Linux while keeping macOS bindings.
    pub fn select_all_on_ctrl(mut self, enabled: bool) -> Self {
        self.select_all_on_ctrl = enabled;
        self
    }

    /// Set the focus handle (optional - one is created internally if not provided)
    pub fn focus_handle(mut self, handle: FocusHandle) -> Self {
        self.focus_handle = Some(handle);
        self
    }

    /// Set the input value
    pub fn value(mut self, value: impl Into<SharedString>) -> Self {
        self.value = value.into();
        self
    }

    /// Set placeholder text
    pub fn placeholder(mut self, placeholder: impl Into<SharedString>) -> Self {
        self.placeholder = Some(placeholder.into());
        self
    }

    /// Set label text
    pub fn label(mut self, label: impl Into<SharedString>) -> Self {
        self.label = Some(label.into());
        self
    }

    /// Set input size
    pub fn size(mut self, size: InputSize) -> Self {
        self.size = size;
        self
    }

    /// Photon delta 17: draw what is typed, its mask and the placeholder at `size` and not at the
    /// text size of [`Self::size`]. The line, the caret and so the field's height grow with it;
    /// the padding, a label and an error stay. For an app whose person chooses a text size.
    pub fn text_size(mut self, size: Pixels) -> Self {
        self.text_size = Some(size);
        self
    }

    /// Override horizontal padding for compact embedded editors.
    pub fn horizontal_padding(mut self, padding: gpui::Rems) -> Self {
        self.horizontal_padding = Some(padding);
        self
    }

    /// Set input variant
    pub fn variant(mut self, variant: InputVariant) -> Self {
        self.variant = variant;
        self
    }

    /// Set disabled state
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// Set readonly state
    pub fn readonly(mut self, readonly: bool) -> Self {
        self.readonly = readonly;
        self
    }

    /// Mask the rendered value while preserving normal text editing and change
    /// callbacks. The native accessibility value is masked as well.
    ///
    /// Photon delta 9: this makes the field a secure text field. The `secure` module's
    /// documentation says what that guarantees.
    pub fn password(mut self, password: bool) -> Self {
        self.password = password;
        self
    }

    /// Photon delta 9: say that a [`Self::password`] field takes a password being chosen (a new
    /// one, or its confirmation) and not one there already is. A platform backend passes it on
    /// where the system tells the two apart (`secure::new_password_input`). It changes nothing
    /// else, and nothing for a field that is not a password field.
    pub fn new_password(mut self, new_password: bool) -> Self {
        self.new_password = new_password;
        self
    }

    /// What the field holds ([`InputKind`]): its native role, so assistive
    /// technology and password managers can tell an email or URL field from
    /// plain text. A [`Self::password`] field is a secure field whatever this is.
    pub fn kind(mut self, kind: InputKind) -> Self {
        self.kind = kind;
        self
    }

    /// Set error message
    pub fn error(mut self, error: impl Into<SharedString>) -> Self {
        self.error = Some(error.into());
        self
    }

    /// Set a schema-style validator run against the value on every render.
    ///
    /// The validator maps the current value to an error message (`None` means
    /// valid). An explicit [`Self::error`] message takes precedence over the
    /// validator output. Async validation is out of scope: return a pending
    /// message synchronously while the async check runs elsewhere.
    ///
    /// # Example
    ///
    /// ```ignore
    /// Input::new("email")
    ///     .validator(|value| {
    ///         if value.contains('@') {
    ///             None
    ///         } else {
    ///             Some("Enter a valid email address".into())
    ///         }
    ///     })
    /// ```
    pub fn validator(mut self, validator: impl Fn(&str) -> Option<SharedString> + 'static) -> Self {
        self.validator = Some(Rc::new(validator));
        self
    }

    /// Run the validator against `value`, returning the error message if invalid.
    ///
    /// Returns `None` when no validator is set or the value passes. Use
    /// [`Self::effective_error`] to include an explicit [`Self::error`] message.
    pub fn validate(&self, value: &str) -> Option<SharedString> {
        self.validator
            .as_ref()
            .and_then(|validator| validator(value))
    }

    /// Explicit [`Self::error`] message if set, otherwise the validator output
    /// for the current value.
    pub fn effective_error(&self) -> Option<SharedString> {
        self.error
            .clone()
            .or_else(|| self.validate(self.value.as_ref()))
    }

    /// Set left icon
    pub fn icon_left(mut self, icon: impl Into<SharedString>) -> Self {
        self.icon_left = Some(icon.into());
        self
    }

    /// Set right icon
    pub fn icon_right(mut self, icon: impl Into<SharedString>) -> Self {
        self.icon_right = Some(icon.into());
        self
    }

    /// Set background color
    pub fn bg_color(mut self, color: impl Into<Rgba>) -> Self {
        self.bg_color = Some(color.into());
        self
    }

    /// Set text color
    pub fn text_color(mut self, color: impl Into<Rgba>) -> Self {
        self.text_color = Some(color.into());
        self
    }

    /// Set border color
    pub fn border_color(mut self, color: impl Into<Rgba>) -> Self {
        self.border_color = Some(color.into());
        self
    }

    /// Set placeholder color
    pub fn placeholder_color(mut self, color: impl Into<Rgba>) -> Self {
        self.placeholder_color = Some(color.into());
        self
    }

    /// Set change handler (called when input value is confirmed with Enter)
    pub fn on_change(mut self, handler: impl Fn(&str, &mut Window, &mut App) + 'static) -> Self {
        self.on_change = Some(Rc::new(handler));
        self
    }

    /// Set edit start handler (called when user clicks on input to edit)
    pub fn on_edit_start(mut self, handler: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.on_edit_start = Some(Rc::new(handler));
        self
    }

    /// Set edit end handler (called when user confirms or cancels edit)
    /// The `Option<String>` is `Some(value)` if confirmed, `None` if cancelled
    pub fn on_edit_end(
        mut self,
        handler: impl Fn(Option<String>, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_edit_end = Some(Rc::new(handler));
        self
    }

    /// Set text change handler (called on every keystroke during editing)
    pub fn on_text_change(
        mut self,
        handler: impl Fn(&str, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_text_change = Some(Rc::new(handler));
        self
    }

    /// Set a selection-change handler. Positions use Unicode scalar indices
    /// and are suitable for serializing into application events.
    pub fn on_selection_change(
        mut self,
        handler: impl Fn(InputSelection, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_selection_change = Some(Rc::new(handler));
        self
    }

    /// Whether this is a secure text field that accepts input: what the `secure` module's flag
    /// reports while the field has keyboard focus.
    fn accepts_secure_input(&self) -> bool {
        self.password && !self.disabled && !self.readonly
    }

    /// Set an explicit ARIA label
    pub fn aria_label(mut self, label: impl Into<SharedString>) -> Self {
        self.aria_label = Some(label.into());
        self
    }

    /// Photon delta 17: what assistive technology says after the field's name and value. For the
    /// placeholder of a field that has a label: the kit gives the placeholder only as the name of a
    /// field without one.
    pub fn aria_description(mut self, description: impl Into<SharedString>) -> Self {
        self.aria_description = Some(description.into());
        self
    }

    /// Override the default ARIA role (Textbox)
    pub fn aria_role(mut self, role: AriaRole) -> Self {
        self.aria_role = Some(role);
        self
    }
}

impl InputEntity {
    fn cached_password_mask(
        cache: &RefCell<Option<(usize, SharedString)>>,
        source: &str,
    ) -> SharedString {
        let char_count = source.chars().count();
        if let Some((cached_char_count, mask)) = cache.borrow().as_ref()
            && *cached_char_count == char_count
        {
            return mask.clone();
        }
        let mask: SharedString = "•".repeat(char_count).into();
        // Deliberately retain only the public character count and mask. A
        // password must not be duplicated into a render/accessibility cache.
        *cache.borrow_mut() = Some((char_count, mask.clone()));
        mask
    }

    /// The value the field has for assistive technology: an ordinary field's own, and for a
    /// secure text field a mask of the same length.
    fn accessibility_value(
        props: &Input,
        mask: &RefCell<Option<(usize, SharedString)>>,
    ) -> SharedString {
        if props.password {
            Self::cached_password_mask(mask, props.value.as_ref())
        } else {
            props.value.clone()
        }
    }

    fn char_to_utf16(text: &str, char_idx: usize) -> usize {
        text.chars().take(char_idx).map(char::len_utf16).sum()
    }

    fn utf16_to_char(text: &str, utf16_idx: usize) -> usize {
        let mut utf16_pos = 0;
        for (char_idx, ch) in text.chars().enumerate() {
            let next = utf16_pos + ch.len_utf16();
            if utf16_idx < next {
                return char_idx;
            }
            utf16_pos = next;
        }
        text.chars().count()
    }

    /// Return the two UTF-8 byte boundaries in one character scan. Editing
    /// rendering needs several character-indexed pieces per frame; deriving
    /// both boundaries together avoids the old repeated O(n) `nth` walks.
    fn char_range_byte_offsets(text: &str, start: usize, end: usize) -> (usize, usize) {
        let mut start_byte = text.len();
        let mut end_byte = text.len();
        for (char_index, (byte_index, _)) in text.char_indices().enumerate() {
            if char_index == start {
                start_byte = byte_index;
            }
            if char_index == end {
                end_byte = byte_index;
                break;
            }
        }
        (start_byte, end_byte)
    }

    fn replace_char_range(state: &mut EditState, range: Range<usize>, text: &str) {
        state.begin_text_edit();
        let char_len = state.text.chars().count();
        let start = range.start.min(char_len);
        let end = range.end.min(char_len).max(start);
        let (start_byte, end_byte) = Self::char_range_byte_offsets(&state.text, start, end);

        state.make_room(text.len());
        state.text.replace_range(start_byte..end_byte, text);
        state.cursor = start + text.chars().count();
        state.clear_selection();
    }

    fn current_selected_char_range(state: &EditState) -> Range<usize> {
        if let Some((start, end)) = state.selection_range() {
            start..end
        } else {
            state.cursor..state.cursor
        }
    }

    fn ensure_editing_state(&mut self) {
        let mut state = self.edit_state.borrow_mut();
        if !state.editing {
            state.begin_again(self.props.value.as_ref(), self.props.password);
        }
    }

    /// The length of the text being edited, in UTF-16 units, as a platform counts it.
    fn length_utf16(state: &EditState) -> usize {
        state.text.encode_utf16().count()
    }

    /// The text of `range` (UTF-16) that a platform's text input may read: an ordinary field's
    /// own text, and nothing of a secure text field's.
    fn text_for_platform(
        state: &EditState,
        secure: bool,
        range: Range<usize>,
        adjusted_range: &mut Option<Range<usize>>,
    ) -> Option<String> {
        if secure {
            return None;
        }
        let start = Self::utf16_to_char(&state.text, range.start);
        let end = Self::utf16_to_char(&state.text, range.end);
        let start_byte = state
            .text
            .char_indices()
            .nth(start)
            .map_or(state.text.len(), |(idx, _)| idx);
        let end_byte = state
            .text
            .char_indices()
            .nth(end)
            .map_or(state.text.len(), |(idx, _)| idx);
        *adjusted_range =
            Some(Self::char_to_utf16(&state.text, start)..Self::char_to_utf16(&state.text, end));
        Some(state.text[start_byte..end_byte].to_string())
    }

    /// Apply an assistive app's write (AccessKit `SetValue` / `ReplaceSelectedText`: macOS
    /// `setAccessibilityValue:`, how password managers fill a field). `replace_all` replaces the
    /// whole value, otherwise `text` replaces the selection (the end, unfocused).
    ///
    /// A focused field in an edit takes the write through the same edit path as typing, so its
    /// focus-out cleanup clears the buffer and history as usual. An unfocused field opens no
    /// edit session (nothing would ever close it): the new value goes straight to the owner's
    /// `on_text_change`, and no copy of either value stays in this widget's state.
    fn apply_accessibility_write(
        &mut self,
        text: &str,
        replace_all: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.props.disabled || self.props.readonly {
            return;
        }
        if self.focus_handle.is_focused(window) {
            self.ensure_editing_state();
            let range =
                replace_all.then(|| 0..self.edit_state.borrow().text.encode_utf16().count());
            EntityInputHandler::replace_text_in_range(self, range, text, window, cx);
            return;
        }
        if replace_all {
            self.emit_text_change(text, window, cx);
        } else {
            let mut value = self.props.value.to_string();
            value.push_str(text);
            self.emit_text_change(&value, window, cx);
            if self.props.password {
                edit_state::wipe(&mut value);
            }
        }
        window.refresh();
    }

    fn emit_text_change(&self, text: &str, window: &mut Window, cx: &mut App) {
        if let Some(ref handler) = self.props.on_text_change {
            handler(text, window, cx);
        }
    }

    fn selection_from_state(state: &EditState) -> InputSelection {
        let range = Self::current_selected_char_range(state);
        InputSelection {
            start: range.start,
            end: range.end,
            reversed: state
                .selection_anchor
                .is_some_and(|anchor| state.cursor < anchor),
        }
    }

    fn emit_selection_change(&self, selection: InputSelection, window: &mut Window, cx: &mut App) {
        if let Some(ref handler) = self.props.on_selection_change {
            handler(selection, window, cx);
        }
    }

    fn commit_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut state = self.edit_state.borrow_mut();
        if !state.editing {
            return;
        }

        let secure = state.is_secure();
        let mut text = state.finish_edit();
        drop(state);

        if !self.props.multiline
            && let Some(ref handler) = self.props.on_change
        {
            handler(&text, window, cx);
        }
        if let Some(ref handler) = self.props.on_edit_end {
            // The value is the owner's from here.
            handler(Some(text), window, cx);
        } else if secure {
            // Nobody took the text: it is overwritten. The emptied buffer goes back to the
            // state for the next edit, unless a handler began one meanwhile.
            edit_state::wipe(&mut text);
            let mut state = self.edit_state.borrow_mut();
            if !state.editing && state.text.capacity() == 0 {
                state.text = text;
            }
        }
        window.refresh();
    }

    /// Where the text the field holds now was painted, if a record of that very text exists
    /// (`text_place.rs`, issue #326). `text`: the edit's text. Nothing painted yet, or a text
    /// that changed since the last paint, has none. A secure text field is painted as a
    /// mask, and its record is of the mask.
    fn text_place_of(&self, text: &str) -> Option<TextPlace> {
        let painted = if self.props.password {
            text_place::fingerprint(&Self::cached_password_mask(
                &self.display_password_mask,
                text,
            ))
        } else {
            text_place::fingerprint(text)
        };
        self.text_place
            .borrow()
            .as_ref()
            .filter(|place| place.is_of(painted, self.props.password))
            .cloned()
    }

    /// Where the boundary `start` (in `char`s) of `text` was painted, when the record is of
    /// another text that was the same up to there (`TextPlace::x_of_unmoved`). A platform
    /// that marks text and asks where it is before the next frame is drawn asks this: what
    /// stands before the marked text has not moved.
    fn unmoved_start_of(&self, text: &str, start: usize) -> Option<f32> {
        if start > text.chars().count() {
            return None;
        }
        let before = if self.props.password {
            text_place::fingerprint(&"•".repeat(start))
        } else {
            let byte = Self::char_range_byte_offsets(text, start, start).0;
            text_place::fingerprint(&text[..byte])
        };
        self.text_place
            .borrow()
            .as_ref()?
            .x_of_unmoved(start, before, self.props.password)
    }

    /// One piece of a single-line text as it is drawn, kept with the `char` index it begins
    /// at, so that the paint can record where its character boundaries are.
    fn drawn_piece(at: usize, text: SharedString, drawn: &mut Vec<DrawnPiece>) -> gpui::StyledText {
        let styled = gpui::StyledText::new(text.clone());
        drawn.push((at, text, styled.layout().clone()));
        styled
    }

    /// Where the pieces of a single-line text were painted (`text_place.rs`): the x of every
    /// boundary between whole characters, in the window. Called at paint, when the pieces
    /// have been laid out and placed. `start`: where the text begins when no piece can say so,
    /// because it is empty or the caret stands before its first letter (the piece then begins
    /// behind the caret). `text`: the painted text's fingerprint.
    fn painted_place(
        start: Option<f32>,
        drawn: &[DrawnPiece],
        text: u64,
        secure: bool,
    ) -> Option<TextPlace> {
        // No record of a very long text (`text_place::LONGEST_RECORDED`).
        let chars: usize = drawn
            .iter()
            .map(|(_, piece, _)| piece.chars().count())
            .sum();
        if chars > text_place::LONGEST_RECORDED {
            return None;
        }
        let mut boundaries: Vec<(usize, f32)> = Vec::new();
        // What the painted text is before each boundary (its fingerprint): the pieces follow
        // one another from the text's start. A secure text field's pieces are its mask.
        let mut before: Vec<u64> = Vec::new();
        if let Some(start) = start {
            boundaries.push((0, start));
            before.push(text_place::fingerprint(""));
        }
        let mut so_far = text_place::Fingerprints::default();
        for (at, piece, layout) in drawn {
            let mut chars = 0;
            for (byte, character) in piece.grapheme_indices(true) {
                let index = at + chars;
                // Where two pieces meet (at the caret, at a selection's ends) the boundary is
                // where the first piece ends.
                if boundaries.last().is_none_or(|(last, _)| *last < index) {
                    boundaries.push((index, layout.position_for_index(byte)?.x.into()));
                    before.push(so_far.so_far());
                }
                so_far.push(character);
                chars += character.chars().count();
            }
            boundaries.push((at + chars, layout.position_for_index(piece.len())?.x.into()));
            before.push(so_far.so_far());
        }
        TextPlace::painted(boundaries, before, text, secure)
    }

    fn handle_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Focus the input
        window.focus(&self.focus_handle, cx);
        self.line.borrow_mut().scroll.show_caret();

        let mut state = self.edit_state.borrow_mut();

        // Ensure editing state is initialised
        if !state.editing {
            *state = EditState::begin(self.props.value.as_ref(), self.props.password);
        }

        // Double-click: select all text
        if event.click_count == 2 {
            state.select_all();
            self.line.borrow_mut().scroll.keep();
            let selection = Self::selection_from_state(&state);
            self.offer_primary(&state, cx);
            drop(state);
            self.emit_selection_change(selection, window, cx);
            window.refresh();
            return;
        }

        // The caret goes to the character boundary that was painted nearest to the click
        // (`text_place.rs`, #326). With no record of where this text is (nothing painted yet,
        // or the text changed since the last paint) it goes to the end.
        let mut edit_text = state.text.clone();
        let text_len = edit_text.chars().count();
        let click_x: f32 = event.position.x.into();
        self.pressed_at = click_x;
        self.dragged_to = Some(event.position);

        let char_pos = if self.props.multiline {
            self.multiline_layout.as_ref().map_or(text_len, |layout| {
                let byte = layout
                    .index_for_position(event.position)
                    .unwrap_or_else(|i| i)
                    .min(edit_text.len());
                edit_text[..byte].chars().count()
            })
        } else if self.props.password {
            // A click in a password field goes to the end: a caret among the masked letters
            // goes unnoticed. The drag that may follow selects from there (#326).
            text_len
        } else {
            // Beside the text's room (on the frame's padding) the nearer edge counts: what lies
            // further out cannot be seen (`line.rs`).
            let click_x = self.line.borrow().in_view(click_x);
            self.text_place_of(&edit_text)
                .map_or(text_len, |place| place.boundary_at(click_x))
        };
        if self.props.password {
            edit_state::wipe(&mut edit_text);
        }

        let was_editing = state.editing;
        state.editing = true;
        state.start_selection(char_pos);
        let selection = Self::selection_from_state(&state);
        drop(state);

        if !was_editing && let Some(ref handler) = self.props.on_edit_start {
            handler(window, cx);
        }
        self.emit_selection_change(selection, window, cx);
        window.refresh();
    }

    /// Whether a drag that selects is running.
    fn is_selecting(&self) -> bool {
        self.edit_state.borrow().is_dragging
    }

    fn handle_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Photon delta 15: while the button is held the Mac tells the same movement again and
        // again, also with the pointer at rest (`gpui_macos`, `synthetic_drag`). A line that has
        // followed has other letters under the pointer then, and would run on without end.
        let again = self.dragged_to.replace(event.position) == Some(event.position);
        if again && !self.props.multiline {
            return;
        }
        let mut state = self.edit_state.borrow_mut();
        if state.is_dragging && state.editing {
            let mut edit_text = state.text.clone();
            let text_len = edit_text.chars().count();
            let move_x: f32 = event.position.x.into();
            let char_pos = if self.props.multiline {
                self.multiline_layout.as_ref().map_or(text_len, |layout| {
                    let byte = layout
                        .index_for_position(event.position)
                        .unwrap_or_else(|i| i)
                        .min(edit_text.len());
                    edit_text[..byte].chars().count()
                })
            } else {
                // The boundary painted nearest to the pointer, and beside the text's room the
                // next one out of sight, so that a long text follows (`LineState::dragged_to`).
                // In a password field, whose press went to the end wherever it was, the boundary
                // as far from the end as the pointer has travelled since. With no record of this
                // text the selection stays as it is (`text_place.rs`, #326).
                let from_end = self.props.password.then_some(move_x - self.pressed_at);
                self.text_place_of(&edit_text)
                    .map_or(state.cursor, |place| match from_end {
                        Some(moved) => place.boundary_from_end(moved),
                        None => self.line.borrow().dragged_to(&place, move_x),
                    })
            };
            if self.props.password {
                edit_state::wipe(&mut edit_text);
            }
            state.update_selection(char_pos);
            let selection = Self::selection_from_state(&state);
            drop(state);
            self.emit_selection_change(selection, window, cx);
            window.refresh();
        }
    }

    /// The button that selects was let go, wherever the pointer is.
    fn handle_mouse_up(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut state = self.edit_state.borrow_mut();
        if state.is_dragging {
            state.end_selection();
            let selection = Self::selection_from_state(&state);
            self.offer_primary(&state, cx);
            drop(state);
            self.emit_selection_change(selection, window, cx);
            window.refresh();
        }
    }

    /// X11 and Wayland's primary selection: what a drag or double-click selects is offered to a
    /// middle click elsewhere. Never a password field's.
    #[cfg(any(target_os = "linux", target_os = "freebsd"))]
    fn offer_primary(&self, state: &EditState, cx: &mut Context<Self>) {
        if self.props.password {
            return;
        }
        if let Some(selected) = state.get_selected_text().filter(|text| !text.is_empty()) {
            cx.write_to_primary(ClipboardItem::new_string(selected));
        }
    }

    #[cfg(not(any(target_os = "linux", target_os = "freebsd")))]
    fn offer_primary(&self, _: &EditState, _: &mut Context<Self>) {}

    /// A middle click pastes the primary selection where it lands (X11 and Wayland). It focuses
    /// the field and places the cursor as a left click does, then inserts as typing does.
    #[cfg(any(target_os = "linux", target_os = "freebsd"))]
    fn handle_middle_click(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(text) = cx.read_from_primary().and_then(|item| item.text()) else {
            return;
        };
        let text = if self.props.multiline {
            text
        } else {
            text.replace(['\r', '\n'], "")
        };
        let place = MouseDownEvent {
            click_count: 1,
            ..event.clone()
        };
        self.handle_mouse_down(&place, window, cx);
        let mut state = self.edit_state.borrow_mut();
        state.end_selection();
        state.clear_selection();
        state.insert_text(&text);
        let selection = Self::selection_from_state(&state);
        if let Some(ref handler) = self.props.on_text_change {
            handler(&state.text, window, cx);
        }
        drop(state);
        self.emit_selection_change(selection, window, cx);
        window.refresh();
    }

    /// Clipboard and undo shortcuts (platform or ctrl modifier).
    fn handle_clipboard_key(
        &mut self,
        key: &str,
        shift: bool,
        ctrl: bool,
        cmd: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let mut state = self.edit_state.borrow_mut();
        // Platform modifier handles clipboard shortcuts and select-all. Keep
        // ctrl+a available for the Emacs start-of-line binding below.
        if (cmd && matches!(key, "c" | "x" | "v" | "a" | "z" | "y"))
            || (ctrl && matches!(key, "c" | "x" | "v" | "z" | "y"))
            || (ctrl && key == "a" && self.props.select_all_on_ctrl)
        {
            cx.stop_propagation();
            match key {
                "c" => {
                    if self.props.password {
                        return true;
                    }
                    if let Some(selected) = state.get_selected_text() {
                        drop(state);
                        cx.write_to_clipboard(ClipboardItem::new_string(selected));
                    }
                    return true;
                }
                "x" => {
                    if self.props.password {
                        return true;
                    }
                    if let Some(selected) = state.get_selected_text() {
                        cx.write_to_clipboard(ClipboardItem::new_string(selected));
                        state.delete_selection();
                        if let Some(ref handler) = self.props.on_text_change {
                            handler(&state.text, window, cx);
                        }
                        drop(state);
                        window.refresh();
                    }
                    return true;
                }
                "v" => {
                    if let Some(clipboard) = cx.read_from_clipboard()
                        && let Some(paste_text) = clipboard.text()
                    {
                        state.insert_text(&paste_text);
                        if let Some(ref handler) = self.props.on_text_change {
                            handler(&state.text, window, cx);
                        }
                        drop(state);
                        window.refresh();
                    }
                    return true;
                }
                "a" => {
                    state.select_all();
                    self.line.borrow_mut().scroll.keep();
                    let selection = Self::selection_from_state(&state);
                    drop(state);
                    self.emit_selection_change(selection, window, cx);
                    window.refresh();
                    return true;
                }
                "z" => {
                    let changed = if shift { state.redo() } else { state.undo() };
                    if changed {
                        let selection = Self::selection_from_state(&state);
                        self.emit_text_change(&state.text, window, cx);
                        drop(state);
                        self.emit_selection_change(selection, window, cx);
                        window.refresh();
                    }
                    return true;
                }
                "y" if ctrl => {
                    if state.redo() {
                        let selection = Self::selection_from_state(&state);
                        self.emit_text_change(&state.text, window, cx);
                        drop(state);
                        self.emit_selection_change(selection, window, cx);
                        window.refresh();
                    }
                    return true;
                }
                _ => return false,
            }
        }
        false
    }

    /// Cmd+left/right line jumps (macOS); shift extends the selection.
    fn handle_line_jump_key(
        &mut self,
        key: &str,
        shift: bool,
        cmd: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let mut state = self.edit_state.borrow_mut();
        // cmd+left/right — line start/end (macOS); cmd+shift extends selection
        if cmd && matches!(key, "left" | "right") {
            cx.stop_propagation();
            if shift {
                match key {
                    "left" => state.extend_to_start(),
                    "right" => state.extend_to_end(),
                    _ => {}
                }
            } else {
                match key {
                    "left" => state.move_to_start(),
                    "right" => state.move_to_end(),
                    _ => {}
                }
            }
            let selection = Self::selection_from_state(&state);
            drop(state);
            self.emit_selection_change(selection, window, cx);
            window.refresh();
            return true;
        }
        false
    }

    /// Alt+left/right word jumps; shift extends the selection.
    fn handle_word_jump_key(
        &mut self,
        key: &str,
        shift: bool,
        alt: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let mut state = self.edit_state.borrow_mut();
        // alt+left/right — word jump; alt+shift extends selection
        if alt && matches!(key, "left" | "right") {
            cx.stop_propagation();
            if shift {
                match key {
                    "left" => state.extend_word_backward(),
                    "right" => state.extend_word_forward(),
                    _ => {}
                }
            } else {
                match key {
                    "left" => state.move_word_backward(),
                    "right" => state.move_word_forward(),
                    _ => {}
                }
            }
            let selection = Self::selection_from_state(&state);
            drop(state);
            self.emit_selection_change(selection, window, cx);
            window.refresh();
            return true;
        }
        false
    }

    /// Alt+backspace / alt+d word kill.
    fn handle_kill_word_key(
        &mut self,
        key: &str,
        alt: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let mut state = self.edit_state.borrow_mut();
        // alt+backspace / alt+d — kill word
        if alt && matches!(key, "backspace" | "d") {
            cx.stop_propagation();

            match key {
                "backspace" => {
                    state.kill_word_backward();
                    if let Some(ref handler) = self.props.on_text_change {
                        handler(&state.text, window, cx);
                    }
                    drop(state);
                    window.refresh();
                    return true;
                }
                "d" => {
                    state.kill_word_forward();
                    if let Some(ref handler) = self.props.on_text_change {
                        handler(&state.text, window, cx);
                    }
                    drop(state);
                    window.refresh();
                    return true;
                }
                _ => {}
            }
        }
        false
    }

    /// Emacs ctrl bindings.
    fn handle_emacs_key(
        &mut self,
        key: &str,
        shift: bool,
        ctrl: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let mut state = self.edit_state.borrow_mut();
        // Emacs ctrl bindings
        if ctrl
            && matches!(
                key,
                "a" | "e" | "k" | "u" | "w" | "h" | "d" | "f" | "b" | "left" | "right" | "y"
            )
        {
            cx.stop_propagation();

            match key {
                "a" => state.move_to_start(),
                "e" => state.move_to_end(),
                "k" => state.kill_to_end(),
                "u" => state.kill_to_start(),
                "w" => state.kill_word_backward(),
                "h" => state.do_backspace(),
                "d" => state.do_delete(),
                "f" => state.move_forward(),
                "b" => state.move_backward(),
                "left" => {
                    if shift {
                        state.extend_word_backward();
                    } else {
                        state.move_word_backward();
                    }
                }
                "right" => {
                    if shift {
                        state.extend_word_forward();
                    } else {
                        state.move_word_forward();
                    }
                }
                "y" => {
                    if let Some(clipboard) = cx.read_from_clipboard()
                        && let Some(paste_text) = clipboard.text()
                    {
                        state.insert_text(&paste_text);
                    }
                }
                _ => {}
            }
            if let Some(ref handler) = self.props.on_text_change {
                handler(&state.text, window, cx);
            }
            drop(state);
            window.refresh();
            return true;
        }
        false
    }

    /// Unmodified keys: commit, escape, editing, navigation, text entry.
    // Modifier flags mirror the key-event fields one-to-one; routing
    // them through a struct adds indirection at every call site.
    #[allow(clippy::fn_params_excessive_bools)]
    fn handle_plain_key(
        &mut self,
        key: &str,
        event: &KeyDownEvent,
        shift: bool,
        ctrl: bool,
        cmd: bool,
        alt: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let mut state = self.edit_state.borrow_mut();
        if ctrl || cmd || alt {
            return false;
        }

        if self.props.multiline && matches!(key, "up" | "down") {
            if let Some(layout) = &self.multiline_layout {
                let byte = Self::char_range_byte_offsets(&state.text, state.cursor, state.cursor).0;
                if let Some(mut point) = layout.position_for_index(byte) {
                    point.y += px(if key == "up" { -20.0 } else { 20.0 });
                    let target = layout
                        .index_for_position(point)
                        .unwrap_or_else(|i| i)
                        .min(state.text.len());
                    if shift {
                        let cursor = state.cursor;
                        state.selection_anchor.get_or_insert(cursor);
                    } else {
                        state.clear_selection();
                    }
                    state.cursor = state.text[..target].chars().count();
                }
            }
            drop(state);
            cx.stop_propagation();
            window.refresh();
            return true;
        }

        if !matches!(
            key,
            "enter" | "escape" | "backspace" | "delete" | "left" | "right" | "home" | "end"
        ) && keystroke_to_char(&event.keystroke).is_none()
        {
            return false;
        }
        cx.stop_propagation();

        match key {
            "enter" if self.props.multiline => {
                if shift {
                    state.insert_text("\n");
                    self.emit_text_change(&state.text, window, cx);
                } else {
                    let text = state.text.clone();
                    drop(state);
                    if let Some(handler) = &self.props.on_change {
                        handler(&text, window, cx);
                    }
                }
                window.refresh();
            }
            "enter" => {
                drop(state);
                self.commit_edit(window, cx);
                window.blur(cx);
            }
            "escape" => {
                state.abandon_edit();
                drop(state);
                window.blur(cx);
                if let Some(ref handler) = self.props.on_edit_end {
                    handler(None, window, cx);
                }
            }
            "backspace" => {
                state.do_backspace();
                if let Some(ref handler) = self.props.on_text_change {
                    handler(&state.text, window, cx);
                }
                drop(state);
                window.refresh();
            }
            "delete" => {
                state.do_delete();
                if let Some(ref handler) = self.props.on_text_change {
                    handler(&state.text, window, cx);
                }
                drop(state);
                window.refresh();
            }
            "left" => {
                if shift {
                    state.extend_backward();
                } else {
                    state.move_backward();
                }
                let selection = Self::selection_from_state(&state);
                drop(state);
                self.emit_selection_change(selection, window, cx);
                window.refresh();
            }
            "right" => {
                if shift {
                    state.extend_forward();
                } else {
                    state.move_forward();
                }
                let selection = Self::selection_from_state(&state);
                drop(state);
                self.emit_selection_change(selection, window, cx);
                window.refresh();
            }
            "home" => {
                if shift {
                    state.extend_to_start();
                } else {
                    state.move_to_start();
                }
                let selection = Self::selection_from_state(&state);
                drop(state);
                self.emit_selection_change(selection, window, cx);
                window.refresh();
            }
            "end" => {
                if shift {
                    state.extend_to_end();
                } else {
                    state.move_to_end();
                }
                let selection = Self::selection_from_state(&state);
                drop(state);
                self.emit_selection_change(selection, window, cx);
                window.refresh();
            }
            _ => {
                if let Some(ch) = keystroke_to_char(&event.keystroke) {
                    state.insert_char(ch);
                    if let Some(ref handler) = self.props.on_text_change {
                        handler(&state.text, window, cx);
                    }
                    drop(state);
                    window.refresh();
                } else {
                    return false;
                }
            }
        }
        true
    }

    fn handle_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.focus_handle.is_focused(window) && !self.edit_state.borrow().editing {
            return;
        }
        if event.keystroke.key.as_str() == "tab" {
            return;
        }
        let key = event.keystroke.key.as_str();
        let ctrl = event.keystroke.modifiers.control;
        let cmd = event.keystroke.modifiers.platform;
        let alt = event.keystroke.modifiers.alt;
        let shift = event.keystroke.modifiers.shift;

        let mut state = self.edit_state.borrow_mut();
        if !state.editing {
            state.begin_again(self.props.value.as_ref(), self.props.password);
        }
        // Release the borrow: each key group below re-borrows on entry so
        // `&mut self` handlers never alias a live edit borrow.
        drop(state);

        // Photon delta 15: a key the field takes shows the caret, in a frame of its own if the key
        // asks for none. One it does not take leaves the line alone, and so does a copy.
        let before = self.line.borrow().scroll;
        self.line.borrow_mut().scroll.show_caret();
        let taken = self.handle_clipboard_key(key, shift, ctrl, cmd, window, cx)
            || self.handle_line_jump_key(key, shift, cmd, window, cx)
            || self.handle_word_jump_key(key, shift, alt, window, cx)
            || self.handle_kill_word_key(key, alt, window, cx)
            || self.handle_emacs_key(key, shift, ctrl, window, cx)
            || self.handle_plain_key(key, event, shift, ctrl, cmd, alt, window, cx);
        let copies = key == "c" && (ctrl || cmd);
        if taken && !copies {
            window.refresh();
        } else {
            self.line.borrow_mut().scroll = before;
        }
    }

    fn set_hovered(&mut self, hovered: bool, cx: &mut Context<Self>) {
        if self.hovered != hovered {
            self.hovered = hovered;
            cx.notify();
        }
    }
}

impl EntityInputHandler for InputEntity {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        adjusted_range: &mut Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        let state = self.edit_state.borrow();
        let secure = self.props.password || state.is_secure();
        Self::text_for_platform(&state, secure, range, adjusted_range)
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        if self.props.disabled || self.props.readonly {
            return None;
        }
        // Photon delta 16: a question that was put off (`Line::settled`) may come when Enter or
        // Escape has ended the edit and the focus has left. It begins no other one: losing the
        // focus would commit that, and tell the owner a second end.
        if !self.edit_state.borrow().editing && !self.focus_handle.is_focused(window) {
            return None;
        }

        self.ensure_editing_state();
        let state = self.edit_state.borrow();
        let range = Self::current_selected_char_range(&state);
        Some(UTF16Selection {
            range: Self::char_to_utf16(&state.text, range.start)
                ..Self::char_to_utf16(&state.text, range.end),
            reversed: state
                .selection_anchor
                .is_some_and(|anchor| state.cursor < anchor),
        })
    }

    /// Photon delta 9: how long the text is. A position, which a secure text field answers too:
    /// a backend that is given none of its characters still has to keep a native field of the
    /// same length in step.
    fn text_length_utf16(
        &mut self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        if self.props.disabled || self.props.readonly {
            return None;
        }
        self.ensure_editing_state();
        Some(Self::length_utf16(&self.edit_state.borrow()))
    }

    fn marked_text_range(
        &self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Range<usize>> {
        let state = self.edit_state.borrow();
        let (start, end) = state.marked_range?;
        Some(Self::char_to_utf16(&state.text, start)..Self::char_to_utf16(&state.text, end))
    }

    fn unmark_text(&mut self, _window: &mut Window, _cx: &mut Context<Self>) {
        self.edit_state.borrow_mut().set_marked_range(None);
    }

    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.props.disabled || self.props.readonly {
            return;
        }

        self.ensure_editing_state();
        self.line.borrow_mut().scroll.show_caret();
        let mut state = self.edit_state.borrow_mut();
        // Photon delta 10 (`platform_edit.rs`): with no range, the text being composed is
        // what is replaced, and otherwise the selection.
        Self::replace_platform_text(&mut state, range, text);
        let selection = Self::selection_from_state(&state);
        self.emit_text_change(&state.text, window, cx);
        drop(state);
        self.emit_selection_change(selection, window, cx);
        window.refresh();
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        new_text: &str,
        new_selected_range: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.props.disabled || self.props.readonly {
            return;
        }

        self.ensure_editing_state();
        self.line.borrow_mut().scroll.show_caret();
        let mut state = self.edit_state.borrow_mut();
        // Photon delta 10 (`platform_edit.rs`): the new text takes the place of what was
        // being composed, and its selection is counted from its own start.
        Self::mark_platform_text(&mut state, range, new_text, new_selected_range);
        let selection = Self::selection_from_state(&state);
        self.emit_text_change(&state.text, window, cx);
        drop(state);
        self.emit_selection_change(selection, window, cx);
        window.refresh();
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        element_bounds: Bounds<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let state = self.edit_state.borrow();
        let start = Self::utf16_to_char(&state.text, range_utf16.start);
        let end = Self::utf16_to_char(&state.text, range_utf16.end).max(start);
        if self.props.multiline
            && let Some(layout) = &self.multiline_layout
        {
            let (start, end) = Self::char_range_byte_offsets(&state.text, start, end);
            let origin = layout.position_for_index(start)?;
            let finish = layout.position_for_index(end).unwrap_or(origin);
            return Some(Bounds::new(
                origin,
                gpui::size((finish.x - origin.x).max(px(1.5)), px(20.0)),
            ));
        }
        // Where the range was painted (`text_place.rs`, #326). When the text has changed
        // since the last paint (a platform marks text and asks before a frame is drawn), a
        // caret's width where the range begins, if the text before it is as it was painted:
        // that part has not moved. Failing that, a range that begins inside the marked text or
        // at its end (one platform asks for the caret behind what it has just marked) is
        // answered with where the marked text begins, if the text before that is as it was
        // painted. Otherwise a caret's width at the field's corner.
        let corner: f32 = element_bounds.origin.x.into();
        let (left, right) = match self.text_place_of(&state.text) {
            // What is out of sight in a long text is answered with the edge it lies behind.
            Some(place) => {
                let line = self.line.borrow();
                (
                    line.in_view(place.x_of(start)),
                    line.in_view(place.x_of(end)),
                )
            }
            None => {
                let x = self
                    .unmoved_start_of(&state.text, start)
                    .or_else(|| {
                        let (marked, end) = state.marked_range?;
                        (marked <= start && start <= end)
                            .then(|| self.unmoved_start_of(&state.text, marked))
                            .flatten()
                    })
                    // Here too: a long composition begins out of sight.
                    .map_or(corner, |x| self.line.borrow().in_view(x));
                (x, x)
            }
        };
        // Photon delta 16: as high as the line, not as the field with its frame.
        let (top, height) = self
            .line
            .borrow()
            .row()
            .unwrap_or((element_bounds.origin.y, element_bounds.size.height));
        Some(Bounds {
            origin: gpui::point(px(left.min(right)), top),
            size: gpui::size(px((right - left).abs().max(1.5)), height),
        })
    }

    fn character_index_for_point(
        &mut self,
        point: gpui::Point<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        let state = self.edit_state.borrow();
        if self.props.multiline
            && let Some(layout) = &self.multiline_layout
        {
            let byte = layout
                .index_for_position(point)
                .unwrap_or_else(|i| i)
                .min(state.text.len());
            return Some(state.text[..byte].encode_utf16().count());
        }
        // The boundary painted nearest to the point (`text_place.rs`, #326); with no record
        // of this text, its end.
        let x: f32 = self.line.borrow().in_view(point.x.into());
        let chars = self
            .text_place_of(&state.text)
            .map_or(state.text.chars().count(), |place| place.boundary_at(x));
        Some(Self::char_to_utf16(&state.text, chars))
    }

    fn accepts_text_input(&self, _window: &mut Window, _cx: &mut Context<Self>) -> bool {
        !self.props.disabled && !self.props.readonly
    }

    /// Photon delta 10 (`platform_edit.rs`): the platform moved the caret or the selection.
    fn set_selected_text_range(
        &mut self,
        range_utf16: Range<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.props.disabled || self.props.readonly {
            return;
        }
        self.ensure_editing_state();
        self.line.borrow_mut().scroll.show_caret();
        let mut state = self.edit_state.borrow_mut();
        Self::select_platform_range(&mut state, range_utf16);
        let selection = Self::selection_from_state(&state);
        drop(state);
        self.emit_selection_change(selection, window, cx);
        window.refresh();
    }
}

struct InputElement {
    child: AnyElement,
    focus_handle: FocusHandle,
    entity: Entity<InputEntity>,
}

impl Element for InputElement {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        (self.child.request_layout(window, cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        window.set_focus_handle(&self.focus_handle, cx);
        self.child.prepaint(window, cx);
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        _prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let entity = self.entity.clone();
        let focus_handle = self.focus_handle.clone();
        window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
            if phase == DispatchPhase::Capture
                && focus_handle.is_focused(window)
                && !bounds.contains(&event.position)
            {
                entity.update(cx, |model, cx| {
                    model.commit_edit(window, cx);
                });
            }
        });
        // Photon delta 15: a drag that selects goes on, and ends, wherever the pointer is.
        let entity = self.entity.clone();
        window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
            if phase == DispatchPhase::Bubble && entity.read(cx).is_selecting() {
                entity.update(cx, |model, cx| {
                    if event.pressed_button == Some(MouseButton::Left) {
                        model.handle_mouse_move(event, window, cx);
                    } else {
                        // Let go where this window was not told of it.
                        model.handle_mouse_up(window, cx);
                    }
                });
            }
        });
        let entity = self.entity.clone();
        window.on_mouse_event(move |event: &MouseUpEvent, phase, window, cx| {
            if phase == DispatchPhase::Capture
                && event.button == MouseButton::Left
                && entity.read(cx).is_selecting()
            {
                entity.update(cx, |model, cx| model.handle_mouse_up(window, cx));
            }
        });
        // Photon delta 9: say whether the text input with keyboard focus in this window is a
        // secure text field (`secure::secure_text_input`), in the same paint that installs its
        // input handler.
        let input = self.entity.read(cx);
        secure::note_painted(
            window.window_handle().window_id(),
            &input.props.id,
            self.focus_handle.is_focused(window),
            input.props.accepts_secure_input(),
            input.props.new_password,
        );
        window.handle_input(
            &self.focus_handle,
            ElementInputHandler::new(bounds, self.entity.clone()),
            cx,
        );
        self.child.paint(window, cx);
    }
}

impl IntoElement for InputElement {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

impl Render for InputEntity {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let props = &self.props;

        // Build the effective label from references to avoid cloning through
        // the whole fallback chain on every render.
        let effective_label: Option<&SharedString> = props
            .aria_label
            .as_ref()
            .or(props.label.as_ref())
            .or(props.placeholder.as_ref());
        let native_label = effective_label.cloned().unwrap_or_default();
        let native_props = AriaProps::with_role(props.aria_role.unwrap_or(AriaRole::Textbox))
            .maybe_state(props.disabled, AriaState::Disabled)
            .value_text(Self::accessibility_value(props, &self.aria_password_mask));
        cx.register_accessible(AccessibilityNode {
            element_id: props.id.clone(),
            label: effective_label.cloned().unwrap_or_default(),
            props: AriaProps::with_role(props.aria_role.unwrap_or(AriaRole::Textbox))
                .maybe_state(props.disabled, AriaState::Disabled),
        });

        let global_theme = cx.theme();
        let theme = InputTheme::from(global_theme.as_ref());

        // The usual text size of each, in a window whose rem is the usual one.
        let (py, usual_text) = match props.size {
            InputSize::Xs => (px(2.0), px(12.0)),
            InputSize::Sm => (px(4.0), px(12.0)),
            InputSize::Md => (px(8.0), px(14.0)),
            InputSize::Lg => (px(12.0), px(16.0)),
        };
        // Photon delta 17: how much larger than that the owner wants it. What is a fixed number of
        // pixels for a line of text grows by it.
        let grown = props.text_size.map_or(1.0, |size| size / usual_text);

        let effective_error = props.effective_error();
        let has_error = effective_error.is_some();
        let disabled = props.disabled;
        let readonly = props.readonly;

        // Determine editing state from focus
        let is_focused = self.focus_handle.is_focused(window);
        let editing = is_focused && !disabled && !readonly;

        // Get display state from edit_state
        // Photon delta 14 (#427): with the focus and no edit yet, the field is drawn as the edit
        // will begin (`ensure_editing_state`): the owner's value, the caret at its end or where
        // it was when the window was left (delta 18). The edit begins when the platform first
        // asks for the selection, or at the first key, and nothing on screen may depend on that:
        // a question asks for no frame.
        let state = self.edit_state.borrow();
        let (cursor_pos, selection_anchor) = if state.editing {
            (state.cursor, state.selection_anchor.filter(|_| editing))
        } else {
            let (cursor, anchor) = state.begins_at(&props.value);
            (cursor, anchor.filter(|_| editing))
        };
        let marked = state.marked_range;
        // A secure text field's edit text is not copied to be drawn: only its mask is.
        let edit_text: Option<SharedString> =
            editing.then(|| match (state.editing, props.password) {
                (true, true) => {
                    Self::cached_password_mask(&self.display_password_mask, &state.text)
                }
                (true, false) => state.text.clone().into(),
                (false, true) => {
                    Self::cached_password_mask(&self.display_password_mask, &props.value)
                }
                (false, false) => props.value.clone(),
            });
        drop(state);

        let border_color = if has_error {
            theme.error
        } else if editing {
            theme.border_focus
        } else {
            props.border_color.unwrap_or(theme.border)
        };

        let mut container = div().flex().flex_col().gap_1();

        // Label
        if let Some(label) = &props.label {
            container = container.child(
                div()
                    .font_family(global_theme.font_family.clone())
                    .text_sm()
                    .text_color(theme.label)
                    .font_weight(FontWeight::MEDIUM)
                    .child(label.clone()),
            );
        }

        let field_id = ElementId::from((props.id.clone(), "field"));
        let input_debug_id = props.id.to_string();

        // Input wrapper
        let mut input_wrapper = div()
            .id(props.id.clone())
            .debug_selector(move || input_debug_id)
            .font_family(global_theme.font_family.clone())
            .track_focus_element(&self.focus_handle)
            .flex()
            .items_center()
            .gap_2()
            .px(props.horizontal_padding.unwrap_or(gpui::rems(0.75)))
            .py(py)
            .rounded_md()
            .border_1()
            .border_color(border_color)
            .focusable();

        // Apply variant styling
        match props.variant {
            InputVariant::Default => {
                input_wrapper = input_wrapper.bg(props.bg_color.unwrap_or(theme.background));
            }
            InputVariant::Filled => {
                input_wrapper = input_wrapper
                    .bg(props.bg_color.unwrap_or(theme.filled_bg))
                    .border_color(theme.transparent);
            }
            InputVariant::Flushed => {
                input_wrapper = input_wrapper
                    .bg(theme.transparent)
                    .border_0()
                    .border_b_1()
                    .border_color(border_color)
                    .rounded_none();
            }
        }

        let border_hover = theme.border_hover;
        if disabled {
            input_wrapper = input_wrapper.opacity(0.5).cursor_not_allowed();
        } else if !readonly {
            input_wrapper = input_wrapper
                .cursor_text()
                .when(self.hovered, |s| s.border_color(border_hover));
        }

        let placeholder_color = props.placeholder_color.unwrap_or(theme.placeholder);
        let text_color = props.text_color.unwrap_or(theme.text);
        let selection_bg = theme.selection_bg;
        let cursor_color = theme.cursor;

        // Add event handlers
        if !disabled && !readonly {
            input_wrapper = input_wrapper
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, event: &MouseDownEvent, window, cx| {
                        this.handle_mouse_down(event, window, cx);
                    }),
                )
                .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                    this.handle_key_down(event, window, cx);
                }))
                .on_hover(
                    cx.listener(|this: &mut InputEntity, hovered: &bool, _window, cx| {
                        this.set_hovered(*hovered, cx);
                    }),
                );
            #[cfg(any(target_os = "linux", target_os = "freebsd"))]
            {
                input_wrapper = input_wrapper.on_mouse_down(
                    MouseButton::Middle,
                    cx.listener(|this, event: &MouseDownEvent, window, cx| {
                        this.handle_middle_click(event, window, cx);
                    }),
                );
            }
        }

        // Left icon
        if let Some(icon) = &props.icon_left {
            input_wrapper =
                input_wrapper.child(div().text_color(placeholder_color).child(icon.clone()));
        }

        // Determine display text. Keep it as a `SharedString` when it comes from
        // props so we don't allocate a new `String` on every render.
        let editing_text = edit_text.is_some();
        let clear_display_text: SharedString = if let Some(text) = edit_text {
            text
        } else if props.value.is_empty() {
            props.placeholder.clone().unwrap_or_default()
        } else {
            props.value.clone()
        };
        let display_text: SharedString =
            if props.password && (editing_text || !props.value.is_empty()) {
                Self::cached_password_mask(&self.display_password_mask, clear_display_text.as_ref())
            } else {
                clear_display_text
            };

        // Build the text element with partial selection support
        let mut text_el = div().id(field_id).flex_1().flex().items_center();
        // Photon delta 11 (`text_place.rs`, #326): the pieces of a single-line text as they
        // are drawn, and what the drawn text is, for the record of where it is painted. A
        // placeholder stands for no text.
        let mut drawn: Vec<DrawnPiece> = Vec::new();
        // The line's pieces and the caret's place among them; none for a placeholder.
        let mut line = None;
        let painted_text = text_place::fingerprint(if !editing && props.value.is_empty() {
            ""
        } else {
            display_text.as_ref()
        });

        text_el = match props.size {
            InputSize::Xs => text_el.text_xs(),
            InputSize::Sm => text_el.text_xs(),
            InputSize::Md => text_el.text_sm(),
            InputSize::Lg => text_el,
        };
        if let Some(size) = props.text_size {
            text_el = text_el.text_size(size);
        }

        if props.multiline {
            let text = if display_text.is_empty() {
                " ".into()
            } else {
                display_text.clone()
            };
            let len = text.chars().count();
            let cursor = cursor_pos.min(len);
            let anchor = selection_anchor.unwrap_or(cursor).min(len);
            let (start, end) =
                Self::char_range_byte_offsets(&text, cursor.min(anchor), cursor.max(anchor));
            let styled =
                gpui::StyledText::new(text).with_highlights((editing && start != end).then_some((
                    start..end,
                    gpui::HighlightStyle {
                        background_color: Some(selection_bg.into()),
                        ..Default::default()
                    },
                )));
            let layout = styled.layout().clone();
            self.multiline_layout = Some(layout.clone());
            let cursor_byte = Self::char_range_byte_offsets(&display_text, cursor, cursor).0;
            text_el = text_el
                .relative()
                .min_w_0()
                .w_full()
                .flex_col()
                .items_start()
                .line_height(px(20.0 * grown))
                .min_h(px(40.0 * grown))
                .text_color(if props.value.is_empty() && !editing_text {
                    placeholder_color
                } else {
                    text_color
                })
                .child(styled)
                .child(
                    gpui::canvas(
                        |_, _, _| {},
                        move |_, (), window, _| {
                            if editing
                                && start == end
                                && let Some(position) = layout.position_for_index(cursor_byte)
                            {
                                window.paint_quad(gpui::fill(
                                    gpui::Bounds::new(
                                        position,
                                        gpui::size(px(1.5), px(20.0 * grown)),
                                    ),
                                    cursor_color,
                                ));
                            }
                        },
                    )
                    .absolute()
                    .inset_0(),
                );
            input_wrapper = input_wrapper.items_start();
        } else if editing {
            let len = display_text.chars().count();
            let cursor_pos = cursor_pos.min(len);
            let selection_anchor = selection_anchor.map(|a| a.min(len));

            let (sel_start, sel_end) = if let Some(anchor) = selection_anchor {
                (cursor_pos.min(anchor), cursor_pos.max(anchor))
            } else {
                (cursor_pos, cursor_pos)
            };

            // Photon delta 15 (`line.rs`): the pieces of the line, and which of them is the
            // caret or ends at it.
            let mut pieces: Vec<AnyElement> = Vec::new();
            let caret;

            if sel_start == sel_end {
                let text = display_text.as_ref();
                let (cursor_byte, _) = Self::char_range_byte_offsets(text, cursor_pos, len);
                let before: SharedString = text[..cursor_byte].into();
                let after: SharedString = text[cursor_byte..].into();
                let cursor_debug_id = format!("{}-cursor", props.id);
                let cursor_height = match props.size {
                    InputSize::Xs => px(14.0),
                    InputSize::Sm => px(14.0),
                    InputSize::Md => px(20.0),
                    InputSize::Lg => px(24.0),
                } * grown;

                if !before.is_empty() {
                    pieces.push(Self::drawn_piece(0, before, &mut drawn).into_any_element());
                }
                caret = CaretAt::Piece(pieces.len());
                pieces.push(
                    div()
                        .debug_selector(move || cursor_debug_id)
                        .flex_none()
                        .w(px(1.5))
                        .h(cursor_height)
                        .bg(cursor_color)
                        .into_any_element(),
                );
                if !after.is_empty() {
                    pieces
                        .push(Self::drawn_piece(cursor_pos, after, &mut drawn).into_any_element());
                }
                // Photon delta 14: the caret alone is lower than a line of text. An empty line
                // beside it keeps the field as high as it is with a text or its placeholder.
                if text.is_empty() {
                    pieces.push(SharedString::default().into_any_element());
                }
            } else {
                let text = display_text.as_ref();
                let (sel_start_byte, sel_end_byte) =
                    Self::char_range_byte_offsets(text, sel_start, sel_end);
                let before: SharedString = text[..sel_start_byte].into();
                let selected: SharedString = text[sel_start_byte..sel_end_byte].into();
                let after: SharedString = text[sel_end_byte..].into();

                if !before.is_empty() {
                    pieces.push(Self::drawn_piece(0, before, &mut drawn).into_any_element());
                }
                caret = if cursor_pos == sel_start {
                    CaretAt::StartOf(pieces.len())
                } else {
                    CaretAt::EndOf(pieces.len())
                };
                let selection_debug_id = format!("{}-selection", props.id);
                pieces.push(
                    div()
                        .debug_selector(move || selection_debug_id)
                        .bg(selection_bg)
                        .child(Self::drawn_piece(sel_start, selected, &mut drawn))
                        .into_any_element(),
                );
                if !after.is_empty() {
                    pieces.push(Self::drawn_piece(sel_end, after, &mut drawn).into_any_element());
                }
            }
            line = Some((pieces, Some((caret, cursor_pos))));
        } else if props.value.is_empty() {
            // The mark holds the text that is drawn here, for `focus_tests.rs`.
            let (id, drawn_here) = (props.id.clone(), display_text.clone());
            text_el = text_el
                .debug_selector(move || format!("{id}-placeholder:{drawn_here}"))
                .text_color(placeholder_color)
                .min_w_0()
                .child(one_line_hint(display_text));
        } else {
            let piece = Self::drawn_piece(0, display_text, &mut drawn);
            line = Some((vec![piece.into_any_element()], None));
        }
        if let Some((pieces, caret)) = line {
            // Photon delta 15 (`line.rs`, #429): one line, moved so that the caret shows and cut
            // at the field's edges. It records where each character boundary is on screen.
            text_el = text_el
                .min_w_0()
                .text_color(text_color)
                .whitespace_nowrap()
                .child(Line {
                    pieces,
                    caret,
                    marked,
                    state: Rc::clone(&self.line),
                    drawn,
                    text: painted_text,
                    secure: props.password,
                    place: Rc::clone(&self.text_place),
                });
        } else if !props.multiline {
            // A placeholder: an empty text begins where it is drawn. This draws nothing and
            // takes no room.
            let place = self.text_place.clone();
            let line = Rc::clone(&self.line);
            let secure = props.password;
            text_el = text_el.relative().child(
                gpui::canvas(
                    |_, _, _| {},
                    move |bounds, (), _, _| {
                        *line.borrow_mut() = LineState::default();
                        *place.borrow_mut() = Self::painted_place(
                            Some(bounds.origin.x.into()),
                            &[],
                            painted_text,
                            secure,
                        );
                    },
                )
                .absolute()
                .inset_0(),
            );
        }

        input_wrapper = input_wrapper.child(text_el);

        // Right icon
        if let Some(icon) = &props.icon_right {
            input_wrapper =
                input_wrapper.child(div().text_color(placeholder_color).child(icon.clone()));
        }

        if !props.multiline {
            input_wrapper =
                input_wrapper.child(line::slides(cx.entity().downgrade(), Rc::clone(&self.line)));
        }

        let mut native = apply_native_accessibility(input_wrapper, native_label, &native_props);
        if let Some(description) = &props.aria_description {
            native = native.aria_description(description.clone());
        }
        // Photon delta (PHOTON.md item 4): a single-line field's native role says what it
        // holds (an explicit `aria_role` still wins), and an assistive app may set its value
        // (`SetValue`) or replace its selection (`ReplaceSelectedText`), as password managers
        // do to fill a sign-in form.
        if !props.multiline {
            if props.aria_role.is_none() {
                native = native.role(props.kind.native_role(props.password));
            }
            if !props.disabled && !props.readonly {
                let entity = cx.entity().downgrade();
                let password = props.password;
                for (action, replace_all) in [
                    (gpui::AccessibleAction::SetValue, true),
                    (gpui::AccessibleAction::ReplaceSelectedText, false),
                ] {
                    let entity = entity.clone();
                    native = native.on_a11y_action(action, move |data, window, cx| {
                        let Some(gpui::accesskit::ActionData::Value(text)) = data else {
                            return;
                        };
                        let mut text = text.to_string();
                        entity
                            .update(cx, |input, cx| {
                                input.apply_accessibility_write(&text, replace_all, window, cx)
                            })
                            .ok();
                        if password {
                            edit_state::wipe(&mut text);
                        }
                    });
                }
            }
        }
        container = container.child(apply_accessibility_id(native, &props.id));

        // Error message: explicit error first, then validator output.
        if let Some(error) = effective_error {
            container = container.child(div().text_xs().text_color(theme.error).child(error));
        }

        container
    }
}

/// A placeholder on one line: one that is longer than its field ends in an ellipsis (Photon delta
/// 17). Before, it ran on over the field's edge.
fn one_line_hint(text: SharedString) -> impl IntoElement {
    let text = gpui::StyledText::new(text);
    #[cfg(test)]
    size_tests::note_hint(text.layout());
    div()
        .flex_1()
        .min_w_0()
        .whitespace_nowrap()
        .text_ellipsis()
        .child(text)
}

/// A piece of a single-line text as it is drawn: the `char` index it begins at, its text, and
/// the layout that draws it.
type DrawnPiece = (usize, SharedString, gpui::TextLayout);

/// Internal entity that renders an [`Input`] with stable identity across frames.
pub struct InputEntity {
    multiline_layout: Option<gpui::TextLayout>,
    /// Where the single-line text was last painted (`text_place.rs`, #326). Written at paint.
    text_place: Rc<RefCell<Option<TextPlace>>>,
    /// How far the single-line text is moved, and what a finger or a wheel does to it
    /// (`line.rs`, Photon delta 15).
    line: Rc<RefCell<LineState>>,
    /// Where the pointer was pressed last, for a password field's drag (`handle_mouse_move`).
    pressed_at: f32,
    /// Where the pointer was when a drag that selects heard of it last.
    dragged_to: Option<gpui::Point<Pixels>>,
    props: Input,
    focus_handle: FocusHandle,
    edit_state: Rc<RefCell<EditState>>,
    hovered: bool,
    aria_password_mask: RefCell<Option<(usize, SharedString)>>,
    display_password_mask: RefCell<Option<(usize, SharedString)>>,
}

impl RenderOnce for Input {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let id = self.id.clone();
        let focus_handle = self.focus_handle.clone().unwrap_or_else(|| {
            FOCUS_HANDLES.with(|handles| {
                let mut handles = handles.borrow_mut();
                handles
                    .entry(id.clone())
                    .or_insert_with(|| cx.focus_handle())
                    .clone()
            })
        });
        let edit_state = EDIT_STATES.with(|states| {
            let mut states = states.borrow_mut();
            states
                .entry(id.clone())
                .or_insert_with(|| Rc::new(RefCell::new(EditState::default())))
                .clone()
        });

        let entity: Entity<InputEntity> = INPUT_ENTITIES.with(|map| {
            let mut map = map.borrow_mut();
            if let Some(weak) = map.get(&id)
                && let Some(entity) = weak.upgrade()
            {
                return entity;
            }
            let entity = cx.new(|_cx| InputEntity {
                multiline_layout: None,
                text_place: Rc::new(RefCell::new(None)),
                line: Rc::default(),
                pressed_at: 0.0,
                dragged_to: None,
                props: Input::new(id.clone()),
                focus_handle: focus_handle.clone(),
                edit_state: edit_state.clone(),
                hovered: false,
                aria_password_mask: RefCell::new(None),
                display_password_mask: RefCell::new(None),
            });
            map.insert(id.clone(), entity.downgrade());
            entity
        });

        FOCUS_SUBS.with(|subs| {
            let mut subs = subs.borrow_mut();
            if !subs.contains_key(&id) {
                // Photon delta 6 (`close.rs`): the field that is drawn now commits, whichever
                // entity draws it; a field that is gone ends its edit.
                let focus_out_id = id.clone();
                let focus_out_handle = focus_handle.clone();
                let sub = window.on_focus_out(&focus_handle, cx, move |_event, window, cx| {
                    let still_focused = focus_out_handle.is_focused(window);
                    // A window that is only deactivated keeps its focused field, and the flag.
                    if !still_focused {
                        secure::note_focus_out(window.window_handle().window_id(), &focus_out_id);
                    }
                    if let Some(entity) = close::focus_left(&focus_out_id, still_focused) {
                        entity.update(cx, |model, cx| {
                            // Photon delta 18: the person comes back to the same place.
                            if still_focused {
                                model.edit_state.borrow_mut().note_rest();
                            }
                            model.commit_edit(window, cx);
                        });
                    }
                });
                subs.insert(id.clone(), sub);
            }
        });

        // Photon delta 6 (`close.rs`): a field that was away starts from its owner's value.
        close::note_drawn(
            &id,
            &entity,
            &edit_state,
            self.password,
            &self.value,
            focus_handle.is_focused(window),
        );
        entity.update(cx, |model, _cx| {
            {
                let mut state = edit_state.borrow_mut();
                state.set_secure(self.password);
                state.forget_rest_unless(focus_handle.is_focused(window), &self.value);
                state.sync_external_value(&model.props.value, &self.value);
            }
            model.props = self;
            // Keep the persistent focus handle/edit state in sync with any
            // explicit ones provided on the builder.
            model.focus_handle = focus_handle.clone();
            model.edit_state = edit_state;
        });
        InputElement {
            child: entity.clone().into_any_element(),
            focus_handle,
            entity,
        }
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
#[path = "input/composing_tests.rs"]
mod composing_tests;

#[cfg(test)]
#[path = "input/click_tests.rs"]
mod click_tests;

#[cfg(test)]
#[path = "input/place_tests.rs"]
mod place_tests;

#[cfg(test)]
#[path = "input/hover_tests.rs"]
mod hover_tests;

#[cfg(test)]
#[path = "input/scroll_tests.rs"]
mod scroll_tests;

#[cfg(test)]
#[path = "input/caret_tests.rs"]
mod caret_tests;

#[cfg(test)]
#[path = "input/focus_tests.rs"]
mod focus_tests;

#[cfg(test)]
#[path = "input/size_tests.rs"]
mod size_tests;

#[cfg(test)]
mod window_tests;
