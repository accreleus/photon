//! Secure event input for a secure text field (Photon delta 6).
//!
//! While the text input with keyboard focus is a secure text field, the app holds the system's
//! secure event input (`EnableSecureEventInput`), as an AppKit `NSSecureTextField` does for
//! itself. The app says which field is one through [`set_secure_text_input_source`]; the rule a
//! source follows is written down with the toolkit's `secure_text_input`
//! (`gpui-ui-kit`, `input/secure.rs`).
//!
//! Secure event input belongs to the whole login session, so every enable has to be given back.
//! Here it is held through a counted guard and nothing else calls the system: a window holds one
//! [`SecureInputHold`] exactly while it is the key window of the active app and its focused
//! text input is a secure field (`MacWindowState::sync_secure_input`), and dropping the hold
//! gives it back. That covers focus leaving the field, the window closing or being freed, the
//! window resigning key and the app resigning active. Quitting gives back whatever is still
//! held ([`release_at_exit`]).
//!
//! All of it is the main thread's. The guard and its holds are neither `Send` nor `Sync` in
//! themselves, and the two system calls (which are not thread safe) assert the main thread in
//! debug builds. A window's state, which carries its hold, is `Send` by its own declaration
//! (`unsafe impl Send for MacWindowState`), so there the compiler does not enforce it: the
//! window's code keeps to the main thread, as it does for AppKit.
//!
//! A panic on the main thread gives everything back before the panic's own handling runs
//! (`release_on_main_thread_panic`), because that handling may keep the process alive for a
//! while. The holds a window still has are then void, and a window that lives on takes a new
//! one the next time it is asked ([`sync`]). A panic on any other thread changes nothing: the
//! field is still focused. A process that is killed, or crashes outside Rust, runs none of
//! this: the system then gives secure event input back itself (`CarbonEventsCore.h`: "If your
//! application crashes, secure event input will automatically be disabled if no other
//! application has enabled it").

use gpui::{Modifiers, WindowId};
use objc::runtime::{BOOL, YES};
use objc::{class, msg_send, sel, sel_impl};
use std::cell::Cell;
use std::io::Write as _;
use std::marker::PhantomData;
use std::sync::{Once, RwLock};

/// The system's two calls, behind a trait so the counting is tested without them.
pub(crate) trait SystemSecureInput {
    fn enable(&self);
    fn disable(&self);
}

/// Counted secure event input: the system is enabled by the first hold and disabled when the
/// last one goes, so this process never has more than one enable outstanding. One thread's
/// only: it is neither `Send` nor `Sync`.
pub(crate) struct SecureInput<S> {
    system: S,
    holds: Cell<usize>,
    /// Moved on by [`Self::release_all`]: a hold taken before then is void.
    epoch: Cell<u64>,
    enabled: Cell<usize>,
    disabled: Cell<usize>,
    one_thread: PhantomData<*const ()>,
}

impl<S: SystemSecureInput> SecureInput<S> {
    pub(crate) const fn new(system: S) -> Self {
        Self {
            system,
            holds: Cell::new(0),
            epoch: Cell::new(0),
            enabled: Cell::new(0),
            disabled: Cell::new(0),
            one_thread: PhantomData,
        }
    }

