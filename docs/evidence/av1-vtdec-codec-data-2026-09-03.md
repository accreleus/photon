# AV1: what `vtdec_hw` is missing, and the guard that stops it crashing — 2026-09-03

`ncr-07-codecs-gpu-test-2026-09-03.md` found that enabling AV1 kills the process:
`EXC_BAD_ACCESS (KERN_INVALID_ADDRESS at 0x2)` inside `libgstapplemedia.dylib`'s
`create_format_description_from_codec_data`, called from `gst_vtdec_handle_frame`, on the first
frame handed to the decoder. This identifies the missing input and turns the crash into an error.

Host: MacBook Pro M4 Pro (AV1 hardware decode supported), macOS 26.6, GStreamer 1.28.6, `av1parse`
from `videoparsersbad` 1.28.6, `rtpav1depay` from `rsrtp` 0.15.3. Rig: gpu-test, `1080p60` resolving
to the `av1` rung. Two 20 s runs under the supervised harness, so a crash could not leak a session.

## The missing input

`create_format_description_from_codec_data` is named for what it needs, and for AV1 that is the
`av1C` configuration record — carried through GStreamer caps as `codec_data`. VideoToolbox cannot
build a `CMFormatDescription` for AV1 without it.

`av1parse` does not produce one. Its src caps, straight out of the run:

```
gst_av1_parse_update_src_caps:<video-parser> Update src caps
  video/x-av1, parsed=(boolean)true, stream-format=(string)obu-stream, alignment=(string)tu,
  width=(int)1920, height=(int)1080, chroma-format=(string)4:2:0, bit-depth-luma=(uint)8,
  bit-depth-chroma=(uint)8, profile=(string)main, level=(string)4.1, tier=(string)main
```

Complete in every other respect — resolution, profile, level, tier, chroma format, bit depth — and
no `codec_data`. So the crash is not a Photon defect: the branch built correctly, the caps
negotiated, the depayloader and parser both produced buffers, and the decoder dereferenced a null
pointer it should have checked for.

Worth stating plainly, because it is the upstream bug in one sentence: **`vtdec_hw` advertises AV1
sink caps that do not require `codec_data`, and then crashes when it is absent.**

```
SINK template: 'sink'
  video/x-av1
      stream-format: obu-stream (string)
          alignment: { (string)tu, (string)frame } (GstValueList)
```

Nothing in that template says `codec_data` is mandatory, so `av1parse` — which cannot produce one
— negotiates with it happily.

## Both negotiable configurations were tried

The brief asked for `obu-stream/tu` against `annexb`. `annexb` is not testable: it is not in
`vtdec_hw`'s AV1 sink caps at all, so the two elements would simply fail to link rather than reach
the decoder. The meaningful alternative is the other alignment the template does accept.

| `stream-format` / `alignment` | `av1parse` src caps carry `codec_data` | outcome |
|---|---|---|
| `obu-stream` / `tu` (default) | no | refused by the guard, no crash |
| `obu-stream` / `frame` | no | refused by the guard, no crash |
| `annexb` / any | — | not negotiable; absent from `vtdec_hw`'s sink caps |

Neither alignment changes the outcome, which is the expected result once the cause is the absence
of a field rather than the shape of the buffers. **No configuration produced a first frame**, so
`codecs.av1` stays `false`.

## The guard

`guard_av1_codec_data` in `core/src/media_gstreamer_macos.rs` watches the caps event on the pad
feeding the decoder. If AV1 caps arrive without `codec_data` it drops the event, drops every
buffer behind it, and reports a decode failure through the same fatal path any other pipeline
error takes. From the second run:

