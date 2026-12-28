# Photon's vendored gpui-ui-kit

`pierreaubert/gpui-toolkit`, `crates/gpui-ui-kit`, at **eb292cf** (the `rev` `shells/photon/Cargo.toml`
pins), used through `[patch."https://github.com/pierreaubert/gpui-toolkit"]` in that manifest.
`src/` and `LICENSE` (ISC) are copied as they were; this file is Photon's delta.

## Origin and licences

`src/mobile/momentum.rs` derives from `src/momentum.rs` of `itsbalamurali/gpui-mobile`, changed since
in the toolkit. Nothing else in this crate has a recognisable part of it.

- **Commit:** `1d3ec2a1d14a63b74d1f4269340441d4eeada27a` (2026-04-15), the best match by file content.
- **Licence taken:** Apache-2.0. gpui-mobile's manifest offers
  `GPL-3.0-or-later OR AGPL-3.0-or-later OR Apache-2.0`; Photon uses these files under Apache-2.0.
- **Notices:** No NOTICE file or copyright line applies to the files used here. gpui-mobile's
  manifest names the author, Balamurali Pandranki.
- **In the files:** Photon put one comment line at the top of `src/mobile/momentum.rs`. It is not
  part of the patch for upstream.

The licence files here:

| File | What it is | SHA-256 |
|---|---|---|
| `LICENSE` | ISC, the toolkit's file | `acacb8c452576ce69f408c9c00785b90133acb3b9859db7e605d89fb066bb2d9` |
| `LICENSE-APACHE` | The Apache License 2.0, from `https://www.apache.org/licenses/LICENSE-2.0.txt` | `cfc7749b96f63bd31c3c42b5c471bf756814053e847c10f3eb003417bc523d30` |
| `LICENSE-APACHE-gpui-mobile` | `LICENSE-APACHE` of gpui-mobile, verbatim, from `https://raw.githubusercontent.com/itsbalamurali/gpui-mobile/1d3ec2a1d14a63b74d1f4269340441d4eeada27a/LICENSE-APACHE` | `ab07d6742de2a566c3d54ab9a2944161ab2c1cbe7f3f8b684cb7e8b0302e2b2d` |

`scripts/release/mobile_backend_licences.py` puts these texts into the iOS, tvOS and Android builds.

## Delta

1. **Manifest.** The workspace-inherited package fields and dependencies are written out. The
   toolkit's sibling crates (`gpui-builder`, `gpui-design`, `gpui-d3rs`, `gpui-ui-kit-macros`)
   name the toolkit's git URL at the same `rev`, and `gpui` the fork's URL with no `rev`, so they
   resolve to the locked crates. `examples/`, `tests/`, `benches/` and `docs/` are not copied, and
   the workspace's lint table is left out (a path dependency outside Photon's workspace is not
   linted by Photon's clippy).
2. **`AXIdentifier` on Button, Input and Checkbox (council round 1).** A new
   `accessibility::apply_accessibility_id(element, &id)` sets gpui's `accessibility_id` (AccessKit
   `author_id`: `AXIdentifier` on macOS) from the control's `ElementId` when it is a plain name.
   `Button` (both `render` and `build_with_theme_and_design`), `Checkbox`
   (`build_with_theme_and_design`, which `render` calls) and `Input` (the field's wrapper, the
   element that carries its role and name) apply it.
3. **`Button::render` sets its native role and name.** It registered the node in the kit's
   platform-neutral tree but returned the bare `div`, so the native element had no role or label
   (`build_with_theme_and_design` already applied them). It now ends with
   `apply_native_accessibility` with the same label and props it registers.

