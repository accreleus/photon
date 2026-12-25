# /play and screen readers (#274): design note

Status: proposed, no code yet. Written 2026-12-25 from the source at `e55f74a6`. Nothing here was
run in a browser or with a screen reader; what needs that is listed at the end. `core:` is gpui
core, `sotf-3rdparties@233ef4e`, `gpui/crates/gpui/src/`; `gpui_*` paths are in `third_party/`.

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

What the shared UI already declares (`docs/evidence/a11y-tree/*.native.txt`, 18 screens, macOS):

| | |
|---|---|
| Good | 390 buttons, all named; navigation, regions, fields by kind, the launch steps, alerts and statuses; selected, expanded and toggled; bounds; focus |
| Missing on every platform | **No headings and no plain text** (0 `Heading`, 0 `Label`). Disabled and modal are dropped (`gpui_ui_kit/src/accessibility.rs:293-297`) |
| Awkward for the web | A game tile is a button with Play and Favourite buttons inside it. ARIA makes everything inside a `button` presentational, so they would vanish |
| Wrong today | Few controls handle the AccessKit press themselves. Core then fakes a mouse click at the node's centre (`core:window.rs:7465-7483`), and a tile's Play disc sits exactly there (`tile-play-at` 0.5, `library_view.rs:458`). By reading, pressing "Rally Forever" launches the game instead of opening its page, on macOS too |

## 2. Where the web tree comes from

| Option | For | Against |
|---|---|---|
| **A. A DOM mirror fed by gpui's own AccessKit updates (recommended)** | One source of meaning for all platforms; it has order, bounds, focus and actions; every later fix to the shared UI reaches the web | Needs the two gates in gpui core opened, and core is not vendored |
| B. An AccessKit web adapter | Would be the least code | There is none. AccessKit's README lists web under "Planned adapters"; its `web-basics` branch stopped in July 2024. `egui-web-accesskit` 0.38.1 is real, but is an egui plugin: worth reading, not usable |
| C. A mirror fed by the kit's `AccessibilityTree` | No change to core | No bounds, no nesting, no loader status, HUD toolbar or navigation. Photon never begins or ends its frames, so old nodes stay in it. It would be thrown away for A |
| D. Hand-written DOM per page | Full control of the HTML | A second UI to keep in step with the first |

**How core gets the change.** `third_party/gpui/`: a copy at `233ef4e`, patched in for
`shells/photon-web` only, as the web backend and renderer are now. The copy is large (about
132,000 lines of `src`, 4.9 MB) and goes in as its own commit, sources byte-identical. Our change
to it is about 80 lines: the wiring moves to `window/a11y.rs` without the gates, and uses
`try_send` (the channels are unbounded; `send_blocking` does not exist on wasm). Native shells keep
the unmodified crate. The change is offered upstream and the copy goes when the fork carries it.
In a fork of our own, gpui's sibling crates would come from two sources and all need patching.

## 3. How it behaves

**DOM.** One container over the canvas, `pointer-events: none`. Each node is a `<div>` with an
explicit role and `tabindex="-1"`, never a real `<button>` or `<input>`: those bring their own key
handling and form behaviour. A button inside a button is placed after its parent, as a sibling.

**Switching on.** Browsers do not say that a screen reader is running. A real button, "Turn on
screen reader support", hidden until focused, switches the tree on; the hidden textarea's name says
that it exists. Flutter's web build does the same. Until it is pressed, gpui builds no tree and no
mirror exists, so nobody else pays for it. A later slice remembers the choice.

**Focus, gpui to page.** When the focused node changes, DOM focus moves to its mirror node. If it is
a text field, DOM focus goes to the text input element instead, as now. Only a change moves focus,
so the two sides cannot chase each other.
**Focus, page to gpui.** A mirror node that receives focus sends `Action::Focus`. Keys pressed on it
go through the text input element's handler, so Tab, Return and Escape do what they do now.

**Actions.** A click on a mirror node sends `Action::Click`. `kit::pressable` gains a handler for it
that calls the control's own press, so the right control acts whatever is drawn over its centre.
This also corrects the tile on macOS.

**Pointer.** The mirror takes no pointer events: mouse and touch reach the canvas as before. Touch
exploration (VoiceOver on iOS, TalkBack) may not find such nodes: it needs a device to tell.

**Text fields.** There is one editable element, the one `ime_mirror.rs` owns. The mirror shows a
field as a `role="textbox"` that is not editable; activating it focuses the field in gpui. While a
field has focus its mirror node is hidden and the text input element carries its name, so a field is
never there twice.

