#!/usr/bin/env bash
# scripts/web/build-play.sh — the /play document (#23): Photon's GPUI player for the browser, in
# the layout Quasar's control plane serves (accreleus/quasar#1766).
#
#   scripts/web/build-play.sh [--out DIR] [--debug] [--fixtures] [--fake-engine] [--names]
#                             [--single-thread]
#
# Writes a web root fragment to DIR (default target/play-web, under the repo):
#
#   DIR/play.html                     the document (no-cache; no inline script)
#   DIR/play/THIRD-PARTY-NOTICES.txt  third-party Rust crate notices (cargo-about, wasm32)
#   DIR/play/*-OFL.txt                SIL OFL 1.1 texts for the bundled fonts
#   DIR/play/assets/<name>-<hash>.*   everything it loads, content-hashed (immutable), each .js,
#                                     .wasm and .ttf with precompressed .br and .gz siblings
#
# Copy DIR's contents into the server's web root (beside the React app's index.html), or serve
# DIR with scripts/web/serve-play.py.
#
# The build is threaded: core's player runs on a Web Worker over shared memory, so the module is
# built with atomics, and std is rebuilt for that (`-Z build-std`) on the pinned stable toolchain
# with RUSTC_BOOTSTRAP=1 (no nightly toolchain; docs/web/README.md has why and what it costs).
# --debug     an unoptimised build (no wasm-opt), for stack traces
# --fixtures  also compile the fixed screen states (`/play?fixture=NAME`), for the browser checks
#             and the measurements; never for a release
# --fake-engine  core's fake media engine (launch, loader, session overlays against fake-quasar,
#             no video): the `web-check` profile (release optimisation with debug assertions), into
#             target/play-web-check by default; never for a release
# --names     keep the wasm name section (function names in a stack trace), for diagnosis
# --single-thread  no atomics, no build-std (into target/play-web-single by default): for the
#             threaded/single-threaded measurement only; the live player needs threads
#
# Needs: the wasm32-unknown-unknown target and the llvm-tools component (its llvm-ar indexes
# ring's C objects, which Apple's ar cannot) for the pinned toolchain, wasm-bindgen-cli at the
# lock's wasm-bindgen version, binaryen's wasm-opt (release), brotli and gzip, node (tests),
# and cargo-about >= 0.9 (`cargo install cargo-about --locked --features cli`) for notices.
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
CRATE="$REPO_ROOT/shells/photon-web"
TOOLCHAIN="${PHOTON_RUST_TOOLCHAIN:-1.100.0}"
OUT="$REPO_ROOT/target/play-web"
WASM_BROTLI_BUDGET_BYTES=2621440 # 2.5 MiB
PROFILE=release
FEATURES=()
FIXTURES_FLAG=0
FAKE=0
THREADS=1
NAMES=()

while [ $# -gt 0 ]; do
    case "$1" in
        --out) OUT="$2"; shift 2 ;;
        --debug) PROFILE=debug; shift ;;
        --fixtures) FEATURES+=(--features fixtures); FIXTURES_FLAG=1; shift ;;
        --single-thread) THREADS=0; shift ;;
        --names) NAMES=(-g); shift ;;
        --fake-engine) FEATURES+=(--features fake-engine); FAKE=1; shift ;;
        -h|--help) sed -n '2,35p' "$0"; exit 0 ;;
        *) echo "unknown argument: $1" >&2; exit 2 ;;
    esac
done

die() { echo "build-play: $*" >&2; exit 1; }

# The fake engine needs debug assertions (photon refuses it otherwise): `web-check` unless
# --debug, and never into the default (shippable) output.
if [ "$FAKE" = 1 ]; then
    [ "$PROFILE" = release ] && PROFILE=web-check
    [ "$OUT" = "$REPO_ROOT/target/play-web" ] && OUT="$REPO_ROOT/target/play-web-check"
fi

# --- tools -------------------------------------------------------------------------------------
grep -qx wasm32-unknown-unknown < <(rustup target list --installed --toolchain "$TOOLCHAIN") ||
    die "no wasm32-unknown-unknown for $TOOLCHAIN: rustup target add wasm32-unknown-unknown --toolchain $TOOLCHAIN"
