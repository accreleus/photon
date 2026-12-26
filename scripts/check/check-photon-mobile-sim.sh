#!/usr/bin/env bash
# scripts/check/check-photon-mobile-sim.sh — Photon on an iOS or tvOS simulator reaches sign-in and
# then the library, against the offline stack.
#
#   scripts/check/check-photon-mobile-sim.sh ios|tvos              build, boot, install, launch, check
#   scripts/check/check-photon-mobile-sim.sh ios|tvos --no-build   the same with the app already built
#
# Nothing is drawn on this Mac's display (Simulator.app is never opened), no UI is driven from
# outside the app, and no server but `fake-quasar` on 127.0.0.1 is contacted. It is a heavy build:
# it is not part of check-photon-macos.sh.
#
# Steps, in order (each fails the script):
#   1. the simulator app: `apple-mobile/build.sh <platform> --fake-engine` (debug, unsigned, no
#      GStreamer), and `fake-quasar`
#   2. a simulator of its own, made for the newest installed runtime, booted headless
#   3. `fake-quasar` on a free loopback port
#   4. the app, installed and launched with `--seed offline`: a debug-only launch argument (feature
#      `seed`, which a release build refuses to compile) that adds the server, trusts its
#      certificate if it has the expected SHA-256, and submits the sign-in form, through the app
#      model's own methods over the real Keychain, storage and HTTP
#   5. the check: the fake answered the app's sign-in (`POST /v1/auth/login`) and then its library
#      (`GET /v1/apps`), and the app's log says it showed the sign-in screen and then the library
#
# It shows that the app starts, keeps a sign-in and loads a library on that platform. It does not
# show that anything looks right or can be pressed.
#
# Environment:
#   PHOTON_SIM_NAME      the simulator's name (default photon-smoke-<platform>). One that exists is
#                        used and kept; otherwise it is made here and deleted at the end.
#   PHOTON_SIM_KEEP=1    keep a simulator made here
#   PHOTON_SIM_TIMEOUT   seconds to wait for the library after the launch (default 180)
#   CARGO_TARGET_DIR     an absolute path, to build outside shells/photon/target
#   PHOTON_SIM_LOGS      where the logs go (default build/photon-mobile-sim/<platform>)
#
# Needs Xcode with the platform's simulator runtime, xcodegen, and the Rust targets named by
# `scripts/build/photon-build.sh doctor ios|tvos`.
set -euo pipefail

usage() { sed -n '5,6p' "${BASH_SOURCE[0]}" | sed 's/^# *//' >&2; exit 2; }

PLATFORM="${1:-}"
case "$PLATFORM" in
    ios) BUNDLE_ID=dev.photon.ios SDK=iphonesimulator RUNTIME_PLATFORM=iOS FAMILY=iPhone ;;
    tvos) BUNDLE_ID=dev.photon.tvos SDK=appletvsimulator RUNTIME_PLATFORM=tvOS FAMILY="Apple TV" ;;
    *) usage ;;
esac
shift
BUILD=1
for arg in "$@"; do
    case "$arg" in
        --no-build) BUILD=0 ;;
        *) usage ;;
    esac
done

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
SHELL_DIR="$REPO_ROOT/shells/photon"
TOOLCHAIN="${PHOTON_RUST_TOOLCHAIN:-1.100.0}"
APP="$SHELL_DIR/apple-mobile/xcode/build/$PLATFORM/Build/Products/Debug-$SDK/Photon.app"
FAKE="${CARGO_TARGET_DIR:-$SHELL_DIR/target}/debug/fake-quasar"
SIM_NAME="${PHOTON_SIM_NAME:-photon-smoke-$PLATFORM}"
TIMEOUT="${PHOTON_SIM_TIMEOUT:-180}"
LOGS="${PHOTON_SIM_LOGS:-$REPO_ROOT/build/photon-mobile-sim/$PLATFORM}"
: "${CARGO_INCREMENTAL:=0}"
export CARGO_INCREMENTAL

UDID="" MADE=0 BOOTED=0 FAKE_PID=""

# simctl can hang without an error (a simulator stuck in its first boot): every call has a limit.
simctl() {
    local seconds="$1"
    shift
    perl -e 'alarm shift; exec @ARGV or die "exec: $!"' "$seconds" xcrun simctl "$@"
}

fail() { echo "check-photon-mobile-sim: $PLATFORM: $*" >&2; exit 1; }

cleanup() {
    local status=$?
    [[ -n "$FAKE_PID" ]] && kill "$FAKE_PID" 2>/dev/null || true
    if [[ -n "$UDID" ]]; then
        [[ "$BOOTED" == 1 ]] && simctl 90 shutdown "$UDID" >/dev/null 2>&1 || true
        if [[ "$MADE" == 1 && "${PHOTON_SIM_KEEP:-0}" != 1 ]]; then
            simctl 90 delete "$UDID" >/dev/null 2>&1 \
                || echo "check-photon-mobile-sim: could not delete the simulator $SIM_NAME" >&2
        fi
    fi
    exit "$status"
}
trap cleanup EXIT

