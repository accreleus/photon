# Photon's vendored gpui-ios

`pierreaubert/gpui-toolkit`, `crates/gpui-ios`, at **eb292cf** (`eb292cf5b114b190cd0bd053203d8fa9b44e75c6`,
the `rev` `shells/photon/apple-mobile/Cargo.toml` pins), used through
`[patch."https://github.com/pierreaubert/gpui-toolkit"]` in `shells/photon/Cargo.toml`. `src/` and
the toolkit's `LICENSE` (ISC) are copied as they were; this file is Photon's delta.

## Origin and licences

Part of this crate derives from `itsbalamurali/gpui-mobile`, and part of that from Zed. One file derives
from Zed directly.

- **Commit:** a range, by file content: `2fde001c0e831c4880fd029f738e1286ad5a82b8` (2026-03-12) to
  `d5227c1eccb6c3f5cc07326b3b6577228c5b394b` (2026-04-05). The best match is
  `f75068f0e036c82fb10436549537d8daea83ef06` (2026-03-31). `LICENSE-APACHE` is the same file in all
  three, and in the commit `third_party/gpui_android/PHOTON.md` names.
- **Licence taken:** Apache-2.0. gpui-mobile's manifest offers
  `GPL-3.0-or-later OR AGPL-3.0-or-later OR Apache-2.0`; Photon uses these files under Apache-2.0.
- **Notices:** No NOTICE file or copyright line applies to the files used here, other than Zed's below.
  gpui-mobile's manifest names the author, Balamurali Pandranki.
- **Files that derive from it**, all changed since (in the toolkit, then as "Delta" lists):
  `src/{lib,momentum,platform_view}.rs`;
  `src/ios/{dispatcher,display,document_picker,events,mod,platform,text_input,text_system,window}.rs`;
  `src/ios/ffi/{app_callback_cell,consts,gpui_mod,ios_app_state,misc,set,take,window_list_wrapper}.rs`;
  `src/ios/text_system/{font,ios_text_system,ios_text_system_state,misc,string_index_converter,types}.rs`;
  `src/ios/window/{consts,fallback_atlas,foreign_parent,handle,ios_window,register,renderer,touch,types}.rs`;
  `src/platform_view/{platform_view_factory,platform_view_id,platform_view_registry,swift_platform_view,types}.rs`.
- **Compared and not counted**, because they share only UIKit calls, trait signatures or field names:
  `src/haptics.rs`, `src/ios/text_system/tests.rs`, `src/ios/window/{ios_raw_handles,misc}.rs` and
  `src/platform_view/{native_platform_view_host,swift_platform_view_factory}.rs`. In `window/misc.rs`
  that is the `UIEdgeInsets` struct and the `safeAreaInsets` call. The other 21 files that were under
  `src/` then have nothing recognisable from it.
- **Added by Photon since**, compared with the derived files here and not counted either:
  `src/ios/window/text_input_view.rs`, which has the table of UIKit's keyboard types that was in
  `ios_window.rs` and overrides four of UIKit's text methods that `register.rs` did, with bodies of its
  own; and `src/accessibility/text_change.rs`, `src/text_field.rs`, `src/text_field/tests.rs` and
  `src/ios/window/text_input_view/tests.rs`, which have nothing recognisable from them.
- **The Zed layer.** gpui-mobile's `src/ios/` follows Zed pull request 43655 ("gpui: Add iOS platform
  support", head `2a988a97e5e911fe6cf11e68dd6ff6c0c8f5fc3c`), whose text system is adapted from Zed's
  macOS one. That code is in the files above under `src/ios/`. `src/ios/keychain.rs` derives from
  `write_credentials`, `read_credentials` and `delete_credentials` in Zed's
  `crates/gpui/src/platform/mac/platform.rs` (compared at the same commit), and is changed since. All of it is
  in Zed's `crates/gpui`, whose manifest at that commit says `license = "Apache-2.0"`. Copyright
  2022 - 2025 Zed Industries, Inc.
- **In the files:** Photon put one comment line at the top of each file that derives from gpui-mobile or
  Zed. Those lines are not part of the patch for upstream.

The licence files here:

