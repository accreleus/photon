//! The native side of the focused text field (`crate::text_field`): the hidden
//! `GPUITextInputView`, a `UITextView` so that composing keyboards have a whole `UITextInput`
//! client.
//!
//! Every method that can change the view's text is overridden here and handed to the window's
//! [`TextSession`], which decides which field it is for and whether the view's own implementation
//! runs. It runs only for an ordinary field, whose text the keyboard needs for corrections and
//! composition. For a secure field, and with no field focused, the view's document is empty
//! throughout and every query of it answers that. `PHOTON.md`, item 5, lists the methods.
//!
//! The view is an accessibility element, the one with keyboard focus. Its label is the field's, and
//! says that a secure field is one; its value is the text it keeps, so a secure field has none.

use super::consts::GPUI_WINDOW_IVAR;
use super::ios_window::IosWindow;
use super::misc::ns_string_to_string;
use super::register::ObjcRange;
use crate::KeyboardType;
use crate::accessibility::secure_label;
use crate::text_field::{FocusedTextField, NativeText, TextSession, TextStorage};
use objc::{
    Encode, Encoding, Message, class,
    declare::ClassDecl,
    msg_send,
    runtime::{BOOL, NO, Object, Sel, YES},
    sel, sel_impl,
};
use std::ops::Range;

/// What the view does with text now. Zero, a new view's value, is `KEEP`.
const STORAGE_IVAR: &str = "gpui_text_storage";
const KEEP: u8 = 0;
const DISCARD: u8 = 1;
/// It is being emptied or given its traits: its own methods run, and nothing is an edit.
const SETTING_UP: u8 = 2;

#[link(name = "UIKit", kind = "framework")]
unsafe extern "C" {
    static UITextViewTextDidChangeNotification: *mut Object;
}

fn storage_of(view: &Object) -> u8 {
    // SAFETY: every caller has a `GPUITextInputView`, whose class declares the ivar as `u8`.
    unsafe { *view.get_ivar::<u8>(STORAGE_IVAR) }
}

/// Whether `view` keeps the focused field's text, so that its own methods may answer and act. Not
/// where what it holds is another field's, until it is set up for this one.
fn keeps_text(view: &Object) -> bool {
    match storage_of(view) {
        SETTING_UP => true,
        KEEP => window_of(view).is_none_or(|window| window.text_session.is_current()),
        _ => false,
    }
}

/// The window's text input view, on the main thread.
#[derive(Clone, Copy)]
pub(super) struct TextView(*mut Object);

impl TextView {
    /// `view` is null or a live `GPUITextInputView` for as long as the result is used.
    pub(super) fn new(view: *mut Object) -> Self {
        Self(view)
    }

    fn of(view: &Object) -> Self {
        Self(view as *const Object as *mut Object)
    }

    fn set(self, storage: u8) {
        // SAFETY: as `storage_of`; the caller checked for null.
        unsafe { (*self.0).set_ivar::<u8>(STORAGE_IVAR, storage) };
    }

    /// Run `change` with nothing the view does being an edit.
    fn set_up(self, change: impl FnOnce(*mut Object)) {
        if self.0.is_null() {
            return;
        }
        let storage = storage_of(unsafe { &*self.0 });
        self.set(SETTING_UP);
        change(self.0);
        self.set(storage);
    }
}

impl NativeText for TextView {
    fn clear(&self) {
        self.set_up(|view| unsafe {
            // SAFETY: a live view on the main thread.
            let _: () = msg_send![view, setText: ns_string("")];
            let undo: *mut Object = msg_send![view, undoManager];
            if !undo.is_null() {
                let _: () = msg_send![undo, removeAllActions];
            }
        });
    }

    fn set_storage(&self, storage: TextStorage) {
        if !self.0.is_null() {
            self.set(match storage {
                TextStorage::Keep => KEEP,
                TextStorage::Discard => DISCARD,
            });
        }
    }

