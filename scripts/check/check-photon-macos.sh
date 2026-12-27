#!/usr/bin/env bash
# scripts/check/check-photon-macos.sh — the gate for the GPUI shell (shells/photon) on a Mac.
#
#   scripts/check/check-photon-macos.sh              everything (run before every photon PR)
#   scripts/check/check-photon-macos.sh --no-bundle  skip building Photon.app
#   scripts/check/check-photon-macos.sh --no-e2e     skip the offline e2e plans (step 7)
#   scripts/check/check-photon-macos.sh --e2e-only   only the offline e2e plans (step 7)
#   PHOTON_SOAK=1 scripts/check/check-photon-macos.sh  also the short resource soak (step 7)
#
# Steps, in order (each fails the script):
#   0. the installed Homebrew media runtime is the one a release bundles: every package of
#      docs/licenses/gstreamer-macos-runtime.tsv, version and revision, so the gate tests what
#      ships. The error lists the differences and the script that installs it. PHOTON_ALLOW_GSTREAMER_DRIFT=1 is for emergencies: the gate runs
#      on another runtime, warns, and its last line says so
#   1. third_party/ records (`check-third-party-docs.py`), then rustfmt --check
#   2. clippy -D warnings: default features, then `snapshots`, then `automation`, then
#      `automation,fake-engine`, then the `fake-quasar` and `photon-e2e` crates, then the portable
#      check (`check-photon-portable.sh`: the stub platform with the macOS backend off, its
#      library tests, and no OS API outside `src/platform/`)
#   3. tests: `cargo test` (the app model, runtime, storage, exports), then `--features snapshots`
#      (keyboard, touch, capture and library tests, which a plain run skips silently), then
#      `check-photon-secure-fields.sh` (every unit test of the vendored kit and macOS backend, and
#      what a secure text field guarantees), then
#      `--features automation` (the automation driver's protocol, driver and socket tests), then
#      `fake-quasar` (fixtures against the contract, every launch scenario through core), then
#      `--features automation,fake-engine` (the offline stack end to end, headless), then
#      `photon-e2e` (plans, timings, the scrubber, the bundle validator, always-stop), then
#      core with every feature the shell links on a Mac (clippy and tests: the HTTP client, the
#      artwork cache, WebTransport and the GStreamer engine; the harness does not ask for
#      them), then the root workspace as `ci.yml` tests it (the harness's own tests, and core with
#      the fake engine)
#   4. snapshots: every screen rendered offscreen into a temporary directory, dark (`<name>.png`)
#      and light (`<name>-light.png`, `--all-light`; session surfaces dark in both, which the
#      renderer asserts); the count must be the renderer's own list, each PNG 2240x1400 (a `-wNNN`
#      fixture: NNN*2 wide, the strip at a narrower window; `-hNNN` NNN*2 tall, a phone), and every dark PNG must have its
#      light one. A few screens are drawn again and must be byte-identical (the encoding is
#      deterministic). The committed set in docs/evidence/gpui-screens must be current: every
#      committed PNG byte-identical to the render, or within ±1 per channel
#      (GPUs round blurred glass and antialiasing apart, so a set drawn on another Mac still
#      passes) (a mismatch names the file),
#      none the renderer no longer draws, and every key screen (`photon-snapshots --list`: every
#      screen dark, the key screens light) committed (regenerate the whole set with
#      scripts/dev/photon-snapshots-regen.sh, never a few).
#      PHOTON_SNAPSHOT_DIFFS=<dir> is for GitHub's hosted runners, which draw many screens further
#      than ±1 from the set: a PNG that differs from the committed one is listed and its render
#      copied into <dir>, and only that comparison stops failing the gate. Never commit those
#      renders, and never set it for the local gate.
#   5. shellcheck over the photon scripts (when shellcheck is installed)
#   6. Photon.app: scripts/build/photon-macos-app.sh, which stages, signs and runs the bundled
#      media runtime probe
#   7. offline e2e: the `automation,fake-engine` Photon.app driven by `photon-e2e` through the
#      `smoke-offline` and `failures-offline` plans against fake-quasar, a real window on this
#      Mac's screen. PHOTON_SOAK=1 adds `soak-offline-short` (about 6 min; it gates the resource
#      budgets, shells/photon/README.md, "Resources"), opt-in because it is slow and reads what
#      macOS does with an occluded or minimised window (App Nap, occlusion), which the Mac's own
#      state moves; the 40 min `soak-offline` is run by hand. Fails if a scenario fails or a
#      bundle is invalid; prints each bundle's path.
#      With no GUI session (over ssh, in CI with no logged-in console) it says SKIPPED, loudly,
#      and fails the gate unless PHOTON_E2E_ALLOW_SKIP=1.
#      PHOTON_E2E_QUASAR_VALIDATOR=<quasar>/scripts/validate/stream/bundle.mjs also runs quasar's
#      own validator on each bundle.
#
# Needs: Apple Silicon macOS, Homebrew GStreamer runtime of the release lock (step 0;
# scripts/build/install-locked-gstreamer.sh), jq, Xcode with the Metal
# toolchain (`xcodebuild -downloadComponent MetalToolchain`; GPUI compiles its shaders with it),
# and the Rust toolchain CI pins (1.100.0, override with PHOTON_RUST_TOOLCHAIN).
set -euo pipefail