| File | What it is | SHA-256 |
|---|---|---|
| `LICENSE` | ISC, the toolkit's file | `acacb8c452576ce69f408c9c00785b90133acb3b9859db7e605d89fb066bb2d9` |
| `LICENSE-APACHE` | The Apache License 2.0, from `https://www.apache.org/licenses/LICENSE-2.0.txt` | `cfc7749b96f63bd31c3c42b5c471bf756814053e847c10f3eb003417bc523d30` |
| `LICENSE-APACHE-gpui-mobile` | `LICENSE-APACHE` of gpui-mobile, verbatim, from `https://raw.githubusercontent.com/itsbalamurali/gpui-mobile/1d3ec2a1d14a63b74d1f4269340441d4eeada27a/LICENSE-APACHE` | `ab07d6742de2a566c3d54ab9a2944161ab2c1cbe7f3f8b684cb7e8b0302e2b2d` |
| `LICENSE-APACHE-zed` | `LICENSE-APACHE` of Zed, verbatim, from `https://raw.githubusercontent.com/zed-industries/zed/2a988a97e5e911fe6cf11e68dd6ff6c0c8f5fc3c/LICENSE-APACHE` | `752daf2fb234ca4a1fa372c073fe127f44b7b90fd2529ae44273a64f9d53da7a` |

`scripts/release/mobile_backend_licences.py` puts these texts into the iOS and tvOS apps and checks that
they are there.

## Delta

1. **Manifest.** The workspace-inherited package fields and dependencies are written out with the
   toolkit workspace's versions and features. The sibling `gpui-foreign-parent` names the
   toolkit's git URL at the same `rev`, and the fork's crates (`gpui`, `gpui_wgpu`, `wgpu`,
   `font-kit`, `objc`) the fork's URL with no `rev`, so all of them resolve to the locked crates
   and there is one `gpui`. `tests/`, `benches/`, the docs and the workspace's lint table are not
   copied (a path dependency outside Photon's workspace is not linted by Photon's clippy).

2. **Touch input renders only from the display-link tick (scroll judder on 120 Hz iPhones).**
   `IosWindow::request_forced_frame` (`src/ios/window/ios_window.rs`) ran the frame callback
   synchronously: every touch move rendered and presented a frame from inside the UIKit touch
   handler, off the vsync boundary, and left `forced_frame_pending` set, so the next display-link
   tick (`request_frame_for_window`, `src/ios/ffi/misc.rs`) force-rendered and presented again.
   That is two presents per vsync while a finger moves, one of them mistimed. It now only sets
   `forced_frame_pending`; the tick is the one place a frame is drawn, so there is at most one
   present per vsync, and input is drawn on the very next tick (no extra frame of buffering).
   The same applies to every other caller (pinch, tap, tvOS remote keys, trackpad scroll, the
   momentum pump, which runs inside the tick and so also presented twice per tick).
3. **Touch-scroll moves are coalesced to vsync.** A one-finger scroll's moves (`touch.rs`,
   `UITouchPhase::Moved` in `TouchState::Scrolling`) are no longer dispatched as they arrive.
   Each is added to a new `momentum::ScrollCoalescer` on the window (`touch_scroll`), and
   `IosWindow::flush_touch_scroll` dispatches their sum as one `MouseMove` + `ScrollWheel`
   (Moved) at the newest finger position. The tick calls it before the momentum pump and the
   render; `handle_touch_inner` calls it before any non-move touch event, and the pinch path
   before a pinch starts, so events keep UIKit's order (the Ended delta is still only the
   remainder since the last move). The first step past the scroll slop (Started) is still
   dispatched at once. Unit test: `momentum::tests::scroll_coalescer_*`.
4. **A pending touch-scroll delta is dropped on resign-active and background.** The app can be
   backgrounded mid-scroll without `touchesCancelled`; the delta left in `touch_scroll` was then
   applied on the first tick after the return, and the page jumped a few points.
   `IosWindow::discard_touch_scroll` (`touch.rs`) drops it unapplied; `gpui_ios_will_resign_active`
   and `gpui_ios_did_enter_background` call it for every window, and the new
   `gpui_ios_discard_touch_scroll` does it alone for a host that reports the life cycle its own
   way. Photon's host calls neither hook: `photon_mobile_set_active(false)` (`sceneWillResignActive`,
   which every way into the background passes through) calls `gpui_ios_discard_touch_scroll`.
