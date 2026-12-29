#!/usr/bin/env bash
# scripts/check/check-photon-secure-fields.sh — secure text fields, without a window or a browser.
#
#   scripts/check/check-photon-secure-fields.sh
#
# The vendored crates are outside the Cargo workspaces, so the gates' `cargo test` does not run
# their unit tests. This does, for what a secure text field (a password field) guarantees
# (`third_party/gpui_ui_kit/src/input/secure.rs` has the rule):
#
#   1. the kit's input (`third_party/gpui_ui_kit`, `input::`): the rule for a secure field,
#      no edit history, buffers overwritten, the flag a backend reads
#   2. the macOS backend's secure event input guard (`third_party/gpui_macos`, `secure_input::`):
#      every enable is given back; and its rule for a composition and what the input context
#      is told (`composition::`). macOS only. One more test makes the real system calls and is
#      ignored here: `<the gpui_macos test binary> secure_input --ignored`.
#      It also runs the backend's reading of a key from the installed keyboard layouts
#      (`key_text::`, a dead key carries no character) and checks the two places that use it
#   3. the web backend's rules for its hidden text element (`third_party/gpui_web`,
#      `src/secure_mirror.rs`): plain `std`, compiled and run on the host with `rustc`
#   4. each shell tells its backend how to learn that a secure text field has focus
#      (`set_secure_text_input_source`): a backend that is never told treats every field as an
#      ordinary one
#   5. the iOS backend's rules for its native text input (`third_party/gpui_ios`, `text_field::`,
#      with the rest of its unit tests) and the iOS app's text fields over real ones
#      (`shells/photon/apple-mobile/tests/text_fields.rs`), on the build machine, with no
#      simulator. macOS only
#
# Steps 1 and 2 build the test binaries together with the shell's (its `snapshots` feature turns
# on `gpui`'s `test-support`, which the kit's other tests need) and run only the two above: the
# shell's own tests draw, and are `check-photon-macos.sh`'s.
set -euo pipefail

: "${CARGO_INCREMENTAL:=0}"
export CARGO_INCREMENTAL

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
SHELL_DIR="$REPO_ROOT/shells/photon"
TOOLCHAIN="${PHOTON_RUST_TOOLCHAIN:-1.100.0}"

# The test binary Cargo built for the library target `$1`, from its JSON messages on stdin.
test_binary() {
    python3 -c '
import json, sys
found = ""
for line in sys.stdin:
    try:
        message = json.loads(line)
    except ValueError:
        continue
    if (message.get("reason") == "compiler-artifact"
            and message.get("profile", {}).get("test")
            and message.get("target", {}).get("name") == sys.argv[1]
            and message.get("executable")):
        found = message["executable"]
print(found)
' "$1"
}

if [[ "$(uname -s)" == "Darwin" ]]; then
    packages=(-p photon -p gpui-ui-kit -p sotf-gpui-toolkit-gpui-macos)
else
    packages=(-p photon -p gpui-ui-kit)
fi

echo "==> [secure fields 1] build the kit's and the backend's unit tests"
messages="$(cd "$SHELL_DIR" && cargo +"$TOOLCHAIN" test --locked "${packages[@]}" \
    --features photon/snapshots --lib --no-run --message-format=json)"

kit="$(test_binary gpui_ui_kit <<<"$messages")"
[[ -x "$kit" ]] || { echo "check-photon-secure-fields: no gpui_ui_kit test binary" >&2; exit 1; }
echo "==> [secure fields 1] the kit's input"
"$kit" input::
# The field's focus-out listener is what tells the flag that focus left: the tests of the flag
# itself would pass without the call.
grep -Fq "secure::note_focus_out(" "$REPO_ROOT/third_party/gpui_ui_kit/src/input.rs" || {
    echo "check-photon-secure-fields: the kit's input.rs does not call secure::note_focus_out" >&2
    exit 1
}

