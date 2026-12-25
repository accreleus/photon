# Upstream MR: vtdec decoder-latency fixes

**Status: prepared, not submitted.** GStreamer requires a merge request from a GitLab account, and
these were written by an agent working in this repo. A maintainer submits them; this file is
everything that submission needs.

Target: <https://gitlab.freedesktop.org/gstreamer/gstreamer> — `subprojects/gst-plugins-bad`.
Component: `sys/applemedia/vtdec.c`. Written against the **1.28.6** release tarball;
`vtdec.c` and `vtdec.h` are identical in 1.28.10, which Photon builds from now.

## What to submit

Three of the four patches in `third_party/patches/gst-plugins-bad/`, in this order:

| file | subject |
|---|---|
| `0001-vtdec-derive-hevc-dpb-from-sps.patch` | vtdec: derive the HEVC DPB size from the SPS |
| `0002-vtdec-av1-synthesise-av1C.patch` | vtdec: build the av1C record when the stream has no codec_data |
| `0004-vtdec-av1-reorder-queue-depth.patch` | vtdec: do not hold AV1 frames for the reference frame count |

**Do not submit `0003-vtdec-mark-photon-patched-build.patch`.** It adds a marker to the element
description so our client can tell a patched plugin from a stock one at runtime. It is local by
design and upstream has no reason to carry it.

Each file is already in `git format-patch` shape: `From:`/`Date:`/`Subject:` headers, a commit
message, `---`, then the diff. They apply with `git am` or `patch -p1` in that order.

## Suggested MR title

> vtdec: stop adding a quarter-second of decoder latency to HEVC and AV1, and fix an AV1 crash

Or, if the maintainers prefer one concern per MR, split as: 0001 alone (HEVC latency), then 0002 +
0004 together (AV1, which is a crash fix and the latency fix on the same path).

## Suggested MR description

