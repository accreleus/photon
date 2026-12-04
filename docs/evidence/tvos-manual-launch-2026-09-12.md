# tvOS manual launch settings — 2026-09-12

Implemented in the isolated tvOS worktree. The current original macOS
`AppDetailView`, `LastProfileStore`, and guarded `LaunchWithCodec` path were the
reference; the original checkout was not modified.

## Behavior

- App details open a remote-focusable Codec / Frame rate / Resolution page.
- Auto preserves server negotiation. Use server default clears both profile and codec.
- Frame rate and resolution select an existing server profile ID. No arbitrary
  width, height, FPS, bitrate, or invented profile is submitted.
- Explicit codec checks measured local decoder support and fresh server profile
  eligibility, including the first matching codec rung's eligibility and risk.
  Its only stream override is the codec, matching macOS.
- Choices persist per server, account, and game using the current macOS v2 store
  layout. Missing/ineligible saved choices reset on a successful profile read;
  a transient profile-read failure preserves the choice and offers Auto.
- Details and session controls distinguish Requested from Negotiated stream values.
- A rejected launch displays its error on details. Nonterminal session warnings
  do not hide an active session.

## Validation

- Workspace tests and default Clippy passed.
- Native core library: 469 passed, 2 existing hardware tests ignored in this run.
  Native Clippy passed.
- Full no-flags `scripts/check/check-apple-shells.sh` passed.
- Launch policy/persistence tests passed: codec support, parent/rung eligibility,
  risky choices, unavailable combinations, Auto, account/server/game isolation.
- Rust launch tests verify the exact codec-only request and fresh safety gates.
- Controller routing, actual GameController callbacks, and probe policy passed.
- Final tvOS device and Simulator builds passed. Strict deep codesign verification
  passed for the device app.
- Directional focus verified in Simulator using the explicitly labeled offline
  Debug preview: cross-column movement, selecting 720p, scrolling to lower rows
  and back to headings, disabled-option skipping, and server-default reset.
  Preview Play is disabled; it does not connect, sign in, post capabilities, or
  persist account choices. It is not physical hardware evidence.
- `cargo fmt --all -- --check` and `git diff --check` passed.

Device artifact: `build/tvos-device/Build/Products/Debug-appletvos/Photon.app`.
`Photon.debug.dylib` SHA-256:
`8d2486833c63afa44982f7785bd3a72b74def546cc38b739de55f99803402f3f`.

## Remaining physical verification

After the originating task relayed fresh user confirmation, “yes ended,” this
exact signed artifact was installed in place on Living Apple TV at 00:06 on
2026-09-12. Installation succeeded (sequence 572, bundle container
`65FA7572-91E9-4208-9F8D-714824FD61D4`). Launch succeeded and the device process
list confirmed Photon PID 14429 from the new container. App data and Keychain
were not cleared; restored sign-in still needs the user's visual confirmation.
No game was launched by the agent. Physical picker and manual-stream verification
remain for the user.

Manual controls do not bypass server restrictions: prior observed 1080p parent
ineligibility and 4K risk can still make those choices unavailable despite local
HEVC/4K decode support. No host, server, protocol, profile, or capability-history
changes were made. No physical manual-codec launch has yet been claimed.
