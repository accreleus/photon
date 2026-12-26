#!/usr/bin/env bash
# scripts/check/test-check-lock-files.sh — self-test of check-lock-files.sh, on lock files made here.
# Needs no Cargo and no toolchain.
set -euo pipefail

cd "$(dirname "${BASH_SOURCE[0]}")/../.."
work="$(mktemp -d "${TMPDIR:-/tmp}/lock-files.XXXXXX")"
trap 'rm -rf "$work"' EXIT
lock="$work/Cargo.lock"
FORK=git+https://github.com/accreleus/sotf-3rdparties
UPSTREAM=git+https://github.com/pierreaubert/sotf-3rdparties

crate() { printf '\n[[package]]\nname = "%s"\nversion = "1.0.0"\nsource = "%s"\n' "$1" "${2:-$FORK?rev=a#a}"; }
good() { printf 'version = 4\n'; crate sotf-gpui-toolkit-gpui; crate sotf-gpui-toolkit-gpui-web; }
passes() {
    scripts/check/check-lock-files.sh "$lock" >"$work/out" 2>&1 ||
        { echo "test-check-lock-files: $1 is refused: $(cat "$work/out")" >&2; exit 1; }
}
refused() { # <what> <words of the message>
    if scripts/check/check-lock-files.sh "$lock" >"$work/out" 2>&1; then
        echo "test-check-lock-files: $1 passes" >&2
        exit 1
    fi
    grep -Fq "$2" "$work/out" || { echo "test-check-lock-files: $1: $(cat "$work/out")" >&2; exit 1; }
}
crlf() { awk '{ printf "%s\r\n", $0 }' "$lock" >"$work/crlf" && mv "$work/crlf" "$lock"; }

good >"$lock"; passes "a good lock file"
crlf; passes "a good lock file with CRLF line ends"
for name in rdsd2pcm sotf-rdsd2pcm sotf-dsd-reader vst3-sys sotf-vst3-sys sotf-vst3-com \
    sotf-vst3-com-macros sotf-vst3-com-macros-support sotf-again sotf-nih_plug sotf-nih_plug_derive; do
    { good; crate "$name"; } >"$lock"; refused "$name" "does not take: name = \"$name\""
    crlf; refused "$name, CRLF" "does not take: name = \"$name\""
done
for name in gpui sotf-gpui-toolkit-gpui; do
    { good; crate "$name" registry+x; } >"$lock"; refused "a second gpui, $name" "more than one gpui"
    crlf; refused "a second gpui, $name, CRLF" "more than one gpui"
done
{ good; crate sotf-oo7 "$FORK?rev=b#b"; } >"$lock"; refused "a second revision" "more than one revision"
crlf; refused "a second revision, CRLF" "more than one revision"
for source in "$UPSTREAM#c" "$UPSTREAM?rev=c#c" "$UPSTREAM.git#c"; do
    { good; crate sotf-gpui-toolkit-gpui-wgpu "$source"; } >"$lock"
    refused "a crate of $source beside the fork" "beside the fork's: sotf-gpui-toolkit-gpui-wgpu"
    crlf; refused "a crate of $source beside the fork, CRLF" "beside the fork's: sotf-gpui-toolkit-gpui-wgpu"
done
{ good; crate block "$UPSTREAM?rev=d#d"; } >"$lock"; passes "upstream's block beside the fork"
{ printf 'version = 4\n'; crate sotf-gpui-toolkit-gpui "$UPSTREAM#c"; crate sotf-oo7 "$UPSTREAM#c"; } >"$lock"
passes "upstream alone, as the native builds have it"
: >"$lock"; refused "an empty lock file" "no crate in it"
rm "$lock"; refused "a missing lock file" "No such file"

echo "lock files self-test: ok"
