# photon on iOS and tvOS

The macOS shell's app model and screens (`../src/model/`, `../src/screens.rs`, the `gpui-ui-kit`
components) in a GPUI window on iOS, iPadOS and tvOS, through the toolkit's `gpui-ios` backend in
foreign-parent mode. Same model, same screens, no per-platform copy. Evidence:
`docs/evidence/gpui-mobile/README.md` (and the earlier spike, `docs/evidence/gpui-mobile-spike/`).

## Shape

- `photon` (the parent crate) builds for macOS, iOS and tvOS. On iOS and tvOS core's GStreamer
  engine is opt-in (feature `media`, `photon`'s `media-gstreamer-apple-mobile`): it is core's
  Apple adapter (VideoToolbox decode, the zero-copy `CAMetalLayer` present path, CoreAudio
  through `osxaudiosink`) over the official GStreamer XCFramework's monolithic `libGStreamer.a`,
  without the OpenSSL in it, and the OpenSSL of `docs/licenses/openssl-lock.json`
  (`scripts/build/build-apple-media.sh`), with its plugins registered statically. `build.sh` links it when the framework is in
  `build/tvos-deps/` and says so when it is not. Without it core has no engine (`NoMediaEngine`),
  so core's `can_start_sessions` says no session can start: the library offers no Launch and
  says once that this build cannot play streams yet.
- Decoders: with the engine, VideoToolbox (`Decoders::VideoToolbox`): the H.264 floor up front,
  then core's fixture decodes (after `VTIsHardwareDecodeSupported`; `vtdec` on the simulator,
  `vtdec_hw` on a device) in the capability report, at most 1080p. HEVC only with Photon's
  patched `applemedia` (tvOS, `scripts/build/build-gstreamer-patched-tvos.sh`) and a decode that
  proved it; AV1 never. PyroWave (WebTransport) is macOS-only: core's WebTransport media path is
  compiled for macOS alone.
- Life cycle (`photon::model::Lifecycle::MOBILE`): leaving the foreground sends a session's `Stop`
  and waits off the main thread, inside a `UIApplication` background task the model's `done` ends,
  3 s for the release then 2 s for storage; termination waits on the main thread for the session
  (2 s) and then storage (1 s). No frame is drawn while the scene is in the background
  (`photon::frames`). Every `extern "C"` entry point runs in `photon::entry::guarded`, so a panic
  is logged and stopped at the boundary; a panic inside GPUI, or in the view or the model while GPUI
  draws a frame or handles an event, ends the app.
- `photon-apple-mobile` (this crate) is a `staticlib` for `aarch64-apple-{ios,tvos}-sim`. It opens
  GPUI inside a view the Swift host owns and builds `photon::model::AppModel` with these
  capabilities: GPUI's executors; the app's Keychain and `Application Support` list file
  (`photon::storage`, the macOS adapter code); core's HTTP transport and certificate review; the
  host's `CAMetalLayer` view as the video surface (placed, shown and replaced through
  `PhotonHost` callbacks); GameController pads (`platform::apple_gamepad`, shared with macOS)
  through core's input router in a session and to the UI's controller poll outside one; touch
  in a session (iOS, iPadOS; see "Touch" below); the idle timer disabled while a stream plays (`PhotonSystem`'s
  callback, holds counted); the accessibility settings the host pushes
  (`photon_mobile_set_accessibility`: Reduce Motion, Increase Contrast, Reduce Transparency,
  Dynamic Type on iOS); device facts from `UIDevice`/`UIScreen`. C ABI in
  `xcode/Support/PhotonMobile.h`.