# Throwaway worktrees do not need incremental caches (they roughly double a debug target dir);
# export CARGO_INCREMENTAL=1 to keep them.
: "${CARGO_INCREMENTAL:=0}"
export CARGO_INCREMENTAL

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
SHELL_DIR="$REPO_ROOT/shells/photon"
TOOLCHAIN="${PHOTON_RUST_TOOLCHAIN:-1.100.0}"

BUNDLE=1
E2E=1
E2E_ONLY=0
for arg in "$@"; do
    case "$arg" in
        --no-bundle) BUNDLE=0 ;;
        --no-e2e) E2E=0 ;;
        --e2e-only) E2E_ONLY=1 ;;
        -h | --help)
            sed -n '3,8p' "${BASH_SOURCE[0]}" | sed 's/^# \{0,1\}//'
            exit 0
            ;;
        *)
            echo "ERROR: unknown argument: $arg" >&2
            exit 2
            ;;
    esac
done

if [[ "$E2E" == 0 && "$E2E_ONLY" == 1 ]]; then
    echo "ERROR: --no-e2e and --e2e-only leave nothing to run" >&2
    exit 2
fi

step=0
started="$(date +%s)"
# `run <title> <command...>`. --e2e-only picks its step by the command, `check_e2e`, not the title.
run() {
    if [[ "$E2E_ONLY" == 1 && "$2" != check_e2e ]]; then
        return 0
    fi
    step=$((step + 1))
    echo ""
    echo "==> [$step] $1"
    shift
    "$@"
}
# shellcheck source=scripts/lib/gstreamer-lock.sh
source "$REPO_ROOT/scripts/lib/gstreamer-lock.sh"
# First, because it takes a second and every later step builds on this GStreamer.
check_gstreamer_lock() {
    gstreamer_lock_gate "$REPO_ROOT/docs/licenses/gstreamer-macos-release-lock.json" \
        "$REPO_ROOT/docs/licenses/gstreamer-macos-runtime.tsv"
}

cargo_photon() { (cd "$SHELL_DIR" && cargo +"$TOOLCHAIN" "$@"); }
cargo_root() { (cd "$REPO_ROOT" && cargo +"$TOOLCHAIN" "$@"); }

if ! xcrun -sdk macosx metal --version >/dev/null 2>&1; then
    echo "ERROR: the Metal toolchain is missing; run: xcodebuild -downloadComponent MetalToolchain" >&2
    exit 1
fi