```
photon-gstreamer: video branch attached: AV1 -> av1parse -> vtdec_hw -> CVPixelBuffer (zero-copy) -> Metal
photon-gstreamer: session ended with error: video decode unsupported: the AV1 stream reached
  vtdec_hw without a codec_data (av1C) configuration record, which VideoToolbox needs to build a
  CMFormatDescription. … Negotiated caps: video/x-av1, …, alignment=(string)frame, …
harness-live: engine reported failure, stopping the wait: media pipeline failed
harness-supervisor: worker exited cleanly
harness-supervisor: GET /v1/sessions shows no live sessions for this identity
```

The process survived, the session stopped through the ordinary path, and the rig was left clean —
against a run of the same rung a day earlier that segfaulted and orphaned a session.

## The refusal is typed, and it ends the run

The first version of this reported through a `Sender<String>`, so the refusal arrived as the same
untyped prose as a dropped socket and came out as "media pipeline failed" — with a retry button
that could only ever fail again, because the host picks the codec and nothing on the client
changes between attempts. It is now `FatalReason::DecodeUnsupported { codec, reason }`, published
as `CandidateEvent::Failed { kind: DecodeUnsupported { codec } }`, which policy attributes to
`LaunchStage::Decode` and marks unretryable, so a shell can say *which* codec is unplayable
instead of "media failed".

The refusal also posts a `StreamError::Decode` on the bus, so the pipeline stops the way any other
stream error does. Without it the branch merely went quiet: upstream kept depayloading into a pad
that dropped everything, and the session sat producing nothing until its timeout.

The run ends non-zero, which it did not before:

```
photon-gstreamer: session ended with error: the AV1 stream reached vtdec_hw without a codec_data (av1C) ...
harness-live: candidate media error: av1 cannot be decoded on this device: ...
harness-live: DELETE /v1/sessions/757b0567-23af-411a-901a-96e1164e4d24
harness-live: run failed after session 757b0567-... was created; the lease deleted it on the way out
Error: Candidate(Media("av1 cannot be decoded on this device: ..."))
```

A run that refused to decode anything and then reported success was a run that lied about its
outcome.

It is a guard, not a fix. A crash turned into an error is still a stream that cannot be played,
which is why `codecs.av1` stays `false` and this is not a step towards enabling AV1. What it buys
is that the day someone does flip that field — or a host offers the rung for any other reason —
the failure is a message the session can act on rather than a dead process, and the supervisor is
no longer the only thing between us and a leaked rig session.

## Not filed upstream

No GStreamer issue was raised. Doing that responsibly needs a minimal reproducer that does not
involve a Quasar rig, an NVENC AV1 encoder and a WebRTC session — most likely
`videotestsrc ! av1enc ! av1parse ! vtdec_hw` on an AV1-capable Mac, which has not been built or
run. The finding is recorded here so that reproducer can be written from a known cause rather than
from a stack trace.

## A possible future workaround (accreleus/photon#125)

`av1C` is not a mysterious blob: it is a four-byte header followed by the sequence header OBU,
which is present in the stream the depayloader already produces. A pad probe could capture the
first sequence header OBU, synthesise the record, and set it on the caps before the decoder sees
them. That would be Photon working around a decoder bug by fabricating a field its own parser
declined to produce — worth doing only if AV1 becomes valuable enough to justify carrying it, and
worth measuring against simply staging a patched plugin.

## Commands

```
eval "$(scripts/dev/rig-dev-login.sh gpu-test --ttl 2h)"
GST_DEBUG=vtdec:6,av1parse:5,rtpav1depay:5,videodecoder:5 GST_DEBUG_FILE=… \
QUASAR_MEDIA_DEBUG=1 QUASAR_APP=Steam ./target/release/quasar-harness \
  --adapter gstreamer --profile 1080p60 --duration-s 20 --wire av1 \
  --scenario baseline --topology clean-lan --evidence-dir artifacts/runtime

# second run adds:
QUASAR_AV1_ALIGNMENT=frame
```

Both runs needed `codecs.av1` temporarily `true` for the host to offer the rung. That edit was
local and is **not** on this branch — `capability.rs` still reports `av1: false`.
