# Linux video spike: getting decoded frames to the screen under GPUI

Status: spike result, 2026-11-29. Code: `spike/linux-gpui-video/` (throwaway, not a workspace
member). Evidence: `spike/linux-gpui-video/evidence/`.

## The question

On macOS, core's video goes into a `CAMetalLayer` placed below GPUI's view, and GPUI clears to
transparent over the picture. Linux has no layer tree. The spike asks which of three paths should
carry video in the Linux GPUI backend, and whether any of them works at all with the pinned GPUI
fork.

## What the pinned GPUI fork offers on Linux

The pin at the time of the spike was `pierreaubert/sotf-3rdparties@233ef4e`, the commit
`shells/photon/Cargo.lock` named then (both have since moved to 05f47ae).

- **`gpui_linux` exists.** Wayland and X11 are both default features. Rendering goes through
  `gpui_wgpu` (wgpu 29 fork, Vulkan on Linux). Photon does not depend on it yet; on Linux the
  `photon` binary is still macOS-only and refuses to start.
- **The GPU follows the compositor.** It picks its adapter by a `CompositorGpuHint`, so on this
  hybrid laptop it renders on the Intel iGPU that KWin uses, even with the NVIDIA Vulkan driver
  visible on the host.
- **Transparent windows work on Wayland.** `WindowBackgroundAppearance::Transparent` clears the
  opaque region, so a surface below shows through.
- **The window exposes raw handles.** `Window` implements `HasWindowHandle` and
  `HasDisplayHandle`, giving the `wl_surface` and `wl_display` pointers.
- **Custom drawing exists.** `gpui::register_custom_draw`, `Window::paint_custom` and
  `gpui_wgpu::WgpuCustomDraw` let a callback record a render pass into GPUI's own wgpu frame, in
  scene order (UI painted later draws over it). It receives the `WgpuContext`, with device and
  queue.