> `vtdec` adds hundreds of milliseconds of latency to HEVC and AV1 playback, and crashes outright
> on AV1 streams that carry no `codec_data`. Three patches, each independently useful.
>
> **1. HEVC: the DPB is computed from the largest possible level, not from the stream.**
> `compute_hevc_decode_picture_buffer_size()` assumes level 6.2's `MaxLumaPs` for every stream —
> the comment says so — so A.4.2 yields 24 for any picture up to ~8.9 MPixels and the result is
> clamped to 16. `gst_vtdec_output_loop()` then holds 16 frames before pushing the first, which is
> 266 ms at 60 fps, no matter what the stream declares.
>
> Real-time HEVC encoders declare `sps_max_num_reorder_pics = 0` and a conforming decoder need
> hold nothing. Measured on a WebRTC screen-capture source at 1080p60 and 1440p60: 269 ms of
> decoder latency with the level-derived bound, 0.9 ms once the SPS is consulted. The same source
> over H.264 was already 0.6 ms, because the H.264 path in this file has always parsed its SPS.
> The patch reads `sps_max_num_reorder_pics` at HighestTid from the hvcC record and falls back to
> the existing formula when there is no `codec_data`.
>
> Known limitation, stated in the commit message: it only helps when the SPS is available at
> negotiation, i.e. hvc1/hev1 with a hvcC record. Doing better for in-band parameter sets means
> recomputing the DPB when the first SPS is seen and updating the latency afterwards, which is a
> larger change.
>
> **2. AV1: a NULL `codec_data` is dereferenced.** An AV1 elementary stream has no equivalent of
> avcC/hvcC; the `AV1CodecConfigurationRecord` is an ISOBMFF construct. A demuxed file supplies one,
> a live source (`rtpav1depay ! av1parse`) does not, and `av1parse` does not synthesise one — so
> `codec_data` is NULL and `create_format_description_from_codec_data()` maps it unconditionally.
> The process dies with `EXC_BAD_ACCESS`. The AV1 branch then also reads the record's first four
> bytes from that same buffer, so a survivable NULL would still have produced a garbage header.
>
> Everything in those four bytes is in the sequence header OBU, which the stream does carry and
> which `gst_vtdec_handle_av1_sequence_header()` already extracts and stores — the current code
> stores it and then passes `input_state->codec_data` anyway, never using it. The patch parses it
> once where it is found, keeps the result on the instance, and builds the record per section
> 2.3.1 of the AV1 Codec ISO Media File Format Binding, using the stored OBU as `configOBUs`.
>
> A `codec_data` that does exist is used **verbatim**, which is both simpler and more correct than
> the current behaviour of taking its first four bytes and appending our own OBU: the demuxed
> record is complete, authoritative, and available at `set_format` time — before any frame has
> been seen and therefore before any sequence header exists to fall back on. `filesrc ! qtdemux !
> av1parse ! vtdec_hw` is the regression test for that half and it is in the description below.
>
> Known limitation: the record is built once, from the first sequence header. A stream that
> changes its sequence header mid-flight keeps the original record; handling that means rebuilding
> the format description and renegotiating on the change, which is a larger job.
>
> The failure paths in that function are also tidied: NULL `codec_data` for H.264/H.265 is an
> error rather than a crash, the dictionaries are released when configuration cannot be built,
> `extensions` is released rather than leaked when `CMVideoFormatDescriptionCreate` fails, and
> that failure logs its `OSStatus`.
>
> **3. AV1: frames are held for the reference frame count.** `gst_vtdec_compute_dpb_size()` uses
> `GST_AV1_NUM_REF_FRAMES` as the reorder queue depth. That constant is 8 because eight is the
> size of the reference frame *store* — the number of frames a decoder may refer to. It is not a
> reorder depth, and using it as one holds every frame for eight frame durations: 133 ms at
> 60 fps, measured at 133.22 ms p50 on a live 1080p60 stream against 0.9 ms for HEVC on the same
> machine and pipeline.
>
> AV1 has no field that states a reorder depth, and the patch does not pretend otherwise.
> `initial_display_delay_minus_1` is the nearest thing, but it describes buffering for smooth
> playback rather than reordering, and when it is absent the spec infers `BUFFER_POOL_MAX_SIZE − 1`
> rather than zero — so reading it and trusting the absent case would be wrong in the other
> direction. Reordering in AV1 is expressed through hidden frames and `show_existing_frame`, which
> the patch does not consult either.
>
> So this is a choice, stated as one: a receiver that wants frames as early as possible should
> hold none of them. It is safe because vtdec's queue only decides how long a decoded frame is
> *held* — VideoToolbox emits in decode order regardless, and the queue re-sorts by PTS as it
> drains — so a stream that needs reordering still comes out in order, with less slack. Verified
> against a libaom clip containing 14 alt-ref (hidden) frames: 90 output timestamps, strictly
> increasing, at depth 0. The old constant remains the fallback when the sequence header is
> unavailable or unparseable. **If maintainers would rather have this behind a property than as a
> default, say so — the measurement is the argument, not the default.**
>
> Tested on macOS 26.6 / Apple M4 Pro against a live WebRTC source and locally generated streams.

## Evidence to attach or link

| claim | measurement |
|---|---|
| HEVC 269 ms → 0.88 ms p50, first frame 154 → 58 ms | `docs/evidence/hevc-vtdec-patch-2026-09-03.md` |
| HEVC reorder > 0 still honoured and output still in order (x265 B-frames: DPB 2, queue 3, 120 frames in order) | same |
| H.264 unchanged (DPB 0 in all runs; 0.57 / 1.26 / 0.68 ms p50 across three runs) | same |
| AV1 crash → 1827 frames decoded, `DecodeMs` p50 1.01 ms, first frame 55 ms, 0 CPU copies | `docs/evidence/av1-vtdec-patch-2026-09-03.md` |
| AV1 133.22 ms → 1.01 ms from patch 0004 alone | same |
| Demuxed AV1 (`qtdemux`, real `av1C`) decodes on both stock and patched — the regression test for 0002 | same |
| Depth 0 keeps output in order for a clip with 14 hidden frames | same |
| Original AV1 crash report (`create_format_description_from_codec_data` ← `gst_vtdec_handle_frame`, `EXC_BAD_ACCESS` at `0x2`) | `docs/evidence/ncr-07-codecs-gpu-test-2026-09-03.md` |
| Root cause of the HEVC bound, with the upstream source quoted | `docs/evidence/hevc-decode-latency-2026-09-03.md` |

The measurements come from a WebRTC client, which upstream cannot reproduce directly. The
reproducible-anywhere parts are the local pipelines, and they are the ones worth putting in the MR
description:

```sh
# AV1 live shape (no codec_data): crashes/errors on a stock build, decodes 60 frames with 0002
gst-launch-1.0 videotestsrc num-buffers=60 ! video/x-raw,format=I420,width=1280,height=720,framerate=30/1 \
  ! av1enc usage-profile=realtime cpu-used=8 target-bitrate=2000 \
  ! av1parse ! video/x-av1,stream-format=obu-stream,alignment=tu ! vtdec_hw ! fakesink sync=false

# AV1 demuxed shape (real av1C in codec_data): 60 frames before and after 0002. This is the
# regression test — an earlier revision of the patch broke it while the live shape still passed.
gst-launch-1.0 videotestsrc num-buffers=60 ! video/x-raw,format=I420,width=1280,height=720,framerate=30/1 \
  ! av1enc usage-profile=realtime cpu-used=8 target-bitrate=2000 ! av1parse ! qtmux \
  ! filesink location=av1-sample.mp4
gst-launch-1.0 filesrc location=av1-sample.mp4 ! qtdemux ! av1parse ! vtdec_hw ! fakesink sync=false

# AV1 reordering survives depth 0: libaom with lag-in-frames produces alt-ref (hidden) frames;
# output timestamps stay strictly increasing.
gst-launch-1.0 videotestsrc num-buffers=90 ! video/x-raw,format=I420,width=640,height=360,framerate=30/1 \
  ! av1enc usage-profile=good-quality cpu-used=4 lag-in-frames=16 target-bitrate=1500 \
  ! av1parse ! vtdec_hw ! fakesink sync=false

# HEVC: GST_DEBUG=vtdec:6 shows "Calculated DPB size: 16" before 0001 and 2 after, for a
# stream whose SPS declares max_num_reorder_pics = 2
gst-launch-1.0 videotestsrc num-buffers=120 ! video/x-raw,format=I420,width=1280,height=720,framerate=30/1 \
  ! x265enc key-int-max=60 option-string="bframes=3:b-adapt=0" \
  ! h265parse ! video/x-h265,stream-format=hvc1,alignment=au,profile=main ! vtdec_hw ! fakesink sync=false
```

## Rebasing onto `main`

The patches are cut against the 1.28.6 tarball; upstream will want them against `main`. They are
small and touch functions that change rarely, but check three things:

1. **`compute_hevc_decode_picture_buffer_size()`** (0001) — if the A.4.2 block has been reworked,
   keep the new early return and drop whatever of the old fallback no longer applies.
2. **`create_format_description_from_codec_data()`** (0002) — the largest of the three and the
   most likely to conflict. The AV1 branch it replaces was added recently; if it has changed
   again, the patch's shape (build the record in a helper, map `codec_data` only when non-NULL,
   release the dictionaries on the failure path) should be re-applied by hand rather than forced.
3. **The cached sequence header** (0002 adds `av1_sequence_header` / `av1_sequence_header_valid`
   to `GstVtdec` in `vtdec.h`; 0004 reads them). If the struct has been reorganised, both patches
   need the same field names.

```sh
git clone https://gitlab.freedesktop.org/gstreamer/gstreamer.git
cd gstreamer && git checkout -b vtdec-decoder-latency
git am ../photon/third_party/patches/gst-plugins-bad/0001-vtdec-derive-hevc-dpb-from-sps.patch \
        ../photon/third_party/patches/gst-plugins-bad/0002-vtdec-av1-synthesise-av1C.patch \
        ../photon/third_party/patches/gst-plugins-bad/0004-vtdec-av1-reorder-queue-depth.patch
```

The patch paths are `sys/applemedia/vtdec.c`, which in the monorepo is
`subprojects/gst-plugins-bad/sys/applemedia/vtdec.c` — so `git am` needs
`--directory=subprojects/gst-plugins-bad`, or use `patch -p1` from inside that subdirectory.

Rebuild and re-run the two local pipelines above before submitting: `scripts/build/build-gstreamer-patched-macos.sh`
does the equivalent build against the tarball and takes about 20 seconds once the source is cached.

## Attribution

Written for accreleus/photon (#116, #125). If upstream wants a specific `Signed-off-by`, the
submitting maintainer should add their own — the `From:` lines carry a placeholder address and
should be rewritten to the submitter before `git am`.