4. **`Input`: native role by content, and fill by accessibility (password managers).** The
   field's native role was always `TextInput`, a password field's too, and AccessKit's `SetValue`
   / `ReplaceSelectedText` requests (macOS `setAccessibilityValue:`, how password managers and
   UI automation fill a field) were accepted by AppKit and then dropped. Now:
   - a new `InputKind` (`Text`, `Email`, `Url`; `Input::kind`, exported from the crate root)
     picks `TextInput`, `EmailInput` or `UrlInput`, and a `password(true)` field is
     `PasswordInput` (macOS `AXTextField` with the `AXSecureTextField` subrole) whatever its kind.
     An explicit `aria_role` still wins; multiline fields are unchanged.
   - an enabled, writable single-line field handles `SetValue` (replaces the whole value) and
     `ReplaceSelectedText`. A focused field takes them through the same `replace_text_in_range`
     edit path as typing (its focus-out cleanup clears buffer and history as usual); an unfocused
     one opens no edit session and passes the new value straight to `on_text_change`, so no copy
     of a filled password stays in the widget's thread-local state. A password field's native
     value stays masked.
   - `EditState::sync_external_value` clears undo and redo when the parent's value replaces the
     edit text (a sign-in clearing its password after submit must not leave it in history).
   - `InputKind::native_role(password)` is public: Photon's `screens.rs` test
     `form_fields_have_password_manager_roles` checks the mapping (this crate's own tests need
     `gpui/test-support`, which `photon-apple-mobile`'s dev-dependencies turn on:
     `cargo test --locked -p photon-apple-mobile -p gpui-ui-kit --lib` from `shells/photon`).

