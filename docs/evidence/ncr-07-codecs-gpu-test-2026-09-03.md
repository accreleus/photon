# NCR-07 — codec coverage on gpu-test, 2026-09-03

ADR-0002 lists "H.265 and AV1 not exercised". This closes the H.265 half, explains exactly why
neither had been exercised before, and finds a **process-killing bug on the AV1 path**.

Host: MacBook Pro, **Apple M4 Pro** (`system_profiler SPHardwareDataType`), macOS 26.6,
GStreamer 1.28.6. Rig: gpu-test (`https://192.0.2.5:8443`, RTX 5090 NVENC), app `Steam`, headless
harness runs of 40 s each. Every run deleted its session and re-read `GET /v1/sessions`.

## Why H.265 and AV1 had never been exercised

Not a missing profile. `GET /v1/me/profiles` returns 12 profiles, and **none of them is a codec**
— each carries a *rung ladder* the host walks:

```
recommended: 1080p60   confidence: low

4k120    risky      3840x2160@120  rungs: av1 2160p120 · hevc 2160p120 · av1 1440p120 · h264 1080p120
4k90     risky      3840x2160@90   rungs: av1 2160p90  · hevc 2160p90  · av1 1440p90  · h264 1080p90
4k60     risky      3840x2160@60   rungs: av1 2160p60  · hevc 2160p60  · av1 1440p60 (eligible) · h264 1080p60 (eligible)
1440p120 risky      2560x1440@120  rungs: av1 · hevc · av1 1080p120 · h264 1080p120
1440p90  risky      2560x1440@90   rungs: av1 · hevc · av1 1080p90  · h264 1080p90
1440p60  ELIGIBLE   2560x1440@60   rungs: av1 1440p60 · hevc 1440p60 · av1 1080p60 · h264 1080p60   (all eligible)
1080p120 risky      1920x1080@120  rungs: av1 · hevc · h264
1080p90  risky      1920x1080@90   rungs: av1 · hevc · h264
1080p60  ELIGIBLE   1920x1080@60   rungs: av1 1080p60 · hevc 1080p60 · h264 1080p60   (all eligible)
720p120  risky      1280x720@120   rungs: h264 only
720p90   risky      1280x720@90    rungs: h264 only
720p60   ELIGIBLE   1280x720@60    rungs: h264 only
```

So a client cannot ask for a codec; it asks for a profile and the host picks the highest rung the
client can decode. **The harness never posted a device capability probe**, and native profile lift
requires `client_type: "native"` *and* a stored probe — so every previous live run resolved against
a missing probe and was floored to the H.264 constrained-baseline rung, whatever profile it asked
for. That is the whole of ADR-0002's gap, and it was a harness defect, not a server or codec one.

The harness now posts `Capabilities::macos_videotoolbox` before launching, exactly as the shipped
shell does on sign-in. With that one change `1080p60` resolves to **hevc** instead of h264.

## Hardware decode support on this Mac

Measured with `VTIsHardwareDecodeSupported`, VideoToolbox's own answer, rather than inferred from
the chip name (new reporting test `hardware_decode_support_is_reported`):

```
VTIsHardwareDecodeSupported(H.264) = true
VTIsHardwareDecodeSupported(HEVC)  = true
VTIsHardwareDecodeSupported(AV1)   = true
```

M4 Pro, so AV1 hardware decode is present — the M1/M2 caveat does not apply here. Hardware is not
what blocks AV1.

## H.265 — exercised, and it works

Two runs, both negotiating `hevc` from the rung ladder:

| | 1080p60 | 1440p60 |
|---|---|---|
| negotiated codec (SDP / session) | **h265** | **h265** |
| resolved rung | `1080p60-hevc` | `1440p60-hevc` |
| video branch | `H265 -> h265parse -> vtdec_hw -> CVPixelBuffer (zero-copy) -> Metal` | same |
| first frame from track attach | **173 ms** | **81 ms** |
| decoded frames | 2459 | 2422 |
| `DecodeMs` p50 / p95 / max | 269.2 / 338.5 / 626.9 ms | 269.0 / 337.6 / 590.1 ms |
| `FullFrameCpuCopies` | **0** across 2471 frames | **0** across 2463 frames |
| NACKs emitted | 129 (0 lost of 5937) | 196 (0 lost of 3176) |
| clean stop | 61 ms | 67 ms |
| session after run | `stopped`, none live | `stopped`, none live |

`vtdec_hw` accepted H.265 and the zero-copy IOSurface path held: `zero-copy present active
(VideoToolbox IOSurface -> CVMetalTextureCache); full-frame CPU copies = 0`.

### Finding: H.265 decode latency is ~435× H.264's, and resolution-independent

A same-rig, same-build, same-app H.264 control run (`720p60`, the only h264-only profile):

| | H.264 720p60 | H.265 1080p60 | H.265 1440p60 |
|---|---|---|---|
| `DecodeMs` p50 | **0.62 ms** | 269.2 ms | 269.0 ms |
| `DecodeMs` p95 | 1.39 ms | 338.5 ms | 337.6 ms |
| frames in 40 s | 2407 | 2459 | 2422 |

