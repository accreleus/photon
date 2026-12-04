# HEVC's 269 ms, fixed at the source — gpu-test, 2026-09-03

`hevc-decode-latency-2026-09-03.md` diagnosed the HEVC decode latency: GStreamer's `vtdec` never
reads the HEVC SPS, assumes the largest level's picture-size limit for every stream, computes a
16-frame decoded picture buffer and holds it — 266.67 ms at 60 fps — while Quasar's encoder emits
no reordered pictures at all and says so in the SPS. There is no property to turn it off. This is
the patched plugin, measured against the stock one on the same rig, build and app.

Host: MacBook Pro M4 Pro, macOS 26.6, GStreamer 1.28.6. Rig: gpu-test, app `Steam`, 30 s runs.

## Result

| | stock `libgstapplemedia` | **patched** |
|---|---|---|
| computed DPB (`Calculated DPB size`) | 16 | **0** |
| declared decoder latency | 266.67 ms | **0 ms** |
| `DecodeMs` p50 | 269.19 ms | **0.88 ms** |
| `DecodeMs` p95 | 338.89 ms | **1.71 ms** |
| `DecodeMs` max | 699.36 ms | 42.40 ms |
| first frame¹ | 154 ms | **58 ms** |
| `FullFrameCpuCopies` | 0 / 1830 | 0 / 1846 |
| decoded frames in 30 s | 1794 | 1767 |
| clean stop / sessions after | yes / none | yes / none |

**306× less decode-stage latency**, and the zero-copy path is untouched. Both runs negotiated
`h265` on the `1080p60-hevc` rung.

The patched column is from the final build, after review dropped two dead clamps from the patch.
An earlier build of the same logic measured 1.32 ms p50 / 2.26 ms p95 / 77 ms first frame on the
same rig; the spread between the two patched runs is rig noise and neither is 269 ms.

¹ `FirstFrameMs` is measured from **track attach** to the first frame reaching the presentation
path, so it is not time-to-first-output-from-the-decoder and is not directly comparable with the
266 ms hold. It is smaller than the hold because the decoder is fed and the queue fills while the
rest of attach is still in progress — the hold overlaps setup rather than following it. It is
reported here because it moved (154 → 77 ms), not as a measurement of the hold; `DecodeMs` is the
number that measures the hold, and it is per-frame and steady-state.

The patched run's log shows the mechanism working:

```
vtdec.c:2101:get_hevc_dpb_size_from_codec_data:<video-decoder> SPS declares max_num_reorder_pics 0, max_dec_pic_buffering 2 at HighestTid 0
vtdec.c:1921:gst_vtdec_compute_dpb_size:<video-decoder> Calculated DPB size: 0
vtdec.c:2171:gst_vtdec_set_latency:<video-decoder> setting latency frames:0 time:0:00:00.000000000
```

against the stock plugin's:

```
vtdec.c:1918:gst_vtdec_compute_dpb_size:<video-decoder> Calculated DPB size: 16
vtdec.c:2083:gst_vtdec_set_latency:<video-decoder> setting latency frames:16 time:0:00:00.266666656
```

## Reorder depth > 0: exercised locally, because the rig cannot produce it

Everything above has `sps_max_num_reorder_pics = 0` — Quasar's encoder never emits reordered
pictures, so the rig can only ever exercise the "hold nothing" half of the patch. The other half
matters just as much: a decoder that ignored a *non-zero* reorder depth would emit frames out of
presentation order, which is a correctness bug rather than a latency one.

`vtdec.c`'s output loop pushes while `queue_length > dpb_size`, so a DPB of *n* should hold *n*
frames and leave *n+1* in the queue at steady state. Synthesised locally with x265, no rig
involved:

```
gst-launch-1.0 videotestsrc num-buffers=120 pattern=ball \
  ! video/x-raw,format=I420,width=1280,height=720,framerate=30/1 \
  ! x265enc key-int-max=60 speed-preset=medium option-string="bframes=3:b-adapt=0" \
  ! h265parse ! video/x-h265,stream-format=hvc1,alignment=au,profile=main \
  ! vtdec_hw ! fakesink sync=false
```