LOCKED_BINDGEN="$(awk '/^name = "wasm-bindgen"$/ { getline; gsub(/version = |"/, ""); print; exit }' "$CRATE/Cargo.lock")"
command -v wasm-bindgen >/dev/null || die "wasm-bindgen-cli $LOCKED_BINDGEN is not installed (cargo install wasm-bindgen-cli --version $LOCKED_BINDGEN --locked)"
HAVE_BINDGEN="$(wasm-bindgen --version | awk '{ print $2 }')"
[ "$HAVE_BINDGEN" = "$LOCKED_BINDGEN" ] || die "wasm-bindgen-cli is $HAVE_BINDGEN, the lock has $LOCKED_BINDGEN"
if [ "$PROFILE" != debug ]; then command -v wasm-opt >/dev/null || die "binaryen's wasm-opt is not installed"; fi
BROTLI_MODE=""
if command -v brotli >/dev/null 2>&1; then
    BROTLI_MODE=cli
elif python3 -c "import brotli" >/dev/null 2>&1; then
    BROTLI_MODE=python
else
    die "brotli is not installed (need the brotli CLI or python3's brotli module)"
fi
command -v node >/dev/null || die "node is not installed (the bootstrap's tests)"
command -v python3 >/dev/null || die "python3 is not installed (generating /play chrome tokens)"
[ "$PROFILE" != release ] || cargo about --version >/dev/null 2>&1 ||
    die "cargo-about is required for play/THIRD-PARTY-NOTICES.txt (install: cargo install cargo-about --locked --features cli)"

# ring's C is compiled for wasm32 by clang; Apple's ar cannot index wasm objects, so the archive
# would have no symbol table. Use LLVM's when the toolchain has one (llvm-tools), else Homebrew's.
if [ -z "${AR_wasm32_unknown_unknown:-}" ]; then
    for ar in "$(rustc +"$TOOLCHAIN" --print sysroot)/lib/rustlib/$(rustc +"$TOOLCHAIN" -vV | sed -n 's/^host: //p')/bin/llvm-ar" \
              /opt/homebrew/opt/llvm/bin/llvm-ar /usr/local/opt/llvm/bin/llvm-ar "$(command -v llvm-ar || true)"; do
        if [ -n "$ar" ] && [ -x "$ar" ]; then export AR_wasm32_unknown_unknown="$ar"; break; fi
    done
fi

# --- the bootstrap's own tests -----------------------------------------------------------------
node --test "$CRATE/web/routes.test.mjs" "$CRATE/web/startup.test.mjs" "$CRATE/web/playout.test.mjs" "$CRATE/web/present-dedup.test.mjs" "$CRATE/web/media.test.mjs" "$CRATE/web/wt-media.test.mjs" "$CRATE/web/wt.test.mjs" >/dev/null || die "the page scripts' tests failed (node --test shells/photon-web/web/*.test.mjs)"

# --- compile -----------------------------------------------------------------------------------
CARGO_FLAGS=(--locked --target wasm32-unknown-unknown --lib)
case "$PROFILE" in
    release) CARGO_FLAGS+=(--release) ;;
    web-check) CARGO_FLAGS+=(--profile web-check) ;;
esac
# Strip host/CI home-directory prefixes from embedded panic-location strings (#171).
# Pass flags via CARGO_ENCODED_RUSTFLAGS (0x1f-separated) so a $HOME containing spaces stays one
# rustc argument without Cargo splitting it on whitespace, while preserving and appending to any
# caller-supplied $CARGO_ENCODED_RUSTFLAGS or $RUSTFLAGS.
EXTRA_RUSTFLAGS=()
if [ -n "${HOME:-}" ]; then
    EXTRA_RUSTFLAGS+=("--remap-path-prefix=${HOME}=.")
fi
if [ "$THREADS" = 1 ]; then
    grep -q '^rust-src' < <(rustup component list --installed --toolchain "$TOOLCHAIN") ||
        die "no rust-src for $TOOLCHAIN (std is rebuilt with atomics): rustup component add rust-src --toolchain $TOOLCHAIN"
    TARGET_DIR="$CRATE/target/threads"
    # Shared memory the page and its workers import; 1 GiB at most (the browser reserves it
    # lazily). The TLS and heap exports are what wasm-bindgen's thread support needs.
    EXTRA_RUSTFLAGS+=(
        -C "target-feature=+atomics,+bulk-memory,+mutable-globals"
        -C link-arg=--shared-memory
        -C link-arg=--max-memory=1073741824
        -C link-arg=--import-memory
        -C link-arg=--export=__wasm_init_tls
        -C link-arg=--export=__tls_size
        -C link-arg=--export=__tls_align
        -C link-arg=--export=__tls_base
        -C link-arg=--export=__heap_base
    )
    # std built with atomics: `-Z build-std` on the pinned stable compiler.
    export RUSTC_BOOTSTRAP=1
    CARGO_FLAGS+=(-Z "build-std=std,panic_abort" --target-dir "$TARGET_DIR")
