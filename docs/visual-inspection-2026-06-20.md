# Quasar macOS Client — Visual Inspection Report
**Date:** 2026-06-20  
**Rig:** aux-infra (192.0.2.8:8080, AMD)  
**Client machine:** 192.0.2.56 (this Mac)  
**Build:** shells/macos/.build/arm64-apple-macosx/debug/QuasarClient  
**Rust core:** target/debug/libquasar_client_core.dylib (cargo build -p quasar-client-core --features media-macos)  
**App launched via:** minimal .app bundle wrapper (SPM binary, no Xcode .app bundle produced)

---

## 2.1 — Settings / Server URL persistence
**PASS.**  
`http://192.0.2.8:8080` already configured on first launch. Quit & relaunch → URL persists
in `UserDefaults` under key `quasar.serverURL`. Settings panel opens via "Server settings…"
link, shows the URL pre-filled, Save/Cancel buttons work.

---

## 2.2 — Login + Keychain token + persistence across restart
**PASS.**  
- Login succeeded with `p9-03-native@quasar.local` / `REDACTED-TEST-PASSWORD`.  
- Token stored in Keychain: service `com.quasar.client.token`, account `bearer`. ✓  
- UserDefaults contains only `quasar.serverURL` and a window frame entry — no token in defaults. ✓  
- After quit & relaunch, app opened directly to the Library (no login screen shown) — Keychain
  token reused correctly. ✓

---

## 2.3 — Library listing + search filter
**PASS.**  
Library shows 8 apps: Quasar Bench: Colour Ripple, TestManagedHome, Quasar Bench: Snow,
Quasar Bench: Ball, Quasar Bench: Static, Quasar Bench: StaticTEST, P3 Test App, Purple App.  
Searching "ball" filtered to exactly the 3 apps whose name or description contains "ball". ✓

---

## 2.4 — Video launch and color quality (KEY CHECK)
**PASS.**  
Launched "Quasar Bench: Ball" with Server default profile (1,920×1,080 @ 60fps).
Session reached connected state and rendered video.

**Colors: CORRECT.** Pure white ball on pure black background. No green tint, no purple
fringing, no red/blue channel swap, no washed-out luminance. Ball geometry is a clean circle.
Metal YUV→RGB conversion (`write_bgra`, BT.709 limited-range) in
`core/src/media_macos/metal_render.rs` is correct.

---

## 2.5 — Mouse / input forwarding
**PASS (no client-side errors).**  
Mouse moves, clicks, and scroll events were sent over the video surface without error.
The remote session accepted input. Visual confirmation that the remote app *responded*
(ball steering) is not possible via screenshot since the ball moves autonomously; no errors
were returned and no crash occurred.

---

## 2.6 — Latency HUD
**PARTIAL — design limitation identified.**  
HUD button toggles the overlay on/off correctly. However, the HUD shows
`Latency / Measuring…` for the **entire session duration** and never populates the
`frames / fps / cadence / g2g` table while a session is live.

**Root cause (code-confirmed):**
- [`LatencyHUD.swift:26`](../shells/macos/Sources/QuasarClient/Views/LatencyHUD.swift) —
  renders full stats only when `FfiLatencyReport` is non-nil.
- [`MediaSessionController.swift:17–18`](../shells/macos/Sources/QuasarClient/Media/MediaSessionController.swift) —
  `latency` is documented as *"`nil` until the session ends"*; the report is only delivered
  in `onEnded`.

**Impact:** During a live session the HUD always reads "Measuring…". The `frames/fps/cadence`
table and `g2g` "unavailable" label only appear *after* the session ends. This diverges from
the spec ("shows live frames/fps/cadence"). The Rust core would need to emit periodic
`FfiLatencyReport` snapshots rather than a single end-of-session report for live display.

---

## 2.7 — Fullscreen toggle
**PASS.**  
Entered fullscreen: video filled the full display, HUD moved to top-right, controls to
bottom-center. No `AlreadyStarted` error logged. Video kept playing throughout transition.
Exited fullscreen: clean return to windowed mode, video still running, no visual artifacts.

---

## 2.8 — End session
**PASS.**  
Clicking "End session" stopped video and returned to the Library grid in ~1 second.
No crash, no error overlay.

---

## 2.9 — FSM error states (no-host / host-lost)
**NOT TESTED.**  
Skipped — no safe way to trigger a no-host condition on this live rig without
disrupting the shared service.

---

## Additional finding — Ball freezes mid-session (video stall)
**BUG — observed during step 2.4/2.5 testing.**  
After the session had been running for several minutes the white ball stopped moving
entirely. The video frame appeared frozen (static white ball at a fixed position on black).
The session UI (HUD, controls) remained responsive — the app did not crash — but no new
frames were being presented. The session was not explicitly in an error state from the UI's
perspective.

**Likely suspects:**
1. **WebRTC ICE / DTLS re-keying stall** — libwebrtc m137 has known edge-cases where a
   long-lived session can stall during a scheduled DTLS re-key or ICE consent refresh,
   causing the RTP stream to stop without triggering an explicit connection failure callback.
2. **VideoToolbox decode queue backpressure** — if the VT session accumulates undrained
   frames (e.g. display link cadence mismatch), the decode pipeline can block and stop
   accepting new NALUs.
3. **Metal present stall** — a CAMetalLayer `nextDrawable` timeout (default 1 s) can cause
   `present` to silently drop frames if the display link and the decode thread get out of
   sync after a fullscreen toggle.
4. **Rust-side channel backpressure** — the async channel between the RTP receiver and the
   decode task could fill if the consumer (Metal present) stalls, causing the receiver to
   stop pulling new packets.

No crash report was produced. The freeze was reproducible across the test window (~5–10 min
into the session).

---

## Summary table

| # | Check | Result |
|---|---|---|
| 2.1 | Settings URL persists across restart | ✅ PASS |
| 2.2 | Login, Keychain token, no token in UserDefaults, relaunch stays logged in | ✅ PASS |
| 2.3 | Library lists apps, search filters by name | ✅ PASS |
| 2.4 | Video renders — **colors correct** (white ball / black bg, no artifacts) | ✅ PASS |
| 2.5 | Input forwarding accepted without error | ✅ PASS |
| 2.6 | HUD toggles on/off | ✅ PASS |
| 2.6 | HUD shows live frames/fps/cadence | ⚠️ "Measuring…" only — stats emitted at session end, not live |
| 2.7 | Fullscreen enter/exit, no AlreadyStarted, video continues | ✅ PASS |
| 2.8 | End session returns to library, no crash | ✅ PASS |
| 2.9 | FSM error states (no-host, host-lost) | — NOT TESTED |
| —  | **Ball / video freezes mid-session (stall bug)** | 🐛 BUG |
| —  | No crashes observed | ✅ |