- **tvOS is the TV form** (design language §3.1, §4): the screens lay themselves out with
  `theme::Layout::of(Form::Tv, …)` (scale 1.93 at 1920 × 1080 points, six columns, the overscan
  margins of `Chrome::tv`: the whole 60 pt above the strip), dark only, the focus ring always
  drawn (no pointer), and no
  keyboard chords shown (`keys::show_chords`, from `Form::shows_chords`; the search field shows
  the controller's Y). Couch mode is the Mac's way into this layout and is never entered on an
  Apple TV (its switch is hidden; Home goes to Home's page). Text entry is the app's on-screen
  keyboard (`model::keyboard`): Select (the remote's, or a controller's A) on a text field opens
  it, the arrows walk it, Select types and Menu closes it; a controller's X, Y and bumpers are
  space, Done, Shift and symbols. Back (Menu) at the app's root (the first screen, or Home with no
  history) leaves the app for the Home screen, as tvOS expects (`HostWindow`).
- **A session on tvOS** is the picture edge to edge (no title strip; the video layer is not inset
  by the overscan margins), with the HUD and its alerts kept inside the 80 / 60 pt overscan
  margins. The HUD offers only what the device has (`model::hud::HudControls`): no pointer
  capture, no full screen, no microphone (tvOS cannot capture); End session is always there. The
  session menu is summoned by the remote's Menu or Play/Pause (`keys::session_menu_keys`) and by
  holding a controller's Start (core's input router); Menu closes the shelf, then the bar, and
  never leaves the app from a session; Play/Pause closes it too. At rest the picture holds focus
  (`hud::rest_focus`), so Select never ends a session unseen.
- **Controllers on tvOS.** UIKit turns a controller's A, B, Menu, d-pad and left stick into the
  remote's presses while controller events pass through it, so outside a session a pad navigates
  exactly as the remote does, and the UI's poll reads only the rest (X plays, Y searches, the
  bumpers step the nav; `apple_gamepad::without_system_navigation`). Only while a game is played
  with a controller connected (the picture up, no loader, failure card or summoned HUD) does the
  host's `GCEventViewController` keep controller events from UIKit
  (`controllerUserInteractionEnabled = false`), so the game alone gets them; the remote is a
  controller to it too, so meanwhile the host reads the remote's Menu (`buttonMenu`) and
  Play/Pause (`buttonX`) through GameController handlers and sends the session-menu keys, and the
  summoned HUD hands the controllers back to UIKit. The host observes controllers connecting and
  disconnecting, so a pad that sleeps mid-game gives the remote back at once. The Siri Remote is
  never read as a pad. Which buttons UIKit maps, and the remote's handlers, are from Apple's
  guidance and the SDK headers, not yet checked on a real Apple TV with a controller. Photon's own
  A/B swap is not offered on a TV: tvOS makes A and B Select and Menu in every menu itself.
- **Audio.** The host sets `AVAudioSession` to `.playback` / `.moviePlayback` at launch and
  activates it only while a stream plays (with the idle timer), so a stream's sound plays (and
  iOS's silent switch does not mute it) while browsing leaves another app's audio playing. There is no output
  or microphone choice (`NoAudio`): tvOS has no picker an app offers, and iOS's microphone is not
  done yet.
- **Shadows.** gpui-ios renders through the pinned `gpui_wgpu`, whose shadow pipeline reads every
  shadow after a batch's first from the wrong bytes (its WGSL struct is 72 bytes, gpui uploads 112)
  and divides by a zero blur. So on iOS and tvOS the beam's ring is drawn with borders and no
  surface is lifted by a shadow (`platform::draws_shadows`, `theme::Elevation`); macOS keeps them.
- **Known gap: storage on tvOS.** The server list and `preferences.json` are files under
  `Library/Application Support`, as on iOS and macOS. Apple says a tvOS app must not rely on local
  persistent storage beyond its caches (the system may purge it when space runs low), so on an
  Apple TV the list and the preferences can vanish; the Keychain (the device key, sign-ins) and
  the artwork cache (`Caches`) are where they belong. The fix is a tvOS list and preferences
  adapter over `NSUserDefaults` (small, synced by the system) or iCloud key-value storage; not done.
