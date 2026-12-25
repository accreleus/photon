#!/usr/bin/env bash
# Sourced, not executed: does the development GStreamer match the one Photon ships?
#
# The local gate builds and tests against Homebrew's GStreamer, and a release bundles the version
# in docs/licenses/gstreamer-macos-release-lock.json. When the two differ, a green gate says
# nothing about what ships. scripts/check/test-gstreamer-lock.sh tests this file.

# gstreamer_lock_compare <lock.json> <gstreamer version> <libnice version>
# Prints one line per component that is not the locked version and returns 1; silent and 0 when
# both match. Compares upstream versions: a Homebrew revision rebuilds the same source.
gstreamer_lock_compare() {
    local lock="$1" gstreamer="$2" libnice="$3" want_gstreamer want_libnice differs=0
    want_gstreamer="$(jq -er '.bottles.gstreamer.version' "$lock" 2>/dev/null)" || want_gstreamer=""
    want_libnice="$(jq -er '.bottles["libnice-gstreamer"].version' "$lock" 2>/dev/null)" || want_libnice=""
    if [[ -z "$want_gstreamer" || -z "$want_libnice" ]]; then
        echo "cannot read the GStreamer and libnice versions from $lock"
        return 1
    fi
    if [[ "$gstreamer" != "$want_gstreamer" ]]; then
        echo "GStreamer ${gstreamer:-(not installed)} is installed, the release lock is $want_gstreamer"
        differs=1
    fi
    if [[ "$libnice" != "$want_libnice" ]]; then
        echo "libnice ${libnice:-(not installed)} is installed, the release lock is $want_libnice"
        differs=1
    fi
    return "$differs"
}

# gstreamer_lock_gate <lock.json> <gstreamer version> <libnice version>
# The gate's decision. Returns 0 on a match. On a difference it says what differs and how to
# install the locked version, and returns 1, unless PHOTON_ALLOW_GSTREAMER_DRIFT=1: then it warns,
# sets GSTREAMER_LOCK_DRIFT to one line for the gate's summary, and returns 0.
GSTREAMER_LOCK_DRIFT=""
gstreamer_lock_gate() {
    local lock="$1" differences commit
    GSTREAMER_LOCK_DRIFT=""
    if differences="$(gstreamer_lock_compare "$@")"; then
        echo "    GStreamer $2 and libnice $3 are the release lock's"
        return 0
    fi
    if [[ "${PHOTON_ALLOW_GSTREAMER_DRIFT:-0}" == 1 ]]; then
        # shellcheck disable=SC2034 # read by the gate's summary
        GSTREAMER_LOCK_DRIFT="${differences//$'\n'/; }"
        echo "    WARNING: PHOTON_ALLOW_GSTREAMER_DRIFT=1: this run does not test what ships:" >&2
        echo "      ${differences//$'\n'/$'\n'      }" >&2
        return 0
    fi
    commit="$(jq -r '.homebrew_core_commit // "(no commit in the lock)"' "$lock" 2>/dev/null || true)"
    {
        echo "ERROR: the development GStreamer is not the one Photon ships:"
        echo "      ${differences//$'\n'/$'\n'      }"
        cat <<HELP
    Install the locked version. While Homebrew still serves it:
      brew update && brew upgrade gstreamer libnice libnice-gstreamer
    Once Homebrew has moved on, install from the locked homebrew/core commit:
      brew tap homebrew/core --force
      git -C "\$(brew --repository homebrew/core)" fetch --depth=1 origin $commit
      git -C "\$(brew --repository homebrew/core)" checkout --detach $commit
      brew uninstall --ignore-dependencies gstreamer libnice libnice-gstreamer
      HOMEBREW_NO_AUTO_UPDATE=1 HOMEBREW_NO_INSTALL_FROM_API=1 brew install gstreamer libnice-gstreamer
    In an emergency only: PHOTON_ALLOW_GSTREAMER_DRIFT=1 runs the gate anyway and says so in its
    last line.
HELP
    } >&2
    return 1
}
