# Photon's vendored gpui-ios

`pierreaubert/gpui-toolkit`, `crates/gpui-ios`, at **eb292cf** (`eb292cf5b114b190cd0bd053203d8fa9b44e75c6`,
the `rev` `shells/photon/apple-mobile/Cargo.toml` pins), used through
`[patch."https://github.com/pierreaubert/gpui-toolkit"]` in `shells/photon/Cargo.toml`. `src/` and
the toolkit's `LICENSE` (ISC) are copied as they were; this file is Photon's delta.

## Origin and licences

Part of this crate derives from `itsbalamurali/gpui-mobile`, and part of that from Zed. One file derives
from Zed directly.

- **Commit:** a range, by file content: `2fde001c0e831c4880fd029f738e1286ad5a82b8` (2026-03-12) to
  `d5227c1eccb6c3f5cc07326b3b6577228c5b394b` (2026-04-05). The best match is
  `f75068f0e036c82fb10436549537d8daea83ef06` (2026-03-31). `LICENSE-APACHE` is the same file in all
  three, and in the commit `third_party/gpui_android/PHOTON.md` names.
- **Licence taken:** Apache-2.0. gpui-mobile's manifest offers
  `GPL-3.0-or-later OR AGPL-3.0-or-later OR Apache-2.0`; Photon uses these files under Apache-2.0.
- **Notices:** No NOTICE file or copyright line applies to the files used here, other than Zed's below.
  gpui-mobile's manifest names the author, Balamurali Pandranki.
- **Files that derive from it**, all changed since (in the toolkit, then as "Delta" lists):
  `src/{lib,momentum,platform_view}.rs`;
  `src/ios/{dispatcher,display,document_picker,events,mod,platform,text_input,text_system,window}.rs`;
  `src/ios/ffi/{app_callback_cell,consts,gpui_mod,ios_app_state,misc,set,take,window_list_wrapper}.rs`;
  `src/ios/text_system/{font,ios_text_system,ios_text_system_state,misc,string_index_converter,types}.rs`;
  `src/ios/window/{consts,fallback_atlas,foreign_parent,handle,ios_window,register,renderer,touch,types}.rs`;
  `src/platform_view/{platform_view_factory,platform_view_id,platform_view_registry,swift_platform_view,types}.rs`.
- **Compared and not counted**, because they share only UIKit calls, trait signatures or field names:
  `src/haptics.rs`, `src/ios/text_system/tests.rs`, `src/ios/window/{ios_raw_handles,misc}.rs` and
  `src/platform_view/{native_platform_view_host,swift_platform_view_factory}.rs`. In `window/misc.rs`
  that is the `UIEdgeInsets` struct and the `safeAreaInsets` call. The other 21 files under `src/`
  have nothing recognisable from it.
- **The Zed layer.** gpui-mobile's `src/ios/` follows Zed pull request 43655 ("gpui: Add iOS platform
  support", head `2a988a97e5e911fe6cf11e68dd6ff6c0c8f5fc3c`), whose text system is adapted from Zed's
  macOS one. That code is in the files above under `src/ios/`. `src/ios/keychain.rs` derives from
  `write_credentials`, `read_credentials` and `delete_credentials` in Zed's
  `crates/gpui/src/platform/mac/platform.rs` (compared at the same commit), and is changed since. All of it is
  in Zed's `crates/gpui`, whose manifest at that commit says `license = "Apache-2.0"`. Copyright
  2022 - 2025 Zed Industries, Inc.
- **In the files:** Photon put one comment line at the top of each file that derives from gpui-mobile or
  Zed. Those lines are not part of the patch for upstream.

The licence files here:

| File | What it is | SHA-256 |
|---|---|---|
| `LICENSE` | ISC, the toolkit's file | `acacb8c452576ce69f408c9c00785b90133acb3b9859db7e605d89fb066bb2d9` |
| `LICENSE-APACHE` | The Apache License 2.0, from `https://www.apache.org/licenses/LICENSE-2.0.txt` | `cfc7749b96f63bd31c3c42b5c471bf756814053e847c10f3eb003417bc523d30` |
| `LICENSE-APACHE-gpui-mobile` | `LICENSE-APACHE` of gpui-mobile, verbatim, from `https://raw.githubusercontent.com/itsbalamurali/gpui-mobile/1d3ec2a1d14a63b74d1f4269340441d4eeada27a/LICENSE-APACHE` | `ab07d6742de2a566c3d54ab9a2944161ab2c1cbe7f3f8b684cb7e8b0302e2b2d` |
| `LICENSE-APACHE-zed` | `LICENSE-APACHE` of Zed, verbatim, from `https://raw.githubusercontent.com/zed-industries/zed/2a988a97e5e911fe6cf11e68dd6ff6c0c8f5fc3c/LICENSE-APACHE` | `752daf2fb234ca4a1fa372c073fe127f44b7b90fd2529ae44273a64f9d53da7a` |

`scripts/release/mobile_backend_licences.py` puts these texts into the iOS and tvOS apps and checks that
they are there.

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

5. **A label, hint or value that goes away is taken off the element (2026-12-27).** When a node
   changed, `IosWindow::refresh_accessibility` (`src/ios/window/accessibility.rs`) wrote a text only
   if there was a new one, so the element kept the old one: the value of a field that had been
   emptied, for example. It now writes `nil` (`TextChange`, `src/accessibility/text_change.rs`, a new
   module of `src/accessibility.rs`). The diff reported such a change already, and an element is made
   new for each node, so a new one has no old texts. tvOS uses the same path.
   Tests: `text_change.rs` stands alone and runs on a Mac with `rustc --test` (its first lines).
   `src/accessibility/tests.rs` has one for the diff's side, which has never been compiled or run: no
   gate builds this crate's tests, and Cargo does not offer them on a Mac (#441). Neither shows what
   UIKit or VoiceOver does; that was not tried on a device or a simulator.

Not changed: the trackpad/indirect pan (`handle_indirect_scroll`) still dispatches each gesture
update at once (it now renders on the tick like everything else). The 120 Hz opt-in and the display
link's `preferredFrameRateRange` belong to the Swift host, not this crate.

## Upstream

Items 2 to 5 are meant to be contributed to `pierreaubert/gpui-toolkit` later; nothing has been
filed or pushed there yet. The patch is the diff of this directory against `crates/gpui-ios` at
eb292cf, minus the manifest (item 1).

## Dropping it

When the toolkit carries the delta, delete the `[patch]` entry and this directory, move the `rev`
to that commit (with the Rust toolchain it needs), and run the gates. Until then, moving the `rev`
means re-vendoring this crate from the new commit and re-applying the delta.