if [[ "$(uname -s)" == "Darwin" ]]; then
    backend="$(test_binary gpui_macos <<<"$messages")"
    [[ -x "$backend" ]] || { echo "check-photon-secure-fields: no gpui_macos test binary" >&2; exit 1; }
    echo "==> [secure fields 2] the macOS backend's secure event input guard"
    "$backend" secure_input::
    echo "==> [secure fields 2] the macOS backend's rule for a composition and its input context"
    "$backend" composition::
    echo "==> [secure fields 2] the macOS backend's reading of a key from the installed layouts"
    "$backend" key_text::
    "$backend" events::typing_modifier_tests::
    # The key handler asks which key is a dead one: without the question a dead key would go
    # to the text input before GPUI, and the tests of the reading would still pass.
    grep -Fq "crate::events::is_dead_key(native_event)" \
        "$REPO_ROOT/third_party/gpui_macos/src/window.rs" || {
        echo "check-photon-secure-fields: window.rs does not ask events::is_dead_key" >&2
        exit 1
    }
    # And a keystroke takes its character from that reading, so a dead key has none.
    grep -Fq "key_char = key_text_for(native_event.keyCode(), mods).typed();" \
        "$REPO_ROOT/third_party/gpui_macos/src/events.rs" || {
        echo "check-photon-secure-fields: events.rs does not take key_char from the key's reading" >&2
        exit 1
    }
    # The window's code asks these rules where it decides: a call removed there would still
    # pass the tests of the rules themselves.
    mac_window="$REPO_ROOT/third_party/gpui_macos/src/window.rs"
    for call in "composition.tells_now(" "composition.restriction_changed()" \
        "composition.discarded()" "input_context_is_out_of_date()" \
        "with_input_handler(&*view, |input_handler| input_handler.unmark_text())" \
        "|| key_down_event.keystroke.key_char.is_none()" \
        "if secure_field_focused && !tell_context {" "} else if told.forced_unsettled && !switch_pending {"; do
        grep -Fq "$call" "$mac_window" || {
            echo "check-photon-secure-fields: window.rs does not ask $call" >&2
            exit 1
        }
    done
    # The key's own handling tells the context before the key goes to it.
    grep -A1 -F "if tell_context {" "$mac_window" |
        grep -Fq "apply_secure_input_context(&window_state, false);" || {
        echo "check-photon-secure-fields: window.rs does not tell the context before a key" >&2
        exit 1
    }
    # Every change of the focused text input tells the context, so that no accent menu stays open
    # for the next field (PHOTON.md, item 8), in the two places that hear of it. A dead key right
    # after it is not lost: its own handling tells the context first (above). What the context
    # allows is said to have changed in one place only.
    [[ "$(grep -Fc "if secure_changed || focus_moved {" "$mac_window")" == 2 &&
        "$(grep -Fc "let focus_moved = lock.composition.focus_is(" "$mac_window")" == 2 &&
        "$(grep -Fc "composition.restriction_changed()" "$mac_window")" == 1 ]] || {
        echo "check-photon-secure-fields: window.rs does not tell the context of every change of focus" >&2
        exit 1
    }
    for rule in input_method_gets_key_first answers_text input_source_to_restore \
        restores_input_source forgets_input_source keeps_remembered_source \
        forced_source_is_settled modifiers_before_key; do
        grep -q "secure_input::$rule(" "$REPO_ROOT/third_party/gpui_macos/src/window.rs" || {
            echo "check-photon-secure-fields: window.rs does not ask secure_input::$rule" >&2
            exit 1
        }
    done
else
    echo "==> [secure fields 2] skipped: the macOS backend is built on macOS only"
fi

echo "==> [secure fields 3] the web backend's rules for its hidden text element"
out="$REPO_ROOT/shells/photon-web/target/secure-mirror"
mkdir -p "$out"
rustc +"$TOOLCHAIN" --edition 2024 --test -A dead_code \
    "$REPO_ROOT/third_party/gpui_web/src/secure_mirror.rs" -o "$out/secure_mirror_tests"
"$out/secure_mirror_tests"
# The browser's code asks these rules where it decides: a call removed there would still pass
# the tests of the rules themselves.
asks() {
    grep -Fq "$2" "$REPO_ROOT/third_party/gpui_web/src/$1" || {
        echo "check-photon-secure-fields: gpui_web's $1 does not have $2" >&2
        exit 1
    }
}
asks events.rs "element_edit("
asks events.rs "ime_mirror.empty_while_away()"
asks window.rs "ime_mirror.empty_while_away()"
asks window.rs "sync_writes_element("
asks ime_mirror.rs "sync_writes_element("
asks ime_mirror.rs "window_is_here("
asks ime_mirror.rs "still_as_blur_left_it("
asks ime_mirror.rs "self.as_blur_left_it.set(self.window_is_away())"
asks ime_mirror.rs "!window_is_here(document_has_focus, page_shown, self.is_focused())"
# The backend's own focus call puts the password element in step: no `focus` event of the
# window is heard for it.
grep -A12 -F "pub(crate) fn focus_ime_mirror" "$REPO_ROOT/third_party/gpui_web/src/events.rs" |
    grep -Fq "self.schedule_ime_mirror_sync();" || {
    echo "check-photon-secure-fields: gpui_web's focus_ime_mirror schedules no sync" >&2
    exit 1
}
# An edit in the element is read with what the rule says of the element at that moment.
grep -A3 -F "let edit = element_edit(" "$REPO_ROOT/third_party/gpui_web/src/events.rs" |
    grep -Fq "this.ime_mirror.is_as_blur_left_it(event.is_trusted())" || {
    echo "check-photon-secure-fields: gpui_web's events.rs does not ask is_as_blur_left_it" >&2
    exit 1
}
asks ime_mirror.rs "stand_in("
# The element in use is emptied before another one takes its place.
web_window="$REPO_ROOT/third_party/gpui_web/src/window.rs"
emptied="$(grep -n -m1 -F "self.ime_mirror.clear();" "$web_window" | cut -d: -f1)"
changed="$(grep -n -m1 -F "self.ime_mirror.set_kind(kind);" "$web_window" | cut -d: -f1)"
[[ -n "$emptied" && -n "$changed" && "$emptied" -lt "$changed" ]] || {
    echo "check-photon-secure-fields: gpui_web's window.rs does not empty the element before it changes" >&2
    exit 1
}

echo "==> [secure fields 4] each shell sets its backend's source"
wired() {
    grep -Eq "^[[:space:]]*$2::set_secure_text_input_source\(" "$REPO_ROOT/$1" || {
        echo "check-photon-secure-fields: $1 does not call $2::set_secure_text_input_source" >&2
        exit 1
    }
}
wired shells/photon/src/main.rs gpui_macos
wired shells/photon-web/src/lib.rs gpui_web
wired shells/photon/apple-mobile/src/lib.rs gpui_ios

if [[ "$(uname -s)" == "Darwin" ]]; then
    echo "==> [secure fields 5] the iOS backend's rules and the iOS app's text fields"
    (cd "$SHELL_DIR" && cargo +"$TOOLCHAIN" test --locked -p gpui-ios -p photon-apple-mobile \
        --lib --test text_fields)
else
    echo "==> [secure fields 5] skipped: the iOS backend's tests run on macOS only"
fi

echo "photon secure fields: ok"
