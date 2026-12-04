# HEVC's ~269 ms decode latency — diagnosed, 2026-09-03

`ncr-07-codecs-gpu-test-2026-09-03.md` measured `DecodeMs` p50 at **269 ms** for H.265 against
**0.62 ms** for H.264 on the same rig, build and app, identical at 1080p60 and 1440p60. This
finds the cause.

**It is not the encoder, and it is not a Quasar-side problem.** The sender is already configured
exactly as it should be. The receiver's `vtdec` throws that configuration away and holds 16 frames
before emitting the first one.

Host: MacBook Pro M4 Pro, macOS 26.6, GStreamer 1.28.6. Rig: gpu-test, app `Steam`, three 30 s runs
with `GST_DEBUG=vtdec:6,videodecoder:5,h265parse:5,h264parse:5`.

## Correction to the earlier evidence

`ncr-07` said `DecodeMs` "is measured parser-src-pad to appsink … so it includes queue residency
and any reorder window", and guessed at encoder B-frames. The first half is wrong: the probe ends
on the **decoder's src pad**, not the appsink (`media_gstreamer_macos.rs`, MED-15 — ending at the
appsink would have folded in the decoded-frame queue and been survivor-biased). So the 269 ms was
always *inside the decoder*, which is where it turned out to be. The B-frame guess is wrong too;
see below. Both are corrected in this PR.

## 1. The sender is not at fault

`quasar/node-agent/src/session/pipeline/encoders.rs`, the NVENC path gpu-test uses, sets for every
codec including HEVC:

```rust
props.set("preset", "p4");
props.set("tune", "ultra-low-latency");
props.set_first(&["bframes", "b-frames"], "0");  // no reordering — latency + simple decode
props.set("rc-lookahead", "0");                  // lookahead adds latency
```

And the stream says the same thing. Parsing the `codec_data` from the negotiated caps of the
1080p60 run (hvcC → SPS, emulation-prevention bytes stripped):

```
profile_idc=1 (Main) tier=0 general_level_idc=123 (level 4.1) max_sub_layers_minus1=0
pic 1920x1088
  sps_max_dec_pic_buffering_minus1=1  (DPB = 2)
  sps_max_num_reorder_pics=0
  sps_max_latency_increase_plus1=0
```

`sps_max_num_reorder_pics = 0`. The encoder emits no reordered pictures and declares as much. A
conforming decoder needs to hold **nothing**.

## 2. The receiver ignores all of it

From the 1080p60 run's GStreamer log, at caps negotiation:

```
vtdec.c:1918:gst_vtdec_compute_dpb_size:<video-decoder> Calculated DPB size: 16
vtdec.c:2083:gst_vtdec_set_latency:<video-decoder>      setting latency frames:16 time:0:00:00.266666656
gstvideodecoder.c:5158:gst_video_decoder_set_latency:   min_latency:0:00:00.266666656 max_latency:0:00:00.266666656
```

266.67 ms of declared latency, against 269.2 ms measured. And it is not merely *declared* — the
reorder queue reaches 17 and stays there for the rest of the run:

```
vtdec.c:1785:gst_vtdec_session_output_callback: pushed frame 15, queue length 16
vtdec.c:1785:gst_vtdec_session_output_callback: pushed frame 16, queue length 17
vtdec.c:1785:gst_vtdec_session_output_callback: pushed frame 21, queue length 17
```

The H.264 control run, same code path, same machine:

```
setcaps video/x-h264 … profile=(string)constrained-baseline, level=(string)3.2 …
vtdec.c:1918:gst_vtdec_compute_dpb_size:<video-decoder> Calculated DPB size: 0
vtdec.c:2083:gst_vtdec_set_latency:<video-decoder>      setting latency frames:0 time:0:00:00.000000000
```

Zero frames, hence 0.62 ms. The difference between the two codecs is entirely this number.

## 3. Where the 16 comes from

`gst-plugins-bad/sys/applemedia/vtdec.c`. `gst_vtdec_compute_dpb_size` dispatches per codec: the
H.264 path parses the SPS out of the codec data and derives the DPB from the stream's own level;
the HEVC path does not look at the SPS at all.

```c
static gboolean
compute_hevc_decode_picture_buffer_size (GstVtdec * vtdec,
    GstBuffer * codec_data, int *length)
{
  /* This value should be level dependent (table A.8)
   * but let's assume the maximum possible one for simplicity. */
  const gint max_luma_ps = 35651584;
  const gint max_dpb_pic_buf = 6;
  …
  pic_size_samples_y = vtdec->video_info.width * vtdec->video_info.height;
  if (pic_size_samples_y <= (max_luma_ps >> 2))
    max_dbp_size = max_dpb_pic_buf * 4;
  …
  *length = MIN (max_dbp_size, 16);
}
```

