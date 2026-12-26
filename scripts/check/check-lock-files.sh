#!/usr/bin/env bash
# scripts/check/check-lock-files.sh — what no Cargo.lock of this repository may have.
#
#   scripts/check/check-lock-files.sh [<Cargo.lock>...]     (default: every one that git knows)
#
#   - a crate from the two GPL-3.0 directories of gpui's repository, `rdsd2pcm` and `vst3-sys`, also
#     those there with a licence of their own (`dsd-reader`, `vst3-com` and its macros, the example
#     `again`), or `nih-plug`, the one crate that can use `vst3-sys`. Refused by name, because a lock
#     file does not have the folder. cargo checks out the whole repository, and compiles only what is
#     in the lock (docs/adr/0009-gpui-fork.md)
#   - more than one `gpui`, under upstream's name or its own: the types of two do not fit together
#   - crates of Photon's fork at more than one revision
#   - crates of upstream's repository beside those of the fork, but for `block`, which is pinned on its
#     own: a `[patch]` line that is missing brings in a second copy of some crates, not always of `gpui`
#
# Self-test: scripts/check/test-check-lock-files.sh.
# Needs no Cargo and no toolchain. cargo-about refuses a GPL crate too, but only when a build makes its
# notices.
set -euo pipefail

cd "$(dirname "${BASH_SOURCE[0]}")/../.."

die() { echo "check-lock-files: $*" >&2; exit 1; }

if [[ $# == 0 ]]; then
    locks=()
    while IFS= read -r lock; do locks+=("$lock"); done < <(git ls-files -- Cargo.lock '*/Cargo.lock')
    for expected in Cargo.lock shells/photon/Cargo.lock shells/photon-web/Cargo.lock; do
        [[ " ${locks[*]-} " == *" $expected "* ]] || die "git does not list $expected"
    done
    set -- "${locks[@]}"
fi

for lock in "$@"; do
    text="$(tr -d '\r' <"$lock")" # a checkout can have CRLF line ends
    has() { printf '%s\n' "$text" | grep -E "$@"; }
    has -c '^name = "' >/dev/null || die "$lock: no crate in it"
    if found="$(has '^name = "((sotf-)?(rdsd2pcm|dsd[-_]reader|vst3[-_].*|nih[-_]plug.*)|sotf-again)"$')"; then
        die "$lock has a crate that Photon does not take: $found"
    fi
    [[ "$(has -c '^name = "(sotf-gpui-toolkit-)?gpui"$')" -le 1 ]] || die "$lock has more than one gpui"
    revisions="$(printf '%s\n' "$text" |
        sed -n 's|^source = "git+https://github.com/accreleus/sotf-3rdparties\([^"]*\)"$|\1|p' | sort -u)"
    [[ "$(grep -c . <<<"$revisions")" -le 1 ]] || die "$lock has the fork at more than one revision: $revisions"
    if [[ -n "$revisions" ]]; then
        beside="$(printf '%s\n' "$text" | awk -F'"' '
            /^name = / { name = $2 }
            /^source = "git\+https:\/\/github\.com\/pierreaubert\/sotf-3rdparties[.?#"]/ && name != "block" { printf " %s", name }')"
        [[ -z "$beside" ]] || die "$lock has crates of upstream's repository beside the fork's:$beside"
    fi
done
echo "lock files: ok ($#)"