**Secure fields.** The mirror never writes a value for `PasswordInput`: not the text, not the mask
the kit supplies (`gpui_ui_kit/src/input.rs:1569-1572`), which gives away its length. The rule is
in the one function that describes a node. Typing stays with #285's password element.

**Announcements.** Two permanent hidden live regions, polite and assertive. A new or changed status
or alert is written there once. The launch wait's countdown changes every second
(`loader_view.rs:231-242`), so it is announced when its words change, not its number.

**During a stream.** When input is captured the mirror is replaced once by a line that says how to
release it, and the backend clears core's flag: gpui builds no tree and the DOM is not touched.
Releasing (the HUD) sets it again. Game keys are taken on `window` in the capture phase
(`web/media.js:1198`), so DOM focus does not matter to them.

**Cost.** Core sends the full tree for every drawn frame. The backend keeps only the latest and
compares it with what is in the DOM from a timer (100 ms; at once for a focus change), never inside
the frame. An unchanged tree writes nothing. The time core takes to build the tree on wasm is not
measured yet.

## 4. First slice: read and press every control

Once switched on, a screen reader reads the named controls in order, follows focus, and presses them.

| File | Change | Lines, about |
|---|---|---|
| `third_party/gpui/` (own commit) | The copy, `PHOTON.md`, manifest | 132,000, mechanical |
| `third_party/gpui/src/window.rs`, `window/a11y.rs` | The gates opened; gpui's test window records the calls | 80 |
| `third_party/gpui_web/src/a11y_mirror.rs` (new) | Tree to DOM steps: roles, names, states, order, the secure rule. Plain `std` | 250, and 250 of tests |
| `third_party/gpui_web/src/a11y.rs` (new) | The switch, callbacks, timer, applying the steps | 250 |
| `gpui_web` `window.rs`, `events.rs`, `ime_mirror.rs`, `gpui_web.rs`, `PHOTON.md` | Hooks only | 40 |
| `shells/photon/src/kit.rs` | `pressable` handles the press | 10 |
| `shells/photon-web` `Cargo.toml`, lock, `src/live.rs` | The patch entry; pause while captured | 20 |
| `scripts/check/check-photon-web.sh` | Runs the new tests | 10 |

A button with no press action is written as `aria-disabled`: gpui has no disabled state to pass on.
Statuses are readable but silent; alerts use `role="alert"`.

Tests that fail without it, all headless:

1. **Mirror rules**, `rustc --test` on `a11y_mirror.rs`, no cargo: nested buttons become siblings;
   a password node yields no value; an unchanged tree yields no steps; a changed name yields one;
   focus moves only on a change; order equals the tree's.
2. **Core reaches the platform on wasm**, one `wasm-bindgen-test` under node: a stand-in window
   gets the callbacks, switching on brings a tree with a named button, and `Action::Click` presses
   it. This catches the gates coming back. It relies on gpui's `test-support` building for wasm32,
   which is unverified; if it does not, a stand-in platform (about 250 lines) replaces it.
3. **A press reaches its own control**, a second case beside test 2: `kit::pressable` with another
   one over its centre, as on a tile. It runs on wasm only: native gpui has no public way to send
   an action, so on macOS the corrected tile needs a VoiceOver check.

Locally: test 1, then 2 and 3 in one run; the rest in hosted CI (`play-web.yml` covers these
paths). The last recorded bundle left about 280 KB of the brotli budget.

**Order of merging.** After #285, which moves the text input's listeners to a shared parent: the
mirror can sit inside it, and `events.rs` then needs no change for keys. #252 also edits `live.rs`
and `kit.rs`; the hooks there are a few lines.

**Left out:** headings and text, live regions, named text entry, a remembered choice, touch.

## 5. Later slices

1. Headings and page text in the shared UI (`theme::type_role`), for macOS as well; new tree dumps.
2. Live regions for toasts and the launch wait.
3. Text entry: the text input element takes the focused field's name, description and error.
4. The choice is remembered and can be undone; measure, then decide on always on outside a session.
5. Disabled and modal carried through gpui and the kit; a dialog hides the page behind it.
6. Lists and grids: set size and position, scrolling to tiles that are not drawn yet.
7. The change offered upstream; the copy of gpui dropped.

**Needs a person with a real screen reader:** VoiceOver with Safari and with Chrome, NVDA with
Firefox and Chrome, then VoiceOver on iOS and TalkBack. Is the switch found unprompted? Do Home and
Library read in order, once? Does a tile open its page, and Play launch? Is a password never spoken?
Is End session reachable in a stream? Also by hand: frame times in a session with it on and off.
