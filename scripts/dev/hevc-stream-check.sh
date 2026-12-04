#!/usr/bin/env bash
# scripts/dev/hevc-stream-check.sh — what a captured H.265 stream is made of (#370).
#
#   scripts/dev/hevc-stream-check.sh <capture.h265>
#
# Reads an Annex B H.265 file (the app writes one per session to PHOTON_VIDEO_DUMP_DIR; the
# hevc-check e2e plan puts it under the run's stream-capture/) with ffmpeg's trace_headers
# bitstream filter, and prints the facts the blue-patch question turns on:
#
#   pictures / slice segments, and the most slices one picture has — more than one is the case the
#     offline decode check (single-slice streams) did not cover: a lost or bad slice in a
#     multi-slice picture can be concealed by the decoder instead of the whole frame being dropped;
#   sps_max_num_reorder_pics — what the patched vtdec sizes its reorder queue from;
#   IRAP pictures (IDR/CRA/BLA) and the gap between them, recovery-point SEIs, and I slices in
#     non-IRAP pictures — one IRAP and nothing else for a long stream, or recovery points, means the
#     host heals with intra refresh (a moving band of intra blocks), which is how a damaged region
#     would appear and then clear without a keyframe.
#
# Needs ffmpeg (Homebrew's has trace_headers).
set -euo pipefail
file="${1:?usage: hevc-stream-check.sh <capture.h265>}"
[[ -s "$file" ]] || { echo "ERROR: $file is missing or empty" >&2; exit 1; }
ffmpeg -hide_banner -nostdin -i "$file" -c copy -bsf:v trace_headers -f null - 2>&1 |
awk '
  # Only the "<bits> <name> <bits> = <value>" lines; the value is the last field.
  / nal_unit_type / { t = $NF + 0; vcl = (t <= 21); if (vcl) { segs++ }
                      if (t >= 16 && t <= 21) irap_nal = 1; next }
  / first_slice_segment_in_pic_flag / {
      if ($NF == 1) {
        if (pics > 0 && cur > maxs) maxs = cur
        if (pics > 0 && cur > 1) multi++
        pics++; cur = 1
        if (irap_nal) { iraps++; if (last_irap) { gap = pics - last_irap; if (gap > maxgap) maxgap = gap }
                        last_irap = pics }
        pic_irap = irap_nal
      } else { cur++ }
      irap_nal = 0; next }
  / slice_type / { if ($NF == 2 && !pic_irap) intra_in_p++; next }
  / sps_max_num_reorder_pics/ { reorder[$NF]++; next }
  / recovery_poc_cnt / { recovery++; next }
  END {
    if (cur > maxs) maxs = cur
    if (cur > 1) multi++
    printf "pictures                      %d\n", pics
    printf "slice segments                %d\n", segs
    printf "most slices in one picture    %d\n", maxs
    printf "pictures with >1 slice        %d\n", multi
    r = ""; for (v in reorder) r = r v " (x" reorder[v] ") "
    printf "sps_max_num_reorder_pics      %s\n", (r == "" ? "no SPS seen" : r)
    printf "IRAP pictures                 %d\n", iraps
    printf "longest IRAP gap (pictures)   %s\n", (iraps > 1 ? maxgap : "n/a (one IRAP or none)")
    printf "recovery-point SEIs           %d\n", recovery
    printf "I slices outside IRAPs        %d\n", intra_in_p
    if (iraps <= 1 && pics >= 300) print "=> no periodic IRAP: the host refreshes by intra refresh (or never)"
    if (recovery > 0) print "=> recovery points present: intra refresh is in use"
    if (maxs > 1) print "=> multi-slice pictures: partial-picture loss can be concealed, not dropped"
  }'
