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
     `gpui/test-support` and do not run from Photon's workspace).

5. **`Input`: the primary selection on Linux (password managers, 2026-11-30).** On X11 and
   Wayland (`cfg(any(target_os = "linux", target_os = "freebsd"))`) a middle click pastes the
   primary selection where it lands (focusing the field and placing the cursor as a left click
   does; newlines dropped from a single-line field), and a drag or double-click selection is
   offered as the primary selection (never a password field's). Other platforms are unchanged.
   Photon also turns on the existing `select_all_on_ctrl` where Ctrl is the primary modifier.

## Dropping it

When the toolkit carries both changes, delete the `[patch]` entry and this directory, move the
`rev` to that commit (with the Rust toolchain it needs), and run the gates. Until then, moving the
`rev` means re-vendoring this crate from the new commit and re-applying the delta.

## Upstream report (not filed)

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