    fn apply(&self, field: &FocusedTextField, secure: bool) {
        // UIKit may set the view's text again for a trait, and ends the keyboard's own input as it
        // reloads.
        self.set_up(|view| apply_traits(view, field, secure));
    }

    fn has_marked_text(&self) -> bool {
        if self.0.is_null() {
            return false;
        }
        // SAFETY: a live view on the main thread.
        let marked: *mut Object = unsafe { msg_send![self.0, markedTextRange] };
        !marked.is_null()
    }

    fn unmark(&self) {
        // SAFETY: a live view on the main thread.
        self.set_up(|view| unsafe {
            let _: () = msg_send![view, unmarkText];
        });
    }
}

/// `view` is a live `GPUITextInputView`, on the main thread.
fn apply_traits(view: *mut Object, field: &FocusedTextField, secure: bool) {
    let traits = field.traits;
    // UITextAutocapitalizationType: none 0, sentences 2. The other types: default 0, no 1.
    let prose = traits.prose && !secure;
    let (capitals, assistance) = if prose { (2_isize, 0) } else { (0, 1) };
    unsafe {
        // SAFETY: as above.
        let secure_entry = if secure { YES } else { NO };
        let _: () = msg_send![view, setSecureTextEntry: secure_entry];
        let _: () = msg_send![view, setKeyboardType: keyboard_type(traits.keyboard)];
        let _: () = msg_send![view, setAutocapitalizationType: capitals];
        let label = if secure {
            ns_string(&secure_label(&field.label))
        } else {
            ns_string(&field.label)
        };
        let _: () = msg_send![view, setAccessibilityLabel: label];
    }
    for setter in [
        sel!(setAutocorrectionType:),
        sel!(setSpellCheckingType:),
        sel!(setSmartQuotesType:),
        sel!(setSmartDashesType:),
        sel!(setSmartInsertDeleteType:),
    ] {
        set_type(view, setter, assistance);
    }
    unsafe {
        // SAFETY: as above.
        let first_responder: BOOL = msg_send![view, isFirstResponder];
        if first_responder == YES {
            let _: () = msg_send![view, reloadInputViews];
        }
    }
}

/// Set an `NSInteger` trait where this system has it (tvOS and older systems lack some).
fn set_type(view: *mut Object, setter: Sel, value: isize) {
    unsafe {
        // SAFETY: a live view on the main thread; each setter takes one `NSInteger`.
        let responds: BOOL = msg_send![view, respondsToSelector: setter];
        if responds == YES
            && let Err(error) = (*view).send_message::<_, ()>(setter, (value,))
        {
            log::warn!("GPUI iOS: {setter:?} failed: {error}");
        }
    }
}

/// The `UIKeyboardType`.
pub(super) fn keyboard_type(keyboard: KeyboardType) -> isize {
    match keyboard {
        KeyboardType::Default => 0,
        KeyboardType::URL => 3,
        KeyboardType::NumberPad => 4,
        KeyboardType::Phone => 5,
        KeyboardType::EmailAddress => 7,
        KeyboardType::Decimal => 8,
    }
}

/// Set up a new view: watched for text that reaches it by a way not overridden here, and in any field
/// without what the system would write into it on its own: inline predictions
/// (UITextInlinePredictionType, no 1), which the keyboard gives as marked text and GPUI's field takes
/// for what the person is composing; results of sums (UITextMathExpressionCompletionType, no 1); and
/// Writing Tools (UIWritingToolsBehavior, none -1), which work on the view's text.
pub(super) fn configure(view: *mut Object) {
    set_type(view, sel!(setInlinePredictionType:), 1);
    set_type(view, sel!(setMathExpressionCompletionType:), 1);
    set_type(view, sel!(setWritingToolsBehavior:), -1);
    unsafe {
        // SAFETY: a live view on the main thread. The notification center does not retain its
        // observer, and drops it when the view is deallocated.
        let center: *mut Object = msg_send![class!(NSNotificationCenter), defaultCenter];
        let _: () = msg_send![center,
            addObserver: view
            selector: sel!(gpuiTextDidChange:)
            name: UITextViewTextDidChangeNotification
            object: view
        ];
    }
}

