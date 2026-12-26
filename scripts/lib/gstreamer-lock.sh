#!/usr/bin/env bash
# Sourced, not executed: is the installed Homebrew media runtime the one Photon ships?
#
# A release bundles the packages of docs/licenses/gstreamer-macos-runtime.tsv, installed from the
# homebrew/core commit in docs/licenses/gstreamer-macos-release-lock.json. A build or a test against
# anything else says nothing about what ships. Used by the local gate
# (scripts/check/check-photon-macos.sh), by the release check
# (scripts/release/verify-gstreamer-release-toolchain.sh) and by the installer
# (scripts/build/install-locked-gstreamer.sh), and of the built app by
# scripts/build/photon-macos-app.sh. Self-test: scripts/check/test-gstreamer-lock.sh.

# gstreamer_lock_read <lock.json> <runtime.tsv>
# Silent and 0 when both files can be read, are complete, and agree on GStreamer and libnice.
# Otherwise says what is wrong with which file, and returns 1.
gstreamer_lock_read() {
    local lock="$1" table="$2" rows formula want
    command -v jq >/dev/null 2>&1 || { echo "jq is not installed, and the release lock is JSON: brew install jq"; return 1; }
    [[ -r "$lock" ]] || { echo "the release lock cannot be read: $lock"; return 1; }
    [[ -r "$table" ]] || { echo "the runtime table cannot be read: $table"; return 1; }
    if ! jq -e '(.homebrew_core_commit | type == "string" and test("^[0-9a-f]{40}$"))
        and all(.bottles.gstreamer, .bottles["libnice-gstreamer"];
            (.version | type == "string" and length > 0) and (.revision | type == "number"))' \
        "$lock" >/dev/null 2>&1; then
        echo "the release lock is malformed (homebrew_core_commit, or a bottle's version or revision): $lock"
        return 1
    fi
    # The names become arguments of `brew`, so nothing that could be an option or a path passes.
    if ! rows="$(LC_ALL=C awk -F '\t' '/^#/ || /^$/ { next }
        NF != 5 || $1 !~ /^[a-z0-9][a-z0-9@._+-]*$/ || $2 == "" || $5 !~ /^[0-9a-f]+$/ || length($5) != 64 { bad = 1 }
        { n++ } END { if (bad || n == 0) exit 1; print n }' "$table")" || [[ -z "$rows" ]]; then
        echo "the runtime table is malformed (each row: package, version, licence, source, SHA-256): $table"
        return 1
    fi
    for formula in gstreamer libnice-gstreamer; do
        want="$(jq -r --arg f "$formula" \
            '.bottles[$f] | .version + (if .revision == 0 then "" else "_\(.revision)" end)' "$lock")"
        if [[ "$(awk -F '\t' -v p="$formula" '$1 == p { print $2 }' "$table")" != "$want" ]]; then
            echo "the release lock and the runtime table disagree on $formula (the lock has $want)"
            return 1
        fi
    done
}