- `xcode/` is the Swift host (XcodeGen spec, targets `PhotonIOS` and `PhotonTV`): a `UIScene` app
  whose view controller stacks the video view below GPUI's view and pumps frames from a
  `CADisplayLink`. Host workarounds, each naming its toolkit issue: GPUI's layer marked
  non-opaque every frame (120); the software keyboard raised while a text field has focus on iOS
  (122; tvOS uses the app's on-screen keyboard instead); Select handed to the app on tvOS
  (`photon_mobile_select`: `enter`, or the on-screen keyboard on a field) rather than gpui-ios's
  click at 0,0 (121); the keyboard's height given to GPUI as bottom safe area (no keyboard
  avoidance in the toolkit). The scene life cycle (119) is the host's own; `toolkit-patches/`
  keeps the patch the toolkit's `run_app` path needs.
- Icons: both targets take `assets/branding/photon-icon/PhotonIcons.xcassets`; the tvOS build's
  `Assets.car` carries the layered App Icon (front, middle, back) and the Top Shelf images (wide
  too), named in its `Info.plist` (`CFBundlePrimaryIcon`, `TVTopShelfImage`).
- Keychain on the simulator: the app is not signed, so its entitlements
  (`application-identifier`, `keychain-access-groups` = the bundle id, no team prefix) are linked
  into the executable's `__TEXT,__entitlements` section (`xcode/Support/*.entitlements`). Without
  them every Keychain call fails with `errSecMissingEntitlement` (-34018) and the run has no device
  key.

It is a member of the `shells/photon` workspace so it shares that `Cargo.lock` (one `gpui`), but not
a default member: `cargo build` in `shells/photon` stays the macOS shell.

## Build and run (simulator, unsigned; for an iPhone see "Run on an iPhone")