    /// Hold secure event input until the returned guard is dropped.
    #[must_use = "secure event input is given back when the hold is dropped"]
    pub(crate) fn hold(&self) -> SecureInputHold<'_, S> {
        if self.holds.get() == 0 {
            // Enabled before it is counted: if the call does not return, nothing is owed.
            self.system.enable();
            self.enabled.set(self.enabled.get() + 1);
        }
        self.holds.set(self.holds.get() + 1);
        SecureInputHold {
            owner: self,
            epoch: self.epoch.get(),
        }
    }

    /// The holds outstanding.
    #[cfg(test)]
    pub(crate) fn holds(&self) -> usize {
        self.holds.get()
    }

    /// Whether every enable this made has been given back.
    #[cfg(test)]
    pub(crate) fn is_balanced(&self) -> bool {
        self.enabled.get() == self.disabled.get()
    }

    /// Give back everything at once. The holds there are become void: dropping one does
    /// nothing, and [`sync`] replaces it. Returns how many were outstanding.
    pub(crate) fn release_all(&self) -> usize {
        if self.holds.get() > 0 {
            // Disabled before the count is cleared: if the call does not return, it is owed.
            self.system.disable();
            self.disabled.set(self.disabled.get() + 1);
        }
        self.epoch.set(self.epoch.get() + 1);
        self.holds.replace(0)
    }

    /// Give back any enable that is still not given back when nothing holds it (there should
    /// be none). Returns how many there were.
    pub(crate) fn settle(&self) -> usize {
        let mut unbalanced = 0;
        while self.holds.get() == 0 && self.enabled.get() > self.disabled.get() {
            self.system.disable();
            self.disabled.set(self.disabled.get() + 1);
            unbalanced += 1;
        }
        unbalanced
    }

    fn release(&self, epoch: u64) {
        // Already given back by `release_all`.
        if epoch != self.epoch.get() || self.holds.get() == 0 {
            return;
        }
        if self.holds.get() == 1 {
            self.system.disable();
            self.disabled.set(self.disabled.get() + 1);
        }
        self.holds.set(self.holds.get() - 1);
    }
}

/// One hold on secure event input. Dropping it gives it back.
pub(crate) struct SecureInputHold<'a, S: SystemSecureInput> {
    owner: &'a SecureInput<S>,
    epoch: u64,
}

impl<S: SystemSecureInput> SecureInputHold<'_, S> {
    /// Whether this hold still stands (it does not after [`SecureInput::release_all`]).
    pub(crate) fn is_current(&self) -> bool {
        self.epoch == self.owner.epoch.get()
    }
}

impl<S: SystemSecureInput> Drop for SecureInputHold<'_, S> {
    fn drop(&mut self) {
        self.owner.release(self.epoch);
    }
}

/// Whether `hold` is a hold that still stands.
pub(crate) fn is_held<S: SystemSecureInput>(hold: &Option<SecureInputHold<'_, S>>) -> bool {
    hold.as_ref().is_some_and(SecureInputHold::is_current)
}

/// Make `hold` say whether secure event input is `wanted`. A hold that no longer stands counts
/// as none, and is replaced. Returns whether it changed.
pub(crate) fn sync<'a, S: SystemSecureInput>(
    hold: &mut Option<SecureInputHold<'a, S>>,
    owner: &'a SecureInput<S>,
    wanted: bool,
) -> bool {
    let held = is_held(hold);
    if wanted && !held {
        *hold = Some(owner.hold());
    } else if !wanted {
        *hold = None;
    }
    wanted != held
}

/// Whether a window holds secure event input: its focused text input is a secure text field,
/// and it is the key window of the active app.
pub(crate) fn wanted(secure_field_focused: bool, window_is_key: bool, app_is_active: bool) -> bool {
    secure_field_focused && window_is_key && app_is_active
}

/// The system's own calls. Main thread only.
pub(crate) struct Carbon;

#[link(name = "Carbon", kind = "framework")]
unsafe extern "C" {
    fn EnableSecureEventInput() -> i32;
    fn DisableSecureEventInput() -> i32;
}

impl SystemSecureInput for Carbon {
    fn enable(&self) {
        debug_assert!(is_main_thread(), "secure event input is the main thread's");
        // SAFETY: no arguments; the caller is the counted guard, which gives it back.
        unsafe { EnableSecureEventInput() };
    }

    fn disable(&self) {
        debug_assert!(is_main_thread(), "secure event input is the main thread's");
        // SAFETY: no arguments; called once for each `enable`.
        unsafe { DisableSecureEventInput() };
    }
}

fn is_main_thread() -> bool {
    // SAFETY: a class method with no arguments, callable on any thread.
    let main: BOOL = unsafe { msg_send![class!(NSThread), isMainThread] };
    main == YES
}

