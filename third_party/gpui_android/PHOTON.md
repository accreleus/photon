# Photon's vendored gpui-android

`pierreaubert/gpui-toolkit`, `crates/gpui-android`, at **eb292cf** (`eb292cf5b114b190cd0bd053203d8fa9b44e75c6`,
the `rev` `shells/photon/android/Cargo.toml` pins), used through
`[patch."https://github.com/pierreaubert/gpui-toolkit"]` in `shells/photon/Cargo.toml` (ADR-0008).
`src/`, `android/` (the Java host) and the toolkit's `LICENSE` (ISC) are copied; this file is
Photon's delta.

eb292cf does not compile against the `gpui` Photon pins (the fork at 233ef4e). The base stays there
anyway, because `gpui-ios` and `gpui-ui-kit` are vendored at the same `rev`; item 2 is the repair,
written against the pinned `gpui`, not taken from a later toolkit commit.

## Origin and licences

Part of this crate derives from `itsbalamurali/gpui-mobile`.

- **Commit:** `1d3ec2a1d14a63b74d1f4269340441d4eeada27a` (2026-04-15), the best match by file content.
- **Licence taken:** Apache-2.0. gpui-mobile's manifest offers
  `GPL-3.0-or-later OR AGPL-3.0-or-later OR Apache-2.0`; Photon uses these files under Apache-2.0.
- **Notices:** No NOTICE file or copyright line applies to the files used here. gpui-mobile's
  manifest names the author, Balamurali Pandranki.
- **Files that derive from it**, all changed since (in the toolkit, then as "Delta" lists):
  `src/{lib,momentum,platform_view}.rs` and
  `src/android/{dispatcher,display,jni,keyboard,mod,platform,platform_view,window}.rs`. So does
  `KeyboardType` in `src/text_input.rs`, which stood in `src/lib.rs`; the rest of that file is Photon's.
- **In the files:** Photon put one comment line at the top of each file that derives from it. Those lines
  are not part of the patch for upstream.
- **Files that do not:** the Java host under `android/`,
  `src/{accessibility,event_stages,font_weight,insets,key_layout,lifecycle,packages,raw_input,reader_cursor}.rs`
  and `src/android/{foreign_parent,video_surface}.rs`.

The licence files here:

| File | What it is | SHA-256 |
|---|---|---|
| `LICENSE` | ISC, the toolkit's file | `acacb8c452576ce69f408c9c00785b90133acb3b9859db7e605d89fb066bb2d9` |
| `LICENSE-APACHE` | The Apache License 2.0, from `https://www.apache.org/licenses/LICENSE-2.0.txt` | `cfc7749b96f63bd31c3c42b5c471bf756814053e847c10f3eb003417bc523d30` |
| `LICENSE-APACHE-gpui-mobile` | `LICENSE-APACHE` of gpui-mobile, verbatim, from `https://raw.githubusercontent.com/itsbalamurali/gpui-mobile/1d3ec2a1d14a63b74d1f4269340441d4eeada27a/LICENSE-APACHE` | `ab07d6742de2a566c3d54ab9a2944161ab2c1cbe7f3f8b684cb7e8b0302e2b2d` |

`scripts/release/mobile_backend_licences.py` puts these texts into the APK and checks that they are there.

## Delta

1. **Manifest.** The workspace-inherited package fields and dependencies are written out with the
   toolkit workspace's versions and features. The sibling `gpui-foreign-parent` names the toolkit's
   git URL at the same `rev`, and the fork's crates (`gpui`, `gpui_wgpu`) the fork's URL with no
   `rev`, so all of them resolve to the locked crates and there is one `gpui`. The changelog and the
   workspace's lint table are not copied.