- **wgpu-hal (Vulkan) enables `VK_KHR_external_memory_fd` and `VK_EXT_external_memory_dma_buf`,
  but not `VK_EXT_image_drm_format_modifier`.** A dmabuf can be imported as a `VkBuffer`. A
  *tiled* image (the decoder's own NV12 surfaces) cannot be imported as a texture without a
  wgpu-hal patch.
- **No "video surface" primitive exists.** `PrimitiveBatch::Surfaces` is a no-op on wgpu. There is
  a Wayland subsurface implementation (`foreign_parent`), but it embeds GPUI inside a host
  surface, not the other way round.

## The three paths, as built

All three share one decode: `filesrc ! qtdemux ! h264parse ! identity sync=true ! vah264dec`. The
clock sits before the decoder, so compressed frames arrive at the stream's rate, as a live
session's do. Every decoded frame is presented on arrival, as core's Apple tail does.

- **A: a dmabuf subsurface below GPUI.**
  - A second wayland-client handle on GPUI's own `wl_display` (`Backend::from_foreign_display`,
    with its own event queue) creates a `wl_subsurface` of GPUI's `wl_surface`. It is placed
    below its parent, desynchronised, and gets an empty input region.
  - The decoder's own NV12 (Intel Y-tiled) dmabufs are attached to it through
    `zwp_linux_dmabuf_v1` and scaled by `wp_viewport`. There is one `wl_buffer` per pooled decoder
    surface, and each sample is held until `wl_buffer.release`.
  - The streaming thread commits directly. GPUI only moves the subsurface (`set_position`, applied
    at GPUI's next commit) and leaves the video rect transparent. **Zero copies, no VPP pass, and
    GPUI does not redraw for video.**
- **B: a dmabuf imported into GPUI's wgpu frame.**
  - `vapostproc` scales to the element's device size and outputs **linear** I420 dmabufs. It
    offers linear only for I420/YV12; NV12 and RGB are tiled-only.
  - Each pooled dmabuf is imported once as a storage `VkBuffer` (`VK_EXT_external_memory_dma_buf`,
    dedicated allocation) and wrapped with `create_buffer_from_hal`.
  - A `WgpuCustomDraw` fragment shader reads I420 straight from that buffer (BT.709 limited range,
    one texel per pixel). **No CPU copy, but one VPP pass, and GPUI redraws the window for every
    video frame.**
- **C: a CPU copy into GPUI's wgpu frame.** The same shader, but `vapostproc` downloads I420 to
  system memory and `queue.write_buffer` uploads it: two full-frame copies through the CPU.

Every mode draws the same UI: an opaque title strip and a translucent HUD card over the picture.
During the runs, the moving ball passed under both and was occluded or dimmed by them in every
mode, so the UI draws over video in all three. The saved screenshots (`evidence/*.png`) catch the
ball near the top edge, though, and the test pattern's black background hides the card's plate.
They show the picture and the strip, not translucency. The proper check of UI over video is a
real stream in the backend.

## How it was measured

| Figure | Method |
|---|---|
| Latency | From the decoder's src pad (a pad probe reads `CLOCK_MONOTONIC`) to KWin's `wp_presentation.presented` time for the commit that carried the frame. That covers the whole present path: VPP, GPUI's frame wait, the compositor latch and scanout start. For A, the feedback is on our subsurface. For B and C it is requested on GPUI's `wl_surface` just before GPUI commits the frame that drew it. KWin's presentation clock is `CLOCK_MONOTONIC`, checked at bind. |
| Dropped | Decoded but never presented: overwritten in the latest-frame slot before a draw, or `discarded` by the compositor. |
| CPU | `getrusage` for the process, as a % of one core. |
| GPU | DRM fdinfo engine time for the spike's own client (`render`, `video`). Whole-GPU busy comes from the i915 RC6 residency: wall time not spent idle. KWin's own fdinfo is unreadable (not dumpable) and the i915 PMU needs `perf_event_paranoid` ≤ 0. |

- **Runs:** a 3 s warm-up, then 20 s measured, fullscreen on the real panel.
- **Clips:** `make-clips.sh` encodes a moving ball with a timestamp to H.264 on VA (`vah264enc`,
  30 Mb/s), at 60 fps in 1080p and 2160p.
- **UI redraw policies:** `video` means GPUI redraws when a video frame arrives (B, C) or the HUD
  changes (4 Hz), which is what a real client does. `display` means GPUI redraws at every refresh
  (`request_animation_frame`), the worst case.

**Machine:**
- Intel UHD 630 (CometLake-H GT2) plus an NVIDIA RTX 2070 Max-Q, on Bazzite (Fedora 44, kernel
  7.2).
- KWin Wayland; panel 1920×1080 at 144 Hz, scale 1.25.
- Mesa anv Vulkan, `intel-media-driver` 26.1 (RPM Fusion; Fedora's own build has no
  H.264/HEVC), GStreamer 1.28.9.
- All builds and runs happen inside the `photon-dev` distrobox; the host is not layered.

**Caveat:** i915 never raised the iGPU clock above its 350 MHz floor (`rps_cur_freq_mhz` = RPn
throughout, on AC). The busy percentages are at that clock, and part of the latency floor below
is probably KWin compositing at 350 MHz. The comparison between modes is like for like.

## Results

UI redraw policy `video` (the realistic one). Latency is p50 / p95 / p99 in ms; CPU is % of one
core; GPU is the spike's own render / video engine %, plus whole-iGPU busy.

| Run | Presented / decoded | Latency | Decode → submit p50 | CPU | GPU render / video | iGPU busy |
|---|---|---|---|---|---|---|
| A 1080p60 | 1202 / 1202 | **15.3** / 18.3 / 18.6 | 0.17 | **7.9** | **0.5** / 16.2 | 76 |
| B 1080p60 | 1199 / 1200 | 17.9 / 22.0 / 23.4 | 1.87 | 23.9 | 32.3 / 11.9 | 91 |
| C 1080p60 | 1200 / 1200 | 17.9 / 23.2 / 26.0 | 3.63 | 28.2 | 25.6 / 9.0 | 82 |
| A 2160p60 → 1080p | 1202 / 1202 | 18.4 / 21.9 / 23.6 | 0.16 | **8.1** | **0.3** / 44.4 | 84 |
| B 2160p60 → 1080p | 1200 / 1200 | **14.7** / 17.8 / 20.2 | 1.81 | 22.4 | 33.2 / 26.8 | 76 |
| C 2160p60 → 1080p | 1199 / 1200 | 19.0 / 22.4 / 23.4 | 6.00 | 28.5 | 35.9 / 22.1 | 81 |

UI redraw policy `display` (GPUI redraws at 144 Hz):

| Run | Presented / decoded | Latency | CPU | GPU render |
|---|---|---|---|---|
| A 1080p60 | 1199 / 1200 | 16.1 / 19.7 / 20.4 | 29.3 | 10.3 |
| B 1080p60 | 1198 / 1200 | 18.2 / 21.9 / 23.1 | 34.8 | 26.6 |
| C 1080p60 | 1200 / 1200 | 21.4 / 25.0 / 27.1 | 39.2 | 27.7 |
| A 2160p60 | 1199 / 1200 | 21.5 / 25.3 / 26.5 | 33.0 | 8.4 |
| B 2160p60 | 1200 / 1200 | 18.8 / 22.9 / 24.8 | 24.3 | 33.1 |
| C 2160p60 | 1199 / 1200 | 20.2 / 24.6 / 25.6 | 37.8 | 32.7 |

**Frame pacing:** every run's presented interval is the expected 60-on-144 cadence (p50 13.89 ms,
p95 20.84 ms, alternating two and three refreshes). The worst single interval is 34.7 ms (B and C, one
event each in 20 s). Drops are at most 2 per 1200 frames in every run, and every compositor `discarded`
count is 0 or 1.