fn ns_string(text: &str) -> *mut Object {
    // SAFETY: `text` is valid for the call; the result is autoreleased.
    unsafe { super::super::ns_string_from_str(text) }
}

/// The characters of an `NSString` or `NSAttributedString`, `None` for null.
fn characters(text: *mut Object) -> Option<String> {
    if text.is_null() {
        return None;
    }
    unsafe {
        // SAFETY: a live object of either class.
        let attributed: BOOL = msg_send![text, isKindOfClass: class!(NSAttributedString)];
        ns_string_to_string(if attributed == YES {
            msg_send![text, string]
        } else {
            text
        })
    }
}

fn autoreleased(object: *mut Object) -> *mut Object {
    // SAFETY: `object` is null or owned by the caller, which gives it up.
    unsafe { msg_send![object, autorelease] }
}

fn window_of(view: &Object) -> Option<&IosWindow> {
    // SAFETY: the ivar is null or the live window's address (cleared in `IosWindow::drop`).
    unsafe {
        let window: *mut std::ffi::c_void = *view.get_ivar(GPUI_WINDOW_IVAR);
        (window as *const IosWindow).as_ref()
    }
}

/// Hand an edit to the window's session, or, with no window to take it, let the view have it as
/// long as it keeps text (a view being made) and drop it otherwise.
fn edit(view: &Object, native: impl Fn(), edit: impl FnOnce(&TextSession, TextView, &IosWindow)) {
    let storage = storage_of(view);
    if storage == SETTING_UP {
        return native();
    }
    match window_of(view) {
        Some(window) => edit(&window.text_session, TextView::of(view), window),
        None if storage == KEEP => native(),
        None => {}
    }
}

/// The part of an edit that the view's own implementation makes, when there is no text to pass on.
fn native_only(view: &Object, native: impl Fn()) {
    if keeps_text(view) {
        native();
    }
}

macro_rules! to_super {
    ($view:expr, $($message:tt)+) => {
        // SAFETY: `$view` is a live `UITextView` subclass instance and the arguments are the ones
        // UIKit gave for this selector.
        unsafe { msg_send![super($view, class!(UITextView)), $($message)+] }
    };
}

// --- UIKeyInput, UITextInput: what the keyboard writes -------------------------------------------

extern "C" fn insert_text(this: &Object, _: Sel, text: *mut Object) {
    let native = || to_super!(this, insertText: text);
    let Some(typed) = characters(text) else {
        return;
    };
    edit(this, native, |session, view, window| {
        session.insert_typed(&view, window, &typed, native);
    });
}

extern "C" fn insert_text_alternatives(
    this: &Object,
    _: Sel,
    text: *mut Object,
    alternatives: *mut Object,
    style: isize,
) {
    let native = || to_super!(this, insertText: text alternatives: alternatives style: style);
    let Some(typed) = characters(text) else {
        return;
    };
    edit(this, native, |session, view, window| {
        session.insert_typed(&view, window, &typed, native);
    });
}

extern "C" fn delete_backward(this: &Object, _: Sel) {
    let native = || to_super!(this, deleteBackward);
    edit(this, native, |session, view, window| {
        session.delete_backward(&view, window, native);
    });
}

fn mark(this: &Object, text: *mut Object, selected: Range<usize>, native: impl Fn()) {
    // Null takes the marked text out, as an empty one does.
    let marked = characters(text).unwrap_or_default();
    let selected = super::super::text_input::clamp_utf16_selection(
        &marked,
        selected.start,
        selected.end - selected.start,
    );
    edit(this, &native, |session, view, window| {
        session.mark(&view, window, &marked, selected, &native);
    });
}

extern "C" fn set_marked_text(this: &Object, _: Sel, text: *mut Object, selected: ObjcRange) {
    mark(
        this,
        text,
        selected.range(),
        || to_super!(this, setMarkedText: text selectedRange: selected),
    );
}