run "the media runtime is the release lock's" check_gstreamer_lock
run "GStreamer lock self-test" bash "$REPO_ROOT/scripts/check/test-gstreamer-lock.sh"
run "GStreamer installer self-test" bash "$REPO_ROOT/scripts/check/test-install-locked-gstreamer.sh"
run "test filter self-test" bash "$REPO_ROOT/scripts/check/test-some-tests.sh"
run "every test has a gate (self-test)" python3 -B "$REPO_ROOT/scripts/check/test_check_tests_have_a_gate.py"
run "every test has a gate" python3 -B "$REPO_ROOT/scripts/check/check-tests-have-a-gate.py"
run "third_party records" python3 -B "$REPO_ROOT/scripts/check/check-third-party-docs.py"
run "no test or script uses a person's own data (self-test)" python3 -B "$REPO_ROOT/scripts/check/test_check_photon_starts.py"
run "no test or script uses a person's own data" python3 -B "$REPO_ROOT/scripts/check/check-photon-starts.py"
run "rustfmt" cargo_photon fmt --all -- --check
run "clippy (default features)" cargo_photon clippy --locked --all-targets -- -D warnings
run "clippy (snapshots)" cargo_photon clippy --locked --all-targets --features snapshots -- -D warnings
run "clippy (automation)" cargo_photon clippy --locked --all-targets --features automation -- -D warnings
run "clippy (automation, fake-engine)" cargo_photon clippy --locked --all-targets --features automation,fake-engine -- -D warnings
run "clippy (fake-quasar)" cargo_photon clippy --locked -p fake-quasar --all-targets -- -D warnings
run "clippy (photon-e2e)" cargo_photon clippy --locked -p photon-e2e --all-targets -- -D warnings
run "portable (stub platform, macOS backend off)" bash "$REPO_ROOT/scripts/check/check-photon-portable.sh"
run "tests" cargo_photon test --locked
run "tests (snapshots: keyboard, touch, capture, library)" cargo_photon test --locked --features snapshots
run "tests (vendored kit and macOS backend, secure fields)" bash "$REPO_ROOT/scripts/check/check-photon-secure-fields.sh"
run "tests (automation: the driver)" cargo_photon test --locked --features automation
run "tests (fake-quasar: fixtures, scenarios)" cargo_photon test --locked -p fake-quasar
run "tests (automation, fake-engine: the offline stack)" cargo_photon test --locked --features automation,fake-engine
run "tests (photon-e2e: plans, timings, scrub, bundle, always-stop)" cargo_photon test --locked -p photon-e2e
# `artwork` brings `http-client`, and `webtransport-agent` (the scripted server that the tests talk to)
# brings `webtransport`. No name filter: a test behind one of these features cannot be missed.
CORE_FEATURES=artwork,webtransport-agent,gstreamer-macos,test-hold-rebuild
run "clippy (core: HTTP client, artwork, WebTransport, engine)" cargo_root clippy --locked -p quasar-client-core --features "$CORE_FEATURES" --all-targets -- -D warnings
run "tests (core: HTTP client, artwork, WebTransport, engine)" cargo_root test --locked -p quasar-client-core --features "$CORE_FEATURES"
run "tests (root workspace: the harness, core with the fake engine)" cargo_root test --locked --workspace

check_snapshots() {
    local out count listed bad=0 png dims
    out="$(mktemp -d)"
    # shellcheck disable=SC2064 # expand now: `out` is local to this function
    trap "rm -rf '$out'" RETURN
    cargo_photon build --locked --features snapshots --bin photon-snapshots
    local renderer="$SHELL_DIR/target/debug/photon-snapshots"
    (cd "$SHELL_DIR" && "$renderer" --out "$out" --all-light >/dev/null)
    count="$(find "$out" -name '*.png' | wc -l | tr -d ' ')"
    listed="$("$renderer" --list --all-light | wc -l | tr -d ' ')"
    if [[ "$count" -eq 0 || "$count" != "$listed" ]]; then
        echo "ERROR: photon-snapshots wrote $count PNGs, its list has $listed" >&2
        return 1
    fi
    local name name_w width height want
    while IFS= read -r png; do
        dims="$(sips -g pixelWidth -g pixelHeight "$png" 2>/dev/null | awk '/pixel(Width|Height)/{print $2}' | paste -sd x -)"
        # A `<name>-wNNN` fixture is drawn in a window NNN points wide (snapshot.rs `window_width`),
        # a `-hNNN` one (after any `-wNNN`, as `-phone-w852-h393`) NNN points tall (`window_height`),
        # its light file `<name>-wNNN-light` too.
        name="$(basename "$png" .png)"
        name="${name%-light}"
        if [[ ! -f "$out/$name.png" || ! -f "$out/$name-light.png" ]]; then
            echo "ERROR: $name is not drawn in both themes ($name.png, $name-light.png)" >&2
            bad=1
        fi
        width=1120
        height=700
        if [[ "$name" =~ -h([0-9]+)$ ]]; then
            height="${BASH_REMATCH[1]}"
            name_w="${name%-h*}"
        else
            name_w="$name"
        fi
        if [[ "$name_w" =~ -w([0-9]+)$ ]]; then
            width="${BASH_REMATCH[1]}"
        fi
        want="$((width * 2))x$((height * 2))"
        if [[ "$dims" != "$want" ]]; then
            echo "ERROR: $(basename "$png") is ${dims:-unreadable}, expected $want" >&2
            bad=1
        fi
    done < <(find "$out" -name '*.png' | sort)
    [[ "$bad" == 0 ]] || return 1
    echo "    $count snapshots (every screen dark and light), each at its window's size x2 (2240x1400 unless -wNNN, -hNNN)"
    # The same screen drawn twice is the same file (a PNG that changes byte for byte with no
    # change to the screen would rewrite the committed set every time).
    local again="$out/again" shot
    for shot in home-loaded game-loaded-light account-profile-light hud-bar; do
        (cd "$SHELL_DIR" && "$renderer" --out "$again" --only "$shot" >/dev/null)
    done
    while IFS= read -r png; do
        if ! cmp -s "$png" "$out/$(basename "$png")"; then
            echo "ERROR: $(basename "$png") differs when drawn again: the snapshots are not deterministic" >&2
            bad=1
        fi
    done < <(find "$again" -name '*.png' | sort)
    [[ "$bad" == 0 ]] || return 1
    echo "    $(find "$again" -name '*.png' | wc -l | tr -d ' ') screens drawn again: byte-identical"
    "$renderer" --list | sort >"$out/committed.list"
    check_committed_snapshots "$out" "$out/committed.list"
}