5. **`Input`: the primary selection on Linux (password managers, 2026-11-30).** On X11 and
   Wayland (`cfg(any(target_os = "linux", target_os = "freebsd"))`) a middle click pastes the
   primary selection where it lands (focusing the field and placing the cursor as a left click
   does; newlines dropped from a single-line field), and a drag or double-click selection is
   offered as the primary selection (never a password field's). Other platforms are unchanged.
   Photon also turns on the existing `select_all_on_ctrl` where Ctrl is the primary modifier.

6. **`Input`: a text field no longer keeps its content after it closes (2026-12-25).** A
   field's edit is kept by element id so that it outlives the frames it is drawn in; it did
   not end when the field went away while it had focus, so the field drawn next under the
   same id showed it. Now (`src/input/close.rs`, new, with the rule in its header):
   - any field's edit ends when focus leaves it, whether or not it is still drawn. The
     focus-out handler finds the entity that draws the field now by its id (it held the
     first entity only, so a field drawn again never committed on focus-out); a field that
     is gone has nobody to commit to, and its edit ends;
   - a secure field's edit ends as soon as no frame draws it (`Drop for InputEntity`), with
     or without focus, in an active window or not;
   - a field that comes back continues an edit only if it is an ordinary field that kept
     focus all the while and whose owner still gives the value it gave when last drawn (a
     field scrolled out of a list and back in, as before). What is remembered between the
     two is whether the field is secure and a fingerprint of the owner's value, no text;
   - an owner may end a field's edit itself (`input::close_input_edit`, new and public): a
     form that took its field's value and gave none back within one frame has not been seen
     to change it. Photon's view calls it for a form's secure fields when the form ends;
   - ending an edit this way overwrites its text and its history where they are
     (`EditState::close`, with `wipe`).

   Files: `src/input/close.rs` (new), `src/input/close_tests.rs` (new: the rule, and a form
   in a window of gpui's test platform that goes away and comes back), `src/input.rs` (the
   module; `Input::render` notes each draw and whether the entity is new; the focus-out
   handler), `src/input/edit_state.rs` (`wipe`, `EditState::close`). The tests need
   `gpui/test-support`: `cargo test -p photon -p gpui-ui-kit --features photon/snapshots
   --lib input::close` from `shells/photon`.

7. **`Input`: a composition is refined in place (2026-12-25, issue #283).** GPUI's input
   handler protocol is AppKit's `NSTextInputClient`: a replacement with no range is for the
   text being composed when there is some, and only otherwise for the selection. The field
   used the selection always, so each update of a composition was inserted beside the last
   one (`k`, `か`, `かな` gave `kかかな`; a dead key left its accent beside the letter). Now
   `replace_text_in_range` (`src/input.rs`) replaces the marked text when it is given no
   range, and an edit that does not come from the composition ends the marking
   (`EditState::begin_text_edit`), so no later replacement goes to where marked text used
   to be. `replace_and_mark_text_in_range` marks exactly the text it was given (it rounded
   to whole characters, so a marked accent took its letter with it), leaves no mark when
   that text is empty (a cancelled dead key), and counts the selection that comes with it
   from the start of that text. Tests: `src/input/composing_tests.rs`, the calls as a Mac
   and a browser make them. Since item 10 the two calls are rules of their own in
   `src/input/platform_edit.rs`.

8. **`Input`: a click in a password field goes to the end, and no typed letter is lost to an
   empty selection (2026-12-26, issues #326 and #341).** Upstream, a
   single-line field takes a letter as 8 px wide and works out the text's left edge from a
   click and the number of letters, and keeps that edge for good. Item 11 replaced that guess
   for every field; what stays of this item (`src/input.rs`, `src/input/edit_state.rs`):
   - in a password field every click puts the caret at the end, and a drag selects from there;
   - an edit of the text ends a drag, and a selection with nothing in it ends with the edit
     too (`EditState::begin_text_edit`). A press leaves such a selection, and so do "select
     all" and a double click in an empty field; it grew over what was typed or pasted next, and
     the letter after that replaced it. A selection with letters in it is replaced as before.

   Multi-line fields use the laid-out text, as before. Tests: `src/input/click_tests.rs`.

9. **`Input`: a password field is a secure text field (2026-12-25).** `src/input/secure.rs`
   holds the rule in one place, for the kit and for every platform backend, under the name
   `secure_text_input`. Files: `src/input/secure.rs` (new: the rule and the flag),
   `src/input.rs` (the builder, the handler, the paint that sets the flag),
   `src/input/edit_state.rs` (a secure state: no history, its buffer overwritten),
   `src/input/cleanup.rs` and `src/input/misc.rs` (a removed field's state is overwritten and
   its flag cleared), `src/input/close.rs` (a secure field that no frame draws any more is not
   the window's secure text input, wherever focus is), `src/input/tests.rs` (tests) and
   `src/lib.rs` (the exports). For a
   `password(true)` field:
   - its input handler answers `text_for_range` with `None` and answers positions (the selected
     and marked ranges, the bounds of a range, the index at a point), so the caret, deletion and
     selection stay consistent;
   - it keeps no edit history: `EditState::begin_text_edit` records nothing for a secure state,
     and undo and redo do nothing;
   - the kit's edit buffer is overwritten (`edit_state::wipe`) when an edit ends without being
     handed to the owner, when the owner replaces the value, when the text outgrows the buffer
     (a secure state moves the text itself and overwrites the buffer it leaves) and when the
     field's state is removed (`cleanup_input_state`, `cleanup_stale_input_states`,
     `clear_all_input_states`, eviction). This is the kit's own buffer only: the value the owner
     passes in (`Input::value`, kept in the field's properties), the one handed to
     `on_edit_end`, and clipboard and key-event strings are not the kit's to overwrite;
   - new `secure_text_input(window)` (exported from the crate root) says whether the text input
     with keyboard focus in a window is a secure text field that accepts input. A backend takes
     it as its `set_secure_text_input_source`, so that it can tell the system the input is a
     password;
   - new `Input::new_password(true)` and `new_password_input(window)`: whether that field takes
     a password being chosen and not one there already is, for a backend whose system tells the
     two apart;
   - the handler answers `text_length_utf16` (for every field): a position, which a backend
     needs to keep a native password control of the same length in step.

   Ordinary fields are unchanged. Tests: `input::secure::tests`,
   `input::edit_state::secure_state_tests`, `input::cleanup::tests` and the last eight of
   `input::tests` (one pins the masked accessibility value; the last
   draws a password field and an ordinary one in a test window and checks the flag and each
   one's installed handler); `scripts/check/check-photon-secure-fields.sh` runs them.

10. **`Input`: what a platform's text input asks for (`src/input/platform_edit.rs`, new;
   2026-12-25, issue #283).** GPUI's input handler protocol is AppKit's `NSTextInputClient`,
   and every backend (macOS, web, iOS, Android) calls it the same way. The field now follows
   it, a secure text field and an ordinary one alike:
   - `replace_text_in_range` with no range replaces the text being composed when there is
     some, and otherwise the selection (item 7);
   - `replace_and_mark_text_in_range` replaces the same, marks the new text, and counts the
     selection it is given from the start of that text (item 7); marking nothing ends the
     composition;
   - a range that ends inside a character covers that character;
   - new `set_selected_text_range`: the platform may move the caret and the selection, on
     grapheme boundaries;
   - an edit that does not come through these calls (a key, a paste) ends the composition:
     `EditState::begin_text_edit` clears the marked range, so what was marked stays as text
     and the platform's next replacement goes to the selection. A click alone ends nothing;
   - the marked range is exactly what the platform marked: `EditState::set_marked_range`
     clamps it to the text and no longer moves it to cluster boundaries, so a combining mark
     is composed without the character before it.

   When a platform marks a dead key, it and its letter give one character; a composition is
   refined in place, and a
   caret the platform moves is where the next character goes. Files:
   `src/input/platform_edit.rs` (new: the rules and their tests), `src/input.rs` (the handler
   calls them, and has `set_selected_text_range`; a secure field's text that nobody takes at
   the end of an edit is overwritten and its emptied buffer kept in the field's state),
   `src/input/edit_state.rs` (`begin_text_edit` and `set_marked_range` as above; the upstream
   test `marked_range_is_retained_clamped_and_cleared` now expects the clamp alone; one
   comment on the edit history corrected) and `src/input/window_tests.rs` (new: a window that
   is only deactivated keeps its focused field's flag; the handler's own calls with a range,
   a selection and a marked selection; the overwritten buffer). The check script runs the
   tests.

11. **`Input`: a click, a tap or a drag goes to the letter it is on
   (`src/input/text_place.rs`, new; 2026-12-26, issue #326).** Upstream, a single-line field
   never knows where its text is. It takes every letter as 8 px wide and works the text's
   left edge out from the click itself, counted from the window's edge. So a click further
   than 8 px a letter from the window's left edge went to the end of the text, wherever in
   the text it was, and one nearer went to the letter "x divided by 8": in a wide window
   nearly every click went to the end, and on a phone, where a field begins near the edge and
   a search or an address is long, the caret followed the finger's place in the window
   instead of the text. Now the field records, each time it is painted, where every character
   boundary of its text is on screen, from the same text layouts that draw the letters
   (`TextPlace`), and a click, a tap, a drag and the two questions a platform's text input
   asks (`bounds_for_range`, `character_index_for_point`) go by that record: the boundary
   painted nearest to the pointer. So it follows the font, the field's size, the text size
   setting, and wherever the field is when it is painted.
   - The record is of one text (`TextPlace::is_of`, a fingerprint): with nothing painted yet,
     or a text that changed since the last paint (typing, a value the app or an assistive app
     set), a click goes to the end and a drag leaves the selection as it is, until the field
     is painted again.
   - Only whole characters have boundaries (grapheme clusters): none inside a letter with a
     combining mark or an emoji made of several code points.
   - A password field is as in item 8: every click goes to the end. Its drag follows the
     painted mask.
   - The 8 px guess, the kept edge (`TEXT_ORIGINS`, `kept_text_origin`) and
     `EditState::clicked` are gone; `input_state_count` counts the two maps that are left.
   - The single-line text is drawn through `StyledText`, piece by piece as before (before the
     caret, behind it; or before, in and behind the selection), so that each piece's layout
     can be asked at paint. The drawing is the same.

   - Of two boundaries painted at one place the last wins: a font that draws two letters as
     one glyph ("fi") reports the boundary between them where the glyph ends, so a click
     behind such a pair goes behind it, and none goes between the two letters.
   - A platform that marks text and asks where it is before the next frame is drawn
     (`bounds_for_range`) is told where the range begins, a caret wide, as long as the text
     before it is as it was painted (`TextPlace::x_of_unmoved`); a record made in the other
     state (secure or plain) answers nothing. Failing that, a range that begins inside the
     marked text or at its end (X11 asks for the caret behind what it has just marked) is
     told where the marked text begins. A click with an outdated record still goes to the
     end.
   - No record is made of a text longer than 2,000 characters
     (`text_place::LONGEST_RECORDED`): finding its boundaries takes time that grows with the
     square of its length, on every paint. A click on such a text goes to its end, a drag
     selects nothing by place, and an input method's window stands at the field's corner.

   Not solved here: a click on text drawn from right to left is not supported. A text longer
   than its field is item 15's. Files: `src/input/text_place.rs` (the record and its tests, plain `std`),
   `src/input.rs`, `src/input/edit_state.rs`, `src/input/misc.rs`; tests in a test window:
   `src/input/place_tests.rs` (they find the letters on screen from the drawn caret, click on
   them with a mouse and a finger, and check the caret and the typed text; the test platform
   has no real fonts). Meant for upstream.

12. **`Card`, `HStack`, `VStack`, `Wizard`: an id that is the same in every frame (2026-12-26,
   issue #399).** Each took its element id from a counter, so it had a new one every time it
   was built, which is every frame. Where that id reaches the element tree, everything inside
   had a new place in the tree each frame, and the toolkit keeps what it knows of an element
   (its scroll position, whether it is hovered or pressed) by that place:
   - a card's content in a "mobile" window (narrower than the design's
     `vertical_threshold`, and every window on iOS and Android) is a scroll container named
     after the card's id. Its scroll position was lost with each frame, and a text field
     inside it was told "hovered" by every paint and "not hovered" at the end of the next
     frame, each telling asking for another frame: with the pointer resting on a field (where
     a finger last touched) the window was drawn again without end;
   - a stack's scroll container on such a window is named the same way;
   - a wizard names its steps and its buttons after its id, on every platform.

   Now the id is the place in the code that calls `new()` (`#[track_caller]`,
   `ElementId::CodeLocation`). It is the same in every frame, and two different lines give two
   ids. **Several made by one line share it**: cards or stacks made in a loop, or by a helper
   function or a closure (the id is then the line inside the helper), under the same parent.
   Two such cards share one scroll position, two such wizards the state of their buttons.
   Give each its own with `id(...)`, as before. The id reaches the tree only as said above: a
   card or a stack that does not scroll (a wide window off iOS and Android, or
   `scrollable_on_mobile(false)`) takes no id into the tree at all.
   Files: `src/card.rs`, `src/stack/hstack.rs`, `src/stack/vstack.rs`, `src/wizard/mod.rs`
   (the constructors, and tests: one line gives one id; a card's scroll keeps its place over
   the frames that follow; two cards of one line scroll apart with ids of their own and
   together without), `src/input/hover_tests.rs` (new, registered in `src/input.rs`: a field
   in a scrolling card stays hovered over the frames that follow, and the window settles).
   In the shell, `tests/hover_settles.rs` draws a phone's and a tablet's
   sign-in and add-server forms with the pointer resting on a field.

13. **`Input`: a caret at the end stays at the end when the owner gives another value
   (2026-12-26, issue #301).** A field that is being edited takes a value its owner changed
   (`EditState::sync_external_value`, `src/input/edit_state.rs`). Upstream the caret keeps its
   index, cut to the new length: a field cleared and then refilled had it at the start, and what
   was typed next stood before the text. The dialog path is already fixed by item 6; this covers
   a field refilled while it stays on screen, such as a text setting whose owner confirms another
   value than the one typed.
   - A caret at the end of the old text, an empty one included, goes to the end of the new one.
     Any other caret keeps upstream's rule. That rule counts characters (`char`), so the place
     can be inside what is drawn as one letter (between a letter and its combining accent).
   - A drag that is running ends. The next move of the pointer would have put the caret at a
     place chosen in the text that is gone.
   - An owner that gives back the text the field holds already changes nothing, as before: not
     the caret, the selection, the history or a composition.

   Tests: `src/input/tests.rs`, `src/input/click_tests.rs`, `src/input/composing_tests.rs`,
   `src/input/close_tests.rs`; in the shell, `tests/keyboard.rs`.

14. **`Input`: a field with the focus looks the same before and after its edit begins
   (2026-12-26, issue #427).** An edit begins when the platform's text input first asks the field
   for its selection or its length, or at the first key; it can also end while the focus stays
   (a press beside the field). Upstream draws a field with the focus and no edit from its value or
   its placeholder: an empty one showed its placeholder in the text's colour behind the caret, and
   one that holds a text had the caret at the start. The question asks for no frame, so that
   stayed until something else asked for one. `src/input.rs`, the entity's `render`:
   - with the focus and no edit, the field is drawn as the edit will begin: the owner's value, the
     caret at its end (or where item 18 has it), no placeholder. Nothing else changes: when an edit begins, what the owner
     is told, and what the platform is answered. No frame is asked for.
   - an empty line stands beside the caret of an empty field. The caret alone is lower than a line
     of text, so the field lost height when its placeholder went: 2 to 5 px at the usual text size,
     and more where the text is larger (a TV), because the caret does not grow with the text.
   - the placeholder's element carries a debug mark with the words it draws, for the tests.

   Tests: `src/input/focus_tests.rs` (new, registered in `src/input.rs`).

15. **`Input`: a text longer than its field moves with its caret (2026-12-26, issue #429).**
   Upstream, a single-line text is neither cut nor moved: the end of a long one and its caret run
   out of the frame and over what stands beside it, and without the focus one with spaces wraps
   and makes the field higher. Now the line is an element of its own (`src/input/line.rs`) that
   moves its pieces by one offset and cuts them at the field's two sides. The letters, the caret
   and the selection move together, and the record of where each letter is (item 11) is made
   from what was drawn, so clicks, drags and what an input method asks follow without a second
   sum. The rule for the offset is in `src/input/line_scroll.rs`:
   - the caret shows after every change of the caret, the text or the width, and after every
     press, every platform edit and every key the field takes, but for a copy; the line moves as
     little as that takes;
   - there is never empty room behind a text that is longer than the field;
   - "select all" and a double click leave the line where it is;
   - without the focus the text stands on one line, from its start.

   A finger, a trackpad or a wheel that goes sideways over a text longer than its field moves it.
   The first movement decides whose the gesture is, and the field keeps it to the end, also past
   the text's end and off the field; one that goes up or down is the page's, and a field whose
   text fits takes none. Each notch of a wheel is decided alone. The caret may be out of sight
   then, until something above shows it. Where the start of a gesture is not told, there is no
   end to wait for: after a rest of 100 ms the next movement is decided anew. That is so for a
   trackpad in a browser, and on iOS for a finger that begins sideways: one that rests there and
   then goes up or down scrolls the page.

   With the mouse:
   - a press on the frame's padding goes to the nearest letter in sight, not to one further out;
   - a drag that selects goes on outside the frame, and ends where the button is let go. Beside
     the text's room each movement of the pointer takes one letter more, and the line follows; a
     pointer that stands still moves nothing, also where the system tells the same movement again
     while the button is held, as the Mac's backend does every 16 ms. (Upstream hears a drag only
     over the frame, and misses a button let go outside.) A password's drag still counts the way
     from its press.

   `bounds_for_range` answers a place that is out of sight with the edge it lies behind, also
   when it is asked right after an edit and before the next frame (item 11), and
   `character_index_for_point` a point beside the room with the nearest letter in sight. A text
   that fits is drawn as before, with no cut at all. A placeholder is as it was: it may wrap. A
   text longer than item 11 records moves too, and a click on it still goes to its end.

   Files: `src/input/line.rs`, `src/input/line_scroll.rs` (the rules, with their tests) and
   `src/input/scroll_tests.rs` (tests in a test window), all new; `src/input.rs`;
   `src/input/text_place.rs` (`first_behind`, `last_before`). In the shell,
   `tests/field_scroll.rs` with the app's fields and font, and the picture
   `frame-search-long-phone-w390-h844`, which shows the cut. Meant for upstream.

16. **`Input`: the platform's text input is told when the caret's place changes (2026-12-27,
   issue #449).** Linux (Wayland and X11) and Android do not ask where the caret is: the app has
   to say that it moved, or the window with an input method's candidates stands in the wrong
   place. gpui passes it on in `Window::invalidate_character_coordinates`, and nobody called
   that. (On Android the backend hands the place on to the system since item 43 of
   `third_party/gpui_android/PHOTON.md`.) Now the line does (`Line::settled`,
   `src/input/line.rs`), in the paint that settles its place, for the field with the focus and
   only when one of these has changed since its last call:
   - the text, the caret, or where the caret is in the window, seen or not (the line moves under
     it, item 15);
   - the text being composed: the platform asks for its start while there is one and for the
     caret after. A composition that is taken as it stands changes neither text nor caret;
   - the field's place or size in the window: its page scrolls, a dialog moves it.

   A field that loses the focus, or goes away, forgets what it told, so it tells again when it is
   back. The call puts one question off to the next frame, for which the window wakes up once;
   nothing is drawn for it, and none follows from it. The question is for places only: a password
   field answers it from its mask. By the time it is asked, Enter or Escape may have ended the
   edit: a field that is not being edited and has not the focus answers `selected_text_range` with
   nothing, and begins no edit for it.

   With the caret before the first letter, item 11 recorded the text's start behind the caret,
   1.5 px off: that letter's piece begins there. The caret says where the text starts then. A click
   goes to the same letters as before.

   `bounds_for_range` answers with the height of the line. It was the height of the whole field,
   with its frame, and with its label and its error where the kit draws them. macOS, which asks
   by itself, gets the same.

   Not covered: a multi-line field tells nothing (Photon has none). On X11 upstream's backend takes
   no new place while a composition runs, but for the one it asks for at each of its changes; so
   the window stays where it is when the page scrolls under it. On Wayland that is so only for a
   dead key that waits for its letter. Not tried with a real input method yet.

   Tests: `src/input/caret_tests.rs` (new, registered in `src/input.rs`; it uses the form of
   `src/input/scroll_tests.rs`).

17. **`Input`: a text size of the owner's, and a placeholder on one line (2026-12-27, issue
   #391).** A field's text had a fixed share of the window's rem, so an app whose person chooses a
   text size could not make it larger without making everything else that is measured in rems
   larger too. `Input::text_size(Pixels)` sets it:
   - the text, a password's dots and the placeholder are drawn at that size, whatever the rem is;
   - the line of text is as high as the size asks for, so the field grows with it; the padding,
     the border, a label and an error stay as they are;
   - the caret, which is a fixed number of pixels for each `InputSize`, grows in the same
     proportion, and so do the line and the least height of a multi-line field.

   A field without it is drawn as before.

   When the letters get another size while the field has its caret, the line is moved for it (item
   15), so the caret stays in sight. It was out of sight until the next key before, also when the
   window's rem changed.

   A placeholder longer than its single-line field ran on over the field's edge. It ends in an
   ellipsis now, in every field. One that fits is drawn as before. The kit
   gives the placeholder to assistive technology only as the name of a field that has no other one.
   For a field with a label, `Input::aria_description` lets its owner give the placeholder too,
   whole. Nothing is given without it, as before.

   Tests: `src/input/size_tests.rs` (new, registered in `src/input.rs`), and cases at 135 % in
   `src/input/scroll_tests.rs` and `src/input/caret_tests.rs`. In the shell, `tests/field_size.rs`
   with every kind of field the app has, in its font. Meant for upstream.

18. **`Input`: the caret is where it was after the window was left (2026-12-28, issue #385).** When a
   window is left, gpui tells its focused field that the focus is out, and the field ended its edit
   as if another one had taken the focus. The next letter then began an edit at the end of the text. In
   the browser that is every change of the tab.

   The edit still ends, and its owner still gets the value. The field keeps the caret and the
   selection (positions and the text's length, no text), and the next edit begins with them if the text
   is as long as it was. Until then the field is drawn with them too, so a letter never replaces a
   selection that is not in sight. They are forgotten when a frame draws the field without the
   focus or with a text of another length, and when the field closes. A click sets the caret
   itself, as before. The history for undo still goes.

   Tests: `src/input/close_tests.rs`. Meant for upstream.

## Dropping it

When the toolkit carries both changes, delete the `[patch]` entry and this directory, move the
`rev` to that commit (with the Rust toolchain it needs), and run the gates. Until then, moving the
`rev` means re-vendoring this crate from the new commit and re-applying the delta.

## Upstream report (not filed)

Items 9 and 10 are meant for upstream as well (there the flag belongs on gpui's `InputHandler`, where a
backend can read it without the app's help). Nothing has been filed.

> **gpui-ui-kit: `Input` is always `TextInput` and ignores `SetValue`**
>
> A `password(true)` Input reports AccessKit `TextInput` (macOS `AXTextField`, no
> `AXSecureTextField` subrole), there is no way to say a field holds an email or URL, and the
> field registers no handler for `SetValue` / `ReplaceSelectedText`, so assistive apps that fill
> fields (password managers, UI automation) set a value AppKit accepts and the field never
> changes. Proposal: `InputKind` (`Text`, `Email`, `Url`) with `Input::kind`, `PasswordInput` for
> a password field, and `on_a11y_action` handlers that route both actions through
> `replace_text_in_range`. Patch in Photon's `third_party/gpui_ui_kit/src/input.rs`.


> **gpui-ui-kit: Button, Input and Checkbox expose no `AXIdentifier`; `Button::render` sets no
> native role or name**
>
> gpui's `StatefulInteractiveElement::accessibility_id` maps to `AXIdentifier` (macOS), UIA
> `AutomationId` and AT-SPI `AccessibleId`, but none of the kit's controls call it, so UI
> automation and assistive technology cannot address a `Button::new("settings.save", …)` by the id
> the host gave it. Proposal: an `apply_accessibility_id(element, &id)` helper in
> `accessibility.rs` that sets it from the control's `ElementId` when that is a
> `ElementId::Name`, applied where each control applies `apply_native_accessibility` (Button's
> `render` and `build_with_theme_and_design`, Checkbox's `build_with_theme_and_design`, Input's
> field wrapper). A builder override (`.accessibility_id(..)`) could follow for hosts whose element
> ids are not stable names.
>
> Separately, `impl RenderOnce for Button` registers its `AccessibilityNode` but returns the
> element without `apply_native_accessibility`, unlike `build_with_theme_and_design`: the native
> node has no `Role::Button` and no label, and VoiceOver reads it as an unlabelled group. Fix:
> end `render` with `apply_native_accessibility(el, label, &props)` using the label and props it
> registers. Patch in Photon's `third_party/gpui_ui_kit` (`button.rs`, `checkbox.rs`,
> `input.rs`, `accessibility.rs`).

## Known issue: `Button::focus_handle_for` leaks between apps (not patched, not filed)

`button.rs` keeps every button's `FocusHandle` in a thread-local `BUTTON_FOCUS_HANDLES` map keyed
by `ElementId`, and nothing clears it when an `App` is dropped. A second `App` on the same thread
gets the first app's handles back for every id both draw, with `FocusId`s from the first app's
`FocusMap`, which can name another element's handle (or none) in the second app's map: focus and
Tab order then go wrong for those ids. The app runs one `App` per process and is not affected.
Nor are the tests: the ones that drive focus (`frame_keys`, `keyboard`, `capture`, `touch`,
`library_launch`, `glass`) run each case in its own process, and `a11y_tree` and `element_ids`
draw every screen in one `App` (one `HeadlessAppContext`), so their handles all come from one map
(and neither reads GPUI focus). Upstream fix, for a future report:
key the registry by app as well (or keep it in an `App` global), so a dropped app's handles go
with it.