thread_local! {
    /// The guard over the system's calls. Only the main thread ever asks for it.
    static SECURE_INPUT: &'static SecureInput<Carbon> =
        Box::leak(Box::new(SecureInput::new(Carbon)));
}

/// A window's hold on the system's secure event input.
pub(crate) type WindowSecureInput = SecureInputHold<'static, Carbon>;

/// Make a window's hold say whether it wants secure event input. Returns whether it changed.
/// Main thread.
pub(crate) fn sync_window(hold: &mut Option<WindowSecureInput>, wanted: bool) -> bool {
    if wanted {
        release_on_main_thread_panic();
    }
    SECURE_INPUT.with(|input| sync(hold, input, wanted))
}

/// The app is quitting: give back whatever is still held, and anything that by a fault was
/// not given back before. A fault is said on standard error, in release builds too.
/// Main thread.
pub(crate) fn release_at_exit() {
    let (outstanding, unbalanced) =
        SECURE_INPUT.with(|input| (input.release_all(), input.settle()));
    // The login session's own word on it: this process is not the holder any more.
    let this_process = std::process::id() as i32;
    let mut still_held = 0;
    while still_held < 8 && secure_input_owner() == Some(this_process) {
        Carbon.disable();
        still_held += 1;
    }
    // Only the key window of the active app holds it, so there is never more than one hold.
    if outstanding > 1 || unbalanced > 0 || still_held > 0 {
        let _ = writeln!(
            std::io::stderr(),
            "gpui_macos: secure event input at quit: {outstanding} holds, {unbalanced} enables \
             not given back, {still_held} more given back for the session"
        );
    }
    debug_assert!(
        outstanding <= 1,
        "{outstanding} windows held secure event input at quit"
    );
    debug_assert!(
        unbalanced == 0,
        "secure event input was enabled more often than it was given back"
    );
}

/// From the first hold on, a panic on the main thread gives secure event input back before
/// the hook that was there runs. A panic on another thread is left to that hook alone.
fn release_on_main_thread_panic() {
    static INSTALLED: Once = Once::new();
    INSTALLED.call_once(|| {
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            if is_main_thread() {
                let _ = SECURE_INPUT.try_with(|input| input.release_all());
            }
            previous(info);
        }));
    });
}

/// How the backend learns that the text input with keyboard focus in a window is a secure
/// text field. Empty until the app sets it, and then asking is an error: the backend must not
/// take every field for an ordinary one without saying so.
pub(crate) struct SecureTextInputSource(RwLock<Option<fn(WindowId) -> bool>>);

/// No source has been set.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct NoSource;

impl SecureTextInputSource {
    pub(crate) const fn new() -> Self {
        Self(RwLock::new(None))
    }

    pub(crate) fn set(&self, source: fn(WindowId) -> bool) {
        if let Ok(mut current) = self.0.write() {
            *current = Some(source);
        }
    }

    pub(crate) fn ask(&self, window: WindowId) -> Result<bool, NoSource> {
        let source = self
            .0
            .read()
            .ok()
            .and_then(|source| *source)
            .ok_or(NoSource)?;
        Ok(source(window))
    }
}

static SOURCE: SecureTextInputSource = SecureTextInputSource::new();

/// Say how this backend learns that the text input with keyboard focus in a window is a secure
/// text field: the app passes the toolkit's `secure_text_input` before it opens a window. An
/// app that installs an input handler without having set a source is at fault: it is said on
/// standard error once, and is a debug assertion.
pub fn set_secure_text_input_source(source: fn(WindowId) -> bool) {
    SOURCE.set(source);
}

/// Whether the text input with keyboard focus in `window` is a secure text field. Asked when
/// an input handler is installed.
pub(crate) fn secure_text_input(window: WindowId) -> bool {
    SOURCE.ask(window).unwrap_or_else(|NoSource| {
        static SAID: Once = Once::new();
        SAID.call_once(|| {
            let _ = writeln!(
                std::io::stderr(),
                "gpui_macos: no secure text input source is set \
                 (set_secure_text_input_source): every text field is treated as an ordinary one"
            );
        });
        debug_assert!(false, "no secure text input source is set");
        false
    })
}

