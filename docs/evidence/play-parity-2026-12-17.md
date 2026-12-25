# /play browser parity run: 2026-12-17 (lab slot, UTC 2026-12-16 19:44–19:52)

> **Note:** this run predates #176, #193 and #195. Where each finding below went: 1, WebGL2: #185 (the sticky classic fallback part is fixed in #193); 2, frame rate: #184, where the host sends below the launched fps and React matches /play, with the gate re-run pending; 3, play time: fixed in #193; 4, game page: #186 (the page was there: the run clicked the Play disc at the middle of the cover, which plays; anywhere else on the tile opens the page); 5, pointer lock: fixed for #197, not re-run in a browser yet (#176 only routes a lock the browser has already dropped); 6, `webgpu` flag: fixed in #193; 7, full screen on launch: a reload rejoin no longer asks (#189); 8, visual: fixed for #187, visual check pending. Adaptive playout (#195) was not in this build.

Photon /play unit 2. Run against the lab server, signed in with the temp account, in a headed
Chrome driven over Chrome DevTools MCP on the Mac. One app was launched: Quasar Benchapp, pinned to
the AMD host. Nothing else was launched or switched to, nothing was shaped, and no lab tooling ran.

- Browser: Chrome 159 (`navigator.userAgent` major version), macOS. `navigator.keyboard` present.
- /play build: play-web-b9d68cee (develop b9d68cee).
- Served play document sha256 `25f256aac6c2f9e241a22dabd4b6bc62a92ec2376bdbde0636c5d9d5ccb192ae`:
  **match**. It references `photon-ca6bcd01d061a8e0.js`, `photon-d79eb73a6186c8a0.wasm` and
  `bootstrap-bf6cfc9a09260278.js` (all match the expected names), plus 8 font faces. It later loads
  `routes-078174dff5185b75.js`, `startup-18a7c2ec462de16a.js`, `media-e0aa6ad5667396b7.js` and
  `worker-29b28dd9ad1a49de.js`. The wasm is 8.9 MB.
- `document.documentElement.dataset.photonProbe`: `webgpu`. The page's own capability report still
  logs `webgpu: false, webtransport: false` (see "What does not work").

## Harness notes

- The page is a single GPUI canvas. Clicks were trusted CDP clicks at chosen points. A 4 px
  `pointer-events:none` marker was placed at the point and the tool clicked it, so the hit landed on
  the canvas (`isTrusted: true`, target `CANVAS`).
- Input reaching the host was measured with a counter wrapped around `RTCDataChannel.prototype.send`.
  The channel is labelled `input`. While idle it sends about 1 message per second (heartbeat).
