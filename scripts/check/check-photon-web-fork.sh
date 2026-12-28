#!/usr/bin/env bash
# scripts/check/check-photon-web-fork.sh — what `/play` relies on in Photon's fork of gpui
# (docs/adr/0009-gpui-fork.md), without a browser.
#
#   scripts/check/check-photon-web-fork.sh
#
# Reads the fork's source where cargo has it: the checkout of the revision that
# `shells/photon-web/Cargo.lock` pins. cargo downloads it first when it is not there. A crate that is
# not found, or is not from the fork, fails; so does a file that is missing.
#
#   1. where `gpui`, `gpui_web` and `gpui_wgpu` are
#   2. no std clock in them (`check-web-clock.sh` with their folders; without arguments it reads what
#      is in this repository)
#   3. the web backend's rules for a composition, for its hidden text element and for what a screen
#      reader finds (`src/composition.rs`, `src/secure_mirror.rs`, `src/a11y_mirror.rs`): plain `std`,
#      compiled and run on the host
#      The files of both crates that have tests are listed here, those that nothing runs too: a new
#      one fails until it is run or listed
#   4. the places in the web backend that ask these rules, and in gpui those that a screen reader needs:
#      a call removed there would still pass the tests of the rules themselves
#
# That there is one `gpui`, and nothing of the fork that Photon does not use, is read from the lock
# files (`check-lock-files.sh`). Run by `check-photon-web.sh`.
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
TOOLCHAIN="${PHOTON_RUST_TOOLCHAIN:-1.100.0}"
CRATE="$REPO_ROOT/shells/photon-web"
# shellcheck source=scripts/lib/some-tests.sh
source "$REPO_ROOT/scripts/lib/some-tests.sh"

die() { echo "check-photon-web-fork: $*" >&2; exit 1; }

echo "==> [web fork 1] the fork's source, at the revision the lock pins"
metadata="$(cd "$CRATE" && cargo +"$TOOLCHAIN" metadata --locked --format-version 1 \
    --filter-platform wasm32-unknown-unknown)"
crate_folder() {
    printf '%s' "$metadata" | python3 -c '
import json, sys
name, fork = sys.argv[1:]
found = [p for p in json.load(sys.stdin)["packages"] if p["name"] == name]
if len(found) != 1 or not (found[0]["source"] or "").startswith(f"git+{fork}?rev="):
    sys.exit(f"{name}: expected one, from {fork}, and got " + str([p["source"] for p in found]))
print(found[0]["manifest_path"].removesuffix("/Cargo.toml"))
' "$1" https://github.com/accreleus/sotf-3rdparties
}
gpui="$(crate_folder sotf-gpui-toolkit-gpui)"
gpui_web="$(crate_folder sotf-gpui-toolkit-gpui-web)"
gpui_wgpu="$(crate_folder sotf-gpui-toolkit-gpui-wgpu)"
for file in "$gpui_web"/src/{a11y,a11y_mirror,composition,events,ime_mirror,secure_mirror,window}.rs \
    "$gpui/src/window.rs" "$gpui_wgpu/src/gpui_wgpu.rs"; do
    [[ -s "$file" ]] || die "no $file"
done
echo "$gpui_web"
echo "$gpui_wgpu"

echo "==> [web fork 2] no std clock"
bash "$REPO_ROOT/scripts/check/check-web-clock.sh" "$gpui_web/src" "$gpui_wgpu/src"

echo "==> [web fork 3] the web backend's rules, on the host"
out="$CRATE/target/check"
mkdir -p "$out"
rustc +"$TOOLCHAIN" --edition 2024 --test -A dead_code \
    "$gpui_web/src/composition.rs" -o "$out/composition_tests"
some_tests "$out/composition_tests"
rustc +"$TOOLCHAIN" --edition 2024 --test -A dead_code \
    "$gpui_web/src/secure_mirror.rs" -o "$out/secure_mirror_tests"
some_tests "$out/secure_mirror_tests"
rustc +"$TOOLCHAIN" --edition 2024 --test -A dead_code \
    "$gpui_web/src/a11y_mirror.rs" -o "$out/a11y_mirror_tests"