extern "C" fn set_attributed_marked_text(
    this: &Object,
    _: Sel,
    text: *mut Object,
    selected: ObjcRange,
) {
    mark(
        this,
        text,
        selected.range(),
        || to_super!(this, setAttributedMarkedText: text selectedRange: selected),
    );
}

extern "C" fn unmark_text(this: &Object, _: Sel) {
    let native = || to_super!(this, unmarkText);
    edit(this, native, |session, view, window| {
        session.unmark(&view, window, native);
    });
}

fn replace_range(this: &Object, text: *mut Object, native: impl Fn()) {
    let text = characters(text).unwrap_or_default();
    edit(this, &native, |session, view, window| {
        session.replace_range(&view, window, &text, &native);
    });
}

extern "C" fn replace_range_with_text(
    this: &Object,
    _: Sel,
    range: *mut Object,
    text: *mut Object,
) {
    replace_range(
        this,
        text,
        || to_super!(this, replaceRange: range withText: text),
    );
}

extern "C" fn replace_range_with_attributed_text(
    this: &Object,
    _: Sel,
    range: *mut Object,
    text: *mut Object,
) {
    replace_range(
        this,
        text,
        || to_super!(this, replaceRange: range withAttributedText: text),
    );
}

extern "C" fn insert_attributed_text(this: &Object, _: Sel, text: *mut Object) {
    replace_range(this, text, || to_super!(this, insertAttributedText: text));
}

// --- whole values --------------------------------------------------------------------------------

fn replace_all(this: &Object, text: *mut Object, native: impl Fn()) {
    let text = characters(text).unwrap_or_default();
    edit(this, &native, |session, view, window| {
        session.replace_all(&view, window, &text, &native);
    });
}

extern "C" fn set_text(this: &Object, _: Sel, text: *mut Object) {
    replace_all(this, text, || to_super!(this, setText: text));
}

extern "C" fn set_attributed_text(this: &Object, _: Sel, text: *mut Object) {
    replace_all(this, text, || to_super!(this, setAttributedText: text));
}

// --- dictation and other suggestions -------------------------------------------------------------

extern "C" fn insert_dictation_result(this: &Object, _: Sel, phrases: *mut Object) {
    let mut spoken = String::new();
    unsafe {
        // SAFETY: an `NSArray` of `UIDictationPhrase`, or null, which counts none.
        let count: usize = msg_send![phrases, count];
        for index in 0..count {
            let phrase: *mut Object = msg_send![phrases, objectAtIndex: index];
            spoken.extend(ns_string_to_string(msg_send![phrase, text]));
        }
    }
    replace_range(
        this,
        ns_string(&spoken),
        || to_super!(this, insertDictationResult: phrases),
    );
}

extern "C" fn insert_dictation_result_placeholder(this: &Object, _: Sel) -> *mut Object {
    if keeps_text(this) {
        return to_super!(this, insertDictationResultPlaceholder);
    }
    // Any object will do: it only comes back in the removal below.
    // SAFETY: `new` gives an owned object.
    autoreleased(unsafe { msg_send![class!(NSObject), new] })
}

#[repr(C)]
#[derive(Clone, Copy)]
struct ObjcRect {
    x: f64,
    y: f64,
    size: ObjcSize,
}

unsafe impl Encode for ObjcRect {
    fn encode() -> Encoding {
        unsafe { Encoding::from_str("{CGRect={CGPoint=dd}{CGSize=dd}}") }
    }
}

const NOWHERE: ObjcRect = ObjcRect {
    x: 0.0,
    y: 0.0,
    size: ObjcSize {
        width: 0.0,
        height: 0.0,
    },
};

/// Where the placeholder is: nowhere, for the stand-in above.
extern "C" fn frame_for_dictation_result_placeholder(
    this: &Object,
    _: Sel,
    placeholder: *mut Object,
) -> ObjcRect {
    if !keeps_text(this) {
        return NOWHERE;
    }
    to_super!(this, frameForDictationResultPlaceholder: placeholder)
}