- Pointer lock fails with `WrongDocumentError` ("root document of this element is not valid for
  pointer lock") until the Chrome window has OS focus. After `bringToFront` it worked. That is a
  harness condition, not a product defect.
- The external full-screen exit was simulated with `document.exitFullscreen()`. Esc sent from
  automation goes to the page and never leaves browser full screen.
- The virtual pad was `window.__pad`: an init script that overrides `navigator.getGamepads()` with a
  standard-mapping pad and fires `gamepadconnected`.

## Steps

| # | Step | Result | UTC | Evidence |
|---|------|--------|-----|----------|
| 1 | Sign in on the React page | PASS | 19:44:40 | Accepted the self-signed cert for this origin only, signed in with the temp account and landed on `/app` with the library listing 3 apps. |
| 2 | /play uses the React token; served build | PASS | 19:44:55 | /play opened signed in with no second sign-in, using the React `quasar.auth.token`. Document sha256 and the three asset names match (above). `photonProbe` = `webgpu`. |
| 3 | Library: Home → Library → filter/sort → game page | PARTIAL | 19:45:20 | Console: "library usable at 865 ms after navigation start". Show=Games gives 2 apps. Sort=Recently added puts Racer (4 weeks) before Benchapp (5 weeks), which is correct. **No game page:** clicking the Benchapp tile starts the launch at once. Before any play, Home showed only the hero and "Browse the library" (no rows). After play it showed a "Most played this week" hero with Play/Details buttons and "Jump back in". |
| 4 | Launch to first picture | PASS | 19:45:4x / 19:49:00 | First launch (tile click) gave a picture at 1920x1080. That launch was not instrumented: the video was 2.6 s in when first polled, a few seconds after the click. Instrumented second launch (Home hero Play → `video.currentTime > 0`): **2.88 s**. HUD codec **H.264**. Audio: `<audio>` element playing, unmuted, volume 1, with a live audio track; no level measured (AudioContext suspended without a gesture). |
| 5 | Keyboard/mouse, full screen, Keyboard Lock, external exit | PASS (with notes) | 19:46:40–19:47:38 | Clicking the stream called `requestPointerLock({unadjustedMovement:true})` and pointer lock was held. Moving the mouse sent trusted `movementX/Y` and `input` sends rose (5→8). Typing raised them 8→21 and two key presses 21→31. HUD → Full screen entered full screen. Clicking in called `navigator.keyboard.lock(["Escape"])`, which resolved, and pointer lock was held. Esc raised `input` sends 62→66 and stayed in full screen with the lock held. After `document.exitFullscreen()`: `keyboard.unlock()` called, and no `requestFullscreen` in the 6 s that followed (#105 not seen in that window). **Pointer lock was not released** by the exit (still held 6 s later). The host-side reaction is not visible in Benchapp's picture; the evidence is the send counter. |
| 6 | Virtual pad | PASS | 19:47:54 | Pad connected (`mapping: standard`). Idle: +2 sends in 2 s. Four A taps and one B tap: +11 in about 1.4 s. Ramping the left stick: +13 in about 1.2 s. Host-side reaction not visible in the picture. |
| 7 | Reload rejoin | PASS | 19:48:02–19:48:10 | The session was playing before the reload. After the reload the console logged "rejoining the session this tab played before reloading" and the page made `GET /v1/sessions/{id}` and `POST …/signaling-token`, with **no new `POST /v1/sessions`**. Picture moving **4.1 s** after navigation start. |
| 8 | Recovery ladder (amendment 110) | NOT RUN | — | No dev hook in release builds and no network impairment allowed in this slot. |
| 9 | App switcher | PARTIAL | 19:48:30 | The expanded HUD has a grid button (tooltip "Switch game"). The panel "SWITCH GAME, keeps this session and its stream: no reconnect, same resolution" lists QB (Quasar Benchapp, current, highlighted), QR (Quasar Racer) and S (Steam). Listed only; not exercised. |
| 10 | End session | PASS | 19:48:45 | HUD → End session ended it at once (no confirmation) and returned to Home. The "SESSION COMPLETE" card showed Quasar Benchapp, Played 0m 34s, frame rate p50/p95 10/15 fps, latency p50/p95 1/1 ms, "End reason: Ended by you" and the hint "Try the next lower frame-rate profile". `/v1/sessions` then listed the session as `stopped`. **Played 0m 34s is wrong**: the session ran about 3 min (Home says "3 min"); the counter restarted at the reload rejoin. |
| 11 | WebGL2 path / classic fallback | FAIL (WebGL2) / PASS (classic) | 19:49:39–19:51:14 | With `navigator.gpu` hidden, the probe returned `webgl2` (`getContext("webgl2")` ok, `photonProbe` set to `webgl2` at 66 ms). The wasm then failed: "No browser graphics backend could be initialized. Tried WebGPU, then WebGL2 … WebGL2 failure: … gl support not compiled in". /play fell back to `/app` and wrote `quasar.play.classic` kind `browser`. **The library never renders on WebGL2**, so no WebGL2 launch was possible. Classic fallback (WebGPU hidden, `getContext("webgl2")` → null): "falling back to the classic view (no WebGPU or WebGL2)", redirected to `/app`, `quasar.play.classic` = kind `browser`, reason "no WebGPU or WebGL2". Key cleared, and /play then loaded normally (`photonProbe` = `webgpu`). |
| 12 | Sign out from /play | PASS (evidence) | 19:51:30 | Account menu → Sign out showed /play's own sign-in form (email pre-filled). The token was revoked server-side: `/v1/me` with it returned 401. The keys stayed in localStorage until the React page next loaded. Opening `/app` then redirected to `/login` and the React page cleared `quasar.auth.*`. The /play tab also moved to `/login?next=/play`. Net: signing out of /play signs the React page out too. |

## Timings

| Measure | Value |
|---------|-------|
| wasm start | 52–57 ms after navigation start |
| first GPUI frame | 89–90 ms after navigation start |
| library usable | 865 ms after navigation start |
| launch press → first decoded frame (2nd launch, instrumented) | 2.88 s |
| reload → picture moving (rejoin) | 4.1 s after navigation start |
| HUD frame rate (1080p, first session) | 8–14 fps, toast "This computer can't keep up with the frame rate" |
| `getVideoPlaybackQuality` (first session, about 15 s in) | 55 dropped of 194 frames |
| 2nd session | 1280x720, 27 fps in the HUD, 69 dropped of 269 frames |

## Console (scrubbed)

Errors: none from the product. Warnings:

- `photon-web: full screen was refused: not granted`: the launch asks for full screen by itself
  ("full screen asked (enter)" on every launch and on rejoin). The first launch, made before the
  window had OS focus, was refused.
- `Deprecated API for given entry type.` (performance entry type, from the page).
- `photon-web: falling back to the classic view (graphics unavailable: … gl support not compiled in)`:
  WebGL2 run only.
- Info/log lines of note: `player: capability report POST stored (webtransport: false, webgpu: false)`
  on a WebGPU-capable Chrome, and `player: launch — surface kind before reset: Headless`.

## What does not work (ranked by user impact)

1. **No WebGL2 rendering.** The wasm has no wgpu GL backend ("gl support not compiled in"). A
   browser without WebGPU (the Firefox stand-in) never reaches the library, and the fallback is
   written as a sticky `quasar.play.classic` kind `browser`. With that key set, /play redirects to
   `/app` straight away even after WebGPU is available again, until the key is cleared.
2. **Playback cannot keep up in Chrome at 1080p.** The HUD showed 8–14 fps with about 28% of frames
   dropped, and the "can't keep up" toast stayed for the whole session. The 2nd session came up at
   720p/27 fps, still with about 26% dropped. The session's own summary hint was "Try the next lower
   frame-rate profile". Partly the automation environment, but it is the first thing a user would
   see.
3. **Play time in the end summary restarts on reload rejoin.** "Played 0m 34s" for a session of
   about 3 minutes.
4. **No game page from the library.** A tile click launches at once. There is no details page for
   the app before Play (Home has a "Details" button; not exercised).
5. **An external full-screen exit leaves pointer lock held.** The keyboard lock is released but the
   pointer stays captured. A real user's Esc would release both in Chrome; a different exit path,
   such as the macOS green button or a full-screen shortcut, may leave the cursor trapped.
6. **Capability report says `webgpu: false` on a WebGPU browser.** The probe reports `webgpu`, but
   the report POSTed to the server says false. Server-side codec or renderer choices may be made on
   wrong data.
7. **Launch auto-requests full screen.** It is refused when the page has no user activation. This
   was the warning on the first launch, and it fires again on reload rejoin. Known issue #105 (the
   page re-asking after an external exit) did **not** reproduce within 6 s.
8. **Minor visual:** the bottom-left "Use classic view" link overlaps the "Browse the library"
   button on Home after a session. The search field's leading icon renders as a missing-glyph box.
   The "can't keep up" toast has no auto-dismiss.

## Session hygiene

Both sessions of the slot were ended with HUD → End session and
confirmed `stopped` via `/v1/sessions` at 19:49:23. No launch after that. The extra tab was closed
and the original tab was returned to `about:blank` at 19:51:50.

## Screenshots

The six screenshots (library, first picture with the HUD, full screen, after the reload rejoin, the HUD switcher, the end summary) are kept out of git history. They are linked from [#184](https://github.com/accreleus/photon/issues/184#issuecomment-7943342000), as assets of the `evidence-play-parity-2026-12-17` prerelease. In the two screenshots that show the account's initials avatar, it is blanked.