some_tests "$out/a11y_mirror_tests"
# `check-tests-have-a-gate.py` reads this repository, so it does not see the tests in the fork. Run above:
# a11y_mirror.rs, composition.rs and secure_mirror.rs. The others are upstream's own and are not built here.
with_tests="$(cd "$gpui_web/.." && grep -rlE '#\[([a-z_]+::)*(test|wasm_bindgen_test)[](]' \
    "${gpui_web##*/}/src" "${gpui_wgpu##*/}/src" | LC_ALL=C sort)"
known="gpui_web/src/a11y_mirror.rs
gpui_web/src/canvas_fallback.rs
gpui_web/src/canvas_size.rs
gpui_web/src/composition.rs
gpui_web/src/events.rs
gpui_web/src/glyph_cache.rs
gpui_web/src/run_replacements.rs
gpui_web/src/secure_mirror.rs
gpui_wgpu/src/cosmic_text_system.rs
gpui_wgpu/src/wgpu_context.rs
gpui_wgpu/src/wgpu_renderer.rs"
[[ "$with_tests" == "$known" ]] || die "the files with tests in the fork are not those listed here. In only one of the two:
$(printf '%s\n' "$known" "$with_tests" | sort | uniq -u)"

echo "==> [web fork 4] the code that asks the rules"
# asks <file> <text> [<number of lines that have it, at least>]
asks() {
    [[ "$(grep -Fc "$2" "$gpui_web/src/$1")" -ge "${3:-1}" ]] ||
        die "gpui_web's $1 does not have $2${3:+ in $3 places}"
}
# A composition: which input it began in, and whether a key, an edit or an update is still its own.
asks events.rs "composition::key_is_the_compositions("
asks events.rs "composition::is_shortcut("
# A key press carries its character, also one of several bytes.
asks events.rs "composition::key_is_a_character("
asks events.rs "Composition::started(this.focused_text_input())" 2
asks events.rs "composition::input_is_the_compositions(&event.input_type())" 2
asks events.rs "this.composition.replace(Composition::Idle).applies()"
asks window.rs "self.composition.get().with_focus_on(focused)"
asks window.rs "crate::composition::left_in_place("
asks window.rs "self.composition.set(Composition::Dropped)"
# The hidden text element of a secure text field.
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
grep -Fq "self.schedule_ime_mirror_sync();" \
    < <(grep -A12 -F "pub(crate) fn focus_ime_mirror" "$gpui_web/src/events.rs") ||
    die "gpui_web's focus_ime_mirror schedules no sync"
# An edit in the element is read with what the rule says of the element at that moment.
grep -Fq "this.ime_mirror.is_as_blur_left_it(event.is_trusted())" \
    < <(grep -A3 -F "let edit = element_edit(" "$gpui_web/src/events.rs") ||
    die "gpui_web's events.rs does not ask is_as_blur_left_it"
asks ime_mirror.rs "stand_in("
# The element in use is emptied before another one takes its place.
emptied="$(grep -n -m1 -F "self.ime_mirror.clear();" "$gpui_web/src/window.rs" | cut -d: -f1 || true)"
changed="$(grep -n -m1 -F "self.ime_mirror.set_kind(kind);" "$gpui_web/src/window.rs" | cut -d: -f1 || true)"
[[ -n "$emptied" && -n "$changed" && "$emptied" -lt "$changed" ]] ||
    die "gpui_web's window.rs does not empty the element before it changes"

# A screen reader: a password field's value goes through the rule, and gpui gives the backend its
# callbacks and hears the presses. Upstream compiles both out for wasm.
asks a11y.rs "field_value(secure, node.value())"
asks a11y.rs "node.role() == Role::PasswordInput" 2
asks window.rs "self.inner.accessibility_init(callbacks);"
asks window.rs "self.inner.accessibility_update(tree_update);"
for line in "if !accessibility_force_disabled {" "pub(crate) fn handle_a11y_action("; do
    before="$(grep -B3 -F "$line" "$gpui/src/window.rs" || true)"
    [[ -n "$before" ]] || die "gpui's window.rs does not have $line"
    [[ "$before" != *"#[cfg("* ]] || die "gpui's window.rs has a condition on $line"
done

echo "photon-web fork: ok"
