# tvOS library polish — consolidated delivery plan

Captured from the user's live Simulator review on 2026-09-12. Moonfin is visual reference only;
Photon keeps its own product behavior and native tvOS interaction model.

## Accepted first pass

- Dense six-across artwork grid with no permanent title strip.
- Focused artwork gets a visible outline and title overlay.
- Account at upper left, compact Library/Search/Settings navigation centered, local-format clock at
  upper right.
- Selecting a cover launches immediately with the remembered stream choice.

## Required correction batch

- Controller: A launches the focused game; X opens its options. Replace the flawed navigable footer
  with small accessible A/X glyph hints. Preserve gameplay routing, HUD Menu handling, and neutral
  release at the UI/game boundary.
- Combine game details and per-game launch quality into one options page.
- Replace the minimal Settings sheet with a page using left-hand sections: Streaming (truthful
  app-wide defaults), Controllers (actual mappings/help), and Diagnostics (connection, display, and
  decoder evidence already available to the shell).
- Diagnose and repair the Simulator H.264 capability probe failure that made only Auto selectable;
  do not advertise hardware or codecs without evidence.
- Diagnose and repair saved sign-in across Simulator relaunch while preserving server/account
  isolation, certificate pinning, sign-out tombstones, and the rule that passwords are never saved.
- Make destructive button labels readable in focused and unfocused states throughout tvOS.
- Increase search field entered-text and placeholder size for couch viewing.

## Verification and delivery

- Add focused regressions for controller actions, decoder evidence, and persistence policy where
  deterministic seams exist.
- Run the tvOS policy/controller checks, simulator and device builds, applicable Apple checks, and
  one bounded visual/focus inspection using offline preview state.
- Prepare one final signed bundle. Do not replace a running user app until its idle state is known.
- macOS visual parity and a describe-once native-shell generator are follow-up work, not this pass.

## Final verification (2026-09-13)

- Controller routing, actual callback, and launch/default-policy scripts pass; all 14 core capability tests pass.
- Simulator H.264 accepts real decoded output without requiring a device-only zero-copy surface; device H.264/HEVC probes still require zero-copy.
- The signed Simulator build restored the saved session after both a same-bundle relaunch and the final app update, without another password prompt.
- Async capability, library, profile, sign-in, restore, and launch results are committed only while the captured runtime, server origin, and account still match.
- Search/account overlays clear the focused app and release the X callback.
- Settings visibly marks the saved default and exposes every eligible profile/codec combination.
- Final Simulator artifact: `build/tvos-moonfin-final/Build/Products/Debug-appletvsimulator/Photon.app` (`Photon` SHA-256 `2fcbd80cd89812b71d30623e3876b0a170fd8fba8376fef7924a518617a672eb`).
- Final signed device artifact: `build/tvos-moonfin-device-signed/Build/Products/Debug-appletvos/Photon.app` (`Photon` SHA-256 `313f9e290b7bf6dcc7b6dd6513491f5d2c587d91185c3b2a27ed8c5b5dff0820`). It has not been installed on physical hardware.
- Remaining live checks: GuliKit A/X mappings, decoder list on the final Simulator build, and one real stream.
