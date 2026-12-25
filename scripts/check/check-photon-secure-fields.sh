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
#      every enable is given back. macOS only. One more test makes the real system calls and is
#      ignored here: `<the gpui_macos test binary> secure_input --ignored`
#   3. the macOS shell tells its backend how to learn that a secure text field has focus
#      (`set_secure_text_input_source`): a backend that is never told treats every field as an
#      ordinary one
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

if [[ "$(uname -s)" == "Darwin" ]]; then
    backend="$(test_binary gpui_macos <<<"$messages")"
    [[ -x "$backend" ]] || { echo "check-photon-secure-fields: no gpui_macos test binary" >&2; exit 1; }
    echo "==> [secure fields 2] the macOS backend's secure event input guard"
    "$backend" secure_input::
    # The window's code asks these rules where it decides: a call removed there would still
    # pass the tests of the rules themselves.
    for rule in input_method_gets_key_first answers_text input_source_to_restore \
        forced_source_is_settled modifiers_before_key; do
        grep -q "secure_input::$rule(" "$REPO_ROOT/third_party/gpui_macos/src/window.rs" || {
            echo "check-photon-secure-fields: window.rs does not ask secure_input::$rule" >&2
            exit 1
        }
    done
else
    echo "==> [secure fields 2] skipped: the macOS backend is built on macOS only"
fi

echo "==> [secure fields 3] the macOS shell sets its backend's source"
wired() {
    grep -Eq "^[[:space:]]*$2::set_secure_text_input_source\(" "$REPO_ROOT/$1" || {
        echo "check-photon-secure-fields: $1 does not call $2::set_secure_text_input_source" >&2
        exit 1
    }
}
wired shells/photon/src/main.rs gpui_macos

echo "photon secure fields: ok"
