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
#
# Step 1 builds the kit's test binary together with the shell's (its `snapshots` feature turns
# on `gpui`'s `test-support`, which the kit's other tests need) and runs only the kit's: the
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

packages=(-p photon -p gpui-ui-kit)

echo "==> [secure fields 1] build the kit's unit tests"
messages="$(cd "$SHELL_DIR" && cargo +"$TOOLCHAIN" test --locked "${packages[@]}" \
    --features photon/snapshots --lib --no-run --message-format=json)"

kit="$(test_binary gpui_ui_kit <<<"$messages")"
[[ -x "$kit" ]] || { echo "check-photon-secure-fields: no gpui_ui_kit test binary" >&2; exit 1; }
echo "==> [secure fields 1] the kit's input"
"$kit" input::

echo "photon secure fields: ok"