else
    TARGET_DIR="$CRATE/target/single"
    [ "$OUT" = "$REPO_ROOT/target/play-web" ] && OUT="$REPO_ROOT/target/play-web-single"
    CARGO_FLAGS+=(--no-default-features --target-dir "$TARGET_DIR")
fi
RUSTFLAGS_ARR=()
if [ -n "${CARGO_ENCODED_RUSTFLAGS+x}" ]; then
    # Set (even empty) wins over RUSTFLAGS, as it does for cargo.
    if [ -n "$CARGO_ENCODED_RUSTFLAGS" ]; then
        IFS=$'\x1f' read -r -a RUSTFLAGS_ARR <<< "$CARGO_ENCODED_RUSTFLAGS"
    fi
elif [ -n "${RUSTFLAGS:-}" ]; then
    # Cargo splits RUSTFLAGS on ASCII whitespace.
    read -r -a RUSTFLAGS_ARR <<< "$RUSTFLAGS"
fi
# The `+` forms keep bash 3.2 (macOS) quiet under `set -u` when an array is empty.
RUSTFLAGS_ARR+=(${EXTRA_RUSTFLAGS[@]+"${EXTRA_RUSTFLAGS[@]}"})
CARGO_ENCODED_RUSTFLAGS="$(IFS=$'\x1f'; printf '%s' ${RUSTFLAGS_ARR[@]+"${RUSTFLAGS_ARR[*]}"})"
export CARGO_ENCODED_RUSTFLAGS
echo "==> cargo build ($PROFILE, $([ "$THREADS" = 1 ] && echo threaded || echo single-threaded)${FEATURES[*]:+, ${FEATURES[*]}})"
(cd "$CRATE" && cargo +"$TOOLCHAIN" build "${CARGO_FLAGS[@]}" ${FEATURES[@]+"${FEATURES[@]}"})
WASM_IN="$TARGET_DIR/wasm32-unknown-unknown/$PROFILE/photon_web.wasm"

STAGE="$(mktemp -d "${TMPDIR:-/tmp}/play-web.XXXXXX")"
trap 'rm -rf "$STAGE"' EXIT

echo "==> wasm-bindgen"
wasm-bindgen --target web --no-typescript --out-dir "$STAGE" --out-name photon "$WASM_IN"
if [ "$PROFILE" != debug ]; then
    echo "==> wasm-opt -Oz"
    OPT_FEATURES=(--enable-bulk-memory --enable-nontrapping-float-to-int --enable-sign-ext
        --enable-mutable-globals --enable-reference-types --enable-multivalue)
    [ "$THREADS" = 1 ] && OPT_FEATURES+=(--enable-threads)
    wasm-opt -Oz "${OPT_FEATURES[@]}" ${NAMES[@]+"${NAMES[@]}"} \
        "$STAGE/photon_bg.wasm" -o "$STAGE/photon_bg.opt.wasm"
    mv "$STAGE/photon_bg.opt.wasm" "$STAGE/photon_bg.wasm"
fi

# --- lay out play/ -----------------------------------------------------------------------------
hash_of() { shasum -a 256 "$1" | cut -c1-16; }

rm -rf "$OUT/play" "$OUT/play.html"
ASSETS="$OUT/play/assets"
mkdir -p "$ASSETS"

WASM_NAME="photon-$(hash_of "$STAGE/photon_bg.wasm").wasm"
cp "$STAGE/photon_bg.wasm" "$ASSETS/$WASM_NAME"
# The glue's default wasm URL (relative to itself) is never used: the bootstrap passes the hashed
# one. Point it at the hashed name anyway, so nothing asks for a file that is not there.
sed "s#photon_bg\.wasm#$WASM_NAME#g" "$STAGE/photon.js" > "$STAGE/glue.js"
GLUE_NAME="photon-$(hash_of "$STAGE/glue.js").js"
cp "$STAGE/glue.js" "$ASSETS/$GLUE_NAME"