5. **Each text field has its own native text input, and a secure field keeps no native text.**
   One hidden `UITextView` receives the keyboard's text for every field. New: the app names the
   focused field with `set_focused_text_field(window, …)` (`src/text_field.rs`) on every render: its
   id, its incarnation (a form replaced by another has other fields, same ids or not), its
   accessible name, and its `TextFieldTraits` (keyboard, prose). It is kept per window. Whether
   it is a secure one is the kit's to say and nobody else's: the app passes
   `gpui_ui_kit::secure_text_input` to the new `set_secure_text_input_source` before it opens a
   window, and the session asks it before every edit and after every frame. The rule is written down
   in the kit's `src/input/secure.rs`; this item is this backend's part of it. An app that installs
   an input handler with no source set is at fault: an error on the log once, and a debug assertion.

   `TextSession` (one per window, no UIKit in it) holds the rules:
   - **Generations.** A window's focus has a generation, which moves with the named field, with the
     focus of GPUI's input handler, with whether the field takes text and is secure, and for a secure
     field with its form (below). An edit is bound to one and reaches that field or none.
   - **Before an edit**, and after every frame, the view is set up for the field focused then:
     emptied, given its traits and name, and set to store or not store. For an edit GPUI draws first
     if it is dirty (`IosWindow::make_current`: an event that changes nothing, on the path that draws
     first). What the view does while it is set up is no edit. An edit made while GPUI is drawing or
     handling an event is dropped.
   - **What is typed** (an insertion, a Backspace, a new composition) goes to the field focused now.
     What continues text the view was holding (a replaced range, a whole value) is dropped if focus
     has moved, and so are such edits until something is typed or the next display-link frame has
     the view set up for the new field. For a composition see below. A key event that had to wait is
     dropped if focus has moved.
   - **Forms.** The app says on every render how many forms with a secure field have ended
     (`set_text_form`). Until a display-link frame has shown the form there is now, nothing that is
     typed reaches a secure field, by the keyboard or by a key: the draw that an edit makes itself is
     no such frame. So text is taken from the form it was typed for, as the app's own rule has it
     (Photon's `AppModel::form_ends`), whichever of the two hears of it first. A key that waited
     behind the one that sent the form is dropped. An ordinary field goes on through a form's end.
   - **A field that takes no text** (none focused, or a disabled or read-only one) gets none and the
     view keeps none; a disabled field keeps its keyboard until it takes text again.
   - A field starts with an empty native text and undo history, and the view holds only its text.
   - Between a draw and the frame that follows, the view may hold another field's text: its queries
     and actions then answer as for a secure field.
   - The view is emptied, and stores nothing and takes no edit until the next frame, when its window
     goes and when the app enters the background (`gpui_ios_did_enter_background`, or the new
     `gpui_ios_suspend_text_input` for a host that reports the life cycle its own way, as Photon's
     does).
   - **A composition in a secure field.** The session holds the text last marked, and GPUI's field and
     the view are given none of it. The text that commits it is taken in its place, and `unmarkText`
     inserts what is held. `deleteBackward` takes the composition back and nothing else. A paste, a
     replacement or any hardware key ends it and goes through; what the keyboard still sends of it is
     dropped if focus has moved (see the next point). What is held is wiped as it ends.
   - **A field that is left in the middle of a composition**, of either kind: the rest of it is
     waited for, whatever has the focus now, no field included. This lasts for 6 frames and 100 ms,
     whichever is longer (`LEFT_COMPOSITION_FRAMES` for a slow device, `LEFT_COMPOSITION_TIME` for a
     display of 120 Hz), from the moment the view was set up for that. **Only time and frames end
     the wait; no edit does.** It starts again whenever the focused field changes (focus moves on,
     or the same field starts or stops taking text, or becomes secure or ordinary), and with the
     first frame after the app was in the background. While it runs, a secure field takes nothing
     that the keyboard inserts or marks, no `unmarkText`, no replacement and no value the system
     fills in: the session cannot tell a letter from the text that commits the composition. An
     ordinary field does the same if the composition was begun in a secure one. If it was begun in
     an ordinary one, an ordinary field takes no edit until a frame has shown it, and everything
     after that, while the wait goes on for a secure field that may follow. A hardware key that
     types goes through. So do a Backspace and a paste into a secure field once a frame has shown
     the field (an ordinary field's paste is the view's own, and may come as text it inserts). The
     wait is a margin, not a measured time: on the iPhone and iPad simulators UIKit sent nothing
     more of a Kana or Pinyin composition once the view was set up for the next field, which empties
     it (ten rounds for each device and keyboard). A device was not measured, nor was every
     keyboard. It has a cost, which in a password only a missing dot shows: a letter typed on the
     on-screen keyboard within the wait is lost. The wait is meant to be shorter than the way of a
     finger from the field to a key. The same wait begins where a hardware key, a paste or a
     replacement has ended a composition in its own secure field: what the keyboard still sends is
     taken there, and dropped once focus has moved. A new composition begun there takes the place of
     that wait: the keyboard has one at a time.
   - Whether an ordinary field is still in the middle of a composition after a Backspace, a replacement or
     a new value is asked of the view (`markedTextRange`), for this wait only: what gives a composition up
     still reaches GPUI's field while that has marked text.
   - **Return and Tab as text.** `insertText:` of a line break or a tab and nothing else is taken
     for that key: the on-screen keyboard's come so (who called it is not known). It goes to GPUI as
     the key a hardware keyboard sends, in every field, and neither the view nor a global text input
     callback gets it as text (`TextKey`). In the middle of a composition it ends that and does no
     more: the text stays. It is dropped while the field waits for the rest of a composition: one
     that was left, or one that has ended in the same secure field. An ordinary field that a frame
     has shown no longer waits for one begun in an ordinary field, and takes the key. It is also
     dropped until a display-link frame has shown the field that has focus and the form it is in, an
     ordinary field's too: it can send a form, and is for the one the person sees. A line break
     among other characters is text. One case costs a Return and sends nothing: a hardware key has
     ended the composition in an ordinary GPUI field and the view still has it, so the next Return
     on the screen only ends it there too.
   - A panic inside GPUI ends the app (`or_abort` in `ios_window.rs`), one in the app's own view or model
     code during a frame or an event too. The app's orderly end (a session's stop, storage) does not run
     then. The log line says only that it happened.

   `src/ios/window/text_input_view.rs` overrides what can write to the view. For a secure field, and
   with no field focused, `super` is never called:

   | Method | For a secure field |
   | --- | --- |
   | `insertText:`, `insertText:alternatives:style:` | inserted in the GPUI field; a line break or a tab alone is the Return or the Tab key (see above) |
   | `deleteBackward` | Backspace in the GPUI field |
   | `setMarkedText:selectedRange:`, `setAttributedMarkedText:selectedRange:` | held by the session alone, see below; an empty or null one gives it up |
   | `unmarkText` | the held text is inserted in the GPUI field |
   | `replaceRange:withText:`, `replaceRange:withAttributedText:`, `insertAttributedText:` | inserted in the GPUI field |
   | `setText:`, `setAttributedText:` | replaces the GPUI field's whole value, empty included |
   | `insertDictationResult:` | the phrases, inserted in the GPUI field |
   | `insertDictationResultPlaceholder`, `frameForDictationResultPlaceholder:`, `removeDictationResultPlaceholder:willInsertResult:`, `insertTextPlaceholderWithSize:`, `removeTextPlaceholder:` | a stand-in object with an empty frame; nothing is written |
   | `insertAdaptiveImageGlyph:replacementRange:`, `insertInputSuggestion:` | nothing |
   | `paste:` | the clipboard's text, without line breaks, inserted in the GPUI field it was asked for in, by the rules for typed text; offered to a secure field while the clipboard has text, never to a shortcut (`UIKeyCommand`) |
   | `pasteAndMatchStyle:`, `cut:`, `delete:`, `pasteItemProviders:` | nothing, and not offered (`canPerformAction:withSender:`, `canPasteItemProviders:`); the shortcuts, Paste's too, reach GPUI as keys |
   | anything else that changes the text | taken out on `UITextViewTextDidChangeNotification`, inserted in the GPUI field |

   Its queries (`text`, `attributedText`, `textInRange:`, `attributedTextInRange:`,
   `accessibilityValue`) answer empty, and the rest (positions, the tokenizer) see an empty
   document. `hasText` is always true, since GPUI holds the field's text.

   For an ordinary field `super` runs, so the keyboard has its context; `setText:` and
   `replaceRange:withText:` are the view's own affair there, and GPUI is not told.

   What the calls mean in the GPUI field is the kit's rule (its `PHOTON.md`, item 10). An insertion
   and a composition name no range: they take the place of the marked text, or of the selection. The
   selection inside marked text is counted from that text's start, as UIKit counts it. The one range
   given is the whole value's. An edit that is no platform call ends the field's composition, a
   Backspace key too, so `deleteBackward` inside marked text marks what is left of it again
   (`backspace_in_marked`); a secure field answers `text_for_range` with `None`, so there it is a key.

   Traits: secure entry; no correction, spell checking or smart punctuation unless the field is
   prose; in any field no inline predictions, which the keyboard gives as marked text, no completion
   of sums and no Writing Tools (each where the system has the setting). The content type is left
   unspecified. The view's accessible name is the field's, followed by "secure text field" for a
   secure one: UIKit has no public trait for it. In GPUI's own tree
   (`src/accessibility.rs`, `src/accessibility/accesskit_bridge.rs`; an embedded window's is not given to
   UIKit) a password field has its own role, spoken the same way, and a mask for a value; an element with no value has an empty one.

   Logging: no line of this crate is written because a key was typed or a field was edited,
   `GPUI_IOS_INPUT_DIAG`'s included.

   So that the crate's unit tests compile here, `widget.rs`'s two no longer need `tempfile` (a
   dependency's dev-dependencies are not resolved) and `fallback_atlas.rs`'s passes its key by value,
   as the pinned `gpui` takes it.

   The fields of an app that never calls `set_focused_text_field` are told apart by GPUI's focus, and
   its host sets the keyboard, all but secure entry.

   Tests, from `shells/photon`: the rules on any Mac (`src/text_field/tests.rs`, and over real GPUI fields
   in `apple-mobile/tests/text_fields.rs`), and the view on a booted simulator
   (`src/ios/window/text_input_view/tests.rs`):

   ```sh
   cargo test --locked -p gpui-ios --lib
   cargo test --locked -p photon-apple-mobile --test text_fields
   CARGO_TARGET_AARCH64_APPLE_IOS_SIM_RUNNER="xcrun simctl spawn <udid>" cargo +stable test --locked \
     -p gpui-ios --target aarch64-apple-ios-sim --lib
   ```

6. **A label, hint or value that goes away is taken off the element (2026-12-27).** When a node
   changed, `IosWindow::refresh_accessibility` (`src/ios/window/accessibility.rs`) wrote a text only
   if there was a new one, so the element kept the old one: the value of a field that had been
   emptied, for example. It now writes `nil` (`TextChange`, `src/accessibility/text_change.rs`, a new
   module of `src/accessibility.rs`). The diff reported such a change already, and an element is made
   new for each node, so a new one has no old texts. tvOS uses the same path.
   Tests: `text_change.rs` stands alone and runs on a Mac with `rustc --test` (its first lines).
   `src/accessibility/tests.rs` has one for the diff's side, which has never been compiled or run: no
   gate builds this crate's tests, and Cargo does not offer them on a Mac (#441). Neither shows what
   UIKit or VoiceOver does; that was not tried on a device or a simulator.

Not changed: the trackpad/indirect pan (`handle_indirect_scroll`) still dispatches each gesture
update at once (it now renders on the tick like everything else). The 120 Hz opt-in and the display
link's `preferredFrameRateRange` belong to the Swift host, not this crate.

## Upstream

Items 2 to 5 are meant to be contributed to `pierreaubert/gpui-toolkit` later; nothing has been
filed or pushed there yet. The patch is the diff of this directory against `crates/gpui-ios` at
eb292cf, minus the manifest (item 1).

## Dropping it

When the toolkit carries the delta, delete the `[patch]` entry and this directory, move the `rev`
to that commit (with the Rust toolchain it needs), and run the gates. Until then, moving the `rev`
means re-vendoring this crate from the new commit and re-applying the delta.
