# Photon's app model on tvOS and iOS: evidence (2026-11-15)

The tvOS and iOS simulator apps (`shells/photon/apple-mobile`) run the same `photon::model::AppModel`
and `photon::screens` as the macOS shell. Simulators: "iPhone 18 Pro" (iOS 27.0) and "Apple TV 4K
(3rd generation)" (tvOS 27.0), Xcode 27.2, Rust stable for the mobile targets (Photon's pinned
1.96.0 has no iOS/tvOS std on the build Mac), debug builds.

Two kinds of screenshot:

- **real**: the app's real capabilities (Keychain, list file, core's HTTP and review), driven by
  real input: XCUITest touches and typing on the iPhone, XCUIRemote presses and the system
  keyboard on the Apple TV (agent-device). No server exists for this run, so live flows stop at an
  unreachable address and at the sign-in screen of a plain-HTTP documentation address
  (`192.0.2.10`, which is never contacted: nothing is sent before a sign-in).
- **seeded**: the debug `--seed NAME` launch argument. The model is built over
  `photon::model::fixture` (an in-memory vault and server list, a certificate review that offers
  one made-up certificate, and core's real player over a canned control plane) and driven through
  its public methods (`address_changed`, `submit_address`, `trust_certificate`, `sign_in`,
  `change_server`, the launch action). Nothing is drawn from a fixture screen; nothing is stored;
  nothing leaves the process. Every address and account is a documentation one.

## iPhone

| Flow | Result | Screenshot | Source |
|---|---|---|---|
| First launch: Add server | PASS | `iphone-1-first-launch.png` | real |
| Typing the address (keyboard raised for the focused field; the keyboard's height is bottom safe area, so Continue stays visible) | PASS | `iphone-2-address-typed.png` | real |
| `https://127.0.0.1:1` → unreachable | PASS | `iphone-3-unreachable.png` | real |
| `http://192.0.2.10:8080` → LAN warning | PASS | `iphone-4-lan-warning.png` | real |
| Continue over HTTP → sign-in with the HTTPS-required notice (device key read from, and created in, the simulator's Keychain) | PASS | `iphone-5-sign-in-https-notice.png` | real |
| Certificate review | PASS | `iphone-seeded-review.png` | seeded |
| Sign-in | PASS | `iphone-seeded-sign-in.png` | seeded |
| Library (header wraps on the phone; no Launch, the "cannot play" notice, #340) | PASS | `iphone-seeded-library.png` | seeded |
| Saved servers with the server just added | PASS | `iphone-seeded-servers.png` | seeded |
| "This sign-in will not be remembered" (no device key) | PASS | `iphone-seeded-not-remembered.png` | seeded |
| Plain-HTTP server → sign-in with the HTTPS notice | PASS | `iphone-seeded-https-notice.png` | seeded |

## Apple TV

| Flow | Result | Screenshot | Source |
|---|---|---|---|
| First launch: Add server, the address field focused (10-foot zoom 1.5, overscan safe area) | PASS | `tvos-1-first-launch.png` | real |
| Select on the field → the system keyboard; the address typed | PASS | `tvos-2-system-keyboard.png` | real |
| "go" → unreachable | PASS | `tvos-3-unreachable.png` | real |
| LAN warning, initial focus on Continue over HTTP; Down → Back | PASS | `tvos-4-lan-warning.png`, `tvos-5-lan-warning-down-to-back.png` | real |
| Continue over HTTP → sign-in with the HTTPS notice (Keychain device key) | PASS | `tvos-6-sign-in-https-notice.png` | real |
| Down ×5 on sign-in: Password, Remember, Sign in, Change server, back to Email | PARTLY | `tvos-7-sign-in-down-1..5.png` | real |
| Certificate review, sign-in, HTTPS notice, saved servers, not remembered | PASS | `tvos-seeded-*.png` | seeded |
| Library: no Launch, the "cannot play" notice (#340) | PASS | `tvos-seeded-library.png` | seeded |

PARTLY: focus reaches every control, but on a Primary button (Sign in) and on the
Remember checkbox it is not visible (gpui-toolkit issue 124 for Primary buttons; the checkbox
draws no ring either).

## Review round (PR #339 findings), 2026-11-15

Regenerated with the review fixes (debug builds, "iPhone 18 Pro" and "Apple TV 4K (3rd
generation)" `75B42CD1`, tvOS shots downscaled from 3840x2160 to 1920x1080):

- Platform words (finding 11): the screens now name the device the platform reports.
  `iphone-seeded-review.png` / `tvos-seeded-review.png` ("this iPhone" / "this Apple TV does not
  trust on its own"), `*-seeded-sign-in.png` and the new `*-seeded-https-notice.png` ("Remember
  password on this iPhone" / "on this Apple TV"), `*-seeded-not-remembered.png` ("This iPhone's
  keychain", "This Apple TV's keychain"), `*-seeded-library.png`. The **real**-source sign-in
  shots above (`iphone-5-…`, `tvos-6-…`, `tvos-7-…`) predate the change and still say "this Mac"
  on the Remember checkbox; the seeded `https-notice` shots show the same screen with the new
  words. (Superseded: regenerated in the follow-ups round below.)
- Capability report (finding 8), printed by the fixture control plane when the seed signs in:

  ```
  photon fixture: capability report from "photon-gpui-ios": codecs {"h264":false,"hevc":false,"av1":false,"vp9":false} max_decode_height 0 render_path "none"
  photon fixture: capability report from "photon-gpui-tvos": codecs {"h264":false,"hevc":false,"av1":false,"vp9":false} max_decode_height 0 render_path "none"
  ```

- Leaving the foreground (finding 6): seed `library`, then Settings opened over it:

  ```
  photon-host: entered the background
  photon: left the foreground: no session on screen; storage changes all written
  ```

  Same line on both. No session can be on screen without a media engine, so the `Stop` branch is
  covered by the model tests only; so is termination (`QuitHandle::quit`), which a simulator does
  not deliver to a killed app.
- Two Apple TV simulators that had not been used before (`72B5AA3C` "at 1080p", `826EE817`) put the
  app in the background as it launched; the next display-link frame then panics in GPUI's text
  system (`failed to resolve font 'Menlo' or any of the fallbacks`, `text_system.rs:387`, from
  `request_frame_for_window`) and the window stays on its last frame. The PR's original head
  (`8416642`) does the same on that simulator, so it is not from this round.
- `.dev` Keychain: `--forget-dev-keychain` on both simulators reported no items (the seeds use an
  in-memory vault).

## Follow-ups round (#340), 2026-11-15

Debug builds of `fix/photon-mobile-followups`, "iPhone 18 Pro" (iOS 27.0), "Apple TV 4K (3rd
generation)" `75B42CD1` (tvOS 27.0, shots downscaled to 1920x1080), and Apple TV simulators created
for this round with `xcrun simctl create` ("at 1080p", deleted afterwards).

- **No Launch on a build that cannot play** (#340 item 7). `iphone-seeded-library.png`,
  `iphone-seeded-not-remembered.png`, `tvos-seeded-library.png`, `tvos-seeded-not-remembered.png`:
  the rows have no Launch and one notice says "This build of Photon cannot play streams on this
  iPhone / this Apple TV yet, so apps cannot be launched from here." (core's
  `can_start_sessions`: no engine). The `engine-unavailable` seed and its shots
  (`*-seeded-engine-unavailable.png`) and the Launch focus walk (`tvos-seeded-library-down-*.png`)
  are gone: nothing can be launched to reach them. The rows keep their height and the list scrolls
  (they were cut off on the phone once the notice was there).
  `tvos-seeded-library.png` was recaptured in the review round: the first capture showed the
  Settings app and the app switcher, not Photon. The new one is the `library` seed on the Apple TV
  4K simulator (tvOS 27.0), captured headless with `xcrun simctl io` and downscaled to 1920x1080.
- **Real-flow sign-in shots regenerated** (#340 item 15): `iphone-5-sign-in-https-notice.png` ("Remember
  password on this iPhone"), `tvos-6-sign-in-https-notice.png` and `tvos-7-sign-in-down-1..5.png`
  ("on this Apple TV"). iPhone: agent-device touches and typing. Apple TV: the address typed and
  the presses sent as keystrokes through the host's `--script` (agent-device does not drive tvOS
  here), into the real capabilities. The device keys these runs created were deleted with
  `--forget-dev-keychain` (each simulator: one item, `com.quasar.photon.gpui.device-key.dev`; a
  second run reported none).
- **Leaving the foreground** (#340 items 1 to 3). iPhone, sign-in screen, Home pressed and the app opened
  again (unified log):

  ```
  10:02:33.420 photon-host: entered the background; frames paused
  10:02:33.558 photon-host: background task ended
  10:02:37.379 photon-host: entering the foreground; frames resumed
  ```

  The scene callback returns at once; the model's wait (nothing held on the host, storage
  flushed) ended the background task 138 ms later. Debug builds also print a line from the waiting
  thread saying what the wait saw (this capture and the one below predate the review round, which
  reworded it: now `photon: left the foreground: no session was held on the host; storage changes
  all written`; a release that did not land is logged in release builds too). With a session on
  screen (not reachable without a media engine) the release and its wait are covered by the model
  tests, over core's real player: a launch still in flight when the app leaves, a first release
  that fails and is retried inside the budget, and one that never lands.
- **Backgrounded at launch on a never-used Apple TV simulator** (#340 item 8).
  `tvos-fresh-device-backgrounded-at-launch-review.png`: a freshly created device, the review seed
  (the Menlo fingerprint) launched and Settings opened 0.5 s later; frames paused at once, the seed
  reached the review in the background, and on coming back the first frame drew it:

  ```
  photon-host: entered the background; frames paused
  photon: left the foreground: no session on screen; storage changes all written
  photon-host: background task ended
  photon-host: entering the foreground; frames resumed
  ```

  No panic. The same device also put the app in the background by itself as it launched (the
  system's first-run "Hold for Control Centre" hint) twice; the app was suspended with frames
  paused and came back drawing. The original panic did not reproduce on the six fresh devices of this
  round (all running this round's builds; the original head was not rebuilt), so what is shown is
  that no frame is drawn in the background, not that a crash seen here stopped.
- **Keyboard** (#340 item 11). `iphone-8-keyboard-up.png` → a tap on the background →
  `iphone-8-keyboard-dismissed-by-background-tap.png`. Not fixed: with the keyboard up, a tap on
  Continue (drawn above it) still only dismisses the keyboard,
  `iphone-8-continue-with-keyboard-only-dismisses.png` (gpui-ios hit testing; see #340's report).
  Looked at again in the review round: the idea that the blur hides the keyboard, the bottom inset
  changes, the layout shifts and the release misses Continue does not hold for this form. The form
  is anchored at the top, so Continue does not move when the inset falls, and a headless test
  (`tests/touch.rs`, `continue_takes_a_tap_when_the_keyboard_goes_before_the_release`: press,
  keyboard goes, frame drawn, release) still submits. The cause is elsewhere: the host's keyboard
  sync (`syncKeyboard` resigning the input view while the touch is down) or gpui-ios's touch
  delivery, which only a device or an XCUITest run on the simulator can tell apart. Not fixed.
- **Cyan corner marks** (#340 item 10) are still visible on the second library row
  (`*-seeded-library.png`, `*-seeded-not-remembered.png`): pure `#00FFFF` pixels in the rounded
  corners where the card's shadow shows. Drawn by the wgpu renderer's shadow under the kit `Card`'s
  `shadow_md()`: with the shadow removed (experiment build) there are none. Upstream.

## Keychain in the simulators

Generic-password items in the app's own access group (the bundle id), with core's accessibility
class per kind (the device key: `AfterFirstUnlockThisDeviceOnly`; every server item (token, password, pin, LAN acknowledgement):
`WhenUnlockedThisDeviceOnly`), enforced on iOS and tvOS. The unsigned simulator app needs its
entitlements (`application-identifier`, `keychain-access-groups`) in the executable's
`__TEXT,__entitlements` section; without them every call failed with errSecMissingEntitlement
(-34018) and the run had no device key. No signing identity or team is involved. The device keys
the live runs created were deleted with `--forget-dev-keychain` (iPhone and Apple TV each: one
item, `com.quasar.photon.gpui.device-key.dev`; a second run reported none left).
