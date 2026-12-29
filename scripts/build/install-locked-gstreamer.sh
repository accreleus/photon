#!/usr/bin/env bash
# scripts/build/install-locked-gstreamer.sh: install exactly the media runtime a release bundles.
#
#   scripts/build/install-locked-gstreamer.sh                   list what would be replaced
#   scripts/build/install-locked-gstreamer.sh --yes [FORMULA…]  do it, and install FORMULA… as well
#
# Every package of docs/licenses/gstreamer-macos-runtime.tsv, from the homebrew/core commit of the
# release lock (docs/licenses/gstreamer-macos-release-lock.json). A package installed at another
# version is removed first, because `brew install` does not downgrade; everything is downloaded before
# the first one goes. On a runner that GitHub hosts, a package at the locked version is replaced too: the image can
# have it from another bottle of that version, and a release bundles the locked bottles. The clone of homebrew/core
# is reset there. On any other machine, a self-hosted runner too, neither is done.
#
# What a run with --yes leaves behind on this machine:
#   - Homebrew itself updated.
#   - A full git clone of homebrew/core (over 1 GB; a normal Homebrew has none), checked out at the
#     lock's commit and not at its newest one.
#   - The packages of the table at the locked versions, for every other program that uses them too,
#     and any dependency of theirs that was missing or too old. The next `brew upgrade` moves them on.
#
# Back to a normal Homebrew: remove the clone, which removes no installed package, then upgrade.
#   brew untap homebrew/core
#   brew update && brew upgrade
# Or, if you keep a clone of homebrew/core on purpose (HOMEBREW_NO_INSTALL_FROM_API is set):
#   git -C "$(brew --repository homebrew/core)" checkout main
#   brew update && brew upgrade
#
# The release workflows and the CI jobs that need the runtime run this too.
# Self-test, with a stand-in for Homebrew: scripts/check/test-install-locked-gstreamer.sh.
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
# shellcheck source=scripts/lib/gstreamer-lock.sh
source "$REPO_ROOT/scripts/lib/gstreamer-lock.sh"
LOCK="$REPO_ROOT/docs/licenses/gstreamer-macos-release-lock.json"
TABLE="$REPO_ROOT/docs/licenses/gstreamer-macos-runtime.tsv"

YES=0
if [[ "${1:-}" == --yes ]]; then
    YES=1
    shift