/// Which keyboard input source to select again when a secure text field is left: the one
/// there was `before` the field allowed only Roman sources, if the one selected `now` is still
/// the one the system `forced` then. A source the person chose meanwhile is left alone.
/// `forced_unsettled`: the system had not yet selected a Roman source when `forced` was read,
/// and no key has been typed in the field since, so the one selected `now` is the system's.
pub(crate) fn input_source_to_restore<'a>(
    before: Option<&'a str>,
    forced: Option<&str>,
    forced_unsettled: bool,
    now: Option<&str>,
) -> Option<&'a str> {
    let before = before?;
    let forced = if forced_unsettled { now } else { forced };
    (forced.is_some() && forced == now && now != Some(before)).then_some(before)
}

/// Whether the keyboard input source there was before is asked for now. `due`: the
/// restriction to Roman sources was lifted and the source is still remembered. `secure`: the
/// context is restricted again (the same field has the keyboard once more), so there is
/// nothing to go back to yet. It is asked for at once when the restriction is lifted, in a key
/// window or not, and again each time until it is forgotten ([`forgets_input_source`]): what
/// is asked for is decided anew each time ([`input_source_to_restore`]), so a source that is
/// already selected again, or one the person chose, is left alone.
pub(crate) fn restores_input_source(due: bool, secure: bool) -> bool {
    due && !secure
}

/// Whether the remembered keyboard input source is forgotten once it has been asked for.
/// `settled`: nothing was to be asked for, or the source read back afterwards is the one
/// asked for, so the person has their source and whatever they select from here on is their
/// choice. `switch_pending`: the system has not been seen to select a Roman source for the
/// field yet and the source from before is still selected, so it may still switch, and
/// nothing is settled by that. `key`: the window is key, or is closing. A window that is not
/// key may not be heard by the system: while the source asked for is not selected there, it
/// stays remembered and is asked for again when the window is key.
pub(crate) fn forgets_input_source(key: bool, settled: bool, switch_pending: bool) -> bool {
    key || (settled && !switch_pending)
}

/// Whether the source remembered from before is kept when the context is restricted again
/// while it is still remembered (the window is key again with the same field focused).
/// Only while the source selected `now` is still the one the system `forced`: one the person
/// chose meanwhile, or their own selected again, is the one there is before from here on.
pub(crate) fn keeps_remembered_source(due: bool, forced: Option<&str>, now: Option<&str>) -> bool {
    due && forced.is_some() && forced == now
}

/// Whether the keyboard input source read again is taken as the one the system selected for
/// a secure text field. At a key in the field it is: whatever is selected then, the person
/// typed with. Before any key (the turn of the run loop after the field took focus) only when
/// it is another one than `before`: the system has switched by then, and a source chosen
/// later is the person's. If it has not switched yet, the first key settles it.
pub(crate) fn forced_source_is_settled(
    before: Option<&str>,
    now: Option<&str>,
    at_key: bool,
) -> bool {
    at_key || (now.is_some() && now != before)
}

/// The modifiers GPUI is told of in the event that only has it draw before a key
/// (`window.rs`): the event's own, so that nothing changes for GPUI. Except `function`: the
/// system sets that flag for arrow and function keys too, and the keystroke leaves it out for
/// them, so the keystroke's is the one that says the fn key is down.
pub(crate) fn modifiers_before_key(event: Modifiers, keystroke: Modifiers) -> Modifiers {
    Modifiers {
        function: keystroke.function,
        ..event
    }
}

/// Whether a printable key is offered to an input method before GPUI's own key handling, when
/// an input method is selected and the field asks for it. A secure text field has none.
pub(crate) fn input_method_gets_key_first(secure_field_focused: bool) -> bool {
    !secure_field_focused
}

/// Whether the view's text input context is answered with the text of the range it asks for.
/// A secure text field answers positions only.
pub(crate) fn answers_text(secure_field_focused: bool) -> bool {
    !secure_field_focused
}

