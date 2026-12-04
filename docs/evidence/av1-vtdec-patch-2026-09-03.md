# AV1 decodes — gpu-test, 2026-09-03

`av1-vtdec-codec-data-2026-09-03.md` established that AV1 crashed the process inside
`libgstapplemedia` because `av1parse` produces no `codec_data` and `vtdec` needs one, and #119
turned that crash into a refusal. This closes it: AV1 now decodes on `vtdec_hw`, and the client
advertises it only where it will actually work.

Host: MacBook Pro M4 Pro, macOS 26.6, GStreamer 1.28.6. Rig: gpu-test, app `Steam`, `1080p60`
resolving to the `av1` rung, 30 s supervised runs.

## Result

| | stock plugin | patched, first attempt | **patched, final** |
|---|---|---|---|
| negotiated codec | h265 (AV1 withheld) | av1 | **av1** |
| decoder | `av1parse → vtdec_hw` | same | same |
| frames decoded in 30 s | — | 1820 | **1827** |
| `DecodeMs` p50 | — | 133.22 ms | **1.01 ms** |
| `DecodeMs` p95 | — | 204.66 ms | **3.11 ms** |
| first frame | — | 75 ms | **55 ms** |
| `FullFrameCpuCopies` | — | 0 / 1834 | **0 / 1852** |
| clean stop / sessions after | yes / none | yes / none | yes / none |

For scale, on the same machine and rig: HEVC 0.88 ms p50 (patched), H.264 0.57 ms. AV1 is now in
the same class, with the zero-copy path intact.

## What was actually wrong

Two separate defects, one patch each.

**1. No `codec_data`, and the code assumed there always was one.**
`create_format_description_from_codec_data()` called `gst_buffer_map()` on it unconditionally.
An AV1 elementary stream has no equivalent of avcC/hvcC — the `AV1CodecConfigurationRecord` is an
ISOBMFF construct that a demuxer supplies and a live RTP source does not — so `codec_data` was
NULL and the map dereferenced it. The AV1 branch then read the record's first four bytes from the
same buffer, so even a survivable NULL would have produced a garbage header.

What makes this fixable is that vtdec 1.28.6 *already* finds and stores the sequence header OBU
(`gst_vtdec_handle_av1_sequence_header`) — and then passes `input_state->codec_data` to the format
description anyway, never using what it just stored. Everything in the record's 4-byte header is
in that OBU. Patch 0002 parses it once, where it is found, and builds the record from the cached
result:

```
synthesised av1C header 81090c00 from the sequence header
  (profile 0, level 9, tier 0, 8-bit, subsampling 11)
created av1C atom of 17 bytes
```

`0x81` is marker + version; `0x09` is `seq_profile=0, seq_level_idx_0=9`; `0x0c` is tier 0, 8-bit,
not monochrome, 4:2:0; `0x00` is no initial presentation delay. 17 bytes = 4 + the 13-byte
sequence header OBU.

**Synthesis happens only when there is nothing else.** A `codec_data` of 4 bytes or more is used
verbatim as the `av1C` atom. An earlier revision of this patch built the record unconditionally
and returned failure when no sequence header had been seen — which broke the demuxed path
outright, because `set_format` runs before any frame and therefore before any sequence header
exists, so `format_description` came back NULL and the stream never negotiated. Caught in review;
the demuxed repro below is now part of the evidence precisely because that regression was
invisible to the live one.

**2. The reorder depth was the reference frame count.** With the record built, AV1 decoded — at
`DecodeMs` p50 **133.22 ms**. `gst_vtdec_compute_dpb_size()` uses `GST_AV1_NUM_REF_FRAMES` for
AV1, which is 8 because eight is the size of AV1's *reference frame store* — the number of frames
a decoder may refer to, not the number it must buffer before output. vtdec's reorder queue treats
it as the latter, so every frame waited eight frame durations: 133.3 ms at 60 fps, and the
measurement was 133.22.

This is the same shape as #116's HEVC bug — but **not** the same kind of fix, and an earlier
revision of this document claimed otherwise. AV1 has no field that states a reorder depth.
`initial_display_delay_minus_1` is the nearest thing and it is not one: it describes buffering for
smooth playback, and when it is absent the spec infers `BUFFER_POOL_MAX_SIZE − 1` (9) rather than
zero — so "the stream says zero" was simply wrong. Reordering in AV1 is expressed through hidden
frames and `show_existing_frame`, which the patch does not consult either.

What patch 0004 does is make a **choice**, and the patch header now says so: a receiver that wants
frames as early as possible holds none of them. That is safe because vtdec's queue only decides
how long a decoded frame is *held* — VideoToolbox emits in decode order regardless, and the queue
re-sorts by PTS as it drains — so a stream that needs reordering still comes out in order, with
less slack. `GST_AV1_NUM_REF_FRAMES` remains the fallback when the sequence header is unavailable
or unparseable, which is the only case where nothing at all is known about the stream.

```
AV1 reorder queue depth 0 (initial_display_delay not signalled; VideoToolbox outputs in
  decode order and the queue re-sorts by PTS)
Calculated DPB size: 0
```

133.22 ms → **1.01 ms**.

### Holding nothing does not break reordering

The rig's encoder never reorders, so the rig cannot test the claim. Locally, with libaom in
`good-quality` at `lag-in-frames=16`:

| | value |
|---|---|
| hidden frames in the clip (`show_frame = 0`) | **14** of 104 frame headers |
| `show_existing_frame` headers | 0 |
| reorder queue depth | 0 |
| buffers at the sink | 90 distinct timestamps |
| out-of-order pairs | **0** (strictly increasing) |