elif [[ $# -gt 0 ]]; then
    echo "usage: $0 [--yes [formula...]]" >&2
    exit 2
fi

# Such a machine is thrown away after the job.
hosted=0
[[ "${GITHUB_ACTIONS:-}" != true || "${RUNNER_ENVIRONMENT:-}" != github-hosted ]] || hosted=1

problem="$(gstreamer_lock_read "$LOCK" "$TABLE")" || { echo "ERROR: $problem" >&2; exit 1; }
command -v brew >/dev/null 2>&1 || { echo "ERROR: Homebrew is not installed: https://brew.sh" >&2; exit 1; }

if differences="$(gstreamer_lock_compare "$TABLE" "$(brew list --versions)")"; then
    echo "==> the locked media runtime is already installed"
    [[ "$YES" == 1 ]] || exit 0
else
    echo "==> to install or replace:"
    echo "      ${differences//$'\n'/$'\n'      }"
fi
if [[ "$YES" != 1 ]]; then
    cat <<'TEXT'
    With --yes it also updates Homebrew, clones all of homebrew/core (over 1 GB) if there is no clone
    yet, and leaves that clone checked out at the release lock's commit. Other programs that use
    these packages get the locked versions too. To go back to a normal Homebrew afterwards:
      brew untap homebrew/core        # removes the clone, and no installed package
      brew update && brew upgrade
    or, if you keep a clone of homebrew/core on purpose:
      git -C "$(brew --repository homebrew/core)" checkout main
      brew update && brew upgrade
    Nothing changed. Run it with --yes to install the locked versions.
TEXT
    exit 0
fi

packages=() replace=()
while IFS=$'\t' read -r package want _ || [[ -n "$package" ]]; do
    [[ -n "$package" && "$package" != \#* ]] || continue
    packages+=("$package")
    have="$(brew list --versions "$package" 2>/dev/null || true)"
    [[ -z "$have" ]] && continue
    [[ "$have" == "$package $want" && "$hosted" == 0 ]] || replace+=("$package")
done <"$TABLE"

# Says what state a run that stops half way leaves, whatever stopped it.
stage="preparing"
stopped() {
    local status=$? left
    [[ "$stage" != finished ]] || return 0
    [[ "$status" != 0 ]] || status=1
    if [[ "$stage" == preparing ]]; then
        echo "ERROR: stopped before any package was removed or installed. Run it again." >&2
        exit "$status"
    fi
    left="$(gstreamer_lock_compare "$TABLE" "$(brew list --versions || true)" || true)"
    {
        if [[ -n "$left" ]]; then
            echo "ERROR: stopped while replacing packages. The media runtime is not complete now:"
            echo "      ${left//$'\n'/$'\n'      }"
        else
            echo "ERROR: brew failed, though every package of the media runtime is the locked one now."
        fi
        echo "    Run the same command again: it installs what is missing, and keeps what is downloaded."
    } >&2
    exit "$status"
}
trap stopped EXIT

# brew itself first: an older one cannot parse newer formulae ("unknown keyword"). This does not move
# the runtime, and nothing below updates anything again.
HOMEBREW_NO_INSTALL_FROM_API=1 brew update
export HOMEBREW_NO_AUTO_UPDATE=1 HOMEBREW_NO_INSTALL_FROM_API=1 HOMEBREW_NO_INSTALLED_DEPENDENTS_CHECK=1
# No question between removing and installing, and `brew uninstall` removes what it is told to only.
export HOMEBREW_NO_ASK=1 HOMEBREW_NO_AUTOREMOVE=1

commit="$(jq -r '.homebrew_core_commit' "$LOCK")"
brew tap homebrew/core --force
core="$(brew --repository homebrew/core)"
# Never with --depth: that makes a full clone shallow, and `brew update` refuses a shallow one.
git -C "$core" cat-file -e "$commit^{commit}" 2>/dev/null || git -C "$core" fetch origin "$commit"
if [[ "$hosted" == 1 ]]; then
    # A hosted image's checkout can carry changes of Homebrew's own, which would stop a checkout.
    git -C "$core" reset --hard "$commit"
    git -C "$core" clean -fdx
else
    if [[ -n "$(git -C "$core" status --porcelain)" ]]; then
        echo "ERROR: $core has local changes; commit or remove them first" >&2
        exit 1
    fi
    git -C "$core" checkout --detach "$commit"
fi

# Everything the install needs is downloaded while the old packages are still there.
downloads=("${packages[@]}" "$@")
missing="$(brew deps --union --missing "${downloads[@]}")"
while read -r package; do
    [[ -z "$package" ]] || downloads+=("$package")
done <<<"$missing"
brew fetch "${downloads[@]}"

stage="replacing"
if [[ ${#replace[@]} -gt 0 ]]; then
    echo "==> removing what is installed of: ${replace[*]}"
    # Homebrew remembers whether it uses its own curl and git or the system's, and looks again only when
    # one of those files changes. Its own need libraries that go here (openssl@4, pcre2): make it look.
    cache="$(brew --cache)"
    brew uninstall --ignore-dependencies --force "${replace[@]}"
    rm -rf "${cache:?}/tool-selection"
fi
brew install "${packages[@]}" "$@"
# `stopped` says which package it is, if one is still not the locked one.
gstreamer_lock_compare "$TABLE" "$(brew list --versions)" >/dev/null
stage="finished"
echo "==> installed the locked media runtime (${#packages[@]} packages, homebrew/core $commit)"
if [[ "$hosted" == 0 ]]; then
    echo "    $core stays checked out at that commit. Back to a normal Homebrew: brew untap homebrew/core"
fi