# The committed set (docs/evidence/gpui-screens) is current when it is what the renderer draws now,
# byte for byte or within ±1 per channel (another GPU rounds apart): the renders are deterministic
# (the check above draws screens twice), so a view
# change that alters a screen shows as a mismatch, and one that alters nothing needs no commit.
SNAPSHOT_DIR="docs/evidence/gpui-screens"
# `$1`: the directory the full set (`--all-light`) was rendered into; `$2`: the file names the
# committed set must hold at least (`photon-snapshots --list`: every screen dark, the key screens
# light; sorted).
check_committed_snapshots() {
    local rendered="$1" list="$2" committed="$REPO_ROOT/$SNAPSHOT_DIR" png name bad=0 count=0 near=0
    local diffs="${PHOTON_SNAPSHOT_DIFFS:-}" differ=0
    [[ -z "$diffs" ]] || mkdir -p "$diffs"
    while IFS= read -r png; do
        name="$(basename "$png")"
        count=$((count + 1))
        if [[ ! -f "$rendered/$name" ]]; then
            echo "ERROR: $SNAPSHOT_DIR/$name is no longer drawn by the renderer" >&2
            bad=1
        elif cmp -s "$png" "$rendered/$name"; then
            :
        # Any screen may move by one level per channel on another GPU: blurred glass most, but
        # plain screens' antialiasing too (README, "Screen snapshots").
        elif "$renderer" --near-pixels "$png" "$rendered/$name"; then
            near=$((near + 1))
        elif [[ -n "$diffs" ]]; then
            echo "    differs (reported only): $name"
            cp "$rendered/$name" "$diffs/"
            differ=$((differ + 1))
        else
            echo "ERROR: $SNAPSHOT_DIR/$name differs from what the renderer draws now" >&2
            bad=1
        fi
    done < <(find "$committed" -maxdepth 1 -name '*.png' | sort)
    while IFS= read -r name; do
        if [[ ! -f "$committed/$name" ]]; then
            echo "ERROR: $name is drawn (a key screen) but not committed in $SNAPSHOT_DIR" >&2
            bad=1
        fi
    done <"$list"
    if [[ "$bad" != 0 ]]; then
        echo "    regenerate snapshots: scripts/dev/photon-snapshots-regen.sh (the whole set), and commit it" >&2
        return 1
    fi
    if [[ "$differ" != 0 ]]; then
        SNAPSHOTS_DIFFER="$differ of $count"
        echo "    $SNAPSHOT_DIR: $differ of $count committed PNGs differ from this machine's render ($near more within ±1 per channel): NOT a pass of the comparison, reported only (PHOTON_SNAPSHOT_DIFFS); every key screen committed"
        return 0
    fi
    echo "    $SNAPSHOT_DIR: all $count committed PNGs match the render ($near within ±1 per channel, the rest byte-identical), every key screen committed"
}

SNAPSHOTS_DIFFER=""
run "snapshots" check_snapshots

check_shell_scripts() {
    if ! command -v shellcheck >/dev/null; then
        echo "    shellcheck not installed; skipped (CI's lint job runs it over scripts/*/*.sh)"
        return 0
    fi
    (cd "$REPO_ROOT" && shellcheck -x scripts/build/photon-macos-app.sh \
        scripts/check/check-photon-macos.sh scripts/check/check-photon-portable.sh \
        scripts/build/install-locked-gstreamer.sh \
        scripts/check/test-gstreamer-lock.sh scripts/lib/gstreamer-lock.sh \
        scripts/check/test-install-locked-gstreamer.sh \
        scripts/check/check-photon-secure-fields.sh \
        scripts/check/test-some-tests.sh scripts/lib/some-tests.sh \
        scripts/lib/macos-media-probe.sh scripts/lib/macos-url-scheme.sh \
        scripts/lib/macos-untouched-start.sh \
        scripts/dev/photon-snapshots-regen.sh)
}
run "shellcheck" check_shell_scripts