/// The process the login session says holds secure event input, if any.
pub(crate) fn secure_input_owner() -> Option<i32> {
    use core_foundation::base::{CFType, TCFType};
    use core_foundation::dictionary::{CFDictionary, CFDictionaryRef};
    use core_foundation::number::CFNumber;
    use core_foundation::string::CFString;

    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn CGSessionCopyCurrentDictionary() -> CFDictionaryRef;
    }

    // SAFETY: no arguments; a non-null result is a dictionary this owns (the create rule).
    let session = unsafe { CGSessionCopyCurrentDictionary() };
    if session.is_null() {
        return None;
    }
    // SAFETY: `session` is a non-null `CFDictionaryRef` owned by this function.
    let session: CFDictionary<CFString, CFType> =
        unsafe { CFDictionary::wrap_under_create_rule(session) };
    let key = CFString::from_static_string("kCGSSessionSecureInputPID");
    session
        .find(&key)
        .and_then(|owner| owner.downcast::<CFNumber>())
        .and_then(|owner| owner.to_i32())
}

#[cfg(test)]
mod tests {
    use super::{
        NoSource, SecureInput, SecureInputHold, SecureTextInputSource, SystemSecureInput,
        answers_text, forced_source_is_settled, forgets_input_source, input_method_gets_key_first,
        input_source_to_restore, is_held, keeps_remembered_source, modifiers_before_key,
        restores_input_source, secure_input_owner, sync, wanted,
    };
    use gpui::{Modifiers, WindowId};
    use std::cell::Cell;

    /// Counts the system calls, and checks on every one that they alternate.
    #[derive(Default)]
    struct Recorded {
        enables: Cell<usize>,
        disables: Cell<usize>,
        /// The next enable does not return.
        enable_fails: Cell<bool>,
    }

    impl Recorded {
        fn is_enabled(&self) -> bool {
            self.enables.get() > self.disables.get()
        }
    }

    impl SystemSecureInput for &Recorded {
        fn enable(&self) {
            if self.enable_fails.replace(false) {
                std::panic::resume_unwind(Box::new("the system call did not return"));
            }
            assert!(!self.is_enabled(), "enabled twice with no disable between");
            self.enables.set(self.enables.get() + 1);
        }

        fn disable(&self) {
            assert!(self.is_enabled(), "disabled with no enable outstanding");
            self.disables.set(self.disables.get() + 1);
        }
    }

    #[test]
    fn a_hold_enables_and_its_drop_disables() {
        let system = Recorded::default();
        let input = SecureInput::new(&system);
        assert!(!system.is_enabled());

        let hold = input.hold();
        assert!(system.is_enabled());
        assert_eq!(input.holds(), 1);

        drop(hold);
        assert!(!system.is_enabled());
        assert_eq!(input.holds(), 0);
        assert!(input.is_balanced());
    }

    #[test]
    fn several_holds_enable_once_and_disable_with_the_last() {
        let system = Recorded::default();
        let input = SecureInput::new(&system);

        let first = input.hold();
        let second = input.hold();
        let third = input.hold();
        assert_eq!((system.enables.get(), system.disables.get()), (1, 0));

        drop(second);
        drop(first);
        assert!(system.is_enabled());
        drop(third);
        assert_eq!((system.enables.get(), system.disables.get()), (1, 1));
        assert!(input.is_balanced());
    }

