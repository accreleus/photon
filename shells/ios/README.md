# Photon for iOS and iPadOS

The iOS shell. SwiftUI owns navigation, UIKit owns lifecycle, and the Rust policy object
(`FfiPlayer`) owns everything else — authentication, the library, admission, session lifecycle,
reattach, teardown. Nothing on this side orders protocol steps.

Bundle id `com.quasar.photon.ios`, deployment target iOS 17, iPhone and iPad.

## Build

```
scripts/check/check-apple-shells.sh              # everything, and what to run before pushing
```

To build and launch it in a simulator (`--device "iPad Air 11-inch (M3)"` for an iPad):

```
scripts/dev/dev-sim.sh ios
```

or the individual steps:

```
scripts/build/build-ios-core.sh                  # Rust staticlibs + bindings + XCFramework
scripts/build/build-ios-shell.sh both            # the app bundle, simulator and device, unsigned
```

The first is a prerequisite: the app links
`shells/apple-shared/Artifacts/QuasarCoreFFI.xcframework`, which is a build product and is not in
git. In Xcode, open `Photon.xcodeproj` after running it.

`build-ios-shell.sh` invokes `xcodebuild -target`, not `-scheme … -destination`. Read the comment
at the top of that script for why: destination resolution requires Xcode's iOS *platform* to be
installed, which is separate from having the iOS SDK, and the target-based invocation produces
the identical `.app` without it.

## What works, and what does not

Everything except the picture.

Working, driven end to end by `FfiPlayer`: onboarding and the server list, the plain-HTTP
acknowledgement and the certificate-trust review (SH-01/SH-06, ported from macOS with the
`NSAlert` replaced by a SwiftUI alert), sign-in with Keychain token and credential restore and
typed `SignInOutcome` treatments, the library grid with search, filter chips and pull-to-refresh,
resumable sessions, app detail with the server's per-device profile eligibility, launch with the
rung-by-rung launch ladder, the session phase overlays, teardown, Settings with the audio-output
and microphone controls, and About.

Device idioms diverge where the hardware does: iPad gets a persistent server sidebar in a
`NavigationSplitView`, the way the Mac does; iPhone gets a stack with the same list as a sheet.
The switch is on `horizontalSizeClass`, not device idiom, so an iPad in a narrow Split View window
correctly gets the compact layout for as long as it is narrow.

**Not working: media.** There is no engine for iOS in the core, so `FfiPlayer` is built over
`NoMediaEngine`, and a launch ends in a stated, terminal failure — a message that names the cause,
with the server-side session deleted — rather than a spinner. `PlayView` says so on its face. The
options and the recommendation are in
`docs/research/ios-media-engine-feasibility-2026-09-03.md`.

Also not here, and deliberately: touch input (deferred by the spec — the absolute-input mode the
protocol needs for it is preserved in `protocol/input.md`, but no gesture layer exists yet),
gamepad support (`QuasarGamepadMapping` is a macOS target today), and any TestFlight or signing
lane.

## Layout

```
Photon.xcodeproj/          one target, "Photon iOS"
Info.plist                 outside the source folder on purpose: the target's synchronized
                           file group would otherwise copy it in as a resource as well
Photon/                    the app, as a file-system-synchronized group — new files are picked
  PhotonApp.swift          up without touching the project file
  AppSettings.swift
  AppState.swift           the iOS half of the shared AppState: Platform, lifecycle observer
  CapabilityProbe.swift    UIKit display geometry + the warm RTT probe
  Views/
```

Shared with macOS via `../apple-shared` (`QuasarPlayerKit`): `AppState` (the `FfiPlayer` adapter),
the player runtime, the transport and its security gate, the trust evaluator, the Keychain and server stores, and the v3 theme.

`Views/SessionOverlays.swift` is a verbatim copy of the macOS file of the same name, kept here
rather than in the shared package for the reason `shells/apple-shared/README.md` gives: that
package is the adapter and the tokens, not a view library. It is on the de-duplication list.

## Info.plist notes

App Transport Security is left on, with no `NSAllowsArbitraryLoads`. `NSAllowsLocalNetworking` is
the one exception, and it is the narrow one Quasar needs: a self-hosted control plane on a LAN is
routinely plain HTTP on a numeric address, and the app's own per-server acknowledgement gate
(SH-01) would be a control that could never take effect if ATS refused the connection first. The
same key is why `NSLocalNetworkUsageDescription` is present — since iOS 14 the system asks before
an app may reach local-network devices at all.
