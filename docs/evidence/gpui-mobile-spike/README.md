# GPUI on tvOS, iOS and iPadOS: spike evidence (2026-11-15)

Can photon's GPUI shell (ADR-0004) run on tvOS and iOS through gpui-toolkit's `gpui-ios`
backend, and what does it cost? Simulators only (Xcode 27.2, tvOS 27.0 "Apple TV 4K (3rd
generation)", iOS 27.0 "iPhone 18 Pro" and "iPad Pro 13-inch (M5)"), toolkit at the pinned
`eb292cf5` unless stated. Every screen shows fixture data (`shells/photon/src/fixtures.rs`,
documentation addresses only). The hint text "for example https://quasar.lan:8443" on the
add-server screen is UI copy from `screens.rs`, not fixture data.

| # | Question | Answer | Evidence |
|---|----------|--------|----------|
| 1 | Toolkit's own showcase builds and runs | PARTLY | Builds at `eb292cf5` and `main` (3d76f6ee) with stable 1.100; both trap at launch under SDK 27 (no UIScene life cycle). With the 7-file patch (kept once, at `shells/photon/apple-mobile/toolkit-patches/0001-scene-lifecycle-issue-119.patch`, removed once upstream fixed it in 72af024f/a7bc4fb2; see git history) both run: `q1-toolkit-showcase-*.png` |
| 2 | photon's screens on tvOS and iOS, no fork | YES | `q2-tvos-*.png`, `q2-iphone-*.png`: same `screens::render`, fixtures, kit components |
| 3 | Video `CAMetalLayer` below a transparent GPUI view | YES (host workaround) | `q3-tvos-session-t2.5s.png` vs `-t3.3s.png` (moving stand-in under GPUI's glass card), `q3-iphone-session-a/b.png`, `q3-ipad-session-landscape.png`; control `q3-tvos-session-opaque-control.png` (black) |
| 4 | tvOS focus with the remote | YES, with 2 host fixes | Real Siri Remote presses (XCUIRemote): `q4-tvos-remote-raw-*.png` (Down moves, Select does nothing and drops focus), `q4-tvos-remote-select-fix-*.png` (Select activates); hook run `q4-tvos-hook-*.png` |
| 5 | iOS/iPadOS touch, keyboard, safe areas, rotation, iPad | PARTLY | Taps and typing work (`q5-iphone-typed-with-keyboard.png`); Return inserts a newline (`q5-iphone-return-inserts-newline.png`); no keyboard avoidance; iPad and rotation OK (`q5-ipad-*.png`, `q5-iphone-sign-in-landscape.png`) |
| 6 | core compiles for both simulator targets | YES (no media engine) | `cargo +stable build --locked -p photon-apple-mobile --target aarch64-apple-{tvos,ios}-sim`: core with `http-client` (reqwest, rustls, ring) builds; 2 dead-code warnings |

## 1. The toolkit's showcase

- Toolchain: Photon's pinned 1.96.0 has no iOS/tvOS std installed on this Mac; stable 1.100.0 has
  all four targets. The toolkit's Justfile uses `+nightly -Zbuild-std` for tvOS; stable works
  without it (the tvOS targets ship a prebuilt std now). No nightly is installed and none was needed.
- Build (pinned, `--release`, fresh target dir, warm registry): iOS staticlib 48 s, tvOS 58 s,
  Xcode app 3–5 s each. `main` (3d76f6ee, needs Rust ≥ 1.98): 56 s and 56 s. Commands in
  "Commands" below.
- Run: both apps trap at launch under SDK 27:
  `_UIApplicationEvaluateRuntimeIssueForNoSceneLifecycleAdoption … Application failed to launch:
  UIScene life cycle is required for apps built with this SDK` (EXC_BREAKPOINT). Same on `main`.
- With the scene-lifecycle patch (`shells/photon/apple-mobile/toolkit-patches/0001-scene-lifecycle-issue-119.patch`, removed once upstream fixed it in 72af024f/a7bc4fb2; see git history; scene manifest + `SceneDelegate` in both showcase hosts;
  in `gpui-ios/src/ios/window/ios_window.rs` after line 238, attach the `initWithFrame:` window to
  the connected `UIWindowScene`) both showcases render on both runtimes:
  `q1-toolkit-showcase-{tvos,ios}-{eb292cf5,main-3d76f6ee}.png`.

## 2. Structure

- `shells/photon` (lib `photon`): `screens`, `theme`, `retiring`, `fixtures` (feature `fixtures`)
  build for macOS, iOS and tvOS. `video_host` and `snapshot` stay macOS-only. The macOS binary is
  unchanged in shape.
- `shells/photon/apple-mobile` (`photon-apple-mobile`, `staticlib`): `photon_mobile_create` opens
  GPUI with `gpui_ios_foreign_create_with` inside a host-owned `UIView`; the root view draws
  `photon::screens::render` from fixtures with fixture navigation behind the buttons. Workspace
  member of `shells/photon` (shared `Cargo.lock`; `default-members = ["."]` so plain cargo
  commands stay macOS).
- `shells/photon/apple-mobile/xcode`: XcodeGen spec with `PhotonIOS` (iPhone + iPad) and
  `PhotonTV`; `UIScene` life cycle; `HostViewController` stacks the video view (a `CAMetalLayer`
  stand-in) below the GPUI container and pumps both from one `CADisplayLink`.

macOS assumptions lifted:

| Assumption | Where | Now |
|---|---|---|
| Crate compiles only on macOS | `lib.rs` `#![cfg(target_os = "macos")]` | any Apple OS; `video_host`, `snapshot` gated to macOS |
| gpui + kit only in the macOS dependency table | `Cargo.toml` | all-Apple table; `gpui_macos` stays macOS |
| core always with `gstreamer-macos` | `Cargo.toml` | macOS table keeps it; iOS/tvOS table: `http-client` only |
| Title bar leading inset of 84 pt for the traffic lights | `screens.rs` `render` | `Chrome::title_inset` (`Chrome::macos()` keeps 84) |
| No safe area | `screens.rs` | `Chrome::safe_area`: top inset painted in the bar, sides and bottom padded |
| Fixed 560 pt panels | `screens.rs` `panel` | `max_w_full()` added (phones) |
| Keyboard focus is Tab-driven | `screens.rs` `form` | `Chrome::arrow_focus` adds kit `FocusGroup` (Up/Down) to forms and library rows |
| A field is focused by the app on screen change | `app.rs` | `screens::initial_focus` (tvOS needs a focused control) |
| Window, menus, Cmd-Q | `main.rs` | untouched; mobile has its own entry (`photon_mobile_create`); `bind_keys` is shared (Cmd-Q binding is harmless there) |
| Video host is an `NSView` | `video_host.rs` | mobile: a `UIView` in the Swift host (`VideoStandInView`), same layering |

macOS is unchanged: all ten offscreen snapshots were pixel-identical to `develop` before the
fixture addresses changed; they were then regenerated for the new addresses.

## 3. Video layering

GPUI's view is created opaque: `gpui-ios/src/ios/window/renderer.rs:95` passes
`transparent: false`, and `ios_window.rs:1200-1206` reports `Opaque` and ignores
`set_background_appearance`. wgpu-hal sets `opaque = YES` on every (re)configure for
`CompositeAlphaMode::Opaque` (`wgpu-hal/src/metal/surface.rs:81-85`). Even with
`transparent: true`, `gpui_wgpu/src/wgpu_renderer.rs:429-432` would pick Opaque on Metal: it asks
for `PreMultiplied` or `Inherit`, and Metal offers only `Opaque` and `PostMultiplied`
(`wgpu-hal/src/metal/adapter.rs:422-425`), so it falls back to the first entry.

GPUI already clears to transparent (`wgpu_renderer.rs:1361`) and its alpha blending over a
transparent clear leaves premultiplied pixels, so the host only clears the layer's `opaque` flag
after each frame (`HostViewController.makeGPUITransparent`). Proven on tvOS, iPhone and iPad with a
moving Metal stand-in; `--opaque` shows the black control. The proper fix is upstream (draft 2).

## 4. tvOS focus

- Real remote presses were sent with XCUIRemote (agent-device `tv-remote press`), not `simctl`:
  `simctl` has no input injection (`io` is enumerate/poll/recordVideo/screenshot; `ui` is
  appearance and contrast). Nothing brought Simulator.app forward.
- Up/Down reach GPUI and move focus through the kit `FocusGroup` (`q4-tvos-remote-raw-0..2`:
  Email → Password → Sign in → Change server).
- Select does not activate: `gpui-ios/src/ios/window/touch.rs:594-617` turns it into a mouse click
  at the last pointer position, which a remote never sets; the click lands top-left and clears
  focus (`q4-tvos-remote-raw-3.png`). The host now recognises Select (`UITapGestureRecognizer`,
  `allowedPressTypes = [.select]`) and sends `enter`: `q4-tvos-remote-select-fix-*.png` (Select on
  Change server → add-server; Select in the address field → submit → sign-in). `--raw-select`
  turns the fix off.
- Play/Pause maps to `space` (`text_input.rs:15-24`), which the kit Button also activates on
  (`q4-tvos-hook-*.png`: Down, Down, `space` launches the third app). Menu maps to `escape`.
- Kit focus groups: the kit gives `FocusTrap` (Tab only) and `FocusGroup` (arrows). Photon's
  screens used only `FocusTrap`; arrows did nothing until the screens added `FocusGroup`
  (behind `Chrome::arrow_focus`). `FocusGroup` cannot be sized or styled and its helpers are
  private (`gpui-ui-kit/src/focus.rs:232`, `:321`, `:351`), so it wraps the library rows only and
  Change server is outside the library's arrow cycle.
- Visibility at 10 feet: poor. The kit's focus ring is a 2 px `theme.accent` border
  (`gpui-ui-kit/src/button.rs:412,455`); on a Primary button, whose fill is `accent`, it is
  invisible (`q4-tvos-hook-1/2.png`: only a 1 px shift shows which Launch has focus). Secondary
  buttons and inputs show it. At 1× the type is small for a TV; the host's `--zoom` (default 1.5,
  `q2-tvos-library.png` vs `q2-tvos-library-zoom1.png`) scales GPUI without touching the screens.