    #[test]
    fn every_enable_is_given_back_over_many_focus_changes() {
        let system = Recorded::default();
        let input = SecureInput::new(&system);
        let mut windows: [Option<SecureInputHold<'_, &Recorded>>; 3] = [None, None, None];

        // A fixed walk over three windows gaining and losing a focused secure field.
        let mut step = 7usize;
        for _ in 0..500 {
            step = step.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            let window = (step >> 8) % windows.len();
            let wants = (step >> 16) % 2 == 0;
            sync(&mut windows[window], &input, wants);

            let held = windows.iter().filter(|hold| hold.is_some()).count();
            assert_eq!(input.holds(), held);
            assert_eq!(system.is_enabled(), held > 0);
        }

        drop(windows);
        assert!(!system.is_enabled());
        assert_eq!(system.enables.get(), system.disables.get());
        assert!(input.is_balanced());
    }

    #[test]
    fn sync_changes_only_when_what_is_wanted_changes() {
        let system = Recorded::default();
        let input = SecureInput::new(&system);
        let mut hold = None;

        assert!(!sync(&mut hold, &input, false));
        assert!(sync(&mut hold, &input, true));
        // Asked again on every frame and key: nothing more is enabled.
        assert!(!sync(&mut hold, &input, true));
        assert!(!sync(&mut hold, &input, true));
        assert_eq!(system.enables.get(), 1);
        assert!(sync(&mut hold, &input, false));
        assert!(!sync(&mut hold, &input, false));
        assert_eq!((system.enables.get(), system.disables.get()), (1, 1));
    }

    #[test]
    fn a_window_that_goes_while_holding_gives_it_back() {
        struct Window<'a> {
            secure_input: Option<SecureInputHold<'a, &'a Recorded>>,
        }
        let system = Recorded::default();
        let input = SecureInput::new(&system);
        let mut window = Window { secure_input: None };
        sync(&mut window.secure_input, &input, true);
        assert!(system.is_enabled());

        drop(window);
        assert!(!system.is_enabled());
        assert!(input.is_balanced());
    }

