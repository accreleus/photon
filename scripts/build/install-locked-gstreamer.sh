#!/usr/bin/env bash
# scripts/build/install-locked-gstreamer.sh: install exactly the media runtime a release bundles.
#
#   scripts/build/install-locked-gstreamer.sh                   list what would be replaced
#   scripts/build/install-locked-gstreamer.sh --yes [FORMULA…]  do it, and install FORMULA… as well
#
# Every package of docs/licenses/gstreamer-macos-runtime.tsv, from the homebrew/core commit of the
# release lock (docs/licenses/gstreamer-macos-release-lock.json). A package installed at another
# version is removed first, because `brew install` does not downgrade; other software on the machine
# that uses it gets the locked version. The next `brew upgrade` moves them on again.
#
# The release workflows and the CI jobs that need the runtime run this too.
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
    echo "    Nothing changed. Run it with --yes to install the locked versions."
    exit 0
fi

# brew itself first: an older one cannot parse newer formulae ("unknown keyword"). This does not move
# the runtime, and nothing below updates anything again.
HOMEBREW_NO_INSTALL_FROM_API=1 brew update
export HOMEBREW_NO_AUTO_UPDATE=1 HOMEBREW_NO_INSTALL_FROM_API=1 HOMEBREW_NO_INSTALLED_DEPENDENTS_CHECK=1

commit="$(jq -r '.homebrew_core_commit' "$LOCK")"
brew tap homebrew/core --force
core="$(brew --repository homebrew/core)"
git -C "$core" fetch --depth=1 origin "$commit"
if [[ -n "${GITHUB_ACTIONS:-}" ]]; then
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

packages=()
while IFS=$'\t' read -r package want _; do
    [[ -n "$package" && "$package" != \#* ]] || continue
    packages+=("$package")
    have="$(brew list --versions "$package" 2>/dev/null || true)"
    if [[ -n "$have" && "$have" != "$package $want" ]]; then
        echo "==> replacing $have with $want"
        brew uninstall --ignore-dependencies --force "$package"
    fi
done <"$TABLE"
brew install "${packages[@]}" "$@"

if ! differences="$(gstreamer_lock_compare "$TABLE" "$(brew list --versions)")"; then
    echo "ERROR: the installed media runtime is still not the release lock's:" >&2
    echo "      ${differences//$'\n'/$'\n'      }" >&2
    exit 1
fi
echo "==> installed the locked media runtime (${#packages[@]} packages, homebrew/core $commit)"