## 5. iOS and iPadOS

- Taps activate kit buttons (`q5-iphone-tap-continue-to-sign-in.png`, Launch → session).
- Software keyboard: the kit `Input` never asks for it, and gpui-ios's `show_keyboard` cannot find a
  foreign-parent window (`gpui-ios/src/lib.rs:147-160` walks `IOS_WINDOW_LIST`, which only
  `run_app` creates, `ios/ffi/ios_app_state.rs:27`; foreign windows are registered elsewhere,
  `ios/platform.rs:154`). The host now makes gpui-ios's hidden `UIKeyInput` view first responder
  while a text field has focus (`photon_mobile_wants_keyboard`). Typing then works
  (`q5-iphone-typed-with-keyboard.png`).
- Return on the software keyboard inserts a newline into the single-line `Input` instead of
  submitting (`q5-iphone-return-inserts-newline.png`): `ios_window.rs:741-757` hands `"\n"` to
  `replace_text_in_range` as text. Photon's Return binding never fires.
- No keyboard avoidance: the keyboard covers the Continue button.
- Safe areas: top inset painted by the title bar, left inset in landscape
  (`q5-iphone-sign-in-landscape.png`). Rotation re-lays out through `gpui_ios_foreign_resize`.
- iPad portrait and landscape lay out cleanly (`q5-ipad-*.png`). On the iPhone the library header
  row overflows (Change server clipped, `q2-iphone-library.png`).