extern "C" fn remove_dictation_result_placeholder(
    this: &Object,
    _: Sel,
    placeholder: *mut Object,
    inserts: BOOL,
) {
    native_only(
        this,
        || to_super!(this, removeDictationResultPlaceholder: placeholder willInsertResult: inserts),
    );
}

#[repr(C)]
#[derive(Clone, Copy)]
struct ObjcSize {
    width: f64,
    height: f64,
}

unsafe impl Encode for ObjcSize {
    fn encode() -> Encoding {
        unsafe { Encoding::from_str("{CGSize=dd}") }
    }
}

extern "C" fn insert_text_placeholder(this: &Object, _: Sel, size: ObjcSize) -> *mut Object {
    if keeps_text(this) {
        return to_super!(this, insertTextPlaceholderWithSize: size);
    }
    // SAFETY: `new` gives an owned object.
    autoreleased(unsafe { msg_send![class!(UITextPlaceholder), new] })
}

extern "C" fn remove_text_placeholder(this: &Object, _: Sel, placeholder: *mut Object) {
    native_only(this, || to_super!(this, removeTextPlaceholder: placeholder));
}

extern "C" fn insert_adaptive_image_glyph(
    this: &Object,
    _: Sel,
    glyph: *mut Object,
    range: *mut Object,
) {
    native_only(
        this,
        || to_super!(this, insertAdaptiveImageGlyph: glyph replacementRange: range),
    );
}

extern "C" fn insert_input_suggestion(this: &Object, _: Sel, suggestion: *mut Object) {
    native_only(this, || to_super!(this, insertInputSuggestion: suggestion));
}

// --- edit menu, drops ----------------------------------------------------------------------------

/// A keyboard shortcut asks. Where the view keeps no text those are left to `pressesBegan:`, which
/// gives them to GPUI, so a shortcut is carried out there and once.
fn is_shortcut(sender: *mut Object) -> bool {
    if sender.is_null() {
        return false;
    }
    // SAFETY: the live object UIKit names as the sender.
    let shortcut: BOOL = unsafe { msg_send![sender, isKindOfClass: class!(UIKeyCommand)] };
    shortcut == YES
}

/// The system's clipboard. tvOS has none.
#[cfg(target_os = "ios")]
mod clipboard {
    use super::*;

    /// Asked without reading it, which the system tells the person about.
    pub(super) fn has_text() -> bool {
        // SAFETY: a shared object, on the main thread.
        let has: BOOL = unsafe {
            let clipboard: *mut Object = msg_send![class!(UIPasteboard), generalPasteboard];
            msg_send![clipboard, hasStrings]
        };
        has == YES
    }

    pub(super) fn text() -> Option<String> {
        // SAFETY: as above.
        unsafe {
            let clipboard: *mut Object = msg_send![class!(UIPasteboard), generalPasteboard];
            characters(msg_send![clipboard, string])
        }
    }
}

#[cfg(not(target_os = "ios"))]
mod clipboard {
    pub(super) fn has_text() -> bool {
        false
    }

    pub(super) fn text() -> Option<String> {
        None
    }
}

/// The secure field that the edit menu, the editing gestures and the shortcut bar may paste into, for
/// `TextSession::paste`.
fn pastes_into(this: &Object, sender: *mut Object) -> Option<u64> {
    if is_shortcut(sender) {
        return None;
    }
    window_of(this)?.text_session.pastes_into()
}

/// These actions work on the view's text. Where it keeps none only Paste is offered, to a secure
/// field.
extern "C" fn can_perform_action(this: &Object, _: Sel, action: Sel, sender: *mut Object) -> BOOL {
    if !keeps_text(this) {
        let pastes =
            action == sel!(paste:) && pastes_into(this, sender).is_some() && clipboard::has_text();
        return if pastes { YES } else { NO };
    }
    to_super!(this, canPerformAction: action withSender: sender)
}

