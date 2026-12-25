# Photon's vendored gpui_macos

`pierreaubert/sotf-3rdparties`, `gpui/crates/gpui_macos`, at **233ef4e** (the commit
`shells/photon/Cargo.lock` pins for `gpui`), used through `[patch]` in `shells/photon/Cargo.toml`.
`PATCHES.md` and `VENDORED.md` are the fork's own records against zed; this file is Photon's
delta against the fork.

## Delta

1. **Manifest.** The workspace-inherited package fields and dependencies are written out. The
   `gpui` crates (`gpui`, `gpui_apple`, `gpui_util`, `collections`, `scheduler`) name the fork's
   git URL with no `rev`, the same spec as `shells/photon`, so they resolve to the locked commit
   and unify with the kit's `gpui`. `examples/` is not copied. In `Cargo.toml` the fork's two
   dev-dependencies are left out: Cargo does not test a package outside the workspace that has
   any, and they only turned on `test-support` for `gpui` and `gpui_apple`, which this crate's
   own `test-support` feature does.

2. **`src/platform.rs`, `send_event` (OF2-M).** The `sendEvent:` override (added in 233ef4e,
   "route macOS volume keys through GPUI bindings") read `[[NSApp keyWindow] firstResponder]` for
   every `NSEventTypeSystemDefined` event with no nil check. With no key window (the window
   minimised; also the app inactive), `msg_send!` turned the nil receiver into a reference. In a
   build with debug assertions that is the `panic_null_pointer_dereference` check, a
   non-unwinding panic that aborts the app. Without them it is likely undefined behaviour (a
   null reference), unverified: no release build was tested. The fix,
   `key_responder`, returns `None` for a nil window or responder, and the event then takes
   `NSApplication`'s own route.
3. **`src/window.rs`, the display link parks at rest (PF-1).** The window's `CVDisplayLink` ran
   at the display's refresh for as long as the window was visible, drawing or not: at rest on
   Home the app woke about 75 times a second and spent 0.7 % of a core doing nothing. GPUI
   already supports frame sources that stop for idle windows (the invalidator's platform waker,
   `PlatformWindow::frame_waker`, and `schedule_frame`), and the macOS backend did not implement
   them. Now `step` counts display-link steps that drew nothing (`draw` counts frames); after
   `IDLE_STEPS_BEFORE_PARK` (30: half a second at 60 Hz) it stops the link (`parked`), and
   `frame_waker` / `schedule_frame` restart a parked one when the window becomes dirty or wants
   another frame (animations, next-frame callbacks, a throttled frame). The waker takes the
   window state with `try_lock` and defers to the main queue when it is held, so it never
   deadlocks, and `schedule_frame` does the same (a retry it dropped while the state was held
   would wait on a parked link); nothing else changed in when or how frames are drawn.

