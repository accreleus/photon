#!/usr/bin/env bash
# Run every present mode against each clip on the real display and keep the JSON reports and a
# mid-run screenshot of each. Runs inside the `photon-dev` distrobox (GStreamer, VA, Vulkan), on a
# Wayland session (KWin), with the screen unlocked and awake.
#
#   spike/linux-gpui-video/run-matrix.sh MEDIA_DIR OUT_DIR [SECONDS] [MODES] [UIS] [CLIPS]
#
# Clips are made by make-clips.sh. Defaults: 20 s per run, modes "a b c", ui "video display",
# clips "1080p60 2160p60".
set -euo pipefail
MEDIA="${1:?media dir}"
OUT="${2:?out dir}"
SECONDS_PER_RUN="${3:-20}"
MODES="${4:-a b c}"
UIS="${5:-video display}"
CLIPS="${6:-1080p60 2160p60}"
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
BIN="${SPIKE_BIN:-$HERE/../../target/spike/release/photon-linux-video-spike}"
export WAYLAND_DISPLAY="${WAYLAND_DISPLAY:-wayland-0}" XDG_RUNTIME_DIR="${XDG_RUNTIME_DIR:-/run/user/$(id -u)}"
mkdir -p "$OUT"
for clip in $CLIPS; do
  for ui in $UIS; do
    for mode in $MODES; do
      name="${mode}-${clip}-ui_${ui}"
      echo "==> $name"
      "$BIN" --mode "$mode" --clip "$MEDIA/$clip.mp4" --seconds "$SECONDS_PER_RUN" --warmup 3 \
        --ui "$ui" --out "$OUT/$name.json" >/dev/null 2>"$OUT/$name.log" &
      pid=$!
      sleep $(( 3 + SECONDS_PER_RUN / 2 ))
      # spectacle runs on the host; distrobox-host-exec reaches it from the container.
      if command -v spectacle >/dev/null; then spectacle -b -n -f -o "$OUT/$name.png" || true
      else distrobox-host-exec spectacle -b -n -f -o "$OUT/$name.png" || true; fi
      wait "$pid" || echo "   exit $?"
      sleep 1
    done
  done
done
