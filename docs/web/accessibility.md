# /play and screen readers (#274): design note

Status: design accepted 2026-12-25. Slice 1 (the press) and slice 2 (the mirror) are in. The mirror is
in Photon's fork of gpui ([ADR-0009](../adr/0009-gpui-fork.md)). Section 1 was written from the source
at `e55f74a6`, before the mirror, and says how it was then. **No person has tried it with a screen
reader yet**; what needs one is listed at the end. `core:` is gpui core,
`sotf-3rdparties@233ef4e`, `gpui/crates/gpui/src/`; `gpui_web` is in the fork, in
`gpui/crates/gpui_web/`, and the other `gpui_*` paths are in `third_party/`.

## 1. Is the issue true? Yes, and the cause is one level lower than it says

- **gpui core builds the tree**, as AccessKit nodes, for every element with an id and a role
  (`core:element.rs:436-460`), and hands the whole of it to the window after each drawn frame
  (`core:window.rs:4039-4046`). It does so only while a flag is set (`core:window.rs:3924`).
- **On wasm nothing can set that flag.** The call that gives a platform its callbacks
  (`a11y_init`) and the handler for incoming actions are both compiled out:
  `#[cfg(not(target_family = "wasm"))]` at `core:window.rs:1785` and `:7442`. The flag is private.
  The fork's newest commit (`61314b9`, 2026-12-24) still has both gates.
- **`gpui_web` implements none of the three hooks**, so it takes the empty defaults
  (`core:platform.rs:1387-1393`). macOS, iOS and Android implement them
  (`gpui_macos/src/window.rs:2435`, `gpui_ios/src/ios/window/ios_window.rs:1052`,
  `gpui_android/src/android/window.rs:2385`). Adding them to `gpui_web` alone would do nothing.
- **What a screen reader finds today:** the "Use classic view" link and the loading line
  (`shells/photon-web/web/play.html`), and the hidden, unnamed `<textarea>` for text input
  (`gpui_web/src/ime_mirror.rs:91`), which takes focus as the page opens.

What the shared UI already declares (`docs/evidence/a11y-tree/*.native.txt`, 18 screens then, macOS):

| | |
|---|---|
| Good | 390 buttons, all named; navigation, regions, fields by kind, the launch steps, alerts and statuses; selected, expanded and toggled; bounds; focus |
| Missing on every platform | **No headings and no plain text** (0 `Heading`, 0 `Label`). Disabled and modal are dropped (`gpui_ui_kit/src/accessibility.rs:293-297`) |
| Awkward for the web | A game tile is a button with Play and Favourite buttons inside it. ARIA makes everything inside a `button` presentational, so they would vanish |
| Wrong before slice 1 | Photon's controls did not handle the AccessKit press themselves. Core then fakes a mouse click at the node's centre (`core:window.rs:7465-7483`), and a tile's Play disc sits exactly there (`tile-play-at` 0.5, `library_view.rs:458`). Pressing a game's tile launched the game instead of opening its page, wherever the tile draws its Play |

## 2. Where the web tree comes from

| Option | For | Against |
|---|---|---|
| **A. A DOM mirror fed by gpui's own AccessKit updates (recommended)** | One source of meaning for all platforms; it has order, bounds, focus and actions; every later fix to the shared UI reaches the web | Needs the two gates in gpui core opened, and core is not vendored |
| B. An AccessKit web adapter | Would be the least code | There is none. AccessKit's README lists web under "Planned adapters"; its `web-basics` branch stopped in July 2024. `egui-web-accesskit` 0.38.1 is real, but is an egui plugin: worth reading, not usable |
| C. A mirror fed by the kit's `AccessibilityTree` | No change to core | No bounds, no nesting, no loader status, HUD toolbar or navigation. Photon never begins or ends its frames, so old nodes stay in it. It would be thrown away for A |
| D. Hand-written DOM per page | Full control of the HTML | A second UI to keep in step with the first |

**How core got the change.** As a commit in Photon's fork: the two gates are gone, and three channels
are written with `try_send`, because `send_blocking` does not exist on wasm. The wiring stays where
upstream has it, so that a merge from upstream stays small.

## 3. How it behaves

**DOM.** One container over the canvas, `pointer-events: none`. Each node is a `<div>` with an
explicit role and `tabindex="-1"`, never a real `<button>` or `<input>`: those bring their own key
handling and form behaviour. A button inside a button is placed after its parent, as a sibling.

