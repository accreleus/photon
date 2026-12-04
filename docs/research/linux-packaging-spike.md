# Linux packaging spike: Flatpak (P06-092 / ACC-50)

- **Date:** 2026-11-14
- **Host:** the owner's laptop, approved by the owner in place of the gpu-test. Bazzite (Fedora 44
  atomic), KDE Plasma on Wayland. Hybrid GPUs: NVIDIA RTX 2070 Max-Q (driver 615.78) and Intel
  UHD 630 (Comet Lake). Panel: 1920x1080 at 144 Hz or 72 Hz only, scale 1.25, no VRR. Wi-Fi 6 on
  5 GHz.
- **Server:** `https://quasar.example.com` (Quasar 0.6). The owner signed in and played.
- **Manifest:** `packaging/flatpak/com.accreleus.Photon.yml`.

## Verdict: go for Flatpak

The GNOME 51 runtime already carries everything the Linux engine needs, and hardware decode works
inside the sandbox on both GPU vendors. No extra GStreamer module, no bundled GStreamer and no
AppImage fallback is needed.

| Criterion | Result |
|---|---|
| Builds as a Flatpak | Yes. GNOME 51 runtime plus the rust-stable extension. The app is **8.7 MB installed**; the runtime is shared. |
| GStreamer in the runtime | 1.28.6, with webrtcbin, nice (0.1.23), gtk4paintablesink (gst-plugins-rs 0.15.2), pipewire, pulse, every RTP depayloader and parser, opus, nvcodec and va. |
| NVIDIA hardware decode | `nvh264dec` and `nvh265dec`, through `org.freedesktop.Platform.GL.nvidia-615-78-08` (installed automatically to match the host driver). The pipeline ran `rtph264depay ! h264parse ! nvh264dec`; the element name comes from the pipeline log. No `nvav1dec`: Turing has no AV1 decode. |
| VA-API hardware decode | `vah264dec` and `vah265dec` on the Intel GPU (iHD), with zero-copy into `gtk4paintablesink` and **full-frame CPU copies = 0**. No `vaav1dec`: Comet Lake has no AV1 decode. |
| Software decoders | Never used; the engine refuses them. (The 188 fallback frames in finding 1 were GPU-decoded frames copied through system memory, not software decode.) |
| Audio | The PulseAudio API through PipeWire works with `--socket=pulseaudio`. |
| Gamepads and relative pointer | Not yet tested by the owner. The manifest grants `--device=input` for gilrs/evdev. Pointer lock uses the Wayland pointer-constraints protocol, which needs no extra permission. |

finish-args used: `--share=network`, `--socket=wayland`, `--socket=fallback-x11`, `--share=ipc`,
`--device=dri`, `--device=input` (Flatpak >= 1.15.6), `--socket=pulseaudio`.

## Findings from the owner's play test

1. **Hybrid laptops: decode on the GPU that draws the window.** The decoder order puts NVIDIA
   first. On this laptop KDE and GTK render on the Intel GPU, so NVIDIA-decoded frames cannot be
   imported and fall back to system memory: `software_fallback_frames=188` in one session, with
   repeated `Dropping frame due to QoS`. With NVIDIA hidden (`CUDA_VISIBLE_DEVICES=`), `vah264dec`
   on Intel gave zero copies and zero fallback frames. **Change needed:** choose the decoder
   family by the render node GTK uses, not by a fixed order (a follow-up ticket).
2. **Wi-Fi power saving causes periodic stutter.** With power save on, ping peaked at 86 ms
   (average 5.4 ms, mdev 11.7 ms), and bursts of `Removing 139 expired NACKS` lined up with bursts
   of late-frame drops. That is the "smooth for a few seconds, then choppy" pattern. With
   `iw dev <if> set power_save off`: zero expired NACKs, `loss=0`, and late drops only at stream
   start. Photon could detect this (NetworkManager exposes it) and warn, the way Moonlight's
   documentation does.
3. **Packet loss shows as artifacts.** The video jitter buffer runs with `do_retransmission=false`
   and `drop_on_latency=true`, so a Wi-Fi burst becomes visible corruption until the next
   keyframe. This is Linux client tuning work.
4. **A 120 fps stream on a 144 Hz panel without VRR judders.** 144/120 holds one frame in five
   for an extra refresh. This panel supports only 144 Hz and 72 Hz, and Quasar offers 60, 90 and
   120 fps, so no rung divides evenly. That needs a server-side 72 or 144 fps rung, or a display
   with VRR.
5. **1080p and above are greyed out.** Neither GPU decodes AV1, so the server marks every
   multi-codec ladder `risky`, and Photon projects a risky profile as not eligible. This is
   ACC-141: the HEVC rungs are eligible and should be offered at every resolution.
6. **The video sink is clocked.** On Linux `gtk4paintablesink` runs with `sync=true`, while the
   Apple appsink presents on arrival. `PHOTON_VIDEO_SINK_SYNC=0` (added in this spike) switches it
   off for a latency A/B. The A/B has not been run yet.
7. **The UI is the GTK placeholder.** The Linux UI does not follow the Quasar look yet. By the
   phase-1 plan, that waits on the owner's verdict on the macOS client (M1 exit).

## Before a published build

- **Blocker for any shared build:** vendor the crates (flatpak-cargo-generator) and drop the
  build-time `--share=network`. `shells/linux/Cargo.lock` is now committed and the build uses
  `--locked`, so versions no longer float.
