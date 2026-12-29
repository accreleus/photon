#!/usr/bin/env bash
# Self-test of `interface` in scripts/lib/own-library.sh, with which the builds of libnice and libintl are compared
# with Homebrew's libraries: a folder that the loader would search has to show. Needs macOS and its command-line tools.
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
# shellcheck source=scripts/lib/own-library.sh
source "$REPO_ROOT/scripts/lib/own-library.sh"
tmp="$(mktemp -d "${TMPDIR:-/tmp}/photon-own-library.XXXXXX")"
trap 'rm -rf "$tmp"' EXIT

echo 'int answer(void) { return 42; }' >"$tmp/a.c"
build() { clang -dynamiclib -install_name @rpath/a.dylib -Wl,-headerpad_max_install_names -o "$1" "${@:2}" "$tmp/a.c"; }
build "$tmp/a.dylib"
build "$tmp/b.dylib" -Wl,-rpath,/opt/homebrew/lib -Wl,-rpath,"/a folder/lib"
interface "$tmp/a.dylib" >"$tmp/a"
interface "$tmp/b.dylib" >"$tmp/b"
grep -qx 'exports T _answer' "$tmp/a" || fail "the exported function does not show"
[[ -z "$(rpaths "$tmp/a.dylib")" ]] || fail "a library without search paths has some"
[[ "$(grep '^looks in ' "$tmp/b")" == $'looks in /a folder/lib\nlooks in /opt/homebrew/lib' ]] || fail "the two search paths do not show"
grep -v '^looks in ' "$tmp/b" | cmp - "$tmp/a" || fail "something else than the search paths differs"
# As build-libnice-macos.sh takes them out.
rpaths "$tmp/b.dylib" >"$tmp/folders"
while IFS= read -r folder; do install_name_tool -delete_rpath "$folder" "$tmp/b.dylib" 2>/dev/null; done <"$tmp/folders"
interface "$tmp/b.dylib" | cmp - "$tmp/a" || fail "without them the interface is not the same"
echo "==> own library checks PASSED"
