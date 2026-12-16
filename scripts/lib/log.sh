#!/usr/bin/env bash
# Sourced, not executed: give an entry-point script a log file you can hand to someone.
#
# Call `photon_log "$@"` near the top of a script, after `set -euo pipefail` and before anything
# with side effects. The first time, it re-runs the script under `tee`, so everything the script
# prints still reaches the terminal and is also written to
#
#   build/logs/<script>-<YYYYmmdd-HHMMSS>.log
#
# headed with the machine and toolchain versions that usually matter when a build fails (macOS,
# Xcode, Swift, Rust, and the Homebrew GStreamer/libnice that photon-macos-app.sh stages). The re-run
# inherits PHOTON_LOG_FILE, so it, and any other logged script it calls, writes into the same
# file instead of starting another. The run's exit status and the log path are printed at the end.
#
# Nothing from the environment is written besides those versions. Scripts that print credentials
# (scripts/dev/rig-dev-login.sh) must not call this. Set PHOTON_NO_LOG=1 to skip logging.

photon_log_header() {
  local root="$1" script="$2"
  shift 2
  echo "# Photon script log"
  echo "script:  ${script#"$root"/} $*"
  echo "started: $(date -u +%Y-%m-%dT%H:%M:%SZ)"
  echo "git:     $(git -C "$root" rev-parse --short HEAD 2>/dev/null || echo '?')" \
    "on $(git -C "$root" branch --show-current 2>/dev/null || echo '?')," \
    "$(git -C "$root" status --porcelain 2>/dev/null | wc -l | tr -d ' ') uncommitted files"
  echo "host:    $(uname -sm)"
  if command -v sw_vers >/dev/null 2>&1; then echo "macOS:   $(sw_vers -productVersion)"; fi
  if command -v xcode-select >/dev/null 2>&1; then echo "xcode:   $(xcode-select -p 2>/dev/null)"; fi
  if command -v xcodebuild >/dev/null 2>&1; then
    echo "         $(xcodebuild -version 2>/dev/null | tr '\n' ' ')"
  fi
  if command -v swift >/dev/null 2>&1; then echo "swift:   $(swift --version 2>/dev/null | head -1)"; fi
  if command -v rustc >/dev/null 2>&1; then echo "rust:    $(rustc -V 2>/dev/null)"; fi
  if command -v brew >/dev/null 2>&1 && command -v pkg-config >/dev/null 2>&1; then
    local pc
    pc="$(brew --prefix gstreamer 2>/dev/null)/lib/pkgconfig:$(brew --prefix libnice 2>/dev/null)/lib/pkgconfig"
    echo "brew:    gstreamer $(PKG_CONFIG_PATH="$pc" pkg-config --modversion gstreamer-1.0 2>/dev/null || echo '?')," \
      "libnice $(PKG_CONFIG_PATH="$pc" pkg-config --modversion nice 2>/dev/null || echo '?')"
  fi
  echo "----------------------------------------------------------------------------------------"
}

photon_log() {
  if [[ -n "${PHOTON_LOG_FILE:-}" || "${PHOTON_NO_LOG:-0}" == "1" ]]; then
    return 0
  fi
  local root script name status
  root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
  script="$(cd "$(dirname "${BASH_SOURCE[1]}")" && pwd)/$(basename "${BASH_SOURCE[1]}")"
  name="$(basename "$script" .sh)"
  mkdir -p "$root/build/logs"
  PHOTON_LOG_FILE="$root/build/logs/$name-$(date +%Y%m%d-%H%M%S).log"
  export PHOTON_LOG_FILE
  photon_log_header "$root" "$script" "$@" >"$PHOTON_LOG_FILE" 2>&1
  echo "==> Logging to ${PHOTON_LOG_FILE#"$root"/}"
  set +e
  bash "$script" "$@" 2>&1 | tee -a "$PHOTON_LOG_FILE"
  status="${PIPESTATUS[0]}"
  echo "==> $name exited with status $status" | tee -a "$PHOTON_LOG_FILE"
  echo "==> Log: ${PHOTON_LOG_FILE#"$root"/}"
  exit "$status"
}