The hidden-frame count comes from walking the OBUs of the encoded stream directly — without it
the in-order result would prove nothing, since a stream that does not reorder cannot come out
misordered. The realtime clip used for the other repro has 0 hidden frames, confirming the two
clips exercise different paths.

## The gate: AV1 is advertised only where it works

`codecs.av1` is no longer a constant. `Capabilities::macos_videotoolbox` asks the engine, and the
engine requires **both**:

- `VTIsHardwareDecodeSupported(av01)` — M3-class silicon and later; and
- the loaded `applemedia` is Photon's patched build.

Neither implies the other, and the second is the one that bites: this M4 Pro reports AV1 hardware
decode and a stock plugin still dies on the first frame. The client's capability report is what
makes the host offer the AV1 rung, so this field is the gate between the fleet and that crash.

"Which plugin am I loaded against" has no other answer at runtime — file name, plugin version and
element API are identical — so patch 0003 marks `vtdec_hw`'s element description and the engine
reads it back. Nothing negotiates on a description, and a stock plugin simply lacks the string.
0003 is local-only and excluded from the upstream series.

Proved in both directions on the rig, same binary, same profile:

```
# patched
photon-gstreamer: applemedia plugin is Photon's patched build (AV1 av1C synthesis available)
photon-gstreamer: video branch attached: AV1 -> av1parse -> vtdec_hw -> CVPixelBuffer (zero-copy) -> Metal

# stock
photon-gstreamer: applemedia plugin is stock (AV1 refused: vtdec_hw crashes without codec_data)
photon-gstreamer: video branch attached: H265 -> h265parse -> vtdec_hw -> ...
```

With the stock plugin the client withheld AV1 and the host fell back to the HEVC rung — where it
promptly showed 268.86 ms of decode latency, which is #116 again and the reason the patched
plugin exists at all.

## The #119 guard stays

The guard that refuses AV1 caps without `codec_data` is still there and still runs — on a stock
plugin, where the crash is real. It stands down only when the marker says the decoder handles the
case. Belt and braces: if a future bottle silently replaces the staged plugin, the marker
disappears and the guard is back.

## Local reproduction, no rig — both shapes

**Live shape** (no `codec_data`, what WebRTC produces):

```
gst-launch-1.0 videotestsrc num-buffers=60 pattern=ball \
  ! video/x-raw,format=I420,width=1280,height=720,framerate=30/1 \
  ! av1enc usage-profile=realtime cpu-used=8 target-bitrate=2000 \
  ! av1parse ! video/x-av1,stream-format=obu-stream,alignment=tu \
  ! vtdec_hw ! fakesink sync=false
```

**Demuxed shape** (a real `av1C` in `codec_data`), which must keep working:

```
gst-launch-1.0 videotestsrc num-buffers=60 pattern=ball \
  ! video/x-raw,format=I420,width=1280,height=720,framerate=30/1 \
  ! av1enc usage-profile=realtime cpu-used=8 target-bitrate=2000 \
  ! av1parse ! qtmux ! filesink location=av1-sample.mp4
gst-launch-1.0 filesrc location=av1-sample.mp4 ! qtdemux ! av1parse \
  ! vtdec_hw ! fakesink sync=false
```

| | stock | patched |
|---|---|---|
| live | 0 frames, resource error | **60 frames** (`created av1C atom of 18 bytes`) |
| demuxed | 60 frames | **60 frames** (`using the av1C record from codec_data (4 bytes)`) |

The demuxed row is the one that matters for regressions: it passes on stock, it passed before this
work, and an earlier revision of patch 0002 broke it. It is cheap and rig-free, so it belongs in
any future change to this function.

Note the local stock failure on the live shape is an *error*, not the segfault the rig produced —
what an unmapped `GstMapInfo` contains is undefined, so the same missing configuration presents
differently in different processes. That is an argument for the fix, not against the crash report.

## What is still open

- **VideoToolbox accepted the synthesised record on the first attempt**, so no OSStatus
  troubleshooting was needed. If a future stream is rejected, the failure path now logs the exact
  `OSStatus` from `CMVideoFormatDescriptionCreate` rather than returning NULL silently.
- **A mid-stream sequence-header change keeps the original record.** The `av1C` is built once,
  from the first sequence header seen. Handling a change means rebuilding the format description
  and renegotiating on it — a larger job, noted in the patch header for upstream.
- **Only 8-bit 4:2:0 profile-0 AV1 has been exercised.** The header builder handles 10/12-bit and
  monochrome from the same fields, but nothing has produced such a stream here.
- **4K rungs remain unmeasured.** They are now reachable — the eligible rung above 1080p under
  `4k60` is AV1 — but nothing has run them.
- **Patches 0002 and 0004 are not upstream.** They are prepared for submission alongside 0001 in
  `docs/upstream/`; until they land, AV1 needs Photon's patched plugin.

## Commands

```
scripts/build/build-gstreamer-patched-macos.sh
eval "$(scripts/dev/rig-dev-login.sh gpu-test --ttl 2h)"
GST_PLUGIN_PATH=third_party/build/applemedia GST_DEBUG=vtdec:6 GST_REGISTRY=/tmp/reg.bin \
QUASAR_MEDIA_DEBUG=1 QUASAR_APP=Steam ./target/release/quasar-harness \
  --adapter gstreamer --profile 1080p60 --duration-s 30 --wire av1 --scenario baseline \
  --topology clean-lan --evidence-dir artifacts/runtime --evidence-name av1rig

cargo test -p quasar-client-core --features gstreamer-macos --lib av1_availability -- --nocapture
```

All four rig runs deleted their sessions; `GET /v1/sessions` was clean after each.
