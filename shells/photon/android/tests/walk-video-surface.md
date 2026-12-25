# Walk: the video surface under GPUI's UI

Emulator only. The question (ADR-0008 §2): does a `SurfaceView` behind the activity's window show
under GPUI's translucent UI, where GPUI's layout puts it, and does it survive losing its surface?
Nothing here needs a server, a sign-in or GStreamer. **Not walked yet**: record the result at the end
of this file.

Run it on API 35 (the AVD in `../README.md`). If it passes, run steps 1 to 6 once more on API 28, the
oldest Photon installs on: `SurfaceView` was rewritten between the two. The API 28 system image has to
be arm64 (`system-images;android-28;google_apis;arm64-v8a`).

## Before

1. Start the emulator with a real GPU (`-gpu host`) and note which renderer GPUI picks (step 1's log).
2. `device_list`, then `device_open` with the emulator's `hostId` and `deviceId`. Taps, rotation, Home,
   lock, screenshots and the recording go through the command it returns (`help` lists them). The build
   script's own `adb install` and `am start` are the one exception: they carry the launch extra.
3. Keep a log open: `adb logcat -v time RustStdoutStderr:V gpui-android:V AndroidRuntime:E '*:S'`.
4. Start a screen recording. A still picture cannot show that the bars move or that a frame flashed.

## The screen

Dark opaque strips on all four sides (GPUI). Between them a region with a thin red edge (GPUI), in
which GPUI fills nothing. The video is a 16:9 picture centred in the region, over the full width in
portrait. Over the video, drawn by GPUI: a half-black rounded panel with white text (`surface 1 · N
frames · M ticks`) and an opaque white chip. Four buttons in the top strip: Mode, End session, Resize,
Keyboard.

## Steps

| # | Do | See | Log (`RustStdoutStderr`) |
|---|---|---|---|
| 1 | `scripts/build/photon-build.sh android --video-probe` | Eight colour bars travel left, a white line falls. The bars go on **through** the panel, darker; the text and chip are crisp on top. The rest of the region is black | `WARNING: the video probe runs instead of the app (Bars)`, `video surface 1 created`, `video surface 1 is WxH`, `video probe: Bars on surface 1`, `video probe: 1 frames` |
| 2 | Watch 10 s | Frames rise by about 30 a second, ticks by about 60. The bars do not stutter with the text | `video probe: 300 frames` |
| 3 | Tap Resize, twice | The side strips widen, the picture shrinks with the region, still 16:9 and centred; then back. A lag of a frame or two is expected; a picture left behind is not | `video surface 1 is WxH` with a new size, and no `destroyed` |
| 4 | Rotate to landscape and back | The picture follows the region; no bars outside the red edge once it has settled | `video surface 1 is …`. A `destroyed` / `created` pair is allowed |
| 5 | Home, wait 5 s, open Photon again from the launcher | The bars again, moving, the panel on top, `surface 2` | `video surface 1 destroyed (let go in N ms)` with N under 100, `off surface 1`; on return `created`, `Bars on surface 2` |
| 6 | Lock the screen, wait 5 s, unlock | As step 5, `surface 3` | As step 5 |
| 7 | Tap Keyboard, then again | The keyboard covers the bottom; the video goes on above it; then all of it is back | No `destroyed` |
| 8 | Tap End session, then Start session | The region turns dark grey with no picture; then the bars are back, `surface 1` | `session false`, `video surface 1 destroyed`; then `video surface 2 created` |
| 9 | Tap Mode | A plain **blue** picture under the panel (the fixture is four blue frames: it does not move). Frames go on rising | `video probe: Codec`, `decoder started, low-latency key true` (`false` below API 30), `output format …`, frames |
| 10 | Steps 3 to 8 again, in codec mode | The same, with blue | The same, with `Codec on surface …` and `decoder started` after each new surface |
| 11 | `scripts/build/photon-build.sh android --video-probe=codec` | Blue from the start | `(Codec)` |
| 12 | `PHOTON_ANDROID_SEED=launch scripts/build/photon-build.sh android` | The app itself: the loader, then the session's HUD over black. With the HUD away the picture is plain black: **no loader or HUD left on it** | `display link at … fps`, `video surface 1 created` |
| 13 | `PHOTON_ANDROID_SEED=library scripts/build/photon-build.sh android` | The library as before this change: no see-through patch, no flicker while scrolling. Compare text with an older screenshot | No `video surface` line |

In every step, no line may say `WARNING: video surface … destroyed with its producer still on it`,
`video probe FAILED`, `renderer not recovered` or `gpuiVideo… failed`, and `AndroidRuntime` stays silent.

The `surface N` on screen counts a view's surfaces, from 1. The number in `video surface N` names the
view: it changes when Mode or Start session makes a new one, not when the app comes back.

## What it means

| Result | Verdict | Next |
|---|---|---|
| Steps 1 to 13 as described, on API 35 and API 28 | **The arrangement holds** | Take it into ADR-0008 as proven on the emulator; the engine work can start against `AndroidSurfaceTarget` |
| Bars pass, codec fails | The arrangement holds; the codec path does not | Read the `FAILED` line. `configure` failing: try without the low-latency key, then `adb shell dumpsys media.player` for the decoder's name. Not a reason to change the surface |
| The region is black, and frames rise | The video is behind something opaque, or is not where the region is | `adb shell dumpsys SurfaceFlinger`: find `SurfaceView[…]` and Photon's window. The window's layer must not be opaque (`isOpaque=false`; else `setFormat` in `GpuiActivity.onCreate` came too late or was undone); the video's frame must be the region's. If both are right, GPUI is clearing opaque: check that the window was opened `Transparent` |
| The region is black, and there is no `video surface … created` | The view never got a surface | `adb shell dumpsys activity top`: is `GpuiVideoLayer` the decor view's first child, with a size? If it is laid out and has no surface, the system does not serve a `SurfaceView` in a window whose surface the app took: go to `ASurfaceControl` |
| The video shows, and GPUI's panel, text and chip are missing over it | The window is left out where the video is (the transparent region) | `GpuiVideoLayer.requestTransparentRegion` no longer stops it: look for the window layer's `transparentRegionHint` in `dumpsys SurfaceFlinger`; it must be empty |
| The video covers the UI, or the red edge | The video is above the window | Its layer's z must be below the window's. Nothing here calls `setZOrderOnTop` or `setZOrderMediaOverlay`; look for who does |
| The panel is solid black, or its colours are wrong over the video | The alpha is lost or applied twice | `gpui-android`'s log names the backend. On GLES, `wgpu` reports only an opaque alpha mode: note it and repeat on Vulkan. On Vulkan, note the alpha mode (`Inherit` is expected) and photograph the panel over a white bar: 50 % black over white is mid grey |
| Something other than black shows in the region around the picture | The window is see-through to what is behind the app | Paint the letterbox: an Android-only black quad around the picture in the session screen, or a black view under the `SurfaceView` |
| Step 12 leaves the loader or HUD on the picture | An empty scene was not drawn | `event_stages::skips_scene`, `AndroidWindow::draw` |
| Steps 5 or 6 come back black, or `destroyed with its producer still on it` | Surface loss is not survived | The producer's thread did not see the lease end within 500 ms: find what it was blocked in. Not an arrangement failure if the next surface works |
| The picture trails the region badly in steps 3 and 4 | The UI thread's layout is too far behind GPUI's | Acceptable for the first engine. The fix is `ASurfaceControl`, whose transactions GPUI's thread can apply itself |

If the arrangement does not hold, the fallback is an `ASurfaceControl` child of the window's
`ANativeWindow` (API 29), fed by an `AImageReader` the codec renders into; `../README.md`, "The video
surface", says what it costs.

An emulator shows that the path works. It says nothing about latency, frame pacing, HDR, protected
content or a vendor's decoder.

## Result

Not run.
