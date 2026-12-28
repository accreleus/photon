#!/usr/bin/env bash
# scripts/check/check-photon-web.sh — the browser build (shells/photon-web, #23).
#
#   scripts/check/check-photon-web.sh
#
#   0. third_party/: every crate has PHOTON.md + LICENSE, and PHOTON.md names each changed file
#      (first, so that no other failure hides it)
#   0a. the lock files: one gpui, and nothing Photon does not take from its repository
#   0b. every character of the app's own text is in a font the build ships (check-web-glyphs.py)
#   1. rustfmt --check
#   2. clippy -D warnings for wasm32-unknown-unknown, threaded (the shipped build: atomics, so
#      RUSTC_BOOTSTRAP=1 for the vendored wasm_thread's feature gate) with `fixtures`
#   2b. the browser's crates in Photon's fork of gpui (`check-photon-web-fork.sh`)
#   3. the bootstrap's route and token tests (node --test)
#   4. serve-play.py compiles and passes its tests
#   5. the third-party notices check passes its tests
#   6. the rules of the two browser checks pass their tests (no browser; the checks themselves,
#      scripts/web/check-play-drawing.mjs and check-play-a11y.mjs, are run by hand on a Mac)
# scripts/check/check-core-wasm.sh covers core and the shell's model for the same target;
# scripts/web/build-play.sh is the full build.
set -euo pipefail

: "${CARGO_INCREMENTAL:=0}"
export CARGO_INCREMENTAL

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
TOOLCHAIN="${PHOTON_RUST_TOOLCHAIN:-1.100.0}"
CRATE="$REPO_ROOT/shells/photon-web"

echo "==> [photon-web 0] third_party records and licences"
python3 -B "$REPO_ROOT/scripts/check/check-third-party-docs.py"
python3 -B "$REPO_ROOT/scripts/check/test_check_third_party_docs.py"

echo "==> [photon-web 0a] lock files"
bash "$REPO_ROOT/scripts/check/test-check-lock-files.sh"
bash "$REPO_ROOT/scripts/check/check-lock-files.sh"

echo "==> [photon-web 0b] every character the app draws is in a font this build ships"
(cd "$REPO_ROOT" && python3 -B -m unittest "$REPO_ROOT/scripts/check/test_check_web_glyphs.py")
python3 -B "$REPO_ROOT/scripts/check/check-web-glyphs.py"

echo "==> [photon-web 1] rustfmt"
(cd "$CRATE" && cargo +"$TOOLCHAIN" fmt -- --check)

echo "==> [photon-web 2] clippy, wasm32-unknown-unknown, threaded, fixtures"
(cd "$CRATE" && RUSTC_BOOTSTRAP=1 cargo +"$TOOLCHAIN" clippy --locked --target wasm32-unknown-unknown \
    --features fixtures --target-dir "$CRATE/target/check" -- -D warnings)

echo "==> [photon-web 2b] the fork's part: its rules on the host, and the code that asks them"
bash "$REPO_ROOT/scripts/check/check-photon-web-fork.sh"
mkdir -p "$CRATE/target/check"

echo "==> [photon-web 2c] the rejoin record's rule, on the host"
rustc +"$TOOLCHAIN" --edition 2024 --test -A dead_code \
    "$CRATE/src/rejoin.rs" -o "$CRATE/target/check/rejoin_tests"
"$CRATE/target/check/rejoin_tests"

echo "==> [photon-web 2d] what the page tells of its sign-in, on the host"
rustc +"$TOOLCHAIN" --edition 2024 --test -A dead_code \
    "$CRATE/src/sign_in.rs" -o "$CRATE/target/check/sign_in_tests"
"$CRATE/target/check/sign_in_tests"

echo "==> [photon-web 3] bootstrap tests"
node --test "$CRATE/web/routes.test.mjs" "$CRATE/web/startup.test.mjs" "$CRATE/web/playout.test.mjs" "$CRATE/web/present-dedup.test.mjs" "$CRATE/web/media.test.mjs" "$CRATE/web/wt-media.test.mjs" "$CRATE/web/wt.test.mjs"

echo "==> [photon-web 4] serve-play.py, play_tokens.py, and chrome colour check"
python3 -c "import ast, sys; ast.parse(open(sys.argv[1]).read())" "$REPO_ROOT/scripts/web/play_tokens.py"
python3 -c "import ast, sys; ast.parse(open(sys.argv[1]).read())" "$REPO_ROOT/scripts/web/serve-play.py"
(cd "$REPO_ROOT" && python3 -m unittest "$REPO_ROOT/scripts/web/test_serve_play.py")

echo "==> [photon-web 5] third-party notices tests"
(cd "$REPO_ROOT" && python3 -B -m unittest "$REPO_ROOT/scripts/release/test_check_third_party_notices.py")
(cd "$REPO_ROOT" && python3 -B -m unittest "$REPO_ROOT/scripts/release/test_embedded_notices.py")
(cd "$REPO_ROOT" && python3 -B -m unittest "$REPO_ROOT/scripts/release/test_rust_std.py")
(cd "$REPO_ROOT" && python3 -B -m unittest "$REPO_ROOT/scripts/release/test_notice_sweep.py")

echo "==> [photon-web 6] the rules of the two browser checks"
node --test "$REPO_ROOT/scripts/web/play-drawing/rules.test.mjs" "$REPO_ROOT/scripts/web/play-a11y/rules.test.mjs"
echo "photon-web: ok"
