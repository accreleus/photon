#!/usr/bin/env bash
# The spike's test clips: 30 s of a moving ball with a running timestamp, H.264 at 60 fps,
# encoded on the GPU with VA (no x264 needed), 1080p and 2160p.
#
#   spike/linux-gpui-video/make-clips.sh OUT_DIR
set -euo pipefail
OUT="${1:?out dir}"
mkdir -p "$OUT"
for spec in "1920 1080 1080p60" "3840 2160 2160p60"; do
  set -- $spec
  gst-launch-1.0 -q videotestsrc pattern=ball num-buffers=1800 \
    ! "video/x-raw,width=$1,height=$2,framerate=60/1" ! timeoverlay font-desc="Sans 48" \
    ! videoconvert ! vapostproc ! "video/x-raw(memory:VAMemory),format=NV12" \
    ! vah264enc bitrate=30000 key-int-max=120 ! h264parse ! mp4mux ! filesink location="$OUT/$3.mp4"
done