Needs the stable toolchain with the `aarch64-apple-ios-sim` / `aarch64-apple-tvos-sim` targets
(Photon's pinned 1.100.0 has none installed on the build Mac), Xcode 27, `xcodegen` and `jq`.

```sh
scripts/build/fetch-tvos-gstreamer.sh         # once: the pinned GStreamer XCFramework (iOS + tvOS)
shells/photon/apple-mobile/build.sh tvos      # or: ios; add --release for a release build
xcrun simctl install <udid> shells/photon/apple-mobile/xcode/build/tvos/Build/Products/Debug-appletvsimulator/Photon.app
xcrun simctl launch <udid> dev.photon.tvos
```

`build.sh` options: `--no-media` (no engine even when the framework is there), `--fake-engine`
(debug only: core's fake engine in every player, no GStreamer and no network; with
`--seed launch` a Launch goes loader → session with synthetic frames and the HUD). The fake
engine draws nothing into the video layer, so the host puts a test card of coloured squares under
it (`VideoView`, as macOS's `video_host.rs` does), and screenshots show the picture's placement
and the HUD's glass over it. To hold the
loader for a screenshot, slow its steps:

```sh
shells/photon/apple-mobile/build.sh tvos --fake-engine
SIMCTL_CHILD_PHOTON_FAKE_ENGINE_STEP_MS=1500 xcrun simctl launch <udid> dev.photon.tvos --seed launch
```

A debug build (the default) is Rust's debug profile with the `seed` feature and Xcode's Debug
configuration; `--release` is Rust's release profile without it and Xcode's Release, under
`Build/Products/Release-<sdk>/`. The fixture capabilities behind `--seed` (`photon`'s `fixtures`
feature: a canned control plane where any password signs in, a table-driven certificate review,
an in-memory vault) are compiled only with `seed` (or `photon/fixtures` named directly), and a
release build with either does not compile (`compile_error!` in `photon` itself, for iOS and tvOS
targets), so none of it is in a release staticlib.

Launch arguments: `--seed NAME` (debug builds: the model over fixture capabilities, driven
through its public methods to `review`, `sign-in`, `library`, `servers`, `https-notice`,
`not-remembered`, `home`, `search`, `game` (the first tile's page), `account`, `account:<section>`
(`model::account::Section::name`, e.g. `account:devices`) or `launch` (the first tile's Play: the loader, then the stream; it plays only in
a `--fake-engine` build, since the canned control plane has no peer for the real engine); nothing
is stored and nothing leaves the process), or `--seed offline`, which is not over the fixtures: the
real app adds the `fake-quasar` at `PHOTON_DEV_API` (only `https://127.0.0.1:<port>` is taken),
trusts its certificate if its SHA-256 is `PHOTON_DEV_TLS_SHA256`, signs in and opens the library
(`scripts/check/check-photon-mobile-sim.sh`),
`--forget-dev-keychain` (debug builds: delete this app's `.dev` Keychain items first),
`--script "T:key:K;…"` (dispatch keystroke K at T seconds, as a remote press; K `select` is the
remote's Select, `photon_mobile_select`), `--opaque`, `--zoom Z` (tvOS, default 1: the screens
scale themselves to the TV form), `--raw-select` (tvOS), and on iOS `--orientation
landscape|portrait` (asks the scene; simulators have no scriptable rotation), `--split` (the split
layout's setting on), `--posture half:T:B` or `upright:L:R` (debug builds, iOS: a fold band the
simulator cannot make, across from T to B points or top to bottom from L to R, in place of the
host's reading), `--input-trace` (`PHOTON_INPUT_TRACE=1`) and `--log-file` (stderr to
`tmp/photon.log` in the app's data container, `xcrun simctl get_app_container <udid>
dev.photon.ios data`).

## Text fields (iOS, iPadOS)

The view draws every screen through `Forms::render` (`src/text_fields.rs`), which names the focused
text field to gpui-ios (`gpui_ios::set_focused_text_field`): its id, which form it is in, its label,
and the system keyboard for it; and how many forms have ended (`set_text_form`), so that nothing typed
for a form that was sent reaches the next one. gpui-ios keeps its one native text input in step, and
the host raises the keyboard while a field has focus. Every field starts with an empty native text; a
secure field (any the kit draws with `Field::password`, by its own word, `secure_text_input`) uses the
system's secure entry and keeps no native text. The rules and the methods they cover are
item 5 of `third_party/gpui_ios/PHOTON.md`. Checks: `cargo test -p photon-apple-mobile --test
text_fields` on the Mac, and `scripts/check/check-photon-ios-text-fields.sh` on a simulator of each
family.

## Phone and tablet layout (iOS, iPadOS)

The same screens as every form, laid out by width class and fold, never forked per platform:

- Page padding is the form profile's `pad-side` (16 pt on a phone, 24 on a pad, `theme::page_pad`),
  and the strip's leading edge lines up with it. Touch controls drawn by Photon (Account's rows,
  its Back, the HUD's icon buttons) are at least the profile's `min-target` (44 pt,
  `theme::touch_target`); the HUD's grow their target past the bar's line, not the bar.
- A phone's library grid has at least the phone profile's three columns, stretched to fill the
  row, more where desktop tiles fit held landscape (`grid::Fit::Phone`).
- The Account page (`model::account::account_layout`): below `account-split-min-w` (600 pt: an
  iPhone, a Duo's cover display, iPad Slide Over) the section list and the card take turns, a
  drill-in list with a "‹ Account" back (also Back, Escape, B); at or above it they sit side by
  side. Half folded (an iPhone Duo), the fold wins over the width and nothing is drawn in the
  band: held as a book (band top to bottom) the list and heading take the leading half and the
  card the trailing one, and the strip's search moves beside the avatar so the band stays empty;
  on a table (band across) the card is above the band and the section list below it.
- The setup screens (servers, add server, sign-in) scroll under their bar when they are taller
  than the window (a phone held landscape) instead of rising over it.

## Touch (iOS, iPadOS)

The shared model's `model::touch`, drawn in GPUI (`src/touch_view.rs`); no UIKit screens.

- **On-screen pad.** Laid out as a controller's face: left and right sticks, the d-pad, A/B/X/Y
  in the Xbox colours (A green, B red, X blue, Y yellow), the triggers and bumpers LT/LB and
  RB/RT along the top corners, L3 and R3 (small round buttons beside their sticks), View and Menu,
  and a gear that summons the HUD. Over the picture the thumbs' controls sit at the lower corners
  and the middle stays the trackpad's; every target is at least 44 pt, inside the safe area, and
  clear of the resting HUD's pill on whatever edge it is docked, in either orientation (the pill
  is drawn over the pad and takes the touches on it). The overlay is laid out at the largest size
  at which nothing overlaps; on a region too small for that a touch on a control's centre is
  still that control's. In the split layout's panel the triggers, L3, View, Menu, R3 and the
  bumpers make a top band with the gear under View and Menu, and the d-pad and the face diamond
  rest on the panel's bottom edge. A stick follows its finger wherever it goes, with a small
  radial dead zone (8 %, the rest rescaled to full deflection); a face or shoulder button's finger
  slides among the buttons as on a handheld (off them it lets go, onto another it presses that
  one); a second finger on a control another finger holds waits, and takes it over when the first
  lifts. The summoned HUD's "Controls" toggle cycles Auto (shown while
  no physical controller, extended gamepad, is connected), On and Off; the choice and the split
  setting are kept in this device's preferences. It reaches the game as one more
  `GamepadSnapshot` after the physical pads: a controller connected after it takes pad 0 (the
  touch pad is dropped and re-added after it, `GameInput::gamepads_with_touch`), so a
  controller's Menu hold summons the HUD in either order. The physical count is one cache for
  the process (`platform::physical_pads`, also tvOS's choice of who gets the controllers),
  refreshed by polls and dropped by `photon_mobile_controllers_changed`, which the host calls
  from its `GCControllerDidConnect` / `DidDisconnect` observers on iOS and tvOS, so the pad hides
  or shows on hot-plug. Multi-touch is GPUI's: gpui-ios turns each `UITouch` into a `PointerEvent` with its
  own id (`multipleTouchEnabled`), claimed with `Window::capture_direct_pointer`. The simulator
  reports a connected extended gamepad, so there the pad is hidden under Auto: debug builds take
  `--controls on`.
- **Direct touch is a trackpad.** Outside the pad's controls, one finger moving moves the game's
  pointer (relative), a tap is a left click, a two-finger tap a right click, two fingers moving
  scroll (until both lift). Tap-and-drag (a held button) is not done yet. Gestures in flight end
  when the HUD comes or goes or the layout changes. While the HUD is summoned, a touch on the
  picture is the UI's; closing the HUD captures again.
- **The HUD is always reachable.** With the HUD's rest set to "Only when summoned" and the pad
  off, a lone HUD button stays at the top middle (folded top to bottom, in the wider pane, off
  the fold). While the HUD is summoned its touch toggles (Controls, and Split on a phone held
  upright and not half folded) sit in a corner away from its dock, on a dark scrim that Reduce
  Transparency makes opaque.
- **System edges.** While a session is on screen the host defers the system's edge gestures and
  lets the home indicator hide (`photon_mobile_session_on_screen`).
- **Not yet:** a hardware keyboard and pointer on iPadOS as game input (GPUI on iOS gives key
  names, not the platform keycodes core's router maps).
- **Split layout and the iPhone Duo.** Folded across, the stream takes the part above the fold and
  the pad a panel below it; only the stream's half is the trackpad, and a touch on the fold or on
  the panel off its controls goes nowhere. Folded top to bottom, there is no split, but nothing
  of the pad lies on the fold band (View, HUD and Menu go to either side of it, any other control
  to its own side) and a touch on it goes nowhere. The host reads the fold from
  `UIView.reservedRegions(kind: .division)` (iOS 27.1: the active region over GPUI's container,
  margins included; wider than tall is across, taller is top to bottom) on every layout pass
  (`updateViewConstraints`, `viewWillLayoutSubviews`), unless its `UIHingeInteraction` reports
  the hinge closed or fully open (`.unknown` does not count as either); hinge updates are
  debounced into one layout pass. `photon_mobile_set_posture(kind, start, end)` hands it over.
  The HUD's "Split" toggle (or `--split`) gives any upright phone the same layout. The simulator
  has no scriptable fold control (`simctl io` lists none); the half-folded path needs the fold
  set by hand in the Simulator or on a device.

For example, the sign-in screen with the on-screen keyboard open on its e-mail field:
`xcrun simctl launch <udid> dev.photon.tvos --seed sign-in --script "5:key:select"`.

## Run on an iPhone (signed, development)

`build.sh ios --device` builds for `aarch64-apple-ios` (the `iphoneos` SDK, the framework's
`ios-arm64` slice; `rustup +stable target add aarch64-apple-ios` once) and signs with Xcode's
automatic signing. `--install` builds the same way, then installs and launches the app on the
connected iPhone with `xcrun devicectl`:

```sh
shells/photon/apple-mobile/build.sh ios --install       # or --device to build only; --release works too
```

The app is `xcode/build/ios-device/Build/Products/Debug-iphoneos/Photon.app` (`<platform>-device`, `-<sdk>`). Settings, all
optional and never committed:

- `PHOTON_DEVELOPMENT_TEAM`: the signing team. By default the Team ID (the certificate's OU) of
  the first valid "Apple Development" identity in the Keychain (`security find-identity -v -p
  codesigning`).
- `PHOTON_DEVICE`: which device (devicectl identifier, UDID or name). By default the first paired
  physical iOS device `xcrun devicectl list devices` shows.
- `PHOTON_IOS_BUNDLE_ID`: the bundle id, `dev.photon.ios` by default; set your own if Apple says
  that App ID belongs to another team.

With no iPhone connected (or Developer Mode off), the build is generic iOS and is not installed;
`--install` says so and exits 0. Automatic signing needs a registered device for its development
profile, so the first signed build needs the iPhone connected and ready.

One-time setup:

1. Xcode signed in to your Apple ID (Xcode > Settings > Accounts), which puts the Apple
   Development certificate in the Keychain.
2. Connect the iPhone by cable, unlock it and tap **Trust** on "Trust This Computer?" (enter the
   passcode). It then shows in `xcrun devicectl list devices` as paired.
3. Turn on Developer Mode: Settings > Privacy & Security > Developer Mode, restart, and confirm
   **Turn On** after the restart. (The switch appears once the iPhone has been connected to Xcode;
   until then Xcode reports "Developer Mode disabled".)
4. Run `build.sh ios --install`. Xcode registers the device and makes the profile
   (`-allowProvisioningUpdates -allowProvisioningDeviceRegistration`). With a free (personal)
   team, the first launch is refused until the developer is trusted on the phone: Settings >
   General > VPN & Device Management, your Apple Development profile, **Trust**.

On a device the Keychain entitlements come from the signature (Xcode adds
`keychain-access-groups` with the team prefix); the linked `__entitlements` section is only read
by the simulator. Launch arguments go after `--` with devicectl:
`xcrun devicectl device process launch --device <id> dev.photon.ios -- --seed home`.

## Run on an Apple TV (signed, development)

`build.sh tvos --device` / `--install` do the same for an Apple TV: `aarch64-apple-tvos`, the
`appletvos` SDK and the framework's `tvos-arm64` slice (`rustup +stable target add
aarch64-apple-tvos` once). The bundle id is `dev.photon.tvos` (`PHOTON_TVOS_BUNDLE_ID` overrides
it); `PHOTON_DEVICE` and `PHOTON_DEVELOPMENT_TEAM` work as above, and the app lands in
`xcode/build/tvos-device/Build/Products/<configuration>-appletvos/Photon.app`. Photon's patched
applemedia is used when `build/tvos-deps/photon-applemedia/tvos-arm64/` holds it.

An Apple TV has no cable: pair it once over the network. On the TV open Settings > Remotes and
Devices > Remote App and Devices; on the Mac, Xcode > Window > Devices and Simulators lists the
TV: **Pair** and type the code the TV shows. Then turn on Developer Mode on the TV (Settings >
Privacy & Security > Developer Mode) if it asks. The TV must be awake to install and launch.
