#!/usr/bin/env bash
# Self-test of scripts/build/install-locked-gstreamer.sh --yes. Homebrew is a stand-in that records
# what it is asked, and homebrew/core a throwaway repository: nothing is installed, and the real
# Homebrew is never called. Needs git and jq.
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
tmp="$(mktemp -d "${TMPDIR:-/tmp}/photon-install-gstreamer.XXXXXX")"
trap 'rm -rf "$tmp"' EXIT
fail() {
    echo "ERROR: $*" >&2
    for file in calls out; do [[ ! -s "$tmp/$file" ]] || sed "s/^/    $file | /" "$tmp/$file" >&2; done
    exit 1
}
unset GITHUB_ACTIONS RUNNER_ENVIRONMENT GIT_DIR GIT_WORK_TREE GIT_INDEX_FILE
export GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_NOSYSTEM=1 GIT_ALLOW_PROTOCOL=file
export GIT_AUTHOR_NAME=test GIT_AUTHOR_EMAIL=test@example.invalid
export GIT_COMMITTER_NAME=test GIT_COMMITTER_EMAIL=test@example.invalid

# The upstream of homebrew/core. The locked commit has a parent and a child, so that both a shallow
# fetch and a checkout of the newest commit would show.
upstream="$tmp/upstream.git" work="$tmp/work" core="$tmp/homebrew-core"
git init -q --bare -b main "$upstream"
git -C "$upstream" config uploadpack.allowAnySHA1InWant true
git init -q -b main "$work"
commit() {
    echo "$1" >"$work/formula.rb"
    git -C "$work" add formula.rb
    git -C "$work" commit -qm "$1"
    git -C "$work" push -q "file://$upstream" main
}
commit older
commit locked
locked="$(git -C "$work" rev-parse HEAD)"
commit newer

# A copy of the installer beside a lock and a table of its own. The table's last line has no newline.
root="$tmp/photon"
mkdir -p "$root/scripts/build" "$root/scripts/lib" "$root/docs/licenses" "$tmp/bin"
cp "$REPO_ROOT/scripts/build/install-locked-gstreamer.sh" "$root/scripts/build/"
cp "$REPO_ROOT/scripts/lib/gstreamer-lock.sh" "$root/scripts/lib/"
write_lock() {
    cat >"$root/docs/licenses/gstreamer-macos-release-lock.json" <<JSON
{ "homebrew_core_commit": "$1",
  "bottles": { "gstreamer": { "version": "1.28.10", "revision": 2 },
               "libnice-gstreamer": { "version": "0.1.24", "revision": 0 } } }
JSON
}
write_lock "$locked"
sha="$(printf 'a%.0s' {1..64})"
rows="$(printf '%s\t%s\tX\thttps://example.invalid\t'"$sha"'\n' \
    gstreamer 1.28.10_2 libnice-gstreamer 0.1.24 openssl@4 4.1.1 srtp 2.8.3)"
printf '%s' "$rows" >"$root/docs/licenses/gstreamer-macos-runtime.tsv"

# The stand-in keeps the installed packages in a file. $BREW_FAILS names a command that fails; a
# failing install has put its first missing package in place before it stops, and `version` makes the
# install succeed with other versions than the table's.
cat >"$tmp/bin/brew" <<'BREW'
#!/usr/bin/env bash
set -euo pipefail
[[ "$1" == list || "$1" == --repository || "$1" == --cache ]] || echo "$*" >>"$T/calls"
# As Homebrew does: every call but these remembers the curl it chose, if none is remembered.
[[ "$1" == list || "$1" == --repository || -e "$T/cache/tool-selection/curl" ]] \
    || { mkdir -p "$T/cache/tool-selection"; echo "with $(awk '$1 == "openssl@4"' "$T/installed")" >"$T/cache/tool-selection/curl"; }