4. **`src/window.rs`, `GPUIView` forwards `accessibilityFocusedUIElement` (password managers).**
   AccessKit's adapter subclasses the window's `contentView` (`SubclassingAdapter::for_window` in
   `a11y_init`), but GPUI draws in a `GPUIView` that is a *subview* of the content view and is the
   window's first responder, so AppKit asks the `GPUIView` for `accessibilityFocusedUIElement`.
   The plain `NSView` answer made AppKit report the **window** as the app's focused element,
   whatever field had GPUI focus, and assistive apps that start from the focused element
   (VoiceOver's focus tracking, 1Password and other password managers, Accessibility Inspector)
   never found the focused text field. Measured on macOS 27: before, the app's
   `AXFocusedUIElement` was the `AXWindow` with the sign-in Email field focused; after, it is that
   `AXTextField`. `GPUIView` now implements `accessibilityFocusedUIElement` by asking its
   superview (the AccessKit-subclassed content view), falling back to `NSView`'s answer.
   Subclassing the `GPUIView` itself instead was tried and rejected in review: AccessKit requires
   its dynamic subclass before the view is first focused or KVO-observed, and `MacWindow::new`
   makes the `GPUIView` first responder before `a11y_init` runs.

5. **`src/window.rs`, `src/composition.rs` (new): a composition ends when the focus moves to
   another text field (2026-12-26).** AppKit composes in the view's one input context,
   whichever text input has focus; a composition now stays with the text input it began in.
   The window remembers the focus id of the installed input handler
   (`set_input_handler`, and `text_input_state_changed` when none is left). When it changes
   while the input context holds marked text, or when the text input holds no marked text any
   more while it keeps focus, the context is told `discardMarkedText` a turn of the run loop
   later (not inside the draw, with no window lock held, never after the window closed, and
   only while the window is key: otherwise when it is key again, `Composition::tells_now`), and
   `insertText:`/`setMarkedText:` are not taken until it has been told. A change of focus
   that leaves no composition behind tells the context nothing. When it is told, the text
   input's own mark is cleared with it, so the next plain key is taken. What was composed stays
   in its field; a key outside a composition is always taken. The rule is plain `std` in
   `composition.rs`, with a table test (the crate is no member of the shell's workspace, so
   cargo does not test it from there: `rustc --edition 2024 --test
   third_party/gpui_macos/src/composition.rs -o /tmp/composition_tests &&
   /tmp/composition_tests`). The context is told by the function that tells it everything
   else about the focused text input (`apply_secure_input_context`, item 6).
6. **Secure text fields follow the system's secure text rules (`src/secure_input.rs`, new;
   `src/window.rs`, `src/platform.rs`, and `src/gpui_macos.rs` for the export; 2026-12-25).** New
   `set_secure_text_input_source(fn(WindowId) -> bool)`: the app says how the backend learns
   that the text input with keyboard focus is a secure text field. Photon passes
   `gpui_ui_kit::secure_text_input`; the rule is written down in the kit's `src/input/secure.rs`.
   An app that installs an input handler with no source set is at fault: one line on standard
   error, and a debug assertion. While the focused text input is a secure text field and the
   window is the key window of the active app:
   - the window holds the system's secure event input, as an `NSSecureTextField` does for
     itself. A counted guard (`SecureInput`, `SecureInputHold`) is the only caller of the two
     system calls, on the main thread (neither type is `Send` in itself, and the calls assert
     it in debug builds; a window's state, which carries its hold, is `Send` by its own
     declaration, so there it is the window's code that keeps to the main thread).
     The hold is given back when focus leaves the field (`set_input_handler`, the new
     `text_input_state_changed`), when the window resigns key, closes or is freed, when the app
     resigns active (new `applicationDidBecomeActive:` and `applicationDidResignActive:` on the
     delegate) and at quit (`applicationWillTerminate:`; a count that does not balance there is
     put right and said on standard error, in release builds too). A panic on the main thread
     gives everything back first; a window that lives on takes a new hold the next time it is
     asked. A panic on another thread changes nothing. A process that is killed, or crashes
     outside Rust, runs none of this; the system then releases secure event input itself
     (`CarbonEventsCore.h`);
   - the view's text input context follows the same rules as an `NSSecureTextField`'s,
     `allowedInputSourceLocales` among them (Roman keyboard input sources), and two rules in
     `secure_input.rs` say what it is offered and answered (`input_method_gets_key_first`,
     `answers_text`). What a keyboard layout itself marks is composed by the field (the kit's
     `input/platform_edit.rs`). A dead key pressed without Option is typed as a plain
     character and does not reach the text input yet; one pressed with Option before the next
     frame may still be split from its letter (#380). The keyboard input source there was before is selected again
     when the field is left (also after a visit in which no key was typed), at once when the
     window closes or the app quits, unless the person chose another one meanwhile
     (`input_source_to_restore`). It is asked for at once when the field is left or the window
     stops being key. It is forgotten when it is read back as selected, and otherwise when it
     was asked for in a key window (`restores_input_source`, `forgets_input_source`): whether
     a window that is not key would be heard was not tried on a real keyboard. Back in the same field with the source
     still remembered, a source the person chose meanwhile is the one there is before
     (`keeps_remembered_source`). Which source the system selected for the field is read a
     turn of the run loop after it took focus and, if it had not switched by then, at the
     first key (`forced_source_is_settled`).

   For every field: when what the context allows changes (a secure text field takes the
   keyboard or gives it up), the context discards its marked text, in a key window, as for
   a composition left behind (item 5); and before a key goes
   to the system's text input, the context is told whatever it has still to be told
   (`input_context_is_out_of_date`), so that what the key composes is composed under the
   rules of the field it is typed in, and GPUI draws if it is dirty (an event that changes nothing: a
   `ModifiersChanged` with the key event's own modifiers, for which `events.rs`'s
   `read_modifiers` is now `pub(crate)`; `function` alone is the keystroke's, which leaves
   it out for arrow and function keys: `modifiers_before_key`), so the key reaches the field
   that has focus now.

   Tests: `secure_input::tests` (the guard's counting, with the two system calls behind a
   trait; the source; the input source to select again and when it is read; the modifiers
   before a key; the two rules for the text input context). One more test, ignored by default,
   makes the real calls. `scripts/check/check-photon-secure-fields.sh` runs them. Meant for
   upstream; nothing has been filed.

## Dropping it

When the fork carries the fix: delete the `[patch]` entry and this directory, move the lock to
that commit (`cargo update -p sotf-gpui-toolkit-gpui`), and run the gates. Until then, moving
`gpui` to another commit means re-vendoring this crate from that commit and re-applying the
delta: the vendored source does not follow the lock.

## Upstream reports (not filed)

### Delta 4: AccessKit on the content view, focus on the `GPUIView`

> **gpui_macos: the focused element reported to accessibility is always the window**
>
> `MacWindow::a11y_init` creates the AccessKit adapter with `SubclassingAdapter::for_window`,
> which subclasses `window.contentView`. The `GPUIView` is a subview of the content view and the
> window's first responder, so `-[NSWindow accessibilityFocusedUIElement]` asks the `GPUIView`,
> which AccessKit did not subclass, and the app's `AXFocusedUIElement` falls back to the window.
> Repro: focus any text field, then read `AXFocusedUIElement` of the app (Accessibility Inspector
> or `AXUIElementCopyAttributeValue`): `AXWindow`. Fix: implement
> `accessibilityFocusedUIElement` on `GPUIView` by forwarding to its superview (patch in this
> directory, `view_focused_ui_element`). Subclassing the `GPUIView` with AccessKit instead is
> unsafe there: it is first responder before `a11y_init` runs.

### Delta 3: the idle display link

> **gpui_macos: the window's display link runs at the refresh rate while nothing draws**
>
> `MacWindowState::start_display_link` subscribes the window to its display's `CVDisplayLink`
> whenever it is visible, and only occlusion stops it, so an idle window wakes the process once
> per refresh (plus the main queue's dispatch) forever. GPUI's window already tells demand-driven
> platforms when to resume (`PlatformWindow::frame_waker`, `schedule_frame`, used by the test and
> web platforms). Implementing both on macOS and stopping the link after N steps that drew
> nothing (patch in this directory, `park_display_link` / `unpark`) took an idle window from
> about 75 wakeups a second to about 12, and its CPU from 0.7 % of a core to under 0.1 %.

### Delta 2: `sendEvent:`

> **gpui_macos: `sendEvent:` override dereferences a nil key window on system-defined events**
>
> `send_event` in `crates/gpui_macos/src/platform.rs` (since 233ef4e) handles
> `NSEventTypeSystemDefined` by sending `firstResponder` to `[NSApp keyWindow]` and
> `respondsToSelector:` to the result. Both can be nil: with every window minimised, or the app
> active with no key window, `keyWindow` is nil. objc 0.2's `msg_send!` derefs its receiver, so
> with debug assertions on the app aborts with "null pointer dereference occurred"
> (platform.rs:87, non-unwinding, inside `-[NSApplication _handleEvent:]`). Without them it is
> likely undefined behaviour (a null reference); what a release build does was not tested. Repro: minimise the window (⌘M), then any system-defined event (a mouse click's aux-button
> report, a media key), or post one with `+[NSEvent otherEventWithType:NSEventTypeSystemDefined
> … subtype:7 data1:0 data2:-1]` and `-[NSApp postEvent:atStart:]`. Fix: return early to
> `[super sendEvent:]` when the key window or its first responder is nil (patch in this
> directory, `key_responder`).