| | stock | **patched** |
|---|---|---|
| SPS `max_num_reorder_pics` / `max_dec_pic_buffering` | 2 / 5 | 2 / 5 |
| `Calculated DPB size` | 16 | **2** |
| declared latency | 533.33 ms (16 frames @ 30 fps) | **66.67 ms** (2 frames) |
| reorder queue at steady state | — | **3** (`dpb + 1`, as the loop implies) |
| buffers reaching the sink | 120 | 120 |
| buffer times at the sink | strictly increasing, 33.33 ms apart | strictly increasing, 33.33 ms apart |

So the patched decoder holds **exactly what the stream asks for** — 2, not 0 and not 16 — and the
output is still in presentation order. That is the assurance the rig runs cannot give: it shows
the patch reads the field rather than hard-coding a low number.

Two notes on reproducing it. x265enc has no `bframes` property; the setting goes through
`option-string`, and `b-adapt=0` stops x265 deciding it does not want B-frames for a synthetic
clip. `vtdec_hw` also returns `VTDecompressionSessionCreate returned -12911` unless the input is
constrained to 8-bit `I420` and `profile=main` — Homebrew's x265 is a multi-bit-depth build and
otherwise negotiates something VideoToolbox will not decode in hardware here. Neither is a
property of the patch; both cost time to rediscover.

## H.264 is unchanged

The patch touches only the HEVC branch — H.264 has always parsed its SPS — and the measurements
agree. Three 720p60 runs:

| | stock | patched | patched (repeat) |
|---|---|---|---|
| computed DPB | 0 | 0 | 0 |
| `DecodeMs` p50 | 0.57 ms | 1.26 ms | 0.68 ms |
| first frame | 50 ms | 51 ms | 52 ms |

The repeat is there because the first patched run's 1.26 ms could have been read as a regression.
It is run-to-run variance on a shared rig — the DPB is 0 in all three, and the H.264 code path is
not reachable from the changed function.

## The patch

`third_party/patches/gst-plugins-bad/0001-vtdec-derive-hevc-dpb-from-sps.patch`, written in
upstream shape so it can be submitted to gst-plugins-bad as-is.

It reads `sps_max_num_reorder_pics` at `HighestTid` from the SPS carried in the hvcC decoder
configuration record — the number of pictures that may precede a picture in decoding order and
follow it in output order, which is exactly how many the reorder queue must hold. When there is
no `codec_data`, or it will not parse, it falls back to the existing level-derived formula, so no
stream that works today stops working. The H.264 path in the same file sets the precedent of
consulting the stream.

**No clamp is applied on the new path, and none is needed.** An earlier draft bounded the value by
`sps_max_dec_pic_buffering_minus1 + 1` "for streams declaring an inconsistent pair", and then
clamped again to 16. Both were dead code, and the stated reason was wrong: `gst_h265_parse_sps()`
reads the field with `READ_UE_MAX (..., sps->max_dec_pic_buffering_minus1[i])`, which is itself
read with a maximum of `MAX_DPB_SIZE - 1` (16). A parsed SPS therefore cannot declare more than
15, nor exceed its own DPB bound; one that tried would fail to parse and take the fallback. The
clamps are gone and the reasoning is in the patch header, where an upstream reviewer will look for
it. (The level-derived fallback keeps its own `MIN(…, 16)` — that path computes from level tables
rather than from a validated field, so the bound there is doing real work.)

The diff is 125 lines, one file, one new static function plus a three-line early return.

## Building it

`scripts/build/build-gstreamer-patched-macos.sh` fetches the pinned `gst-plugins-bad-1.28.6` tarball
from GStreamer's release server (SHA-256 `6636f2c2…`, verified), applies patches whose own hashes
are verified, and builds **only** `libgstapplemedia.dylib` with meson against the installed
Homebrew headers. It installs nothing and writes only under `third_party/build/`.