mkdir -p "$LOGS"
rm -f "$LOGS"/*.log "$LOGS"/requests.json

if [[ "$BUILD" == 1 ]]; then
    echo "==> [1] the $PLATFORM simulator app and fake-quasar"
    bash "$SHELL_DIR/apple-mobile/build.sh" "$PLATFORM" --fake-engine
    (cd "$SHELL_DIR" && cargo "+$TOOLCHAIN" build --locked -p fake-quasar)
fi
[[ -d "$APP" ]] || fail "no app at $APP (run without --no-build)"
[[ -x "$FAKE" ]] || fail "no fake-quasar at $FAKE (run without --no-build)"

echo "==> [2] the simulator $SIM_NAME, headless"
# The simulator of that name if there is one; else a runtime and a device type to make it from: the
# newest runtime of the platform (the one with the most device types, where two share a version)
# and the first device type of the family it lists (the newest).
simctl 60 list --json >"$LOGS/simctl.log"
read -r found kind runtime <<<"$(python3 -I - "$LOGS/simctl.log" "$SIM_NAME" "$RUNTIME_PLATFORM" "$FAMILY" <<'PY'
import json, sys
path, name, platform, family = sys.argv[1:]
listed = json.load(open(path))
for devices in listed["devices"].values():
    for device in devices:
        if device["name"] == name and device.get("isAvailable"):
            print(device["udid"], "-", "-")
            sys.exit()
runtimes = [r for r in listed["runtimes"] if r.get("platform") == platform and r.get("isAvailable")]
runtimes.sort(key=lambda r: ([int(n) for n in r["version"].split(".")], len(r["supportedDeviceTypes"])))
for runtime in reversed(runtimes):
    kinds = [t["identifier"] for t in runtime["supportedDeviceTypes"] if t.get("productFamily") == family]
    if kinds:
        print("-", kinds[0], runtime["identifier"])
        sys.exit()
print("- - -")
PY
)"
if [[ "$found" != - ]]; then
    UDID="$found"
elif [[ "$kind" != - ]]; then
    UDID="$(simctl 60 create "$SIM_NAME" "$kind" "$runtime")"
    MADE=1
else
    fail "no $RUNTIME_PLATFORM simulator runtime is installed (xcodebuild -downloadPlatform $RUNTIME_PLATFORM)"
fi
echo "    $UDID ${kind#-} ${runtime#-}"
if ! grep -q "$UDID" < <(simctl 60 list devices booted); then
    simctl 90 boot "$UDID"
    BOOTED=1
fi
simctl 420 bootstatus "$UDID" >"$LOGS/boot.log" 2>&1 \
    || fail "the simulator did not finish booting in 420 s ($LOGS/boot.log)"

echo "==> [3] fake-quasar on loopback"
"$FAKE" >"$LOGS/announcement.log" 2>"$LOGS/fake-quasar.log" &
FAKE_PID=$!
for _ in $(seq 50); do
    [[ -s "$LOGS/announcement.log" ]] && break
    sleep 0.2
done
announced() { python3 -I -c 'import json,sys; print(json.loads(open(sys.argv[1]).readline())[sys.argv[2]])' "$LOGS/announcement.log" "$1"; }
API="$(announced api)" || fail "fake-quasar did not start ($LOGS/fake-quasar.log)"
SHA256="$(announced tls_sha256)"

echo "==> [4] install and launch"
# A clean start: the seed adds a server, so none may be saved.
simctl 90 uninstall "$UDID" "$BUNDLE_ID" >/dev/null 2>&1 || true
simctl 180 install "$UDID" "$APP"
SIMCTL_CHILD_PHOTON_DEV_API="$API" SIMCTL_CHILD_PHOTON_DEV_TLS_SHA256="$SHA256" \
    simctl 120 launch "$UDID" "$BUNDLE_ID" --seed offline --log-file
CONTAINER="$(simctl 60 get_app_container "$UDID" "$BUNDLE_ID" data)"
APP_LOG="$CONTAINER/tmp/photon.log"

echo "==> [5] sign-in, then the library"
# What the fake was asked, in order: `in` once it accepted a sign-in, `library` once it served the
# app list after that.
served() {
    curl --silent --show-error --insecure --max-time 5 --header 'X-Fake: 1' \
        "$API/__fake/requests" >"$LOGS/requests.json" 2>>"$LOGS/fake-quasar.log" || return 0
    python3 -I - "$LOGS/requests.json" <<'PY'
import json, sys
signed_in = library = False
for request in json.load(open(sys.argv[1]))["requests"]:
    path, ok = request["path"].split("?")[0], request["status"] == 200
    signed_in |= ok and request["method"] == "POST" and path == "/v1/auth/login"
    library |= ok and signed_in and request["method"] == "GET" and path == "/v1/apps"
print("library" if library else "in" if signed_in else "nothing")
PY
}
said() { grep -q "photon-mobile: seed offline$1" "$LOGS/app.log"; }
deadline=$((SECONDS + TIMEOUT)) reached=nothing
while :; do
    cp "$APP_LOG" "$LOGS/app.log" 2>/dev/null || : >"$LOGS/app.log"
    reached="$(served)"
    [[ "$reached" == library ]] && said ": reached sign-in" && said ": reached the library" && break
    if said ": gave up" || said ": cannot" || said ": not the expected" || said ": PHOTON_DEV"; then
        grep 'photon-mobile: seed' "$LOGS/app.log" >&2
        fail "the app stopped short (the fake server saw: $reached; $LOGS)"
    fi
    if ((SECONDS >= deadline)); then
        grep 'photon-mobile' "$LOGS/app.log" >&2 || echo "    (the app logged nothing)" >&2
        fail "no library in $TIMEOUT s (the fake server saw: $reached; $LOGS)"
    fi
    sleep 1
done
grep 'photon-mobile: seed' "$LOGS/app.log" | sed 's/^/    /'
echo "check-photon-mobile-sim: $PLATFORM: signed in and showed the library against the offline stack"