**Switching on.** Browsers do not say that a screen reader is running. A real button, "Turn on
screen reader support", hidden until focused, switches the tree on; the hidden textarea's name says
that it exists. Flutter's web build does the same. Until it is pressed, gpui builds no tree and no
mirror exists, so nobody else pays for it; the canvas is hidden from a screen reader from the start. A
later slice remembers the choice.

**Focus, gpui to page.** When the focused node changes, DOM focus moves to its mirror node. If it is
a text field, DOM focus goes to the text input element instead, as now. Only a change moves focus,
so the two sides cannot chase each other.
**Focus, page to gpui.** A mirror node that receives focus sends `Action::Focus`. Keys pressed on it
go through the text input element's handler, so Tab, Return and Escape do what they do now.

**Actions.** A click on a mirror node sends `Action::Click`, which each control handles itself
(slice 1), so the right control acts whatever is drawn over its centre.

**Pointer.** The mirror takes no pointer events: mouse and touch reach the canvas as before. Touch
exploration (VoiceOver on iOS, TalkBack) may not find such nodes: it needs a device to tell.

**Text fields.** There is one editable element, the one `ime_mirror.rs` owns. The mirror shows a
field as a `role="textbox"` that is not editable; activating it focuses the field in gpui. While a
field has focus its mirror node is hidden and the text input element carries its name, so a field is
never there twice. A screen reader that puts the page's focus on a field's node ends on the text input
element.

**Secure fields.** The mirror never writes a value for `PasswordInput`: not the text, not the mask
the kit supplies (`gpui_ui_kit/src/input.rs:1569-1572`), which gives away its length. The rule is
in the one function that describes a node. The app's on-screen keyboard says "Password, 7 characters"
elsewhere and only "Password, filled" in a page (`keyboard_view.rs`). Typing stays with #285's password element.

**Announcements (slice 4, not built).** Two permanent hidden live regions, polite and assertive. A new or
changed status or alert is written there once. The launch wait's countdown changes every second
(`loader_view.rs:231-242`), so it is announced when its words change, not its number.

**During a stream.** When input is captured the mirror is replaced once by a line that says how to
release it, and the backend clears core's flag: gpui builds no tree and the DOM is not touched.
Releasing (the HUD) sets it again. Game keys are taken on `window` in the capture phase
(`web/media.js:1198`), so DOM focus does not matter to them.

**Cost.** Core sends the full tree for every drawn frame. The backend keeps only the latest and
compares it with what is in the DOM from a timer (100 ms). Only a change of focus, or a field that
becomes a password field, is written at once, inside the frame. An unchanged tree writes nothing. Section 5 has the measured times.

## 4. Slice 1: a press acts on the control it names

`kit::pressable` handles `Action::Click` with the control's own press, on every platform. Core does
not fake the mouse click once an element has answered, so one press fires once. It moves focus to a
control that is a tab stop and leaves it alone otherwise (a mouse press on a tile's Play focuses the
tile). A disabled control offers no press, and the macOS and iOS adapters pass none on for it.
Android's forwards every click unchecked (`gpui_android/src/accessibility.rs:122-147`), and so does
AccessKit's on Linux when a client asks for an action the control does not list
(`accesskit_atspi_common` 0.21.1, `node.rs:1120`): there one still becomes core's faked mouse click.

A modal covers the page for the pointer, not for a screen reader, which can still press what is
behind it. The model's `activate` refuses such a press. Every page, dialog and strip control goes
through it; the strip and the account menu did not before. It does not refuse what is behind the
on-screen keyboard, which the views keep from the pointer (`keyboard_view.rs`, `osk`). There
`kit::pressable` does not answer a press itself: core's faked mouse click stands for it, and the keyboard
stops that click as it stops a mouse. "Remember password", which is no `pressable`, does nothing there.

Three controls still do not go through `activate`. The HUD's End session is never drawn under
anything modal. The touch pad's two pills can be, in one corner: the HUD summoned in the middle of a
game switch on a phone or tablet draws them under the switch's scene. A press there only changes a
touch preference.

`shells/photon/tests/a11y_press/` proves it on macOS without a screen: a stand-in gpui platform takes
the callbacks a real window is given, and asks for the press where every adapter does.