What the numbers say:

1. **All three paths work on this fork and hold 1080p60 and 2160p60 without dropping frames.**
   This is a go.
2. **A costs least, because GPUI does not have to draw for video.**
   - CPU: about 8% of one core against 22 to 28%. The saving is GPUI's own redraws, not the
     present path. Under the `display` policy (GPUI redrawing at 144 Hz), A climbs to 29 to 33%,
     level with B and C. A GPUI redraw is CPU-heavy, and B and C must redraw at least at the video
     rate, while A need not redraw at all.
   - GPUI's render engine: about 0.5% for A against about 30% for B and C. Most of B and C's cost
     is the spike's naive shader: four unaligned byte reads per pixel from a storage buffer, run
     over the whole window. A's 144 Hz run puts GPUI's redraw alone at about 10%. A production B or
     C would sample textures and cost less. The extra full-window pass per video frame stays.
   - A's video pacing is independent of GPUI: the HUD can redraw at 4 Hz while the picture runs at
     60.
3. **Latency is within a few ms across all paths.**
   - The floor (about 15 ms p50 decode-to-scanout at 144 Hz) belongs to KWin on this iGPU, not to
     any path.
   - Each cell is one 20 s run, and differences of 2 to 4 ms are within run-to-run noise. B at
     2160p (14.7 ms) beating B at 1080p (17.9 ms) is that noise, not a property of B.
   - A's video engine reads 44% at 2160p against B's 27%, and A hands KWin a 4K buffer to scale.
     Not investigated.
   - The latency figures do not separate the paths; the CPU and GPUI-load figures do.
4. **C is the honest fallback.** It needs only `write_buffer`, so it runs on any wgpu backend
   (including GL on X11) and any decoder that can download. Against A it costs about 20 points of one
   core under the on-demand policy (about 10 under the 144 Hz one), and no measurable latency
   beyond noise.

## Recommendation

**Primary: path A on Wayland.** A `wl_subsurface` below GPUI's surface, fed the decoder's dmabufs
through `linux-dmabuf`, with `wp_presentation` feedback for scanout timing. It is the Linux twin of
the macOS architecture: a native layer below the UI, UI code never sees frames, and the spec's rule
for every platform holds. It is also the path a later HDR step can extend:
- `wp_color_management_v1` on the video subsurface alone;
- 10-bit P010 dmabufs pass straight through.

**Fallback: path C**, where A cannot run:
- an X11 session;
- a compositor without `zwp_linux_dmabuf_v1` v3+ or `wp_viewporter`;
- a decoder that cannot export dmabufs. On NVIDIA, `nvh264dec` outputs CUDA, GL or system memory
  only.

C is selected at runtime and logged. It is never silent, and never software decode.

**Not B.** It saves about 5 points of CPU over C but keeps C's GPUI-redraw cost, adds a VPP pass,
and depends on Vulkan plus linear I420. It is worth revisiting only if a future need puts video
*inside* GPUI's scene (video under blur, a picture-in-picture inside a scrolling list). The tiled
zero-copy variant would need `VK_EXT_image_drm_format_modifier` enabled in the fork's wgpu-hal.

