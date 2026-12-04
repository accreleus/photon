# GPUI video spike: macOS evidence (2026-11-14)

> The script and the stand-in animation were removed when the shell gained real screens
> (`feat/photon-gpui-live-session`); both are in commit `0e50428`.

Captured with `shells/photon/evidence.sh` on the owner's MacBook Pro (Apple Silicon, macOS 27.3,
Xcode 27.2, rustc 1.100.0, Homebrew GStreamer 1.28.7). The built-in display is 2× and runs at
120 Hz. Screenshots come from `screencapture -x -o -l <window id>`. `run.log` is the app's own
output from the same run.

| File | Step | Shows |
|---|---|---|
| `initial.png` | window open, 2 s in | GPUI top bar and side panel. The `CAMetalLayer` stand-in animation fills the video element. The GPUI panel over the video is semi-transparent: the stripes show through it. |
| `clicked.png` | after the overlay button's click | The button reads "Click me (1)", the side panel reads "Overlay clicks: 1", and the panel is darker (the click toggles its alpha). |
| `resized.png` | window set to 1360×820 | The layer follows the element: 2160×1564 px at 2×. |
| `fullscreen.png` | after `toggle_fullscreen` | The layer fills the element at 2464×1822 px. |
| `restored.png` | after leaving fullscreen | Back to 2160×1564 px. |

How to read alignment:

- **Pixels.** The stand-in draws a 6-device-pixel magenta band on the drawable's own edges. GPUI
  draws a 1 pt green outline on the video element's edges. In every screenshot the two coincide.
- **Numbers.** `align_delta_pt` in `run.log` is Σ|Δ| between the GPUI element bounds and the video
  `NSView`'s rect, converted back to GPUI coordinates through AppKit (`convertRect:fromView:`). It
  is 0.000 at every step, and `drawable` equals `backing_px` at every step.

What this run does **not** show:

- **The click is synthetic.** It is a mouse-down/up `NSEvent` pair sent through
  `-[NSWindow sendEvent:]`, so it follows AppKit's real path into `GPUIView`. It is not a hardware
  click, but it does show that the video view underneath does not take the event.
- **Mid-animation alignment is unmeasured.** Alignment was checked after each resize or fullscreen
  transition settled, not during a live drag or the fullscreen animation.
- **No `core` frames.** The pixels in the video region come from the spike's own Metal stand-in,
  not from a decoded stream. The `Player` is constructed with the layer attached, starts signed
  out, and publishes heartbeats (`heartbeats=10`, `player_auth=SignedOut`, no session). No stream
  was started, because there is no server.
- **No latency or power measurement.** The window is non-opaque, which this approach requires, and
  no latency or power figure was taken for it.