Clickable without `pressable`, all left as they are: the picture (a click captures input; it offers
no press, and the HUD's Capture button does the same), "Remember password" (the kit's `Checkbox`,
which handles the press itself), text fields (they take focus), and the areas that have no role and
are not in the tree: the scrims behind the palette, the launch options, the dialogs and the account
menu, and the title bar's drag area. The on-screen gamepad's buttons go through `pressable` with no
press of their own; a finger holds them, and a screen reader cannot.

## 5. Slice 2: the mirror, read and press every control

Once switched on, a screen reader reads the named controls in order, follows focus, presses them, and
signs in: the text input element has the name of the field it stands for, which was planned for slice 5.

| File | What |
|---|---|
| gpui core `window.rs`, in the fork | The gates opened |
| `gpui_web/src/a11y_mirror.rs`, in the fork | Tree to DOM steps: roles, names, states, order, the secure rule. Plain `std` |
| `gpui_web/src/a11y.rs`, in the fork | On, off and paused; the callbacks, the timer, the steps carried out |
| `shells/photon-web/web/play.html`, `web/bootstrap.js`, `src/page.rs` | The switch, the first thing in the page, and the app's words |
| `shells/photon-web/src/live.rs` | Paused while a game has the input |

A button with no press action is written as `aria-disabled`: gpui has no disabled state to pass on.
Statuses are readable but silent; alerts use `role="alert"`.

**Size:** about 11 KB more after brotli. **Time:** scrolling the library in Chrome on an Apple M5 Pro, three
runs of 40 frames each with the mirror and without: a frame took 1.6 to 1.8 ms with it and 1.6 to 2.1 ms
without (medians), and everything the page did took 148 to 162 ms with it and 137 to 171 ms without. A
slower computer was not measured. While a game has the input no tree is built.

**Tests without a browser** (`scripts/check/check-photon-web-fork.sh`): the mirror's rules on the host, and
that the gates in core and the calls in the web backend are there. A test of core on wasm was planned
and is not there: gpui's `test-support` does not build for wasm32 as it is. The check in a browser
covers it.

### The check in a browser

`scripts/web/check-play-a11y.mjs` reads Chrome's own accessibility tree of a built `/play` with the fixed
screens, against `fake-quasar`:

- **off:** no element and no tree before the switch is pressed, nor after it is turned off again. The
  switch is the first thing a keyboard or a screen reader comes to.
- **screens:** the tree of each recorded screen of `docs/evidence/a11y-tree`, compared with the committed one in
  `scripts/web/play-a11y/`. `unlike-macos.txt` there has every difference from the macOS dump.
- **press, focus:** a press on an element acts on its control. Tab moves the page's focus with gpui's.
- **password:** signs in by name and looks after each key: no piece of the password and no sign of its
  length is anywhere in the page or in Chrome's tree, but for the value of the password element itself,
  which holds stand-in characters as every site's does.
- **typing:** letters such as ö once each, in a field and on the on-screen keyboard; and the caret and the
  selection where they were after another tab was in front.
- **game:** while a game has the input nothing in the mirror's part of the page changes for four seconds,
  and the controls come back when it lets go.

It does not know what a screen reader says, and it looks at Chrome only.
[`README.md`](README.md) ("What a screen reader finds on /play") says how to run it.

**Left out:** headings and text, live regions, a remembered choice, touch. Known for touch, by reading:
leaving a text field puts the page's focus back on the text input element a moment later
(`hide_soft_keyboard`), also when a screen reader has just moved it to a button.

## 6. Later slices

3. Headings and page text in the shared UI (`theme::type_role`), for macOS as well; new tree dumps.
4. Live regions for toasts and the launch wait.
5. Text entry: the error of the focused field. Its name and description came with slice 2.
6. The choice is remembered and can be undone; measure, then decide on always on outside a session.
7. Disabled and modal carried through gpui and the kit; a dialog hides the page behind it. Until
   then a refused press behind a modal still takes the keyboard focus out of it.
8. Lists and grids: set size and position, scrolling to tiles that are not drawn yet.

Follow-up for the Android lane: its adapter should drop a click its node does not offer, as the
others do.

**Needs a person with a real screen reader.** Slice 1: VoiceOver on macOS, on a game tile: VO-Space
opens its page, and its Play launches. The mirror: VoiceOver with Safari and with Chrome, NVDA with
Firefox and Chrome, then VoiceOver on iOS and TalkBack. Is the switch found unprompted? Do Home and
Library read in order, once? Does a tile open its page, and Play launch? Is a password never spoken?
Is End session reachable in a stream? Also by hand: frame times in a session with it on and off.