Throughput is unaffected — all three sustain ~60 fps — so this is **added latency, not slowness**,
and the figure being identical at two resolutions rules out decode cost.

**Since diagnosed** — see `hevc-decode-latency-2026-09-03.md`. It is entirely receiver-side:
GStreamer's `vtdec` never reads the HEVC SPS, assumes level 6.2's picture-size limit for every
stream, and so computes a 16-frame decoded-picture buffer that it then holds — 266.67 ms at 60 fps
— even though the sender sets `bframes=0` and the SPS declares `sps_max_num_reorder_pics=0`.

Two claims above were wrong and are corrected there: `DecodeMs` ends on the **decoder's** src pad,
not the appsink (MED-15), so this was always decoder-internal; and the encoder emits no B-frames,
so that guess was mistaken.

~270 ms of added latency would erase the entire point of choosing a lower-bitrate codec for an
interactive stream, so it still blocks promoting HEVC above H.264 in the ladder.

## AV1 — **crashes the process**, and leaks a session doing it

AV1 is excluded by the client's own capability report: `Capabilities::macos_videotoolbox`
hard-codes `codecs.av1 = false` and its `decode` matrix carries an H.264 entry only. So the host
never offers the AV1 rung, whatever the hardware can do.

To find out what would happen if it did, `codecs.av1` was flipped to `true` **as a local
experiment, since reverted** — the field is still `false`, and this branch changes only the comment
above it to record why. The host promptly selected the AV1 rung, the branch attached — and the
harness died:

```
photon-gstreamer: video branch attached: AV1 -> av1parse -> vtdec_hw -> CVPixelBuffer (zero-copy) -> Metal
Segmentation fault: 11
```

From the crash report (`quasar-harness-2026-09-03-115453.ips`), `EXC_BAD_ACCESS
(KERN_INVALID_ADDRESS at 0x2)` on thread `rtpjitterbuffer0:src`:

```
libgstapplemedia.dylib  create_format_description_from_codec_data
libgstapplemedia.dylib  gst_vtdec_handle_frame
libgstvideo-1.0.0.dylib gst_video_decoder_decode_frame
libgstvideo-1.0.0.dylib gst_video_decoder_chain_forward
...
```

A null dereference **inside GStreamer's own `applemedia` plugin**, building the
`CMFormatDescription` from AV1 codec data. Not Photon logic: the branch construction, caps
negotiation and depayloading all succeeded, and the process died on the first frame handed to
`vtdec`. Either `av1parse` is not supplying the `codec_data` shape `vtdec` expects, or
`create_format_description_from_codec_data` does not handle the AV1 case at all in 1.28.6.

**Two consequences worth acting on:**

1. **AV1 must stay off the eligibility surface** until this is fixed upstream or worked around.
   The current `codecs.av1 = false` is accidentally protective — it should be a documented
   decision, not a stale default, because the obvious "the M4 decodes AV1, let's advertise it"
   change turns every AV1 session into a crash.
2. **A SIGSEGV bypasses every cleanup path we have.** `SessionLease::Drop` never ran, so the
   session was left `running` on gpu-test holding an encode slot and two containers
   (`quasar-sess-…`, `quasar-pulse-…`). It was deleted manually with an admin token and confirmed
   gone (`DELETE … -> 202`, `docker ps` shows no `quasar-sess` containers). Ctrl-C and panics are
   covered; a crash in a C library is not, and nothing short of a supervising process or a
   server-side lease timeout can cover it.

## Input RTT (#109), all three runs

| run | codec | n | p50 | p95 | max |
|---|---|---|---|---|---|
| 720p60 | h264 | 41 | 4.59 ms | 78.23 ms | 94.89 ms |
| 1080p60 | h265 | 41 | 4.55 ms | 72.02 ms | 98.79 ms |
| 1440p60 | h265 | 41 | 3.98 ms | 71.69 ms | 95.03 ms |

41 samples per 40 s run — the 1 Hz cadence plus the attach-time ping. p50 ~4–5 ms on the LAN with
a p95 an order of magnitude higher, consistent across codecs and resolutions, so the tail is a
property of the DataChannel sharing the transport rather than of the video rung.

## Commands

```
eval "$(scripts/dev/rig-dev-login.sh gpu-test --ttl 2h)"
QUASAR_MEDIA_DEBUG=1 QUASAR_APP=Steam ./target/release/quasar-harness \
  --adapter gstreamer --profile <720p60|1080p60|1440p60> --duration-s 40 \
  --scenario baseline --topology clean-lan --evidence-dir artifacts/runtime \
  --evidence-name ncr-07-<profile>

cargo test -p quasar-client-core --features gstreamer-macos --lib \
  hardware_decode_support -- --nocapture
```

## Still not exercised

- **AV1**, for the reason above. The branch is reachable and the hardware is capable; the decoder
  crashes. Needs an upstream fix or a `codec_data` workaround before it can be measured.
- **4K rungs.** `4k60`'s 2160p rungs are `risky` for this device and the eligible rung under
  `4k60` is `av1 1440p60`, so 4K cannot be reached without AV1 either.
- **H.265 above 1440p60**, for the same reason.
- **VP9** — not offered by the server and not claimed by the client.