# gstreamer_lock_compare <runtime.tsv> <output of `brew list --versions`>
# Every row, version and Homebrew revision: one line per package that is not exactly the locked one,
# and 1; silent and 0 when all are. Several installed versions of a package are a difference too,
# because which of them a build finds is not in the list.
gstreamer_lock_compare() {
    local table="$1" installed="$2" package want have differs=0
    while IFS=$'\t' read -r package want _ || [[ -n "$package" ]]; do # a last line may lack its newline
        [[ -n "$package" && "$package" != \#* ]] || continue
        have="$(awk -v p="$package" '$1 == p { $1 = ""; sub(/^ /, ""); print }' <<<"$installed")"
        [[ "$have" == "$want" ]] && continue
        echo "$package is ${have:-not installed}, the release lock has $want"
        differs=1
    done <"$table"
    return "$differs"
}

# gstreamer_lock_probe <lock.json> <file with the output of `Photon --probe-media-runtime`>
# Is the libnice a built app really loads the locked one? The version comes from the running app, so
# it also finds a bundle that loads another copy than the one staged into it. 0 when it is. A dev
# build may load a newer one, with a warning, as stage-gstreamer-macos.sh may stage one; anything
# else, a version the app cannot tell, and any difference in a release (PHOTON_RELEASE_STAGING=1)
# is an error and 1.
gstreamer_lock_probe() {
    local lock="$1" log="$2" want have
    if ! want="$(jq -er '.bottles["libnice-gstreamer"].version' "$lock" 2>/dev/null)"; then
        echo "ERROR: the libnice version cannot be read from the release lock: $lock" >&2
        return 1
    fi
    have="$(sed -n 's/^ok: .*(libnice \([^)]*\)).*/\1/p' "$log")"
    if [[ "$have" == "$want" ]]; then
        echo "    the app loads libnice $have, the release lock's"
        return 0
    fi
    if [[ "${PHOTON_RELEASE_STAGING:-0}" != 1 && "$have" =~ ^[0-9]+(\.[0-9]+)*$ \
        && "$(printf '%s\n' "$have" "$want" | sort -V | tail -n 1)" == "$have" ]]; then
        echo "WARNING: this DEV build loads libnice $have; the release lock has $want. Not for release." >&2
        return 0
    fi
    echo "ERROR: the app loads libnice ${have:-(not said)}, the release lock has $want" >&2
    return 1
}

# gstreamer_lock_gate <lock.json> <runtime.tsv>
# The local gate's decision. Returns 0 when the installed runtime is the locked one. Otherwise it says
# what differs and how to install the locked runtime, and returns 1, unless
# PHOTON_ALLOW_GSTREAMER_DRIFT=1: then it warns, sets GSTREAMER_LOCK_DRIFT to one line for the gate's
# summary, and returns 0. The override accepts another runtime and nothing else: not missing tools,
# not a lock that cannot be read, and not in GitHub Actions.
GSTREAMER_LOCK_DRIFT=""
gstreamer_lock_gate() {
    local lock="$1" table="$2" problem differences count tool
    GSTREAMER_LOCK_DRIFT=""
    if ! problem="$(gstreamer_lock_read "$lock" "$table")"; then
        echo "ERROR: $problem" >&2
        return 1
    fi
    for tool in brew pkg-config; do
        command -v "$tool" >/dev/null 2>&1 && continue
        case "$tool" in
            brew) echo "ERROR: Homebrew is not installed, and Photon's macOS media runtime comes from it: https://brew.sh" >&2 ;;
            pkg-config) echo "ERROR: pkg-config is not installed, and the build finds GStreamer with it: brew install pkgconf" >&2 ;;
        esac
        return 1
    done
    if differences="$(gstreamer_lock_compare "$table" "$(brew list --versions)")"; then
        echo "    the installed media runtime is the release lock's, all $(grep -cv '^#' "$table") packages"
        return 0
    fi
    count="$(wc -l <<<"$differences" | tr -d ' ')"
    if [[ "${PHOTON_ALLOW_GSTREAMER_DRIFT:-0}" == 1 && -z "${GITHUB_ACTIONS:-}" ]]; then
        # shellcheck disable=SC2034 # read by the gate's summary
        GSTREAMER_LOCK_DRIFT="$count package(s): ${differences//$'\n'/; }"
        echo "    WARNING: PHOTON_ALLOW_GSTREAMER_DRIFT=1: this run does not test what ships:" >&2
        echo "      ${differences//$'\n'/$'\n'      }" >&2
        return 0
    fi
    {
        echo "ERROR: the installed media runtime is not the one Photon ships ($count package(s)):"
        echo "      ${differences//$'\n'/$'\n'      }"
        echo "    Install the locked one (it lists what it will replace, and changes nothing without --yes):"
        echo "      scripts/build/install-locked-gstreamer.sh"
        if [[ -n "${GITHUB_ACTIONS:-}" ]]; then
            echo "    PHOTON_ALLOW_GSTREAMER_DRIFT has no effect in GitHub Actions."
        else
            echo "    In an emergency only: PHOTON_ALLOW_GSTREAMER_DRIFT=1 runs the gate anyway and says so"
            echo "    in its last line."
        fi
    } >&2
    return 1
}