2. **Builds against the pinned `gpui`** (`src/android/{platform,window,display}.rs`). `on_quit`'s
   callback answers whether GPUI could shut down: one that could not (quit asked for inside an app
   update) stays pending, and the event loop asks again; it also runs outside the callback
   registry's borrow. `restart` takes arguments. `on_displays_changed`, `on_system_sleep`,
   `on_system_wake`, `prevent_idle_sleep` (refused), `visibility` (always visible),
   `on_visibility_change`, `on_display_changed` and `refresh_interval` (unknown) exist.
   `completed_frame` is gone. `RequestFrameOptions::signal_source` is `LocalSchedule`. The atlas key
   is taken by value. `MainThreadCallback::lock` returns `parking_lot`'s guard, which it always was.
3. **Queued tasks run without the platform's lock** (`AndroidPlatform::flush_main_thread_tasks`). It
   held the state mutex, which is not reentrant, while it ran every queued task, so a task that
   asked the platform for its window, clipboard or displays hung the app for good. Test:
   `a_flushed_task_may_ask_the_platform`.
4. **Text survives the background** (`AndroidWindow::{init_window, term_window}`). Every new surface
   got a new renderer with an empty sprite atlas, but GPUI's window keeps the atlas it was opened
   with and went on rasterising glyphs into that one: after the first return from the background no
   text was drawn. `term_window` now parks the renderer with its surface released, and
   `init_window` gives it the new surface with `WgpuRenderer::recover`, which keeps the atlas; the
   next frame renders every view again (`render_all`). A recovery that fails leaves the renderer
   parked and is tried again from the frame pump, after 100 ms and then ever more rarely up to 5 s
   (`event_stages::recovery_backoff`, tested); nothing is drawn meanwhile, and no other renderer
   takes its place.
5. **No busy polling before a timer** (`event_stages::frame_poll_timeout_with_interval`). The looper
   takes whole milliseconds and the glue truncates, so the last fraction before a delayed task was
   polled as zero, hundreds of times over. It is rounded up. Test:
   `poll_blocks_without_frame_or_delayed_work`.
6. **Accessibility bounds** (`GpuiActivity.java`). A node's screen bounds were offset by the input
   view's own position, which is below the status bar, while GPUI draws from the window's corner:
   every control was reported a status bar's height too low. The root view's position is used.
7. **Text field types** (`src/text_input.rs`, new; `src/accessibility.rs`, `src/android/jni.rs`,
   `GpuiActivity.java`). `KeyboardType::Password` is new. What the input method and accessibility are
   told of each kind of text field is decided in one place, tested on any host, and the Java host
   passes it on as it is: password field input type and accessibility on Android are the platform's
   own, and every text field role is an editable text field to accessibility.
8. **The appearance at launch** (`apply_init_window`). The window started light whatever the system
   said, until the next configuration change.
9. **No platform views, no lookup** (`src/android/jni.rs`). Every pause and resume looked for
   `GpuiPlatformView`, a class the crate does not ship, and logged a Java exception. It is asked for
   only when a platform view is registered. `event_loop_poll_timeout` is compiled for tests only.
10. **URLs are logged as scheme and host** (`event_stages::url_for_log`, tested): a deep link, a
   dropped one (`src/packages.rs`) and `open_url` were logged whole, path and query included.
11. **Loads on Android 9** (`request_high_frame_rate`). It imported `android_get_device_api_level`,
   which the system's C library has from Android 10, so the library could not be loaded on 9
   (API 28). Whether the frame-rate calls are found is the version check.
12. **Symbol fonts** (`src/android/platform.rs`). The system's two Noto Symbols files are loaded with
   its text faces, which have neither ♡ nor ♥.
13. **The unit tests build and pass** (test code in `src/android/{display,keyboard,platform,window}.rs`;
   `src/android/dispatcher.rs`). They did not compile at eb292cf. Dropping a headless dispatcher
   passed a null looper to `ALooper_removeFd`, which crashed every headless platform test. Ten tests
   that cannot pass are ignored, each with its reason: the clipboard and credential tests of
   `android::platform` need an activity, and five of `android::display` expect a size that
   `AndroidDisplay::headless` ignores.