    #[test]
    fn an_unwinding_panic_gives_it_back() {
        let system = Recorded::default();
        let input = SecureInput::new(&system);

        let unwound = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _hold = input.hold();
            assert!(system.is_enabled());
            std::panic::resume_unwind(Box::new("a panic while a secure field has focus"));
        }));

        assert!(unwound.is_err());
        assert!(!system.is_enabled());
        assert!(input.is_balanced());
    }

    #[test]
    fn release_all_gives_everything_back_once() {
        let system = Recorded::default();
        let input = SecureInput::new(&system);
        let first = input.hold();
        let second = input.hold();

        assert_eq!(input.release_all(), 2);
        assert!(!system.is_enabled());
        assert_eq!(input.holds(), 0);

        // Nothing is left to give back: not by a second call, not by the holds going.
        assert_eq!(input.release_all(), 0);
        drop(first);
        drop(second);
        assert_eq!((system.enables.get(), system.disables.get()), (1, 1));
        assert!(input.is_balanced());
    }

    #[test]
    fn a_window_whose_hold_was_given_back_for_it_takes_a_new_one() {
        // A panic on the main thread gave everything back; the window lived on, its secure
        // field still focused.
        let system = Recorded::default();
        let input = SecureInput::new(&system);
        let mut window = None;
        sync(&mut window, &input, true);
        input.release_all();
        assert!(!system.is_enabled());
        assert!(!is_held(&window));

        // The next time it is asked, it holds again, and the system is enabled again.
        assert!(sync(&mut window, &input, true));
        assert!(is_held(&window));
        assert!(system.is_enabled());
        assert_eq!(input.holds(), 1);

        // And a hold from before does not give back the new one when it goes.
        let stale = {
            let hold = input.hold();
            input.release_all();
            hold
        };
        sync(&mut window, &input, true);
        drop(stale);
        assert!(system.is_enabled());

        sync(&mut window, &input, false);
        assert!(!system.is_enabled());
        assert!(input.is_balanced());
    }

    #[test]
    fn an_enable_that_does_not_return_is_not_counted() {
        let system = Recorded::default();
        let input = SecureInput::new(&system);
        system.enable_fails.set(true);

        let failed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _hold = input.hold();
        }));

        assert!(failed.is_err());
        assert_eq!(input.holds(), 0);
        assert!(input.is_balanced());
        // Nothing is owed, and the next hold enables as the first.
        assert_eq!(input.release_all(), 0);
        let hold = input.hold();
        assert!(system.is_enabled());
        drop(hold);
        assert!(input.is_balanced());
    }

    #[test]
    fn settle_gives_back_an_enable_that_was_never_given_back() {
        let system = Recorded::default();
        let input = SecureInput::new(&system);
        assert_eq!(input.settle(), 0);

        // The fault it is there for: an enable on the books with nothing holding it.
        system.enables.set(1);
        input.enabled.set(1);
        assert_eq!(input.settle(), 1);
        assert!(!system.is_enabled());
        assert!(input.is_balanced());

        // While something holds it, there is nothing to settle.
        let hold = input.hold();
        assert_eq!(input.settle(), 0);
        drop(hold);
    }

    #[test]
    fn a_window_wants_it_only_as_the_key_window_of_the_active_app() {
        assert!(wanted(true, true, true));
        // No secure field focused, the window not key, the app not active.
        assert!(!wanted(false, true, true));
        assert!(!wanted(true, false, true));
        assert!(!wanted(true, true, false));
        assert!(!wanted(false, false, false));
    }

    #[test]
    fn asking_with_no_source_set_is_an_error_not_an_ordinary_field() {
        let source = SecureTextInputSource::new();
        assert_eq!(source.ask(WindowId::from(1)), Err(NoSource));

        source.set(|window| window == WindowId::from(1));
        assert_eq!(source.ask(WindowId::from(1)), Ok(true));
        assert_eq!(source.ask(WindowId::from(2)), Ok(false));
    }

    #[test]
    fn the_input_source_is_asked_for_at_once_and_remembered_until_a_key_window() {
        // The restriction was lifted: asked for, in a key window or not.
        assert!(restores_input_source(true, false));
        // Restricted again with the same field focused: nothing to go back to yet.
        assert!(!restores_input_source(true, true));
        // Nothing was restricted.
        assert!(!restores_input_source(false, false));
        // Forgotten where the system hears it (a key window, or one that closes), and at
        // once when the source asked for is selected or nothing was to be asked for: a
        // source the person then picks elsewhere, the forced one too, is theirs.
        assert!(forgets_input_source(true, false, false));
        assert!(forgets_input_source(true, true, false));
        assert!(forgets_input_source(false, true, false));
        assert!(!forgets_input_source(false, false, false));
        // The system had not switched to a Roman source yet when the field was left, and the
        // source from before is still selected: nothing was to be asked for, but the system
        // may still switch, so it stays remembered until the window is key.
        assert!(!forgets_input_source(false, true, true));
        assert!(forgets_input_source(true, true, true));

        // The window resigned key (asked for, remembered) and is key again, away from the
        // field. Heard the first time: Japanese is selected, nothing more is asked.
        assert_eq!(
            input_source_to_restore(Some("Japanese"), Some("ABC"), false, Some("Japanese")),
            None
        );
        // Not heard: still the forced one, so it is asked for again.
        assert_eq!(
            input_source_to_restore(Some("Japanese"), Some("ABC"), false, Some("ABC")),
            Some("Japanese")
        );
    }

    #[test]
    fn a_source_chosen_while_away_is_the_one_there_is_before() {
        // Key again with the same field focused, the source still remembered.
        // Still the forced one: the remembered one is kept.
        assert!(keeps_remembered_source(true, Some("ABC"), Some("ABC")));
        // The person chose another meanwhile, or their own is selected again: that one counts.
        assert!(!keeps_remembered_source(true, Some("ABC"), Some("Dvorak")));
        assert!(!keeps_remembered_source(
            true,
            Some("ABC"),
            Some("Japanese")
        ));
        // Nothing remembered, or nothing known of what was forced.
        assert!(!keeps_remembered_source(false, Some("ABC"), Some("ABC")));
        assert!(!keeps_remembered_source(true, None, None));
    }

    #[test]
    fn the_input_source_comes_back_unless_the_person_chose_another() {
        // Japanese before; the system switched to ABC; still ABC on leaving.
        assert_eq!(
            input_source_to_restore(Some("jp"), Some("abc"), false, Some("abc")),
            Some("jp")
        );
        // The person picked another layout while in the field: it stays.
        assert_eq!(
            input_source_to_restore(Some("jp"), Some("abc"), false, Some("dvorak")),
            None
        );
        // A Roman source before: nothing was switched, so nothing is switched back.
        assert_eq!(
            input_source_to_restore(Some("abc"), Some("abc"), false, Some("abc")),
            None
        );
        assert_eq!(
            input_source_to_restore(Some("abc"), Some("abc"), false, Some("dvorak")),
            None
        );
        // Nothing known.
        assert_eq!(
            input_source_to_restore(None, Some("abc"), false, Some("abc")),
            None
        );
        assert_eq!(
            input_source_to_restore(Some("jp"), None, false, Some("abc")),
            None
        );
    }

    #[test]
    fn the_input_source_comes_back_after_a_visit_without_a_key() {
        // Japanese before, and still Japanese when it was read right after the field took
        // focus: the system switched a moment later, and nothing was typed. On leaving, the
        // one selected is the system's choice, so Japanese is selected again.
        assert_eq!(
            input_source_to_restore(Some("jp"), Some("jp"), true, Some("abc")),
            Some("jp")
        );
        // The system never switched: there is nothing to select again.
        assert_eq!(
            input_source_to_restore(Some("jp"), Some("jp"), true, Some("jp")),
            None
        );
    }

    #[test]
    fn a_source_chosen_before_the_first_key_is_the_persons() {
        // Japanese before. A turn of the run loop later the system has switched to ABC: that
        // is the forced one. The person then picks Dvorak and leaves without typing.
        assert!(forced_source_is_settled(Some("jp"), Some("abc"), false));
        assert_eq!(
            input_source_to_restore(Some("jp"), Some("abc"), false, Some("dvorak")),
            None
        );
        // The system has not switched by then: it stays open, for the first key or the leave.
        assert!(!forced_source_is_settled(Some("jp"), Some("jp"), false));
        assert!(!forced_source_is_settled(Some("jp"), None, false));
        // A key settles it, whatever is selected.
        assert!(forced_source_is_settled(Some("jp"), Some("jp"), true));
        assert!(forced_source_is_settled(Some("jp"), Some("abc"), true));
    }

    #[test]
    fn an_arrow_key_does_not_tell_gpui_that_fn_is_down() {
        // The system's flags for an arrow key with Shift: Shift and the function flag. The
        // keystroke has no `function` for an arrow.
        let event = Modifiers {
            shift: true,
            function: true,
            ..Modifiers::default()
        };
        let arrow = Modifiers {
            shift: true,
            ..Modifiers::default()
        };
        assert_eq!(modifiers_before_key(event, arrow), arrow);
        // With the fn key really down (fn+a), the keystroke says so.
        let fn_down = Modifiers {
            function: true,
            ..Modifiers::default()
        };
        assert_eq!(modifiers_before_key(fn_down, fn_down), fn_down);
        // The rest is the event's: a keystroke leaves Shift out where the character says it.
        let shifted = Modifiers {
            shift: true,
            ..Modifiers::default()
        };
        assert_eq!(modifiers_before_key(shifted, Modifiers::default()), shifted);
    }

    #[test]
    fn a_secure_field_has_no_input_method_and_answers_no_text() {
        assert!(!input_method_gets_key_first(true));
        assert!(input_method_gets_key_first(false));
        assert!(!answers_text(true));
        assert!(answers_text(false));
    }

    /// The real system calls, on the main thread, so run it alone and unthreaded:
    /// `<the gpui_macos test binary> the_system_reports --ignored --test-threads=1`. It turns
    /// secure event input on for the whole login session for a moment.
    #[test]
    #[ignore = "enables the login session's secure event input for a moment"]
    fn the_system_reports_this_process_only_while_it_holds() {
        let this_process = Some(std::process::id() as i32);
        let input = SecureInput::new(super::Carbon);
        assert_ne!(secure_input_owner(), this_process);
        {
            let _hold = input.hold();
            assert_eq!(secure_input_owner(), this_process);
        }
        assert_ne!(secure_input_owner(), this_process);
        assert!(input.is_balanced());
    }
}