if [[ "$BUNDLE" == 1 ]]; then
    run "Photon.app (stage, sign, bundled media probe)" bash "$REPO_ROOT/scripts/build/photon-macos-app.sh"
fi

# A window can be opened only from the logged-in console user's GUI session (launchd's Aqua
# session); over ssh, or with nobody at the console, the app would start with no window server.
gui_session() {
    [[ "$(launchctl managername 2>/dev/null)" == Aqua ]] \
        && [[ "$(stat -f %Su /dev/console 2>/dev/null)" == "$(id -un)" ]]
}

check_e2e() {
    if ! gui_session; then
        echo ""
        echo "    ************************************************************************"
        echo "    SKIPPED: no GUI session (launchd session '$(launchctl managername 2>/dev/null)',"
        echo "    console user '$(stat -f %Su /dev/console 2>/dev/null)'): the offline e2e plans"
        echo "    open a real window and did NOT run. This is not a pass."
        echo "    ************************************************************************"
        E2E_SKIPPED=1
        if [[ "${PHOTON_E2E_ALLOW_SKIP:-0}" == 1 ]]; then
            echo "    PHOTON_E2E_ALLOW_SKIP=1: continuing without it."
            return 0
        fi
        echo "    Failing the gate; set PHOTON_E2E_ALLOW_SKIP=1 to accept the skip (or --no-e2e)."
        return 1
    fi
    local app_dir="$REPO_ROOT/build/photon-e2e-app/offline" plan out status=0 bundles=()
    BUILD_DIR="$app_dir" bash "$REPO_ROOT/scripts/build/photon-macos-app.sh" --features automation,fake-engine
    cargo_photon build --locked -p photon-e2e
    local plans=(smoke-offline failures-offline)
    [[ "${PHOTON_SOAK:-0}" == 1 ]] && plans+=(soak-offline-short)
    for plan in "${plans[@]}"; do
        out="$REPO_ROOT/build/photon-e2e/$plan-$(date -u +%Y%m%dT%H%M%SZ)"
        if "$SHELL_DIR/target/debug/photon-e2e" run "$plan" --offline --app "$app_dir/Photon.app" --out "$out"; then
            bundles+=("$out")
        else
            status=1
            [[ -d "$out" ]] && bundles+=("$out (FAILED)")
        fi
    done
    for out in "${bundles[@]}"; do
        echo "    bundle: $out"
    done
    return "$status"
}
E2E_SKIPPED=0
if [[ "$E2E" == 1 ]]; then
    if [[ "${PHOTON_SOAK:-0}" == 1 ]]; then
        run "offline e2e (smoke-offline, failures-offline, soak-offline-short; a real window)" check_e2e
    else
        run "offline e2e (smoke-offline, failures-offline; a real window; PHOTON_SOAK=1 adds the soak)" check_e2e
    fi
fi

drift=""
[[ -z "$GSTREAMER_LOCK_DRIFT" ]] \
    || drift="; WARNING: NOT the media runtime that ships (PHOTON_ALLOW_GSTREAMER_DRIFT=1): $GSTREAMER_LOCK_DRIFT"
echo ""
if [[ "$E2E_ONLY" == 1 ]]; then
    if [[ "$step" == 0 ]]; then
        echo "ERROR: --e2e-only matched no step: nothing ran" >&2
        exit 1
    fi
    echo "==> check-photon-macos --e2e-only: every other step was left out; this is not the gate"
fi
if [[ "$E2E_SKIPPED" == 1 ]]; then
    echo "==> check-photon-macos: $step steps in $(($(date +%s) - started)) s; the offline e2e step was SKIPPED (no GUI session)$drift"
else
    echo "==> check-photon-macos: all $step steps passed in $(($(date +%s) - started)) s$drift"
fi
if [[ -n "$SNAPSHOTS_DIFFER" ]]; then
    echo "==> snapshot pixel comparison reported only: NOT a snapshot pass ($SNAPSHOTS_DIFFER committed screens differ)"
fi