fails() { [[ "${BREW_FAILS:-}" == "$1" ]]; }
pinned() {
    [[ "$(git -C "$T/homebrew-core" rev-parse HEAD)" == "$LOCKED" ]] && return
    echo "$1 before homebrew/core is at the lock's commit" >&2
    exit 1
}
case "$1" in
    list)
        [[ "$2" == --versions ]]
        if [[ $# == 2 ]]; then cat "$T/installed"; else awk -v p="$3" '$1 == p { print; f = 1 } END { exit !f }' "$T/installed"; fi ;;
    --repository) echo "$T/homebrew-core" ;;
    --cache) echo "$T/cache" ;;
    update)
        if [[ "$(git -C "$T/homebrew-core" rev-parse --is-shallow-repository 2>/dev/null)" == true ]]; then
            echo "homebrew-core is a shallow clone" >&2
            exit 1
        fi ;;
    tap) [[ -d "$T/homebrew-core" ]] || git clone -q "file://$T/upstream.git" "$T/homebrew-core" ;;
    deps) pinned deps; echo libusrsctp ;;
    fetch) pinned fetch; if fails fetch; then echo "curl: (6) could not resolve host" >&2; exit 1; fi ;;
    uninstall)
        shift
        for package in "$@"; do
            [[ "$package" == --* ]] && continue
            awk -v p="$package" '$1 != p' "$T/installed" >"$T/installed.new"
            mv "$T/installed.new" "$T/installed"
        done
        if fails uninstall; then exit 1; fi ;;
    install)
        pinned install
        # Its own curl was remembered, and openssl@4, which that needs, is gone.
        if ! grep -q '^openssl@4 ' "$T/installed" && grep -q 'openssl@4' "$T/cache/tool-selection/curl"; then
            echo "curl: Library not loaded: libssl.4.dylib" >&2
            exit 1
        fi
        shift
        for package in "$@"; do
            awk -v p="$package" '$1 == p { f = 1 } END { exit !f }' "$T/installed" && continue
            version="$(awk -F '\t' -v p="$package" '$1 == p { print $2 }' "$T"/photon/docs/licenses/*.tsv)"
            if fails version; then version=9.9; fi
            echo "$package ${version:-1.0}" >>"$T/installed"
            if fails install; then exit 1; fi
        done ;;
    *) echo "the stand-in has no 'brew $1'" >&2; exit 1 ;;
esac
BREW
chmod +x "$tmp/bin/brew"
export T="$tmp" LOCKED="$locked" PATH="$tmp/bin:$PATH"

# Two packages at other versions (one of them the last row), one right, one missing, one unrelated.
drifted() { printf '%s\n' "gstreamer 1.28.9" "openssl@4 4.1.1" "srtp 2.8.1_1" "zlib 1.3" >"$tmp/installed"; }
install() { : >"$tmp/calls"; bash "$root/scripts/build/install-locked-gstreamer.sh" "$@" >"$tmp/out" 2>&1; }
calls() { cut -d ' ' -f 1 "$tmp/calls" | tr '\n' ' '; }
says() { grep -qF -- "$1" "$tmp/out" || fail "$2: the output does not say '$1'"; }
silent_on() { if grep -qF -- "$1" "$tmp/out"; then fail "$2: the output says '$1'"; fi; }
full_clone() {
    [[ "$(git -C "$core" rev-parse --is-shallow-repository)" == false ]] || fail "$1: homebrew/core is shallow now"
    [[ "$(git -C "$core" rev-parse HEAD)" == "$LOCKED" ]] || fail "$1: homebrew/core is not at the lock's commit"
}
runtime_is_locked() {
    printf '%s\n' "gstreamer 1.28.10_2" "libnice-gstreamer 0.1.24" "openssl@4 4.1.1" "srtp 2.8.3" "zlib 1.3" "$@" \
        | sort | cmp -s - <(sort "$tmp/installed") || fail "the installed packages are not the expected ones"
}

# Without --yes: nothing but the list, and what a run would leave behind.
drifted
install || fail "the list failed"
[[ ! -s "$tmp/calls" ]] || fail "the list asked brew for more than the installed packages"
says "gstreamer is 1.28.9, the release lock has 1.28.10_2" "the list"
says "srtp is 2.8.1_1, the release lock has 2.8.3" "the list"
says "clones all of homebrew/core" "the list"
says "brew untap homebrew/core" "the list"

# A run downloads everything, then removes, then installs. The clone stays whole, so a second run,
# and anybody's `brew update`, still works.
install --yes pkgconf || fail "the first run failed"
[[ "$(calls)" == "update tap deps fetch uninstall install " ]] || fail "the order of the calls is $(calls)"
grep -qx 'fetch gstreamer libnice-gstreamer openssl@4 srtp pkgconf libusrsctp' "$tmp/calls" \
    || fail "not every package and missing dependency was downloaded first"
