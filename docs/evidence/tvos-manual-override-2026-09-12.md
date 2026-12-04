# Manual override correction — 2026-09-12

The first manual-picker build exposed controls but only allowed H.264 / 720p / 60.
The user confirmed this on the physical Apple TV. This was a client restriction,
not proof that the other combinations could not be launched.

## Reproduction and cause

`PHOTON_MANUAL_ADVISORY_REPRO=1 scripts/test-tvos-launch-settings.sh` replayed the
observed ineligible parent with an eligible HEVC 1080p rung through the real picker
policy. Before correction: `Manual HEVC 1080p60 selectable: false; desired: true`.
After correction: `true; desired: true`.

The copied current macOS `AppDetailView` and shared `LaunchWithCodec` guard both
require parent eligibility and a non-risky eligible codec rung. tvOS copied those
checks faithfully, but they do not implement the user's intended manual override.

The last captured physical app-specific profile response (the earlier autodetect
capture, not a newly fetched response) has these reasons:

| Options | Verdict/reason |
| --- | --- |
| 1080p60, 1440p60, 4K60 parents | Ineligible: H.264 historical_client_performance_failed |
| HEVC 1080p60 and 1440p60 rungs | Eligible |
| HEVC 4K rungs | Risky: browser_playout_unsupported |
| 90/120 FPS rungs | Risky: display_refresh_too_low |
| AV1 | codec_not_supported |
| H.264 720p60 | Eligible |

## Contract boundary

Read-only inspection of the pinned `protocol/control-api.md` (manual override and
codec-resolution sections) and current Quasar source on aux-infra establishes:

- `StreamOverride.any()` in `coordinator_types.go` deliberately excludes codec.
  A codec-only request cannot bypass the profile eligibility gate.
- Explicit width/height/FPS is the documented manual envelope override.
  `profile_resolver.go` allows it past advisory eligibility. Even without an
  override, risky profiles are allowed; only ineligible profiles are refused.
- `launcher.go` enforces entitlement and app profile allow-list independently of
  that override. Host codec and admission constraints still apply server-side.

No server or protocol changes are needed for this supported request shape. No
telemetry, history, host configuration, or server profile was changed.

## Correction

A separate `LaunchManual` shared action refreshes real server profiles, locates
the selected rung, and derives its width/height/FPS. The shell cannot supply
arbitrary sizes. Optional explicit codec is retained. Auto with no chosen profile
keeps the original no-override launch. The older codec-only action is unchanged.

Manual selection treats automatic eligibility as a visible warning. It still
requires confirmed codec support and stays within the reported decode height;
missing profiles/rungs and failed refreshes refuse launch. AV1 remains unavailable
on this Apple TV. The TV's measured 59.94 Hz is shown separately: choosing 90/120
FPS does not claim the display can present that cadence.

Requests retain the profile ID and native identity. Only width/height/FPS and the
optional codec are overridden; no bitrate, history, or capability is invented.
The server remains responsible for app access, allowed profiles, encoder support,
and capacity. Negotiated stream values remain distinct from Requested.

## Validation status

The original repro is green. Picker policy/persistence, workspace tests, native
library tests (469 passed, two existing ignored), and default/native Clippy pass.
The manual launch regression proves advisory failure/risk can proceed and missing
profiles, unconfirmed decoding, excessive height, and failed refresh cannot.
Wire tests check exact manual JSON and unchanged Auto/codec-only requests.

Full no-flags Apple checks, final device/Simulator builds, strict deep codesign,
formatting and diff checks passed. Simulator visual verification selected the
previously disabled 120 FPS and HEVC combination: Requested changed to
1920×1080 / 120 FPS / HEVC while the display-refresh warning remained visible.
AV1 remained disabled. This was the labeled offline preview, with Play disabled,
on Simulator `826EE817-14D0-401D-9AB4-2328D4987E64`; it is not hardware evidence.

Signed device artifact: `build/tvos-device/Build/Products/Debug-appletvos/Photon.app`.
`Photon.debug.dylib` SHA-256:
`83276da31e359682a339506bc49576f646a8bc08b93c3d943fea0e0504fd84f5`.

Fresh user confirmation relayed by the origin authorized installation at 00:28
Melbourne. The exact preserved artifact was installed in place: sequence 580,
container `96FE8DAF-BC21-4065-9395-F01FFE382277`. Launch succeeded; the process list
confirmed Photon PID 14434 from that container. No app data or Keychain was cleared.
No live game was launched by the agent; actual manual streaming remains unverified
until the user's physical test.