14. **The text input bridge** (`src/text_input.rs`: `TextInput`, `frame`, `field_edits`, tested on
   any host; `jni.rs`, `window.rs`, `lib.rs`, `GpuiActivity.java`). The input method's view of the
   field is kept in Rust: the Java `InputConnection` holds a number and passes every call and query
   on, and the shadow buffer and `InputShadowBufferPolicy.java` are gone.
   - *Positions.* The view follows the input method's own edits (`newCursorPosition`, `setSelection`,
     `setComposingRegion`, and `replaceText`, by which Android 14 and later replace a word with a
     picked suggestion and which did nothing before), in checked UTF-16. Composing and committed text
     take the place of the composing text. Deleting around a selection leaves the selection.
   - *What stands in the field* (#436). The view starts as the field's text and selection, which
     `EditorInfo` has as well: `initialSelStart` and `initialSelEnd`, and from Android 11 (API 30) the
     initial surrounding text; before that the input method gets the text when it asks its connection.
     `open` runs on Android's UI thread and cannot read the field, so GPUI's thread keeps the text of its
     last reading. A field that has just got focus is not known before it is drawn: a connection opened
     by then starts empty, and if there is text, another follows after the frame. The text goes when the
     focus does. View and field are compared when nothing waits, so a field that takes less than was
     typed gets another connection too. A **password's** text is never asked of its field for this: the
     connection says nothing of it, not its length either, and answers with stand-ins for what was typed
     through it. What a password is, the drawn field says itself, by the toolkit's rule
     (`third_party/gpui_ui_kit/src/input/secure.rs`): the app passes `gpui_ui_kit::secure_text_input` to the
     new `set_secure_text_input_source` before it opens a window, and the window asks it when GPUI installs
     an input handler. The keyboard that was asked for counts as well, so either is enough
     (`TextInput::is_secret`, `wants_text`): a field that says it is a password is given to the input method
     as one, though another keyboard was asked for. Without a source no field's text is asked for, and the
     log says so once; a debug build stops.
   - *Queries.* Each takes one native call and answers from one moment: the text around the cursor
     with its ranges. A new connection takes two for its `EditorInfo`: the one that opens it has the
     field's type and options, and a second the text with its selection, from one moment. An ended
     connection is answered null.
   - *Order.* Every key sent through the connection is queued with the edits. The queue is delivered
     after a frame is drawn, to the field in that frame, and up to the first key that is pressed. An
     event of the native queue (`AndroidWindow::deliver_text`: a key, a touch, a mouse, a controller)
     or an accessibility action has such a frame drawn first when anything waits, ahead of a host's
     raw-input consumer (item 23) too, so Enter, a tap and a click find the text typed before them.
     Before such an event one more frame shows what the text did. When no frame can be drawn, as
     while the app is not shown, an event may go before the text.
   - *Fields.* Edits are queued with the number of their connection and delivered to the field, by
     GPUI's `focus_id`, that the connection was opened for, or not at all. An ended connection is
     refused. A tap in the same field and a pause lose nothing. Call `show_keyboard_with_type` with
     every change of field.
   - *Other changes.* When the selection is not as the input method's edits left it, it is given
     another connection; until that is open, a composition goes on where it is, anything else goes to
     the cursor, and nothing goes by position. When the text is not, the connection ends at once,
     with what is queued: what is typed until the next one is open is refused.
     A key of the device's own that types, deletes, pastes or undoes is no such change: the input
     method goes on, and has another connection with the next frame, or after the word it has begun by
     then. One that has typed nothing into its connection keeps it, and is told where the cursor is now
     (`gpuiTellTextCursor`, `InputMethodManager.updateSelection`), upon which it asks for the text, as with
     Android's own fields. It is told of no place while an edit of its own waits or a word is under way,
     which another connection ends; nor when the text is another and the cursor where it was, which
     Android does not pass on: then it has another connection as well. What is composed for a region whose
     place is not known goes nowhere.
   - *No field.* The activity's view was a text editor at all times, so Android gave it the focus when the
     window opened, or at the first hardware key, and showed the keyboard over a page with no field; the
     key could be lost. It is one, and can have the focus, only while a text field has GPUI's, and the
     input method is told when none has.
15. **Key events are not logged** (`src/android/jni.rs`).
16. **Strings to and from Java** (`jni.rs`). Those a native method returns are made in the caller's
   local frame. `with_env` pushes a frame of its own and frees what was made in it before the native method
   returns, which `nativeAccessibilitySnapshot` did not allow for. Those it is given are read through
   the caller's environment, and `get_string` gives an empty string on an error, not jni's own text.
17. **Keys and the key bindings** (`text_input::Key`, tested on any host; `src/android/keyboard.rs`,
   `window.rs`). `prefer_character_input` was set for every key that has a character, Enter, Tab and
   Backspace with their control characters included, so with a text field focused their bindings never
   ran: Enter did not submit a form. It is set for a printable character only, without Ctrl, Alt or
   Meta, and `key_char` follows the same rule, as on Linux and macOS. AltGr types its character and is
   not reported as Alt. The space key is named `space`, as elsewhere, where buttons look for it. A key
   without a name here is called after its character; it was dropped. An input method that commits a
   lone line break for its Enter key, as AOSP's does in a field with no action, sends Enter.
   Back is Escape to GPUI, and `text_input::escape_press` tells a host which of the two it is, and
   whether it is held, while that one key is dispatched. A Back that an input method sends through its
   connection is the system's as well.
18. **The deep link that starts the app is delivered** (`src/android/jni.rs`, `src/packages.rs`,
   feature `deeplink`). It comes from the activity's `onCreate`, before the native thread has stored
   the `AndroidApp` or the app has registered a handler, and was dropped. The bridge uses the
   caller's own JNI environment, and the first link waits for a handler. Test:
   `the_first_url_waits_for_a_handler_and_is_delivered_once`.
19. **A deep link is delivered once** (`GpuiActivity.java`). An activity restored by the system or
   reopened from Recents gets its old intent again; its link is not opened a second time.
20. **`jni_crate`** (`src/android/jni.rs`): the `jni` crate is re-exported, for a host's own calls
   through `with_env`.

### Input (A2)

21. **Motion events go by their source** (`src/raw_input.rs`, `motion_route`, a module of `src/lib.rs`;
   `src/android/jni.rs`, `process_input_events`, `dispatch_motion_beside_touch`). Every motion event
   was a touch: a controller's stick, centred at 0,0, tapped the window's corner. Only fingers and
   styluses are touches now. A mouse has its own path: its cursor, three buttons and wheel reach
   GPUI as mouse events (`AndroidMouseEvent` in `src/android/mod.rs`;
   `AndroidWindow::{handle_mouse, on_mouse}` in `src/android/window.rs`), where a click used to be a tap
   and the wheel and hover were dropped. A gesture of a mouse's source that began with no button
   down (a touchpad's two-finger scroll, `adb shell input mouse tap`) stays a touch (`Mouse::touches`).
22. **Keys are handled only when somebody took them** (`key_route`, `is_system_key`,
   `gpui_takes_key`). Every key
   was reported handled, so the volume keys did nothing. The system's keys go back to Android at
   once; so does any key GPUI has no name or character for. Back is still Escape,
   but one that is held down is one Back: its repeats are taken and do nothing. A key an on-screen
   keyboard sends through its connection (`nativeSendKey`) goes by the same rule; the system's go
   into the window's key dispatch, as from hardware.
   A private-use character is none (`text_input::typed_character`): Android's generic key map gives
   U+EF01 for the SYM key and for the right Alt with Space, and it was typed.
23. **Raw input for a host** (`raw_input::{set_consumer, offer, RawInput}`): controllers' axes, every
   key, a mouse's steps and the input devices themselves are offered to the host before GPUI, and
   what it takes goes no further. A key carries its scan code, and a cancelled controller motion is
   told apart from a move, since it repeats the last position. With no consumer, a controller's keys and sticks are unhandled and
   Android makes arrow keys of them, as it does for any app that ignores them.
24. **What the native queue does not say** (`GpuiActivity.java`: `followInputDevices`,
   `describeInputDevice`, `gpuiSetPointerCapture`, `onPointerCaptureChanged`;
   `jni::set_pointer_capture`): the input devices with their descriptors and ranges, through an
   `InputManager.InputDeviceListener`, and the pointer capture, asked for from Rust and answered.
25. **A cancelled lift is a cancel** (`event_stages::lifted_or_cancelled`): from Android 13 one
   finger of several can be withdrawn (a palm) with `FLAG_CANCELED` on its lift, which tapped what
   it rested on.

### Video surface (A5)

For video composed behind GPUI's window (`shells/photon/android/README.md`, "The video surface"). Run on the
Android 15 emulator, not on a device.

26. **The window format has alpha, and keeps it** (`GpuiActivity.{onCreate, onAttachedToWindow,
   onWindowAttributesChanged}`). `NativeActivity` asks for RGB_565, and the system then composes the
   window as opaque. `TRANSLUCENT` is asked for before the window has a surface, for every host:
   changing it later would make the surface again. `ViewRootImpl` undoes that when it attaches a window
   whose surface is taken (`setFormat(UNKNOWN)`, the window's default, opaque here), which shows at the
   next push of the window's attributes: any window flag, or a resume on Android 9 and 10. Every such
   change goes through `onWindowAttributesChanged`, which puts the alpha back first. An opaque GPUI
   window looks as before, since its frames start from opaque black; the system blends one more layer.
27. **`WindowBackgroundAppearance` is honoured** (`src/android/window.rs`). `set_background_appearance`
   did nothing and `background_appearance` always said opaque. Anything but `Opaque` now starts each
   frame from transparent; there is no blur. A renderer recovered on a new surface is told again, since
   the setting does not reach a parked one. A host may change it with any frame.
   Only the clear colour changes then: Android's Vulkan offers one alpha mode, `Inherit`, which
   `gpui_wgpu` picks for both, and its GLES backend reports only `Opaque`, so nothing is configured
   again. `gpui_wgpu` needs no change: in `Inherit` its blending leaves premultiplied colour in the
   buffer, which is what the system expects. As on every platform, GPUI draws text in a transparent
   window without subpixel antialiasing.
28. **An empty scene is drawn in a transparent window** (`event_stages::skips_scene`, tested;
   `AndroidWindow::draw`). Skipping it would leave the last UI on the video.
29. **Video views** (`GpuiVideoLayer.java`, `GpuiActivity.gpuiVideo{Place,Hide,Remove}`,
   `src/android/video_surface.rs`, a module of `src/android/mod.rs`). The host places a `SurfaceView` behind the window in the window
   surface's pixels, from any thread, and is told on the UI thread when its surface comes, changes and
   goes. The layer keeps the view's transparent-region request from the window, which would otherwise be
   left out, GPUI's UI with it, over the whole video.

### Life cycle (A6)

Its rules are tested on a host, and it has run on the Android 15 emulator: leaving and coming back, the
display off and on, the notification shade, rotation, the keyboard over a return, and the end of the
process. Which steps, and which have not, is in `shells/photon/android/tests/walk-lifecycle.md`. Nothing has
run on Android 9.

30. **The activity's events are acted on in their order** (`src/lifecycle.rs`: `ActivityQueue`,
   `Activity`, tested on any host; `src/android/jni.rs`: `apply_activity_event`). Each kind had a flag,
   and the event loop looked at the flags in a fixed order, so a resume undid a pause that came after
   it. The loop also asked for the next event with flags still set, by the poll of the last frame, and
   could sleep on them. Destroying the activity quit the app from inside the poll, ahead of a stop not
   acted on; it now waits its turn, and what the stop queued on the main thread runs first. The loop ends
   there, without another turn on the windows that went. Between its stages the loop reads all the events
   there are (`lifecycle::drain`, tested on any host), where it read one.
31. **On screen and active are two things** (`lifecycle::{Activity, AppChange}`, `should_pump_frame`).
   A lost focus or a pause was the background, and no frame was drawn behind a dialog, the notification
   shade or beside another app. Frames now stop with the activity's stop and start with its start. The
   window is active while the activity is resumed and has the focus. `AndroidWindow::{init_window,
   term_window}` used to change that too, without the callback, so that GPUI was not told the next
   change; the surface no longer has a say in it. (A foreign-parent host always had
   `android_foreign_set_active` for it.)
32. **A host is told** (`jni::observe_app`): shown, activated, deactivated, hidden, low memory, each
   once and in that nesting.
33. **A scroll ends with the focus** (`AndroidWindow::discard_scroll`). A fling's time went on in the
   background, and the first frame after a return jumped by it.
34. **The app starts once, on the first surface it can use** (`lifecycle::Startup`, tested on any host).
   One flag said both that the surface was set up and that the start-up callbacks had run. A first
   surface lost before they ran, by Home or a lock during the launch, was followed by one that set the
   flag, so they never ran and the window stayed blank. They are two facts now, and the loop does not
   run at the frame rate while there is no surface to draw on.
35. **When the software keyboard went** (`GpuiActivity.showsKeyboard`; `lifecycle::SoftwareKeyboard`,
   tested on any host; `jni::keyboard_gone`). Its user can close it without the app being told, and a host
   that asks for it again after a return has to know. The window's insets say it, by type from Android 11
   and by what they are over the bars' before that. A view has one insets listener, so
   `drawEdgeToEdge`'s reports it beside the insets (item 38). With a field focused the
   window's soft input state is `SOFT_INPUT_STATE_HIDDEN` (`appAsksForKeyboard`): under `NativeActivity`'s
   unspecified one Android itself shows the keyboard when the window comes forward, closed by its user or
   not (`SHOW_AUTO_EDITOR_FORWARD_NAV`), so the host has to ask for one that is to come back.
36. **The process ends without exit handlers** (`jni::end_process`). A host has to end it once the
   activity is gone, and `std::process::exit` runs the C library's handlers and static destructors while
   binder and driver threads still run: one crash at address 0 in a binder thread was seen 16 ms after it.

### First look

Their rules are tested on a host, and all of them have run on the Android 15 emulator, in Photon as a whole.
No real device has run them.

37. **The heavier weights of a variable Roboto** (`src/font_weight.rs`, new, tested on any host;
   `src/android/platform.rs`, `src/lib.rs`). From Android 12 Roboto is one variable file, with no
   static medium, semibold or bold beside it. `cosmic-text` shapes any weight, but `gpui_wgpu` chooses
   among faces by their weight class and rasterises a face at its default instance, so every weight was
   drawn regular. Static faces at 500, 600 and 700 are now made from the file at start-up and added to the
   family. The advances are `HVAR`'s, or `gvar`'s in a font without one. The file is not trusted: anything
   in it that cannot be followed means no such face, and regular text. Checked against `skrifa` on Android
   15's own file: every point and advance of its 3,362 glyphs within one unit, and 450 KB for each weight.
   The three are made at the same time, before the first frame, since `gpui_wgpu` looks a family's faces up
   once: 7 to 15 ms on a Mac, and some 80 ms in a build without optimisation. Kerning stays the regular
   weight's, and hinting is left out. The right place is `gpui_wgpu`, which would do it for every
   platform; drop this then.
38. **Edge to edge, with the real insets** (`src/insets.rs`, new, tested on any host; `src/lib.rs`;
   `android/src/main/java/dev/gpui/mobile/GpuiActivity.java`: `drawEdgeToEdge`,
   `reportInsets`; `src/android/jni.rs`: `nativeWindowInsets`, `update_safe_area`;
   `src/android/window.rs`: `set_safe_area`). The window is laid out under the system's bars and beside a
   cutout on every Android, not only where Android 15 insists, and the safe area is what `WindowInsets` say
   of the bars, the cutout, the home gesture's strip and the keyboard. The content rectangle is still used
   for a host whose activity reports none. A host needs no `windowOptOutEdgeToEdgeEnforcement`.
39. **The system's bars** (`src/android/jni.rs`: `set_system_bars`;
   `android/src/main/java/dev/gpui/mobile/GpuiActivity.java`: `gpuiSetSystemBars`): dark or light
   icons, and hidden, with the swipes that begin at the window's edges kept for the app. On the UI thread,
   unlike `set_system_chrome`, which calls views from GPUI's and is best not used beside it. The activity
   keeps what was asked for, and asks again when it resumes and when its window gets the focus back:
   another window may have changed the bars.
40. **Another "Display size"** (`src/android/window.rs`: `set_scale_factor`; `src/android/jni.rs`:
   `apply_init_window`, `apply_config_changed`; `src/event_stages.rs`: `Scale`, tested on any host). The
   scale was read when the window opened and never again, and touches and the mouse kept a copy of their
   own. There is one now, which everything that converts reads as it does so.
41. **The launch screen stays until the first frame**
   (`android/src/main/java/dev/gpui/mobile/GpuiActivity.java`: `surfaceRedrawNeededAsync`,
   `gpuiFirstFrame`; `src/android/window.rs`: `take_first_frame`; `src/android/jni.rs`:
   `tell_first_frame`). `NativeActivity` says that the window is drawn as soon as it is asked, and the
   system then took the launch screen away from an empty surface. For a new surface the answer now waits
   for GPUI's first frame, 2 s at most, and not at all once the activity has stopped. Surfaces are numbered
   (`src/lifecycle.rs`: `FirstFrame`, tested on any host), so a frame on one that has gone does not answer
   for the next.
42. **The person's settings**
   (`android/src/main/java/dev/gpui/mobile/GpuiActivity.java`: `reportSystemSettings`;
   `src/android/jni.rs`: `system_settings`, `observe_system_settings`): the font scale, the animators'
   duration scale and "High contrast text", at start-up and with every change. The last has no public name
   before API 36; its key in `Settings.Secure` is read, and off is assumed if the system refuses. One that
   the system does not let be followed is read again with the others.
43. **Where the text cursor is** (`src/android/window.rs`: `update_ime_position`; `src/android/jni.rs`:
   `set_cursor`; `android/src/main/java/dev/gpui/mobile/GpuiActivity.java`: `gpuiSetCursor`;
   `src/event_stages.rs`: `Scale::cursor`). The positions had no matrix, which
   `CursorAnchorInfo.Builder.build` refuses, and were given for the decor view, not the one with the input
   connection. They were logical pixels, too. They are the window's own now, with the matrix that takes
   them to the screen. GPUI calls `update_ime_position` after `Window::invalidate_character_coordinates`,
   which the kit's focused text field calls when the caret's place changes
   (`third_party/gpui_ui_kit/PHOTON.md`, item 16). So the place gets to the input method now, as far as the
   code says; no input method that shows a window of its own there has been tried yet (#449).
44. **Deletions after an outside change** (`src/text_input.rs`: `Reach::unseen`, `Kept`). One that was queued
   before a change by something else was noticed, such as an arrow of a hardware keyboard, kept the width
   it had in the old view of the text, and could take a character too many or too few. It goes back to what
   was asked for, so many code points or units, and is measured in the field.
45. **The composing range is the bridge's own** (`src/text_input.rs`: `field_edits`). A field marks whole
   characters as a person sees them, so composing an accent after a committed letter replaced the letter
   too. The bridge goes by the range it
   has composed itself.
46. **A held key types and moves on, and acts once** (`src/text_input.rs`: `Key::passes`;
   `src/android/{jni,window,mod,keyboard,foreign_parent}.rs`). `is_held` was always false. It is set as on
   macOS and Linux, which hand every repeat on; but the widgets do not look at it, so Enter or Space held on
   a button pressed it again and again, and a shortcut ran again. Here a repeat goes on only for a character in
   a text field, Backspace, Delete, Tab, the arrows, Home, End and the page keys. A character goes on only
   if its press typed too (`TextInput::lets_through`): Space held on a button that opens a field does not
   fill the field, nor does a key still held when the activity is back, or only the window's focus
   (`TextInput::keys_left`), which Android goes on repeating. A host's raw-input consumer still gets every
   event.
47. **The layout of the key's own keyboard** (`src/key_layout.rs`, new, tested on any host; `src/lib.rs`;
   `src/android/jni.rs`: `layout_character`). Characters came from Android's virtual keyboard, so every
   keyboard typed as an American one. They come from the `KeyCharacterMap` of the event's device, asked for
   once for each key and set of modifiers, and again after the device was added, changed or removed. Keys
   sent through the input connection say theirs themselves
   (`android/src/main/java/dev/gpui/mobile/GpuiActivity.java`: `sendKeyEvent`).
48. **Dead keys** (`src/text_input.rs`: `TextInput::press`, `dead_accent`; `src/android/jni.rs`:
   `join_accent`). They did nothing. The accent joins the next character; Space or the same key again
   types it alone, as the ASCII sign where there is one; before a key it does not join it is typed first. It
   belongs to the field and to its keyboard, and goes when the field changes, another keyboard types, the
   input method edits or the window loses the focus. Nothing shows while it waits. An acute or a diaeresis typed alone stays `´` or `¨`, as
   in Android's own fields, and does not become `'` or `"`.
49. **Key names and the keypad** (`src/text_input.rs`: `Key::{layout_name, on_the_keypad}`;
   `src/android/keyboard.rs`). A letter or sign is named by what the layout has on the key, for the key
   bindings; by its key code where that is no ASCII character, and so are the digits. Without Num Lock the
   keypad typed its digits; it now does what is written below them, and its 5 nothing.
50. **A screen reader's cursor and the keys that press** (`src/reader_cursor.rs`, new, tested on any host;
   `src/accessibility.rs`; `src/android/jni.rs`; `GpuiActivity.java`: `performAction`, `callReaderToFocus`).
   TalkBack's cursor takes the focus along to a button. When the cursor had gone on to something that takes no
   focus, or Tab had moved the focus, Return pressed a button that the person did not hear. With the cursor
   anywhere but on the focused button, the first Return or Space now brings it there, and the next one
   presses. The focus itself stays, for text fields and for a dialog's keys. Android's word that the cursor
   has left an element is also heard for an element that is gone, and no longer wipes out where the cursor
   has come to.