grep -qx 'uninstall --ignore-dependencies --force gstreamer srtp' "$tmp/calls" \
    || fail "other packages were removed than the two at another version"
runtime_is_locked "pkgconf 1.0"
full_clone "the first run"
install --yes pkgconf || fail "the second run failed"
[[ "$(calls)" == "update tap deps fetch install " ]] || fail "a run with nothing to replace called $(calls)"
full_clone "the second run"

# Homebrew's own curl was in use, and the openssl@4 that it needs is replaced: Homebrew chooses again.
printf '%s\n' "openssl@4 4.1.0" "curl 8.24.0" "zlib 1.3" >"$tmp/installed"
rm -rf "$tmp/cache"
install --yes || fail "the run that replaced openssl@4 under Homebrew's own curl failed"
runtime_is_locked "curl 8.24.0"

# A lock newer than the clone: its commit is fetched, and the clone stays whole.
commit relocked
LOCKED="$(git -C "$work" rev-parse HEAD)"
write_lock "$LOCKED"
drifted
install --yes || fail "the run with a commit the clone did not have failed"
runtime_is_locked
full_clone "a fetched commit"
install --yes || fail "the run after a fetched commit failed"
full_clone "the run after a fetched commit"

# The network drops: before anything is removed, nothing is.
drifted
if BREW_FAILS=fetch install --yes; then fail "a failed download passed"; fi
[[ "$(calls)" == "update tap deps fetch " ]] || fail "after a failed download it called $(calls)"
grep -qx "gstreamer 1.28.9" "$tmp/installed" || fail "a failed download removed a package"
says "before any package was removed" "a failed download"

# A failure after that names what is not there, and the next run repairs it.
if BREW_FAILS=install install --yes; then fail "a failed install passed"; fi
says "The media runtime is not complete now" "a failed install"
says "srtp is not installed, the release lock has 2.8.3" "a failed install"
silent_on "  gstreamer is not installed" "a failed install, for the package it did install"
says "Run the same command again" "a failed install"
install --yes || fail "the run after a failed install failed"
runtime_is_locked
drifted
if BREW_FAILS=uninstall install --yes; then fail "a failed removal passed"; fi
says "  gstreamer is not installed" "a failed removal"
drifted
if BREW_FAILS=version install --yes; then fail "a runtime that is not the locked one passed"; fi
says "  gstreamer is 9.9, the release lock has 1.28.10_2" "another version than the lock's"

# Changes in the clone are somebody's: refused, before anything is removed. Only a runner that GitHub hosts, which
# sets exactly these two values, resets it; a self-hosted one is somebody's machine.
for values in ": " "1:github-hosted" "false:github-hosted" ":github-hosted" "true:" "true:self-hosted"; do
    drifted
    echo mine >"$core/mine.rb"
    if GITHUB_ACTIONS="${values%%:*}" RUNNER_ENVIRONMENT="${values#*:}" install --yes; then fail "'$values': changes in the clone passed"; fi
    says "has local changes" "'$values'"
    [[ -f "$core/mine.rb" ]] || fail "'$values' deleted a file in the clone"
    grep -qx "gstreamer 1.28.9" "$tmp/installed" || fail "'$values' removed a package"
    # Without such changes, a package at the locked version stays there.
    rm "$core/mine.rb"
    GITHUB_ACTIONS="${values%%:*}" RUNNER_ENVIRONMENT="${values#*:}" install --yes || fail "the run with '$values' failed"
    grep -qx 'uninstall --ignore-dependencies --force gstreamer srtp' "$tmp/calls" || fail "'$values' replaced a package at the locked version"
done
drifted
echo mine >"$core/mine.rb"
GITHUB_ACTIONS=true RUNNER_ENVIRONMENT=github-hosted install --yes || fail "the run in GitHub Actions failed"
# There the package at the locked version goes too: it can be from another bottle.
grep -qx 'uninstall --ignore-dependencies --force gstreamer openssl@4 srtp' "$tmp/calls" \
    || fail "GitHub Actions did not replace every installed package of the table"
[[ ! -e "$core/mine.rb" ]] || fail "GitHub Actions kept a change in the clone"
runtime_is_locked
full_clone "GitHub Actions"

echo "==> media runtime installer checks PASSED"
