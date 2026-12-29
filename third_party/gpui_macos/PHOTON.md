# Photon's vendored gpui_macos

`pierreaubert/sotf-3rdparties`, `gpui/crates/gpui_macos`, at **233ef4e** (the commit
`shells/photon/Cargo.lock` pins for `gpui`), used through `[patch]` in `shells/photon/Cargo.toml`.
`PATCHES.md` and `VENDORED.md` are the fork's own records against zed; this file is Photon's
delta against the fork.

## Delta

1. **Manifest.** The workspace-inherited package fields and dependencies are written out. The
   `gpui` crates (`gpui`, `gpui_apple`, `gpui_util`, `collections`, `scheduler`) name the fork's
   git URL with no `rev`, the same spec as `shells/photon`, so they resolve to the locked commit
   and unify with the kit's `gpui`. `examples/` is not copied.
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
   only while the window is key: otherwise when it is key again), and
   `insertText:`/`setMarkedText:` are not taken until it has been told. What was composed stays
   in its field; a key outside a composition is always taken. The rule is plain `std` in
   `composition.rs`, with a table test (the crate is no member of the shell's workspace, so
   cargo does not test it from there: `rustc --edition 2024 --test
   third_party/gpui_macos/src/composition.rs -o /tmp/composition_tests &&
   /tmp/composition_tests`). PR #285 carries a fuller form of this; this
   item goes when that one lands.
6. **`src/window.rs`, `src/composition.rs`, `src/events.rs`: a key that types goes to the
   system first (2026-12-29).** While the focused input handler takes text
   (`query_prefers_ime_for_printable_keys`), a key that types a character is given to the
   view's input context before the app's own handlers. The fork did so only with an input
   source like Japanese (`is_ime_input_source_active`). With any other keyboard the kit's
   `Input` typed the letter in its own key handler, so the system never saw it: a letter that
   was held repeated, and the accent menu never came. The character comes back through
   `insertText:`.
   - It is typed in the field that has the focus now, not in the one the last frame was drawn
     for (Tab and a letter at once): before such a key an event that changes nothing has GPUI
     draw if it is dirty. What was composed in the field that was left is discarded before the
     key too (`discard_marked_text_now`), so the key's own text is taken.
   - The input context is told `discardMarkedText` at every change of focus, also with no
     marked text (item 5 did it only with some). It closes the accent menu of the field that
     was left; the letter picked there would come to the next field.
   - With Option held only an input source like Japanese goes first: the field has shortcuts
     on Option and a letter. Keys with Control, Command or Function, and keys that type
     nothing (Return, Escape, the arrows, Delete), are as before; so is every key while no text
     field has the focus. A key without a binding does not reach the elements around the field,
     as before.
   - GPUI does not count such a key as keyboard use (`last_input_modality`): after a click with
     the mouse, what is drawn for the keyboard only waits for Tab or an arrow.

   Tests: `shells/photon/tests/text_keys.rs` (a real window, never shown) and the table in
   `composition.rs`. The accent menu itself was tried by hand with real key events, across Tab
   and a click too: it needs a window in front.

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