Not changed, and known: a captured touchpad moves the pointer with one finger and does nothing with
two; a mouse's click is always a single click to GPUI; the system's emoji font
(COLR v1 from Android 13) is not drawn, since `swash` reads COLR v0 and bitmaps only, and the bitmap font
that Android 15's `fonts.xml` still names (`NotoColorEmojiLegacy.ttf`) is not in its system image;
the input method is not told of the cursor (`updateSelection`) after its own edits, as Android's own fields
do, but only after a key of the device's own;
an input method that asks to be kept up to date with the extracted text (`GET_EXTRACTED_TEXT_MONITOR`) is not.

## Checking it

`scripts/build/photon-build.sh android` compiles it. `scripts/check/check-photon-android.sh`, which CI runs
too, runs the tests of the files that stand alone, on the machine it is on: `event_stages`, `font_weight`,
`insets`, `key_layout`, `lifecycle`, `raw_input`, `reader_cursor` and `text_input`. For one of them:

```sh
f=text_input; rustc --edition 2024 --test third_party/gpui_android/src/$f.rs -o /tmp/t && /tmp/t
```

With `GPUI_TEXT_KNOWN=1` the field tells its text in all of `text_input`'s tests, as every field but a password
does on Android; the script runs them both ways.

The other tests need crates that Cargo has for Android only: the script compiles them, and
`docs/testing/android-test-plan.md` has the commands that run them on an emulator, ten of them ignored
(item 13).

## Upstream

Items 2 to 50 are meant for `pierreaubert/gpui-toolkit`, through the owner; nothing has been filed or
pushed there. The patch is the diff of this directory against `crates/gpui-android` at eb292cf,
minus the manifest (item 1).

## Dropping it

When the toolkit carries the delta, delete the `[patch]` entry and this directory, move the `rev`
to that commit (with the other vendored toolkit crates), and run the gates. Until then, moving the
`rev` means re-vendoring this crate from the new commit and re-applying the delta.