extern "C" fn paste(this: &Object, _: Sel, sender: *mut Object) {
    if keeps_text(this) {
        return to_super!(this, paste: sender);
    }
    // Which field first: the system may ask the person before it gives the text.
    let Some(field) = pastes_into(this, sender) else {
        return;
    };
    if let Some(text) = clipboard::text() {
        edit(
            this,
            || {},
            |session, view, window| {
                session.paste(&view, window, field, &text);
            },
        );
    }
}

extern "C" fn paste_and_match_style(this: &Object, _: Sel, sender: *mut Object) {
    native_only(this, || to_super!(this, pasteAndMatchStyle: sender));
}

extern "C" fn cut(this: &Object, _: Sel, sender: *mut Object) {
    native_only(this, || to_super!(this, cut: sender));
}

extern "C" fn delete(this: &Object, _: Sel, sender: *mut Object) {
    native_only(this, || to_super!(this, delete: sender));
}

extern "C" fn paste_item_providers(this: &Object, _: Sel, providers: *mut Object) {
    native_only(this, || to_super!(this, pasteItemProviders: providers));
}

extern "C" fn can_paste_item_providers(this: &Object, _: Sel, providers: *mut Object) -> BOOL {
    if !keeps_text(this) {
        return NO;
    }
    to_super!(this, canPasteItemProviders: providers)
}

// --- queries -------------------------------------------------------------------------------------

/// The field's text is GPUI's, so there may always be something to delete.
extern "C" fn has_text(_: &Object, _: Sel) -> BOOL {
    YES
}

extern "C" fn text(this: &Object, _: Sel) -> *mut Object {
    if !keeps_text(this) {
        return ns_string("");
    }
    to_super!(this, text)
}

fn no_attributed_text() -> *mut Object {
    // SAFETY: `new` gives an owned object.
    autoreleased(unsafe { msg_send![class!(NSAttributedString), new] })
}

extern "C" fn attributed_text(this: &Object, _: Sel) -> *mut Object {
    if !keeps_text(this) {
        return no_attributed_text();
    }
    to_super!(this, attributedText)
}

extern "C" fn text_in_range(this: &Object, _: Sel, range: *mut Object) -> *mut Object {
    if !keeps_text(this) {
        return ns_string("");
    }
    to_super!(this, textInRange: range)
}

extern "C" fn attributed_text_in_range(this: &Object, _: Sel, range: *mut Object) -> *mut Object {
    if !keeps_text(this) {
        return no_attributed_text();
    }
    to_super!(this, attributedTextInRange: range)
}

extern "C" fn accessibility_value(this: &Object, _: Sel) -> *mut Object {
    if !keeps_text(this) {
        return std::ptr::null_mut();
    }
    to_super!(this, accessibilityValue)
}

// --- the backstop --------------------------------------------------------------------------------

/// `UITextViewTextDidChangeNotification`: text in a view that keeps none came by a way this file
/// does not know. Take it out and treat it as an insertion.
extern "C" fn text_did_change(this: &Object, _: Sel, _: *mut Object) {
    if storage_of(this) != DISCARD {
        return;
    }
    let written: *mut Object = to_super!(this, text);
    let written = ns_string_to_string(written).unwrap_or_default();
    if written.is_empty() {
        return;
    }
    TextView::of(this).clear();
    replace_range(this, ns_string(&written), || {});
}