- Cap cargo parallelism. Full parallelism was OOM-killed (exit 137) on this laptop with a
  desktop session running; the manifest sets `CARGO_BUILD_JOBS=4`.
- Add a desktop file, AppStream metainfo and an icon.
- Store tokens through the Secret Service portal (`org.freedesktop.secrets`); they currently go to
  `$XDG_CONFIG_HOME/photon/tokens.json` at 0600, which inside the sandbox is the app's private
  config directory.

## Reproduce

```sh
# rust-stable follows the GNOME 51 SDK's freedesktop base (26.08).
flatpak install --user flathub org.gnome.Platform//51 org.gnome.Sdk//51 \
  org.freedesktop.Sdk.Extension.rust-stable//26.08 org.flatpak.Builder
flatpak run --user org.flatpak.Builder --user --force-clean --install \
  --state-dir=$HOME/code/.photon-flatpak/state $HOME/code/.photon-flatpak/build \
  packaging/flatpak/com.accreleus.Photon.yml
# Intel VA-API on a hybrid laptop, until finding 1 is fixed:
flatpak run --user --env=CUDA_VISIBLE_DEVICES= com.accreleus.Photon
```

Same host: `shells/linux` builds with 0 warnings, clean clippy and 66/66 tests in a Fedora 44
distrobox (Rust 1.96, GStreamer 1.28.9, GTK 4.22.5, libadwaita 1.9.4). That verifies the ACC-133
compile fixes.

## Addendum, 2026-11-30: the GPUI app on freedesktop 26.08

The manifest now builds `shells/photon` (the GPUI app; ADR-0004) on `org.freedesktop.Platform` and
`Sdk` 26.08 with the rust-stable extension (cargo 1.98). No GTK and no GNOME runtime.
`packaging/flatpak/photon-flatpak.sh` builds (`flatpak-builder --user`, state, build, repo and
bundle under `~/.cache/photon-flatpak`, cargo at 4 jobs), installs, runs (after a decoder preflight)
and bundles. Same laptop and session as above.

Finding 1 is fixed in core: the GPUI shell's Wayland tail takes only the VA family, on the
compositor's render node (`zwp_linux_dmabuf_feedback_v1.main_device`), and fails by name without
it. The GTK shell's paintable keeps NVIDIA first.

| Checked | Result |
|---|---|
| Size | **47.8 MB installed**, **12.1 MB** single-file bundle (`photon.flatpak`); the runtime is shared. |
| Preflight inside the sandbox | `vah264dec` and `vah265dec` on `/dev/dri/renderD128` (Intel), `nvh264dec` and `nvh265dec` through GL.nvidia (reported as unusable for the Wayland surface). gst's va plugin skips the NVDEC VA driver (VAAPI.nvidia), so no `varenderD129*` element registers. |
| Decode inside the sandbox | `filesrc ! qtdemux ! h264parse ! vah264dec ! fakesink` on a 30 s 1080p60 clip: 1800 frames in 3.5 s. |
| dmabuf import from the sandbox | `vah264dec ! video/x-raw(memory:DMABuf) ! waylandsink`: `created linux_dmabuf wl_buffer`, picture on screen. |
| The release app | Comes up on Wayland with the bundled faces; added fake-quasar (`127.0.0.1` with `--share=network`), trusted its certificate, signed in by typed keystrokes, browsed Home and the Library; the window title followed the screen ("Photon — Library"); the taskbar matched the desktop file. Tokens went to the Secret Service. |
| The session path | The engine connected on the shell's display from the sandbox (`zwp_linux_dmabuf_v1` v4, 121 formats, `wp_presentation`) and read the compositor's GPU (`/dev/dri/renderD128`). fake-quasar serves no media, so signaling failed there as designed; a played stream inside the Flatpak is **not yet** verified (needs a Quasar server). The same tail played zero-copy at 60 fps outside the sandbox (dev local-file hook, `vah264dec` on renderD128). |

finish-args, each with its reason in the manifest: `--share=network`, `--socket=wayland`,
`--socket=pulseaudio`, `--device=dri`, `--device=input` (Flatpak 1.18.4 here), `--filesystem=/run/udev:ro`,
`--talk-name=org.freedesktop.secrets`, `--talk-name=org.freedesktop.ScreenSaver`. No X11 socket:
the X11 video path is not built.

Found while packaging:

- With `CARGO_HOME` inside the source tree (`/run/build/photon/cargo`), cargo 1.98 found no
  `sotf-wgpu` in the GPUI fork's fresh checkout; `CARGO_HOME=/tmp/photon-cargo` builds.
- The bundled faces were read from the source tree only; `theme::font_dir` now also finds
  `share/photon/fonts` beside `bin/photon`, where the manifest installs them.
- Device facts read the runtime's `/etc/os-release`; in a Flatpak they now read the host's
  `/run/host/os-release`.
- Without `WAYLAND_DISPLAY` in the environment the app found no Wayland display handle and had no
  video surface; a desktop session always sets it.

The device-capability probe of that build decoded with the paintable's order (`nvh264dec` in the
Flatpak, while a GPUI session decodes with VA). Fixed since: the GPUI shell's report probes through
the same choice as its sessions (`wayland_hardware_decode_support`), so only what VA decodes is
advertised.

Not yet: vendored crates and no build-time network (Flathub), a played stream inside the sandbox,
and gamepads inside the sandbox.