sed -e "s#@GLUE@#/play/assets/$GLUE_NAME#g" "$CRATE/web/worker.js" > "$STAGE/worker.js"
WORKER_NAME="worker-$(hash_of "$STAGE/worker.js").js"
cp "$STAGE/worker.js" "$ASSETS/$WORKER_NAME"

# The faces the canvas draws with (src/fonts.rs): photon's own, and IBM Plex Sans for the body.
FONT_URLS=()
FONT_PRELOADS=""
for face in "$REPO_ROOT"/shells/photon/resources/fonts/{Sora-Regular,Sora-SemiBold,GeistMono-Regular,GeistMono-Medium,GeistMono-SemiBold,Michroma-Regular}.ttf \
            "$CRATE"/assets/fonts/IBMPlexSans-{Regular,SemiBold}.ttf; do
    [ -f "$face" ] || die "no font $face"
    name="font-$(basename "$face" .ttf)-$(hash_of "$face").ttf"
    cp "$face" "$ASSETS/$name"
    FONT_URLS+=("/play/assets/$name")
    FONT_PRELOADS+="<link rel=\"preload\" href=\"/play/assets/$name\" as=\"fetch\" crossorigin>"
done

ROUTES_NAME="routes-$(hash_of "$CRATE/web/routes.js").js"
STARTUP_NAME="startup-$(hash_of "$CRATE/web/startup.js").js"
# The WebTransport path, loaded by media.js only for a session planned onto it.
WT_MEDIA_NAME="wt-media-$(hash_of "$CRATE/web/wt-media.js").js"
cp "$CRATE/web/wt-media.js" "$ASSETS/$WT_MEDIA_NAME"
sed -e "s#@WT_MEDIA@#/play/assets/$WT_MEDIA_NAME#g" "$CRATE/web/wt.js" > "$STAGE/wt.js"
WT_NAME="wt-$(hash_of "$STAGE/wt.js").js"
cp "$STAGE/wt.js" "$ASSETS/$WT_NAME"
PLAYOUT_NAME="playout-$(hash_of "$CRATE/web/playout.js").js"
cp "$CRATE/web/playout.js" "$ASSETS/$PLAYOUT_NAME"
PRESENT_DEDUP_NAME="present-dedup-$(hash_of "$CRATE/web/present-dedup.js").js"
cp "$CRATE/web/present-dedup.js" "$ASSETS/$PRESENT_DEDUP_NAME"
sed -e "s#@WT@#/play/assets/$WT_NAME#g" -e "s#@PLAYOUT@#/play/assets/$PLAYOUT_NAME#g" \
    -e "s#@PRESENT_DEDUP@#/play/assets/$PRESENT_DEDUP_NAME#g" "$CRATE/web/media.js" > "$STAGE/media.js"
MEDIA_NAME="media-$(hash_of "$STAGE/media.js").js"
cp "$STAGE/media.js" "$ASSETS/$MEDIA_NAME"
cp "$CRATE/web/routes.js" "$ASSETS/$ROUTES_NAME"
cp "$CRATE/web/startup.js" "$ASSETS/$STARTUP_NAME"

if [ "$FIXTURES_FLAG" = 1 ]; then
    REPORT_SED=(-e '/@DEV_REPORT_START@/d' -e '/@DEV_REPORT_END@/d')
else
    REPORT_SED=(-e '/@DEV_REPORT_START@/,/@DEV_REPORT_END@/d')
fi

sed -e "s#@GLUE@#/play/assets/$GLUE_NAME#g" -e "s#@WASM@#/play/assets/$WASM_NAME#g" \
    -e "s#@ROUTES@#/play/assets/$ROUTES_NAME#g" -e "s#@STARTUP@#/play/assets/$STARTUP_NAME#g" \
    -e "s#@WORKER@#/play/assets/$WORKER_NAME#g" \
    -e "s#@FIXTURES@#$FIXTURES_FLAG#g" -e "s#@THREADS@#$THREADS#g" \
    -e "s#@MEDIA@#/play/assets/$MEDIA_NAME#g" \
    -e "s#@FONTS@#${FONT_URLS[*]}#g" "${REPORT_SED[@]}" "$CRATE/web/bootstrap.js" > "$STAGE/bootstrap.js"
BOOT_NAME="bootstrap-$(hash_of "$STAGE/bootstrap.js").js"
cp "$STAGE/bootstrap.js" "$ASSETS/$BOOT_NAME"