- XCUITest sees one node for GPUI's content (only the hidden text view is exposed), so UI tests and
  VoiceOver need work (not checked further).

## 6. core

`quasar-client-core` with `default-features = false, features = ["http-client"]` compiles for
`aarch64-apple-tvos-sim` and `aarch64-apple-ios-sim` as photon depends on it (reqwest, rustls,
ring). Warnings only: `capability.rs:296` and `:479` are dead code without a media engine, and
`uniffi` is an unused build dependency. Not built: the tvOS engine. Linking it would mean, per
`scripts/build/build-tvos-core.sh`: features `gstreamer-macos` (+ `tvos-patched-applemedia`), the
official GStreamer 1.28.6 tvOS XCFramework (monolithic `libGStreamer.a`) under `build/tvos-deps`,
generated pkg-config descriptors (`PKG_CONFIG_LIBDIR`), `SDKROOT`, optionally Photon's patched
applemedia archive folded in, and the app linking `libGStreamer.a` and its frameworks. iOS has no
engine.

## Commands

```sh
# Toolkit showcase (scratch clone at $T, stable toolchain):
cargo +stable build -p gpui-showcase-ios  --target aarch64-apple-ios-sim  --release \
  --features autoeq,gpu-2d,gpu-3d,reqwest,spinorama,tokio,urlencoding
TVOS_DEPLOYMENT_TARGET=15.0 cargo +stable build -p gpui-showcase-tvos --target aarch64-apple-tvos-sim --release \
  --features autoeq,gpu-2d,gpu-3d,reqwest,spinorama,tokio,urlencoding
# then copy lib*.a to crates/gpui-showcase/{ios,tvos}/lib/, `xcodegen generate`, and
xcodebuild -project GPUIShowcaseTV.xcodeproj -scheme GPUIShowcaseTV -configuration Release \
  -sdk appletvsimulator -destination 'generic/platform=tvOS Simulator' CODE_SIGNING_ALLOWED=NO build

# Photon (from the repo root):
shells/photon/apple-mobile/build.sh tvos     # or ios
xcrun simctl install <udid> shells/photon/apple-mobile/xcode/build/tvos/Build/Products/Debug-appletvsimulator/Photon.app
xcrun simctl launch  <udid> dev.photon.spike.tvos --fixture library-loaded
```