`max_luma_ps` is level 6.2's limit, assumed for every stream. `max_luma_ps >> 2` is 8 912 896
samples, so **every picture up to about 8.9 MPixels lands in the first branch**: 6 × 4 = 24,
clamped to 16. 1920×1088 gives 16. 2560×1440 gives 16 — confirmed by a third run, which is exactly
why the measured figure was identical at both resolutions. Nothing short of a >26 MPixel picture
produces a smaller number.

The queue is then enforced, not advisory, in `gst_vtdec_output_loop`:

```c
while (gst_vec_deque_get_length (vtdec->reorder_queue) <= vtdec->dbp_size
    && !vtdec->pause_task && !vtdec->is_flushing && !vtdec->is_draining)
  g_cond_wait (&vtdec->queue_cond, &vtdec->queue_mutex);
```

Frame *n* does not leave the decoder until frame *n+16* has entered it. At 60 fps that is
266.67 ms, whatever the encoder said.

## 4. No client-side knob exists

`gst-inspect-1.0 vtdec_hw` lists `qos`, `max-errors`, `discard-corrupted-frames`,
`automatic-request-sync-point*`, `min-force-key-unit-interval` — and nothing about latency,
reordering or DPB size. `vtdec.c` also never sets `kVTDecompressionPropertyKey_RealTime`, so there
is not even an Apple-side low-latency mode being requested that we could lean on. There was no
`QUASAR_` override to try, which is why this document ends in a recommendation rather than a
tuning run.

## 5. What to do

In order of how much it costs:

1. **Do not promote HEVC above H.264 for native macOS clients.** The client's own capability
   report is what makes the host offer the HEVC rung; keeping HEVC out of it holds the ladder at
   H.264 until the decoder is fixed, in exactly the way `codecs.av1 = false` already holds AV1.
   267 ms of fixed added latency is worse for an interactive stream than anything the bitrate
   saving buys back. Filed as accreleus/photon#116; it is a product decision, not one this
   document takes.
2. **Fix it upstream.** The HEVC path should read `sps_max_num_reorder_pics` from the SPS — the
   field exists, `GstH265Parser` already parses it, and the H.264 path in the same file sets the
   precedent of consulting the stream. A conforming decoder need only hold
   `sps_max_num_reorder_pics` pictures, which is **0** for every stream Quasar's encoder produces.
   The comment in the source shows the current value is a deliberate simplification, not an
   oversight, so this wants an upstream merge request and a rationale, not a bug report.
3. **Carry a patched `gst-plugins-bad` in `scripts/build/stage-gstreamer-macos.sh`** if the upstream fix
   is slow and HEVC becomes worth having. This means building the plugin from source instead of
   staging Homebrew's, which is a real cost to the release toolchain — worth it only once someone
   wants HEVC shipped.

## 6. What was *not* filed

No issue was raised on `accreleus/quasar`. The brief anticipated a server-side fix
(`bframes=0`, DPB/reorder limits), but the encoder already does all of that and the SPS proves it:
filing there would send that repo chasing a defect it does not have. The one server-side remark
worth making is small and is noted for whenever someone touches that file: `encoders.rs` reads
back `rc-mode`/`rate-control` to catch a silently-dropped set, but does not read back `bframes` —
so if a future nvcodec generation renames that property again, B-frames would come back on and
nothing would say so. The SPS dump above is how this run confirmed it independently.

## Runs

```
eval "$(scripts/dev/rig-dev-login.sh gpu-test --ttl 2h)"
GST_DEBUG=vtdec:6,videodecoder:5,h265parse:5,h264parse:5 GST_DEBUG_FILE=… \
QUASAR_MEDIA_DEBUG=1 QUASAR_APP=Steam ./target/release/quasar-harness \
  --adapter gstreamer --profile <1080p60|1440p60|720p60> --duration-s 30 \
  --scenario baseline --topology clean-lan --evidence-dir artifacts/runtime
```

| profile | codec | computed DPB | declared latency | measured `DecodeMs` p50 |
|---|---|---|---|---|
| 720p60 | h264 (constrained-baseline, level 3.2) | 0 | 0 ms | 0.62 ms |
| 1080p60 | h265 (main, level 4.1) | 16 | 266.67 ms | 269.2 ms |
| 1440p60 | h265 (main) | 16 | 266.67 ms | 269.0 ms |

All three runs were supervised, deleted their sessions, and left `GET /v1/sessions` clean.