/// Add the overrides to `GPUITextInputView`, a `UITextView` subclass being declared.
pub(super) fn add_methods(decl: &mut ClassDecl) {
    decl.add_ivar::<u8>(STORAGE_IVAR);
    type Id = *mut Object;
    let base = class!(UITextView);
    // Only what this system's `UITextView` has: an override of anything else would say it does.
    macro_rules! add {
        ($($selector:expr => $method:ident as $signature:ty;)+) => {$(
            if base.instance_method($selector).is_some() {
                // SAFETY: the signature is the selector's in UIKit's headers.
                unsafe { decl.add_method($selector, $method as $signature) };
            }
        )+};
    }
    add! {
        sel!(insertText:) => insert_text as extern "C" fn(&Object, Sel, Id);
        sel!(insertText:alternatives:style:) => insert_text_alternatives
            as extern "C" fn(&Object, Sel, Id, Id, isize);
        sel!(deleteBackward) => delete_backward as extern "C" fn(&Object, Sel);
        sel!(setMarkedText:selectedRange:) => set_marked_text
            as extern "C" fn(&Object, Sel, Id, ObjcRange);
        sel!(setAttributedMarkedText:selectedRange:) => set_attributed_marked_text
            as extern "C" fn(&Object, Sel, Id, ObjcRange);
        sel!(unmarkText) => unmark_text as extern "C" fn(&Object, Sel);
        sel!(replaceRange:withText:) => replace_range_with_text
            as extern "C" fn(&Object, Sel, Id, Id);
        sel!(replaceRange:withAttributedText:) => replace_range_with_attributed_text
            as extern "C" fn(&Object, Sel, Id, Id);
        sel!(insertAttributedText:) => insert_attributed_text as extern "C" fn(&Object, Sel, Id);
        sel!(setText:) => set_text as extern "C" fn(&Object, Sel, Id);
        sel!(setAttributedText:) => set_attributed_text as extern "C" fn(&Object, Sel, Id);
        sel!(insertDictationResult:) => insert_dictation_result as extern "C" fn(&Object, Sel, Id);
        sel!(insertDictationResultPlaceholder) => insert_dictation_result_placeholder
            as extern "C" fn(&Object, Sel) -> Id;
        sel!(frameForDictationResultPlaceholder:) => frame_for_dictation_result_placeholder
            as extern "C" fn(&Object, Sel, Id) -> ObjcRect;
        sel!(removeDictationResultPlaceholder:willInsertResult:)
            => remove_dictation_result_placeholder as extern "C" fn(&Object, Sel, Id, BOOL);
        sel!(insertTextPlaceholderWithSize:) => insert_text_placeholder
            as extern "C" fn(&Object, Sel, ObjcSize) -> Id;
        sel!(removeTextPlaceholder:) => remove_text_placeholder as extern "C" fn(&Object, Sel, Id);
        sel!(insertAdaptiveImageGlyph:replacementRange:) => insert_adaptive_image_glyph
            as extern "C" fn(&Object, Sel, Id, Id);
        sel!(insertInputSuggestion:) => insert_input_suggestion as extern "C" fn(&Object, Sel, Id);
        sel!(canPerformAction:withSender:) => can_perform_action
            as extern "C" fn(&Object, Sel, Sel, Id) -> BOOL;
        sel!(paste:) => paste as extern "C" fn(&Object, Sel, Id);
        sel!(pasteAndMatchStyle:) => paste_and_match_style as extern "C" fn(&Object, Sel, Id);
        sel!(cut:) => cut as extern "C" fn(&Object, Sel, Id);
        sel!(delete:) => delete as extern "C" fn(&Object, Sel, Id);
        sel!(pasteItemProviders:) => paste_item_providers as extern "C" fn(&Object, Sel, Id);
        sel!(canPasteItemProviders:) => can_paste_item_providers
            as extern "C" fn(&Object, Sel, Id) -> BOOL;
        sel!(hasText) => has_text as extern "C" fn(&Object, Sel) -> BOOL;
        sel!(text) => text as extern "C" fn(&Object, Sel) -> Id;
        sel!(attributedText) => attributed_text as extern "C" fn(&Object, Sel) -> Id;
        sel!(textInRange:) => text_in_range as extern "C" fn(&Object, Sel, Id) -> Id;
        sel!(attributedTextInRange:) => attributed_text_in_range
            as extern "C" fn(&Object, Sel, Id) -> Id;
        sel!(accessibilityValue) => accessibility_value as extern "C" fn(&Object, Sel) -> Id;
    }
    // SAFETY: a new selector, with the signature of a notification's.
    unsafe {
        decl.add_method(
            sel!(gpuiTextDidChange:),
            text_did_change as extern "C" fn(&Object, Sel, Id),
        );
    }
}

#[cfg(test)]
mod tests;