PLAY_TOKENS="$(python3 "$REPO_ROOT/scripts/web/play_tokens.py" --css)"
sed -e "s#@GLUE@#/play/assets/$GLUE_NAME#g" -e "s#@WASM@#/play/assets/$WASM_NAME#g" \
    -e "s#@BOOTSTRAP@#/play/assets/$BOOT_NAME#g" -e "s#@FONT_PRELOADS@#$FONT_PRELOADS#g" \
    -e "s|@PLAY_TOKENS@|$PLAY_TOKENS|g" \
    "$CRATE/web/play.html" > "$OUT/play.html"

# Nothing may be left unfilled, and nothing may be inline script.
! grep -q '@[A-Z_]*@' "$OUT/play.html" "$ASSETS/$BOOT_NAME" "$ASSETS/$WORKER_NAME" \
    "$ASSETS/$MEDIA_NAME" "$ASSETS/$WT_NAME" || die "an unfilled placeholder is left"
if grep -qv ' src=' < <(grep -i '<script' "$OUT/play.html"); then die "play.html has an inline script"; fi
# Production bundles must never ship dev-only hooks (`devsignal` or `__dev/`).
if [ "$FIXTURES_FLAG" = 0 ] && [ "$FAKE" = 0 ]; then
    if grep -rnE 'devsignal|__dev/' "$OUT/play.html" "$ASSETS"/*.js >&2; then
        die "production output contains dev-only hook (devsignal or __dev/)"
    fi
fi

# --- third-party notices and font licences -----------------------------------------------------
# Only the shippable (release) build carries the generated notices; a --debug or fixtures build
# skips them, so cargo-about is not needed to iterate. The font licences are always copied.
if [ "$PROFILE" = release ]; then
    echo "==> third-party notices"
    bash "$REPO_ROOT/scripts/release/third-party-notices.sh" --web "$OUT/play/THIRD-PARTY-NOTICES.txt"
else
    echo "==> third-party notices skipped ($PROFILE build is not shippable)"
fi
for licence in Sora-OFL.txt GeistMono-OFL.txt Michroma-OFL.txt; do
    [ -f "$REPO_ROOT/docs/licenses/$licence" ] || die "no font licence $REPO_ROOT/docs/licenses/$licence"
    cp "$REPO_ROOT/docs/licenses/$licence" "$OUT/play/$licence"
done
[ -f "$CRATE/assets/fonts/IBMPlexSans-LICENSE.txt" ] || die "no font licence $CRATE/assets/fonts/IBMPlexSans-LICENSE.txt"
cp "$CRATE/assets/fonts/IBMPlexSans-LICENSE.txt" "$OUT/play/IBMPlexSans-OFL.txt"

compress_brotli() {
    local src="$1" dst="$2"
    if [ "$BROTLI_MODE" = cli ]; then
        brotli -q 11 -f -o "$dst" "$src"
    else
        python3 -c 'import brotli, pathlib, sys; pathlib.Path(sys.argv[2]).write_bytes(brotli.compress(pathlib.Path(sys.argv[1]).read_bytes(), quality=11))' "$src" "$dst"
    fi
}

echo "==> precompress"
for file in "$ASSETS"/*.js "$ASSETS"/*.wasm "$ASSETS"/*.ttf; do
    compress_brotli "$file" "$file.br"
    gzip -9 -n -k -f "$file"
done

# --- report and size budget --------------------------------------------------------------------
size() { wc -c < "$1" | tr -d ' '; }
printf '%-40s %12s %12s %12s\n' file raw gzip brotli
for file in "$ASSETS"/*.wasm "$ASSETS"/*.js "$ASSETS"/*.ttf; do
    printf '%-40s %12s %12s %12s\n' "$(basename "$file")" "$(size "$file")" "$(size "$file.gz")" "$(size "$file.br")"
done
WASM_BR_BYTES="$(size "$ASSETS/$WASM_NAME.br")"
echo "build-play: wasm brotli size: $WASM_BR_BYTES bytes (budget: $WASM_BROTLI_BUDGET_BYTES bytes, 2.5 MiB)"
if [ "$PROFILE" != debug ] && [ "$WASM_BR_BYTES" -gt "$WASM_BROTLI_BUDGET_BYTES" ]; then
    die "brotli-compressed wasm ($WASM_BR_BYTES bytes) exceeds budget of $WASM_BROTLI_BUDGET_BYTES bytes (2.5 MiB)"
fi
echo "build-play: wrote $OUT (play.html, play/assets/, play/THIRD-PARTY-NOTICES.txt, play/*-OFL.txt)"