### Second opinion (Fable 5.2, read-only consult)

The brief: the measurements above, the macOS architecture, and three questions (primary and
fallback; whether the foreign-display subsurface is an acceptable dependency; methodology). The
answer, condensed:

- **Same ranking: A primary on Wayland, C fallback, drop B.**
  - A mirrors the macOS underlay and keeps GPUI idle.
  - It is the only realistic HDR route (P010 with `wp_color_management_v1` on the subsurface).
  - B carries C's redraw cost, needs a same-GPU import, and gains nothing until wgpu-hal enables
    the modifier extension.
- **Driving the subsurface from outside GPUI is fine for a spike, not long term.** GPUI should
  own a "video underlay" API: subsurface creation, position and size from layout, and teardown.
  That makes one API shape for the `CAMetalLayer` and Wayland cases. Photon keeps only
  attach/damage/commit. It should land as a fork patch first, then be offered upstream.
- **The comparison supports the ranking, not the size of the gaps.**
  - The CPU and render-engine gaps are large enough to trust.
  - The p50 latency deltas (about 3 ms) are under half a 144 Hz refresh, on one machine, with
    the iGPU pinned at 350 MHz.
  - A moves 4K scaling into KWin, whose cost is not counted, which may explain A losing at 2160p.
  - Scale 1.25 probably prevents direct scanout, hiding A's best case.
  - Clips have no network jitter.

Taken on board: the backend follows A + C, and the risks below are Fable's three plus ours. The
fork-level underlay API is the long-term shape. For the first backend, the subsurface stays behind
one `platform::linux` type with the same create/place/teardown surface the fork API would have, so
moving it into the fork changes one file. The owner sees the exact text of any upstream proposal
before it is filed.

### Risks and how the backend handles them

| Risk | Handling |
|---|---|
| **Lifecycle races** (Fable). A streaming-thread commit to a surface GPUI has destroyed is a fatal protocol error that kills the whole connection, UI included. | The video subsurface is torn down before the window: the pipeline stops (no more commits), then the subsurface is destroyed, then the window closes. Commits check a "live" flag under the same lock teardown takes. |
| **Geometry sync** (Fable). Subsurface position applies only at the parent's commit, so a resize or layout change lags or tears unless GPUI commits in step. | The backend sets the position in the paint that lays out the video rect (GPUI's commit for that frame carries it). The viewport size is committed at once on the subsurface. Resize lag is at most one frame. |
| **Format coverage** (Fable). A compositor need not accept Intel Y-tiled NV12. | Read `zwp_linux_dmabuf_v1` v4 feedback (or v3 modifier events) and choose A only when the decoder's format and modifier are listed. Otherwise fall back to C at runtime, logged. Needs tests on GNOME, wlroots and NVIDIA. |
| **Foreign-display dependency.** A relies on GPUI's Wayland backend using the system libwayland (`wayland-backend` `client_system`), which it does. | One type behind the platform contract now; the fork-level underlay API later (above). |
| **NVIDIA-only desktops get C.** | Measure C with `nvh264dec` system memory as a follow-up; a CUDA→Vulkan or EGL dmabuf export path is future work. |
| **The latency floor is the compositor's.** | Out of our hands. A is the path that adds the least on top of it. |

## Follow-ups (not done here)

- The same measurement with `nvh264dec` (C, and whatever export path exists) on an NVIDIA-primary
  machine.
- A with the HUD hidden, to see whether KWin moves the subsurface to an overlay or scanout plane.
  Not attempted; it needs the GPUI surface to be fully transparent and unmapped regions.
- Add network jitter (a real stream) to test pacing; the clips arrive perfectly paced.
- Re-run with the iGPU allowed to clock up (root: `rps_min_freq_mhz`) to separate KWin's floor
  from the frequency cap.

## Reproduce

Inside `photon-dev`, with the session unlocked and the display awake:

```sh
spike/linux-gpui-video/make-clips.sh ~/photon-spike-media
(cd spike/linux-gpui-video && CARGO_TARGET_DIR=../../target/spike cargo build --release)
spike/linux-gpui-video/run-matrix.sh ~/photon-spike-media spike/linux-gpui-video/evidence 20
```
