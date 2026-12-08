# Photon's vendored gpui-ios

`pierreaubert/gpui-toolkit`, `crates/gpui-ios`, at **7cf1a4d** (`7cf1a4da358bb7885dfd4a8d6e24678c5c3d9f23`,
the `rev` `shells/photon/apple-mobile/Cargo.toml` pins), used through
`[patch."https://github.com/pierreaubert/gpui-toolkit"]` in `shells/photon/Cargo.toml`. `src/` and
the toolkit's `LICENSE` (ISC) are copied as they were; this file is Photon's delta.

## Delta

1. **Manifest.** The workspace-inherited package fields and dependencies are written out with the
   toolkit workspace's versions and features. The sibling `gpui-foreign-parent` names the
   toolkit's git URL at the same `rev`, and the fork's crates (`gpui`, `gpui_wgpu`, `wgpu`,
   `font-kit`, `objc`) the fork's URL with no `rev`, so all of them resolve to the locked crates
   and there is one `gpui`. `tests/`, `benches/`, the docs and the workspace's lint table are not
   copied (a path dependency outside Photon's workspace is not linted by Photon's clippy).

2. **Touch input renders only from the display-link tick (scroll judder on 120 Hz iPhones).**
   `IosWindow::request_forced_frame` (`src/ios/window/ios_window.rs`) ran the frame callback
   synchronously: every touch move rendered and presented a frame from inside the UIKit touch
   handler, off the vsync boundary, and left `forced_frame_pending` set, so the next display-link
   tick (`request_frame_for_window`, `src/ios/ffi/misc.rs`) force-rendered and presented again.
   That is two presents per vsync while a finger moves, one of them mistimed. It now only sets
   `forced_frame_pending`; the tick is the one place a frame is drawn, so there is at most one
   present per vsync, and input is drawn on the very next tick (no extra frame of buffering).
   The same applies to every other caller (pinch, tap, tvOS remote keys, trackpad scroll, the
   momentum pump, which runs inside the tick and so also presented twice per tick).
3. **Touch-scroll moves are coalesced to vsync.** A one-finger scroll's moves (`touch.rs`,
   `UITouchPhase::Moved` in `TouchState::Scrolling`) are no longer dispatched as they arrive.
   Each is added to a new `momentum::ScrollCoalescer` on the window (`touch_scroll`), and
   `IosWindow::flush_touch_scroll` dispatches their sum as one `MouseMove` + `ScrollWheel`
   (Moved) at the newest finger position. The tick calls it before the momentum pump and the
   render; `handle_touch_inner` calls it before any non-move touch event, and the pinch path
   before a pinch starts, so events keep UIKit's order (the Ended delta is still only the
   remainder since the last move). The first step past the scroll slop (Started) is still
   dispatched at once. Unit test: `momentum::tests::scroll_coalescer_*`.
4. **A pending touch-scroll delta is dropped on resign-active and background.** The app can be
   backgrounded mid-scroll without `touchesCancelled`; the delta left in `touch_scroll` was then
   applied on the first tick after the return, and the page jumped a few points.
   `IosWindow::discard_touch_scroll` (`touch.rs`) drops it unapplied; `gpui_ios_will_resign_active`
   and `gpui_ios_did_enter_background` call it for every window, and the new
   `gpui_ios_discard_touch_scroll` does it alone for a host that reports the life cycle its own
   way. Photon's host calls neither hook: `photon_mobile_set_active(false)` (`sceneWillResignActive`,
   which every way into the background passes through) calls `gpui_ios_discard_touch_scroll`.

Not changed: the trackpad/indirect pan (`handle_indirect_scroll`) still dispatches each gesture
update at once (it now renders on the tick like everything else). The 120 Hz opt-in and the display
link's `preferredFrameRateRange` belong to the Swift host, not this crate.

## Upstream

Items 2 to 4 are meant to be contributed to `pierreaubert/gpui-toolkit` later; nothing has been
filed or pushed there yet. The patch is the diff of this directory against `crates/gpui-ios` at
7cf1a4d, minus the manifest (item 1). Re-vendored from eb292cf on 2026-12-06: the delta
applied to the new source unchanged.

## Dropping it

When the toolkit carries the delta, delete the `[patch]` entry and this directory, move the `rev`
to that commit (with the Rust toolchain it needs), and run the gates. Until then, moving the `rev`
means re-vendoring this crate from the new commit and re-applying the delta.