Two things the recipe had to work around, both documented in the script:

- `gstglconfig.h` is generated and Homebrew installs it under `lib/gstreamer-1.0/include` rather
  than `include/`, and no `.pc` file points there. Without that include path, applemedia's GL
  sources do not compile.
- meson's `-Dgl=enabled` is required as well as `-Dapplemedia=enabled`: with `auto_features=disabled`
  the GL dependency is skipped, applemedia compiles against GL headers anyway, and the link fails
  on missing `gst_gl_*` symbols.

The built plugin links `libgstcodecparsers` by `@rpath`, which does not exist outside the build
tree, so the script rewrites that one entry to the pinned Homebrew library — same version, same
ABI — and fails if any GStreamer library is still resolved by `@rpath`.

`PHOTON_PATCHED_APPLEMEDIA=1 scripts/build/stage-gstreamer-macos.sh <Photon.app>` stages it in place of
the bottle's, printing the substitution and the hash.

**`dev-app.sh` now sets that variable by default**, falling back to the stock plugin (loudly) when
the patched one has not been built, so a dev build is never quietly 267 ms slower than the code
being measured. `PHOTON_PATCHED_APPLEMEDIA=0` opts back out, which is what to use when reproducing
a report from a released build. **`package-macos.sh` is deliberately untouched**: shipping a
modified LGPL binary is a decision with obligations attached, not a default.

## Licensing

`gst-plugins-bad` is LGPL-2.1-or-later, so a bundle containing this plugin ships a modified LGPL
binary. The patch, the build script and the relink instructions are all in-tree —
`docs/licenses/gstreamer-macos.md` carries the notice — and the recipe (source hash plus patch
hashes) is pinned in `gstreamer-macos-release-lock.json`. The resulting dylib's hash is
deliberately *not* pinned: the linker records paths and timestamps, so the build is not
byte-for-byte reproducible and pinning the artifact would fail the next rebuild for no benefit.
The SBOM generator detects a staged plugin whose bytes differ from the bottle's — by comparing
hashes, not by trusting the flag — and records it as a Photon-patched build.

## What this does not settle

- **Streams whose parameter sets arrive in band are not helped.** The DPB is computed at
  negotiation from `codec_data`, so an `hev1`/byte-stream source with no hvcC record still takes
  the level-derived fallback and its 16-frame queue. Quasar's is `hvc1` with a hvcC record, so
  this does not affect Photon today; it is stated in the patch header as a known limitation for
  upstream, where doing better means recomputing the DPB when the first in-band SPS is seen and
  updating the latency afterwards.
- **The patch is not upstream.** Until it is, every machine that wants fast HEVC needs this build
  step, which is why it stays opt-in and why the stock path is untouched.
- **HEVC is still not promoted in the ladder.** That is a product decision (#116) and wants a
  patched plugin actually shipping first — the client's capability report is what makes the host
  offer the rung.
- **4K is still out of reach**, because every eligible rung above 1080p under `4k60` is AV1, which
  is blocked on its own decoder defect (#119, #125).

## Commands

```
scripts/build/build-gstreamer-patched-macos.sh
eval "$(scripts/dev/rig-dev-login.sh gpu-test --ttl 2h)"

# patched
GST_PLUGIN_PATH=third_party/build/applemedia GST_DEBUG=vtdec:6 GST_REGISTRY=/tmp/reg.bin \
QUASAR_MEDIA_DEBUG=1 QUASAR_APP=Steam ./target/release/quasar-harness \
  --adapter gstreamer --profile 1080p60 --duration-s 30 --scenario baseline \
  --topology clean-lan --evidence-dir artifacts/runtime --evidence-name patch-hevc-patched

# stock: the same without GST_PLUGIN_PATH
```

All five runs deleted their sessions; `GET /v1/sessions` was clean after each.
