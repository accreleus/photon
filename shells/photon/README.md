# photon — the GPUI player shell (macOS; iOS and tvOS in `apple-mobile/`)

The macOS shell for ADR-0004 (one Rust UI on GPUI). Functional, not polished: add a server, sign
in, pick an app, watch the session. Servers and sign-ins are kept between runs. Quasar policy is `core`'s; this crate draws screens and owns
threads, windows and the video layer.

## Screens

0. **Servers** (when any are saved and none is open): each saved server with **Open** and
   **Remove**, and **Add a server**. Remove asks first, in a kit `Dialog` (Escape or Cancel backs
   out), then deletes the server and every Keychain item it has.
1. **Add a server.** Type an address. `core::server_url::connect_candidates` decides what it
   means (no scheme means `https://`; a path, credentials, query or fragment is refused). An
   address already saved, however it is spelt (case, an explicit default port, a trailing
   slash), opens that saved server instead: one entry per origin (`Storage::saved_at`).
   - `https://`: `core::control_http::review_certificate` asks the public roots first. If they
     accept the server, it is added without a pin. If not, a modal dialog shows the certificate
     offer (`GET /v1/tls/certificate.pem`, the core offer path): the upper-case SHA-256
     fingerprint in the form the server logs, subject, names, expiry. **Trust this certificate**
     pins that leaf. Escape or **Back** backs out. The offer is refused if it is not the leaf
     the TLS handshake presented. A server that does not answer, or whose TLS fails, is refused
     in one plain sentence ("Couldn't reach this server. Check the address and port, then try
     again."; core's `ReviewError::problem`), the socket's or the TLS stack's own words under a
     **Details** disclosure (`add-server.details`), closed at first.
   - `http://`: the LAN acknowledgement (`core::server_url::LAN_ACKNOWLEDGEMENT_MESSAGE`,
     ADR-0003 wording: it names the session token, not the password). **Continue over HTTP**
     sets the acknowledgement for this server.
2. **Sign in** with email and password. Credentials go out only over `https://`; core refuses
   them locally otherwise (`CredentialTransport::bound`), and the screen says so for an `http://`
   server. **Remember password on this Mac** (kit `Checkbox`, off by default) saves the password
   in the Keychain for a silent re-sign-in; signing in with it unticked forgets one saved before.
   A new server is saved only when this sign-in succeeds.
3. **The frame** (signed in): a bar over the route's page, after the web client's user-area
   topbar (`HomeShell`): a back button (drawn only when there is a route to go back to), the brand, the
   nav items **Home** and **Library** as pills (the lit one is the route), the search field (the
   one **Search** entry: Return on it, or ⌘K, opens the palette; ⌘3 focuses it), the account avatar, whose menu holds
   **Account settings** (the Account route: there is no Account item in the strip; ⌘4 and the Go
   menu reach it too), and on the right who is
   signed in where, **Change server** (back to the saved servers) and **Sign out** (revokes the
   token and forgets the sign-in on this Mac: token and saved password). The web client keeps
   the last two in its user menu; here they are one press away. Routes and history are the
   model's (`model/nav.rs`); a sign-in lands on **Home**, as the web client lands on `/app`,
   with nothing to go back to, and a sign-out or a new server starts a fresh history.
   - **Home** (U3, Home, below): the featured title (the server's first highlight: its wide hero
     art, its logo or else its name, why it is here, **Play** and **Details**), then the rails
     Highlights, Jump back in and Favourites; a tile opens its game's page.
   - **Library** (U4, The library, below): a grid of 2:3 tiles grouped by source, with a search
     field, the kind filter (All, Favourites, Games, Desktops, Launchers), the four sorts, the
     genre filter, letter sections and the A–Z index, a heart and Play on each tile (on touch and
     a TV, on the focused tile, and the heart on a favourite), and an empty state for each filter. A tile opens its game's page; its Play (on the cover, on hover or
     focus) goes straight into the game with the person's default for it, whether or not its page
     was ever opened: that game's own last settings when it has some (kept for the sign-in), else
     no profile (the server starts its own pick, the account's default launch profile when one is
     set); a live session of it is resumed; a microphone channel when this Mac can capture, off
     at the start: U12. A refusal (a launch already out) is said in a toast. The cover (Artwork, below) is the app's 2:3 `cover_url`, else its `hero_url`
     trimmed into the frame, else a gradient placeholder with the app's initials (the web
     client's `.cover` fallback: one of six `--cover-*` token gradients, picked by app id); a
     skeleton pulses while it loads, still when macOS asks to reduce motion.
   - **Search**: the same grid, ranked by the search field (the best match first, one grid).
   - **⌘K palette**: over every page of the frame (The library, below).
   - **The game page** (U5, `Route::Game`, The game page, below): the app's hero (art, logo or
     name, facts, Play, the heart, the stream settings line with Change, the history line), Your
     history, About and More like this. A library tile, Home's Details and tiles, a ⌘K result
     and a More like this tile open it.
   - **Account** (U10, Account, below): the section list (Profile, Stream quality, Region,
     Input, Audio, In-session overlay, Appearance, Devices, Password, Storage, My sessions) and the
     selected section's card.
   - The "not remembered" alert and the player's problem (a refused launch) show above every
     page.
   - Density is fixed at the tokens' comfortable set. `design/tokens.json` carries the web
     client's dense set too; its setting is deferred (Account, below).
4. **The loader** (U7, The loader, below): from Play until the stream shows, over the game's hero
   art: the four-step rail on real signals, the getting-ready line and Steam's shader progress, a
   stall with Cancel and Keep waiting, a capacity wait with its countdown, and a failure card
   (title, reason, the app log tail; Back to game, Try again, Copy details). A refused launch is a
   toast over the page it was pressed on.
5. **Session**: core's video in the `CAMetalLayer`, and the in-stream HUD over it (U8, The HUD,
   below), whose **End session** is `PlayerAction::Stop`. There is no cancel-reattach control:
   the old shells disagree about what cancelling a reattach does, core treats `Cancel` as `Stop`,
   and that is settled separately rather than by a third behaviour here.
   - **Game input.** Playback starting captures the mouse and keyboard (window key only); so
     does a click on the picture. While captured the cursor is hidden and locked, nothing of the
     HUD is drawn over the picture but its alert banners (no click or key can reach it), the
     session's title bar hides (as it does in full screen), and for its first 3 s
     (`RELEASE_HINT_MS`) a one-line hint fades in on glass at the picture's top edge (at once under
     reduced motion): ⌃⌥⇧Z, which releases, and ⌃⌥⇧Q, which releases and summons the HUD. The
     Stream menu keeps the chord listed. After that the picture has no chrome at all (§6; the
     `hud-captured` snapshot must be one colour, `snapshot::ZERO_CHROME`).
     Command-Q always quits. Controllers play whenever
     the window is key, captured or not. Every rule is core's `InputRouter`
     (`core/src/input_capture.rs`, "The input router", which records each decision).

## What is kept between runs

This Mac's preferences (`preferences.json`, `PHOTON_PREFERENCES_FILE` in debug builds): the theme,
the A/B swap, Launch in full screen, the sound output (U12: the device's CoreAudio UID and its
name, absent for System default), and the window (U11): its windowed frame from the display's
top-left, whether it was in full screen, and the display's UUID (`model::window::SavedWindow`).
Written 500 ms after the last move or resize and at quit; a full screen the launch entered is the
session's, not kept. At launch the window opens on its display at that frame, or clamped onto the
main display when that one is gone (`model::window::restore`), and goes back into full screen if
it was.

The rules are core's (`core::storage`): what is stored, and when. This shell supplies the two
adapters (`src/storage.rs`):

- **Keychain** (login keychain, generic passwords, no dialog ever: every call runs with Keychain
  user interaction off, as the Swift shells' `SecurityFrameworkBacking` does, so an item that
  would need a dialog fails instead). Per server: the session token and its expiry, the saved
  password (opt-in), the certificate pin, the plain-HTTP acknowledgement. Per installation: the
  device key. Services are `com.quasar.photon.gpui.<kind>` in release builds and
  `com.quasar.photon.gpui.<kind>.dev` in debug builds, never the Swift app's
  `com.quasar.photon.*` names. Not the data-protection keychain: it refuses an unsigned binary
  (`errSecMissingEntitlement`, `tests/keychain.rs`).

  What protects these items, then, is the login keychain's own model, not an accessibility class.
  Items are stored with the Swift shells' classes (`AfterFirstUnlockThisDeviceOnly` for the
  device key, `WhenUnlockedThisDeviceOnly` for the rest), but per Apple's documentation (TN3137,
  "On Mac keychain APIs and implementations") `kSecAttrAccessible` is a data-protection keychain
  attribute and the file-based login keychain does not enforce it: there is no "only while the
  device is unlocked" and no "this device only" for these items. What is enforced: the items are
  encrypted at rest in the login keychain file, readable only while that keychain is unlocked
  (normally from login until logout or a configured lock); and each item's access list names the
  binary that created it, so another application reading it makes macOS ask the person first.
  This app never asks (dialogs are off in its process), but another application's request does
  show that dialog, and a person who approves it gives that application the item. The keychain
  file lives in the home folder and goes wherever it is backed up or migrated, still encrypted
  under the login password. Not tested here beyond `tests/keychain.rs`; this is Apple's
  documented behaviour.
- **Server list**: `~/Library/Application Support/com.quasar.photon.gpui[.dev]/servers.json`
  (id, name, normalised address, order, last use, whether the person signed out; no secrets),
  replaced atomically, mode 0600. Read only if it is a regular file (a symlink is not followed, a
  FIFO does not block the launch); one that cannot be read is renamed aside, never over another
  file, and only the three newest set-aside lists are kept. A list with two entries for one
  origin (an earlier build allowed it) keeps the first; the others move to its `set_aside`
  array, never opened, their Keychain items left. The Servers screen lists them under "Not in
  use" with Remove (which deletes their Keychain items) and says why while any is there; one comes
  back as a normal entry at the first launch after the entry shown for its address is removed.

At launch the server used last is opened and its sign-in restored on the player thread
(`Storage::restore`): the token if unexpired, else the saved password if the person opted in and
a device key is available, else the sign-in screen. A token or password the server rejects is
deleted (only that record, never a newer one stored meanwhile); one that could not be tried
(server down, no network) is kept. A valid token lands on Home with nothing typed. Sign
out forgets the sign-in even if a restore or sign-in is still in flight, and never erases a
sign-in made after it. It is durable: the token in the Keychain is first replaced by a "signed
out" record, then the sign-out is marked in the server list, then the saved password is deleted.
If the app is killed first or a delete fails, nothing is restored at the next launch, and the
launch finishes the deletes, and says so, only where the Keychain holds that record. The list is
not trusted: its mark alone makes a launch treat the server as signed out (and say so) but never
deletes or uses anything (see `core::storage`). A sign-in whose result is thrown away after the
server issued a token (superseded, or the server was saved or removed meanwhile) revokes that
token. After a sign-out the e-mail of the account just
signed out of is filled in. A saved server whose pin or plain-HTTP acknowledgement was stored for
another address (the list was edited) runs the certificate review or the LAN warning again, as for
a new server.

Debug builds: each `cargo build` that changes the binary is a new ad-hoc code signature, and the
login keychain's access list names the signature that created an item, so a rebuilt debug app
cannot read the `.dev` items an earlier build wrote (OSStatus -25293). It fails closed, with no
dialog:

- **A saved server with a pin or a plain-HTTP acknowledgement cannot be opened** at all: the trust
  read fails, and an unreadable pin is never taken as "nothing pinned". The list shows "… could
  not be opened". Remove it and add it again.
- **No sign-in is remembered.** The device key an earlier build created cannot be read, and it is
  never replaced, so core sends none. A sign-in made without a device key mints a token bound to
  no device, which Account > Devices could not revoke, so core never stores it or the password
  typed with it (`Warning::NoDeviceKey`), and it does not sign in with a saved password either
  (that would mint one such token per launch). The sign-in lasts for the run, and the sign-in
  screen and the library say so.

To start clean, run `PHOTON_DATA=mine ./target/debug/photon --forget-dev-keychain`: it deletes every item of the
`.dev` services (dialogs off, release services never named) and exits. A rebuilt `photon` was
observed to delete the device key an earlier `photon` build had written, although it cannot read
it; a different program (the `keychain` test binary) was refused with `errSecInvalidOwnerEdit`
(-25244). Anything refused is listed as kept, and the exit status is 1; the person can delete it
in Keychain Access. The flag is compiled into debug builds only. Release builds signed with a
stable identity do not have any of this. The `PHOTON_DEV_*` sign-in touches no storage at all.

### Differences from the Apple shells

- **A restore that could not be checked keeps the token.** Core's `restore_session` now forgets a
  token only when the server answers `401`; no network, a timeout or a `5xx` leaves it held (and
  stored). The Swift shells share this core through `FfiPlayer`, so for them too a failed restore
  keeps the token. Signing out then works as below: core makes one revoke attempt with the kept
  token, then forgets it. Accepted.
- **Sign-out leaves no token, whatever the revoke did.** Core's sign-out revokes with the held
  token, then forgets it even if the revoke failed. In the Swift shells `session_token()` reads
  `None` after `.signOut` (their `logout()` already deletes the Keychain items itself). The Linux
  shell writes `session_token` back after every publish, so it now writes "no token" after an
  offline sign-out instead of putting the forgotten token back.
- **Every secret is bound to its origin inside the Keychain record.** Token, saved password, pin
  and acknowledgement each record the normalised origin they were stored for, and are used only
  for a player that sends to that origin; one for any other origin is not sent and not deleted,
  and the sign-in screen says the saved sign-in was not used. The plain server list cannot
  redirect them, and cannot delete them either: editing the address back makes them usable
  again, until a sign-in the person types is kept at the new address, which deletes the old
  address's records.
- **No address edit screen.** `Storage::change_address` (the Swift `ServerAddressChange` rule)
  exists in core but this shell does not call it yet; the origin binding above covers an address
  that changes underneath it.
- **No migration from the Swift app.** Its servers, sign-ins and device key are not read or moved;
  this app has its own services and registers as its own device. Migrating them is a later
  decision.

Real-Keychain round trip (debug build, every item deleted at the end):
`cargo +1.100.0 test --locked --test keychain -- --ignored --test-threads=1`. It uses services of its
own (`com.quasar.photon.gpui.keychain-test.<kind>.dev`), for `--forget-dev-keychain`'s deletion too, so
it neither lists nor deletes what the app keeps.

## How it is wired

- `model/`: the app model (`AppModel`), everything that is neither GPUI nor a platform API: the
  runtime handle, storage, the epoch, the notes, the screen state machine. It exposes the
  `Screen` to draw, one method per user action, and the platform's events as plain calls (window
  key, video placed, the 100 ms tick). What a platform supplies is a set of small traits
  (`model/platform.rs`): a host for background jobs and wake-ups, a clock, the runtime factory,
  the certificate reviewer, the video surface (layer and display link), game input and the device
  facts. Every async result comes back as an epoch-tagged event on the model's channel. The
  model's tests (`model/tests.rs`) drive it with fakes and no window; `model/fixture.rs` holds the
  in-memory vault and list, a table-driven review and a canned control plane under core's real
  player, also used by the iOS/tvOS host's debug `--seed`.
- `app.rs` (in the binary): the macOS view. It builds the model with this Mac's capabilities
  (GPUI's executors, `video_host.rs` and `display_link.rs`, the event monitor, cursor lock and
  pads, the login keychain, `mac_device.rs`), renders `screens::render(model.screen(), …)` and
  forwards window events. `view.rs` is the action wiring every GPUI view shares (macOS and
  `apple-mobile/`).
- Telemetry is core's (`POST /v1/sessions/{id}/stats` every 5 s with `client_health`,
  `.../trace/clock`, `.../trace/events`); the shell only tells it what core cannot see: the window
  hidden or visible and its display's refresh rate (`AppModel::presentation_changed`, as
  `PlayerAction::SetPresentationContext`), which become `is_hidden`, `display_refresh_hz`, the
  `backgrounded_or_hidden` class and a `client.visibility_changed` event. The rate is sent once
  when the window is set up, so the first sample carries it, and read again on every publish and
  display change (a mode change under the window); it is NSScreen's `maximumFramesPerSecond`,
  the display's nominal maximum, not a measured cadence. Visible is reported at once; hidden only
  after 1.5 s, and not while a full screen change is in flight, so AppKit's brief hide of the
  window during a Space move is not reported as the person looking away. Bench mode's tap (`AppModel::set_bench_tap`, the pilot's
  `bench`) is handed to every runtime's player the same way.
- **Frame pacing** (owner review 2026-11-25, "scrolling feels rigid"; measured with the pilot's
  `frame_trace` against `fake-quasar --catalogue 500` and `2000` at the display's 165 Hz). Three
  causes, each fixed: the published `PlayerState` (the whole library) was copied on every
  snapshot read, several times a frame (`Published::state` is an `Arc` now); `view::actions`
  built the screen a second time each frame for the arrow keys' focus map (now made from the
  frame drawn, at the first arrow pressed on it, and kept for the repeats); and a draw at once (`PaintNow`) for each art wake while the display link was
  already drawing frame after frame restarted GPUI's link, so the next frame came a refresh or
  two late (not while two frames rendered within 25 ms of each other, the last within 25 ms; nor
  when the display link drew during its wait). A library frame also draws at most two images for
  the first time (`model::art::FIRST_PAINTS_PER_FRAME`; each is a GPU upload on the UI thread),
  the rest keeping their skeleton a frame longer.
- **Scrolling at the panel's rate** (owner review 2026-11-26, "smoothness feels the same,
  although during your automated testing scrolling looked smoother"; measured with the pilot's
  `scroll_trace`, real trackpad and wheel events through GPUI's view, at 165 Hz). A trackpad
  reports at 60 to 120 events a second and GPUI drew a frame only when one moved the page, so the
  page moved on 0.32 to 0.71 of the refreshes, a whole event's step at a time, and stood still in
  between (judder 0.7 to 2.5; 11 to 130 frames over 2 refreshes a scroll); a wheel's notch jumped
  78 pt. The automated runs had moved the page from the frame loop or by focus, at every refresh,
  which is why they looked smooth. Momentum, pixel deltas and the event-to-frame time (5 to 10 ms)
  were already right. Now every page and Home's rails are drawn from the input's velocity at every
  refresh (`model::scroll_smooth`, `ScrollSmoothing` in `app.rs`): the drawn offset rides the
  input's velocity (about 30 ms of it), is pulled toward the input's offset (a 58 ms time
  constant, so the same at any refresh rate), never passes it, and asks for the next frame until
  it has caught up, then idles. Steady input is followed with no added delay; a wheel notch and a
  focus move (keys, pad) glide in over about 40 ms from 24 to 240 Hz, an ease-out inside
  `dur-micro`, the first after a pause too (a pause only zeroes the velocity; a container starts
  afresh only when the route changes); Reduce Motion draws the input as it comes. After:
  0.86 to 0.98 of the refreshes, judder 0.25 to 0.66, at most 5 frames over 2 refreshes a scroll.
  A wheel turned steadily (council round 2) sends a notch every 30 to 120 ms; each notch's own
  40 ms glide left the page standing between notches (judder 0.96 to 1.22, coverage 0.88 to 0.95
  at 60 Hz). A wheel's notches (line deltas, seen by a capture-phase listener before any
  container takes them) further apart than 25 ms now set a cadence, and the velocity's averaging
  (3 notches) and the pull (2 notches) follow it, up to 100 ms a notch, so one notch's glide runs
  into the next; a pause of 0.2 s starts a new burst, and a trackpad (its momentum included) and
  a focus move keep the times above. The offset GPUI hands back is an `f32`, and its rounding
  (two units in its last place) is no longer read as input (it kept a landed page moving on,
  past its target, then back). After: wheel judder 0.31 to 0.34, coverage
  0.95 to 1.0 (`catalogue-perf`'s `wheel_scroll_smooth`).
  Council round 3: a wheel turned back while the page still glides the other way drops the rest
  of that glide and turns from where the page is drawn (it carried on the old way first). A
  controller's d-pad step draws the scroll that reveals the new focus at once, not glided: a glide
  kept the display link drawing into the next press, which then waited for a tick instead of
  drawing at once. A key's move still glides.
- `runtime.rs`: one `Player` per server, built by `core::server_player::build_player` over
  `core::control_http::ControlTransport` (core's TLS trust, redirect rule with hop cap, plain-HTTP
  gate) and `platform_candidate()` (GStreamer). Every action runs on one worker thread; the
  heartbeat is `PlayerState::heartbeat_interval()` (2 s idle, 500 ms while a session exists).
  Shutdown never blocks the window: "Change server" and quit trip core's shutdown state (which
  cancels a launch in flight and drops every job still queued) and the worker runs core's
  `Player::teardown` (re-send `Stop` until the session is released, bounded) on its own thread.
  Only quitting waits for it: first at most 5 s for a sign-out or removal still queued for the
  Keychain, then at most 12 s for the sessions to end, each its own budget, so a slow Keychain
  call cannot use up a session's time. 17 s in the worst case.
  The capability report is `Capabilities::macos_videotoolbox` with an RTT from
  `ControlTransport::measure_warm_rtt_ms`, queued after sign-in, before any launch.
- `video_host.rs`: approach B from the spike. The `CAMetalLayer` lives in an `NSView` inserted
  below GPUI's view; the window is transparent and the session view leaves its video region
  unpainted. The first layout of that region attaches the layer (`NativeSurfaceKind::MetalLayer`),
  later sizes call `reconfigure_surface` with a new generation. Hidden outside a session. Each
  player gets its own layer: a replaced player's engine keeps the old layer (kept alive until its
  worker finishes) and can never present into the one the next player was given.
- `display_link.rs`: a `CADisplayLink` at the stream's fps (60 until the session reports one),
  running only while a session is on screen, ticking `present_tick`. Present pacing is enabled
  once the phase reaches `Playing` (the engine drops a pacing command sent before it has a
  session) and disabled before the link is torn down.
- `game_input.rs`: one core `InputRouter` per player over its `InputSink`, plus the pointer
  lock and redraws the capture state calls for. Every path that replaces or retires a runtime
  (opening a saved server, connecting, Change server, quit) detaches it first, unlocking the
  pointer and stopping the pad poll, before the runtime is taken (`retiring::retire_live`); the
  next runtime gets a fresh one. Sign-out and removing a server retire no runtime.
- `macos_input.rs`: an `NSEvent` local monitor (keys by `keyCode`, `flagsChanged`, `deltaX/Y`,
  `buttonNumber`, `scrollingDelta*`), because GPUI's events carry no hardware keycode, no
  left/right modifiers and no pointer delta (the module docs cite the fork's lines). Returning
  `nil` keeps a routed event from GPUI. The cursor lock is `CGWarpMouseCursorPosition` +
  `CGAssociateMouseAndMouseCursorPosition(false)` + `NSCursor.hide`. A local monitor needs no
  Accessibility or Input Monitoring permission.
- `gamepad.rs`: `GCController.controllers` → `GCExtendedGamepad` → core `GamepadSnapshot`,
  polled at 250 Hz while a session plays (plain Objective-C messages; no new crate). While the
  frame is on screen and the window is key (no session), the model polls the same pads for the
  UI instead (`GameInput::read_ui_pads`; 8 ms with a pad connected, 16 ms once its pads have not changed for about a second, 500 ms without; a press moves focus as the poll's events are drained, as a key does, so the frame drawn for it shows it: `view::GpuiHost::in_window`, only while the model's screen is the one last drawn, else after the next frame), through
  `model/ui_input.rs`; nothing it reads reaches the host.
- `model/nav.rs`, `model/spatial.rs`, `model/ui_input.rs`, `model/frame.rs`: the frame's routes
  and back/forward history, the spatial focus rule (bar and page as rows and columns; Up from
  the page lands on the lit nav item), a pad's presses as UI input (edges, repeat, stick
  hysteresis, wait for neutral; X, Y and Menu), and their wiring on the model (`navigate`,
  `go_back`, `activate`, the UI pad poll; `model/pad_actions.rs`: X, Y, Menu and the two forms). All pure and unit-tested; the view only follows them.
- `device.rs` / `mac_device.rs`: the capability report's device facts, and this Mac's (OS
  version, architecture and main display).
- `storage.rs`: the Keychain vault and the server-list file for `core::storage` (above).
- `elements.rs`: the stable id of every interactive element (`sign-in.submit`,
  `library.app.<uuid>.launch`, …) and `elements(&Screen)`, the list of what a screen draws. No
  GPUI. `screens.rs` uses these ids as the elements' GPUI ids, so the ids listed are the ids drawn.
- `automation/` (feature `automation`, debug builds only): the automation driver behind
  `--automation` (below).
- `screens.rs`: the screens as pure functions of props (`Screen`) and actions (`Actions`),
  built from `gpui-ui-kit` components. No player, network or video code. The app model
  (`model/present.rs`) maps `PlayerState` to a `Screen`; the snapshot renderer feeds fixed ones.
  `Chrome` is what differs per platform: the title bar's inset, the safe area, and arrow-key
  focus (tvOS).
- `design.rs` + `build.rs`: the design tokens as GPUI-free data, generated at build time from
  `design/tokens.json` (the web base) merged with `design/photon.tokens.json` (the Photon
  overlay); see "Design language" below. `theme.rs` is the only place they meet GPUI:
  `theme::install` loads the bundled faces and builds the kit's `Theme` (colours) and
  `DesignSystem` (radii, spacing, type sizes) from the tokens, so kit components wear the
  repo's tokens, not a stock theme.
- `fixtures.rs`, `snapshot.rs`, `bin/snapshots.rs` (feature `snapshots`): see Screen snapshots.
- `model/art.rs` + core's `artwork` (Artwork, below): the library's covers.
- `model/home.rs` + `home_view.rs` (Home, below): Home's rules and geometry, and its drawing.
- `model/audio.rs` + `model/audio_ui.rs` + `mac_audio.rs` (U12): the microphone's and the sound
  output's rules, their flow on the model, and this Mac's side (TCC through `AVCaptureDevice`,
  System Settings through `NSWorkspace`, the outputs through core's device provider).
- `dev_login.rs`: debug builds only.
- `apple-mobile/`: the same model and screens on iOS and tvOS (its README).
  Leaving the foreground ends a session there (core's `leaving_foreground`), and on tvOS the
  screensaver is such a transition: a playing stream disables the idle timer
  (`UIApplication.isIdleTimerDisabled`, the backend's `WakeAssertion` through the host's
  `PhotonSystem`) and play stopping enables it again, so the screensaver never ends a stream.

## Platform layer

Everything a platform must provide lives in `src/platform/` (`mod.rs` is the contract): a
compile-time facade over one backend, chosen by `build.rs`:

- `cfg(photon_macos)`, `platform/macos/`: macOS with the default `platform-macos` feature;
- `cfg(photon_apple_mobile)`, `platform/apple_mobile/`: iOS and tvOS (the Swift hosts in
  `apple-mobile/`);
- `cfg(photon_android)`, `platform/android/`: Android (the `NativeActivity` host in `android/`,
  ADR-0008);
- `cfg(photon_linux)`, `platform/linux/`: Linux with the default `platform-linux` feature, unless
  the stub is asked for (the host is the `photon` binary's `linux_app.rs`, on GPUI's Wayland and
  X11 platform, `gpui_linux`; the feature links core's `gstreamer-linux` engine and the
  wayland-client crates, and on macOS compiles nothing);
- `cfg(photon_stub)`, `platform/stub.rs`: opt-in only, with the `platform-stub` feature (the
  portable check, the Linux CI job). macOS's backend wins over it; on Linux it wins.

Any other build (Windows without `platform-stub`, macOS with `--no-default-features` alone) is a
`compile_error!`: a new platform never gets the stub silently. The facade re-exports
each backend's names and type-checks them (`contract`), so a backend that leaves a piece out does
not compile. A piece a platform does not have yet is an explicit, documented "not yet" in its own
backend, with a TODO naming the platform (as iOS/tvOS's menus, glass and audio devices are).
Nothing outside `src/platform/` names an OS API, and `src/model` stays GPUI-free and
platform-free (it reads chord labels from the pure `platform::keys`).

| Role | Contract | macOS | iOS / tvOS | Android | Linux | Stub |
|---|---|---|---|---|---|---|
| Video presentation surface | `Video: model::VideoSurface` | `CAMetalLayer` in an `NSView` below GPUI's (`video_host`) | the host's `CAMetalLayer` view | the host's `SurfaceView` behind the window (`platform/android/video.rs`; `android/README.md`, "The video surface"), which core's engine gives `MediaCodec`'s pictures to; run on the Android 15 emulator, on no device | a `wl_subsurface` below GPUI's surface (`platform/linux/video_host.rs`) that core's engine presents the decoder's dmabufs into (`zwp_linux_dmabuf_v1`, `docs/spec/linux-video-spike.md` path A); X11 not yet | none |
| Frame pacing | `VideoSurface::display_link` | `CADisplayLink` on the video view | the host's `CADisplayLink` | `AChoreographer`, thinned to the stream's rate | a timer on GPUI's executors (core presents each frame on arrival; the compositor paces the picture) | a timer on GPUI's executors |
| Drop shadows | `draws_shadows` | yes (Metal) | no: the pinned `gpui_wgpu` draws them wrong | no: the same `gpui_wgpu` | no: the same `gpui_wgpu` | yes |
| Backdrop glass | `blur_available`, `paint_glass` | Metal blur, tint and edge; `NSVisualEffectView` over the picture | not yet: `glass-fallback` | not yet: `glass-fallback` | not yet: `glass-fallback` | no blur: `glass-fallback`, the plain tint |
| Pointer capture, raw input | `Input: model::GameInput` | `NSEvent` monitor, cursor lock, core's router | core's router: pads, and on iOS/iPadOS touch (the on-screen pad as one more controller after the physical ones, direct touch on the picture as a trackpad, `model::touch`); hardware keyboard and pointer not yet | core's router: touch as on iOS, pads, and a hardware keyboard and mouse with Android's pointer capture (`platform/android_input.rs`); run on the Android 15 emulator, on no device | our own `wl_pointer`/`wl_keyboard`, pointer constraints and relative pointer, core's router (Wayland; X11 not yet) | none |
| Gamepads | `Gamepads::poll`, `connected_gamepads` | GameController (`platform/apple_gamepad.rs`) | GameController (the same module); on tvOS UIKit's navigation buttons are left to UIKit outside a session | the activity's `InputDevice`s, key and joystick events (`platform/android_pads.rs`) | gilrs over evdev (`platform/linux/gamepad.rs`) | none |
| Audio and mic devices | `audio()` | AVFoundation permission, core's device provider | no choice (`NoAudio`); the host's `AVAudioSession` (`.playback`) plays the stream; iOS mic not yet | not yet: no choice (`NoAudio`) | core's device provider (PipeWire or PulseAudio, `platform/linux/audio.rs`); no mic permission exists to ask | none (`NoAudio`) |
| Secure storage | `SecureVault`, `secure_vault` | login keychain (`platform/keychain.rs`) | the app's Keychain | one file per item, sealed by an Android Keystore key (`platform/android_vault.rs`); refused without a Keystore | the Secret Service through oo7 (`platform/linux/vault.rs`), never prompting; else a 0600 file under `$XDG_DATA_HOME/photon[-dev]/`, with a logged warning naming why | in memory (the same) |
| List file I/O, a chosen folder | `fs::{open_list, open_named, create_private_dir, create_new_private, rename_exclusive, open_lock, Folder}` | `unix_fs` (`O_NOFOLLOW`, 0600, `RENAME_EXCL`, `openat`) | `unix_fs` | `unix_fs`, in the app's private files directory | `unix_fs` (`RENAME_NOREPLACE`) | `portable_fs` (`std::fs`; Windows is a TODO) |
| Wake/sleep assertion | `WakeAssertion: awake::AssertionApi` | IOKit display-sleep assertion | `UIApplication.isIdleTimerDisabled` through the host (holds counted, `awake::SharedSwitch`) | `FLAG_KEEP_SCREEN_ON` through the host's switch (counted the same) | `org.freedesktop.ScreenSaver.Inhibit`, else the portal's idle `Inhibit` (`platform/linux/wake.rs`); each take its own hold | refused (logged) |
| App menus | `install_menus` | the menu bar | not yet: none | none: reached in the window | none, by design (GPUI has no menu bar there): the command palette covers them | none: the actions must be reachable in the window |
| Device facts, accessibility | `DeviceInfo: model::Device`, `reduce_motion`, `high_contrast`, `system_text_scale` | `NSProcessInfo`, `NSScreen`, `NSWorkspace`, `NSFont`; `Form::Mac` | the host's `UIDevice`/`UIScreen`, phone, pad or TV; `UIAccessibility` and (iOS) Dynamic Type, pushed by the host | the host's reading of the OS version and display; `Form::Phone` or `Form::Pad` by smallest width (`sw600dp`), named "this phone" and "this tablet"; the font scale, "Remove animations" and "High contrast text", pushed by the host | `Form::Desktop`; the OS from `/etc/os-release`, the display from GPUI; the settings portal (`org.freedesktop.appearance`, GNOME's interface keys), read at start-up and on activation (`platform/linux/settings.rs`) | unknown, `Form::Desktop`, defaults |
| PyroWave decoder | `pyrowave_decoder` | core's Metal decoder on the WebTransport path (`platform::macos::pyrowave`); the `platform-macos` feature turns on core's `webtransport` | not yet | not yet | not yet | none |
| Keyboard shortcuts | `platform::keys` (every backend) | ⌘ as the primary modifier | ⌘, without the Mac's app chords; none shown on a TV, phone or pad (`keys::show_chords`) | Ctrl as the primary modifier; none shown | Ctrl as the primary modifier, F11, Alt+arrows | the target's convention |

Where the app keeps its files is `platform/app_dirs.rs`: `~/Library/Application Support/<app>[.dev]`
and `~/Library/Caches/<app>[.dev]` on Apple's systems (and with the stub), and on Linux the XDG
base directories: the server list and the preferences in `$XDG_CONFIG_HOME/photon` (default
`~/.config/photon`), the artwork cache in `$XDG_CACHE_HOME/photon`, `photon-dev` for a debug
build. On Android they are the activity's own private directories (`files/photon`, `cache/photon`,
`photon-dev` for a debug build), which the host names at start-up.

Every word that names the device comes from its `Form` (`Form::noun`: "this Mac", "this
computer", "this iPad", "this tablet" on Android), through `form_text!` or `Form::words`; `Form` has no default, so each
backend says what it is.

The `photon` binary (`main.rs`, `app.rs`, `scroll_synth.rs`) is the macOS window host: it wires
the macOS backend (and its host glue, `platform::macos::*`) to the model. On Linux the same binary
is the Linux host (`main.rs`, `linux_app.rs`): one transparent GPUI window on Wayland (or X11),
the session's picture in a subsurface below it, with client-side decorations (the app's title
strip drags it, its edges resize it) and `screens::Chrome::desktop`. `PHOTON_DATA=mine cargo run
--locked` in `shells/photon` opens it; the offline stack runs as on the Mac (`--features
fake-engine,automation -- --automation "$D/pilot.sock"`; the driver's `screenshot` and traces are
not there yet). The fake engine presents nothing; in a debug offline build
`PHOTON_DEV_LOCAL_VIDEO=<file.mp4>` (H.264) plays a local file on the session's subsurface instead,
looping, through core's hardware decoder and the same dmabuf present tail a stream uses
(`media_gstreamer::linux::play_local_file`), and logs `photon-video-local:` figures (presented fps,
decode-to-scanout from `wp_presentation`) every two seconds. Game input on Wayland is the backend's
own `wl_pointer` and `wl_keyboard` (`platform::linux::wayland_input`), pumped on a 4 ms timer while
a session's input exists: a click on the picture locks the pointer (oneshot), hides the cursor and
inhibits the compositor's shortcuts, and unaccelerated relative motion, buttons, scroll and evdev
keys go through core's router (`InputPlatform::Linux`); ⌃⌥⇧Z, focus loss or the compositor ending
the lock release it, and GPUI's copy of the game's input is kept from the UI while captured
(`linux_app.rs`). `PHOTON_INPUT_TRACE=1` traces it, and `wayland: pointer locked` when the
compositor applies the lock. Controllers are read through gilrs over evdev
(`platform::linux::gamepad`, building needs libudev's headers: `systemd-devel` or `libudev-dev`),
at core's cadence, for the session and for the UI. A port writes its own host against the same
model traits; with the stub the binary compiles to a refusal (exit 2).

The portable check builds the library, the binaries, the fixtures and the automation driver with
`--no-default-features --features platform-stub` on this Mac, with the macOS backend's crates
(objc2, AppKit, Metal, `gpui_macos`) switched off, runs the library's tests there, and fails on
any OS name in a shared file (an OS crate, `std::os::unix`, `libc::`, `platform::macos`,
`cfg(photon_macos)`, a `target_os` cfg, or "this Mac" or ⌘ in a string):
`scripts/check/check-photon-portable.sh` (also step 3 of `check-photon-macos.sh`).
`.github/workflows/photon-portable.yml` (manual dispatch) runs `cargo check` for the real Linux
target on `ubuntu-latest`. iOS and tvOS are checked with
`cargo check -p photon-apple-mobile --target aarch64-apple-{ios,tvos}-sim` (`apple-mobile/build.sh`
builds them).

### Keyboard shortcuts

Every chord is written once against a primary modifier (`primary-k`); `platform::keys` maps it per
platform (⌘ on Apple's systems, Ctrl on Linux and Windows) and holds the conventions that are not
a plain swap. The menus, the palette's footer hint, the tooltips, the shortcut sheet and the
account notes all show the platform's label. The table is generated (`keys::readme_table`;
`the_readme_table_is_this_table` holds it to this file):

| Does | macOS | Linux | Windows | iOS / iPadOS | tvOS |
|---|---|---|---|---|---|
| Quit (ends the session first) | ⌘Q | Ctrl+Q | Alt+F4 | (not bound) | (not bound) |
| Hide Photon | ⌘H | (not bound) | (not bound) | (not bound) | (not bound) |
| Hide others | ⌥⌘H | (not bound) | (not bound) | (not bound) | (not bound) |
| Minimize | ⌘M | (not bound) | (not bound) | (not bound) | (not bound) |
| Undo (text field) | ⌘Z | Ctrl+Z | Ctrl+Z | ⌘Z | ⌘Z |
| Cut (text field) | ⌘X | Ctrl+X | Ctrl+X | ⌘X | ⌘X |
| Copy (text field) | ⌘C | Ctrl+C | Ctrl+C | ⌘C | ⌘C |
| Paste (text field) | ⌘V | Ctrl+V | Ctrl+V | ⌘V | ⌘V |
| Select all (text field) | ⌘A | Ctrl+A | Ctrl+A | ⌘A | ⌘A |
| Home | ⌘1 | Ctrl+1 | Ctrl+1 | ⌘1 | ⌘1 |
| Library | ⌘2 | Ctrl+2 | Ctrl+2 | ⌘2 | ⌘2 |
| Focus search | ⌘3 | Ctrl+3 | Ctrl+3 | ⌘3 | ⌘3 |
| Account | ⌘4 | Ctrl+4 | Ctrl+4 | ⌘4 | ⌘4 |
| Open or close the palette | ⌘K | Ctrl+K | Ctrl+K | ⌘K | ⌘K |
| Palette: play the selected game | ⌘↵ | Ctrl+Enter | Ctrl+Enter | ⌘↵ | ⌘↵ |
| Search | ⌘F | Ctrl+F | Ctrl+F | ⌘F | ⌘F |
| Back | ⌘[ | Alt+Left | Alt+Left | ⌘[ | ⌘[ |
| Forward | ⌘] | Alt+Right | Alt+Right | ⌘] | ⌘] |
| Settings (Account) | ⌘, | Ctrl+, | Ctrl+, | ⌘, | ⌘, |
| Enter or leave full screen | ⌃⌘F | F11 | F11 | ⌃⌘F | ⌃⌘F |
| Couch mode | ⌃⌘C | Ctrl+Shift+C | Ctrl+Shift+C | ⌃⌘C | ⌃⌘C |
| Session menu (HUD) | ⌃⌥⇧Q | Ctrl+Alt+Shift+Q | Ctrl+Alt+Shift+Q | ⌃⌥⇧Q | ⌃⌥⇧Q |
| Capture or release mouse and keyboard | ⌃⌥⇧Z | Ctrl+Alt+Shift+Z | Ctrl+Alt+Shift+Z | ⌃⌥⇧Z | ⌃⌥⇧Z |
| Stats (session, released) | ⇧S | Shift+S | Shift+S | ⇧S | ⇧S |

The overrides: full screen is F11 off the Mac (Ctrl+Ctrl+F is no chord), Couch mode is
Ctrl+Shift+C (Ctrl+Ctrl+C would be Copy), Back and Forward are Alt+Left and Alt+Right (a PC
browser's), Quit on Windows is Alt+F4, and Hide, Hide Others and Minimize are not bound where
the window manager owns them. On iOS, iPadOS and tvOS (a hardware keyboard) every chord is the
Mac's, except that Quit, Hide, Hide Others and Minimize are not bound: iPadOS owns ⌘H and ⌘Q,
and an app there never quits, hides or minimises itself.

**AltGr on Windows.** Ctrl+Alt is AltGr there, so the session's Ctrl+Alt+Shift+Q and
Ctrl+Alt+Shift+Z are also AltGr+Shift+Q/Z, which some layouts (Polish, Czech, German) map to a
character. They stay as they are on every platform: core's router reads them while input is
captured, by virtual key rather than by character, and Moonlight uses the same chords on Windows.
The risk is a text field: on such a layout the chord may also type its character there. A
Windows port checks this with those layouts before it ships; if it bites, the override belongs in
`keys::convention` and core's router together.

**In-game passthrough.** While a stream holds input, the Mac's event monitor hands every key to
core's router first: only ⌘Q and the session's chords (Ctrl, Alt and Shift together) reach the
UI, and every other ⌘ chord goes to the game. Off the Mac the primary modifier is Ctrl, which
games use (crouch, sprint, Ctrl+number slots), so a port's input monitor must keep the same order:
these Ctrl chords must reach the game, not the keymap, while captured: Ctrl+Q, Ctrl+Z/X/C/V/A,
Ctrl+1 to Ctrl+4, Ctrl+K, Ctrl+Enter, Ctrl+F, Ctrl+, and Ctrl+Shift+C
(`the_chords_live_while_captured_cannot_be_game_keys` lists them). Two need care: Quit while
captured (Ctrl+Q is a game key on Linux, and core's router sends it to the game: release with
Ctrl+Alt+Shift+Z or quit from the HUD; core keeps no Linux rule like its ⌘Q one), and Alt+F4 on Windows, which the OS delivers to the window and which
should keep closing it. F11 goes to the game while captured, as ⌃⌘F does today.

## Build and run

Needs Homebrew GStreamer (`pkg-config` finds `/opt/homebrew`) at the release lock's version, 1.28.10
(`docs/licenses/gstreamer-macos-release-lock.json`). `scripts/build/install-locked-gstreamer.sh`
lists what differs, and with `--yes` installs that runtime; it says first what that leaves behind in
Homebrew and how to go back. Another 1.28.x builds, but the gate refuses it.

```sh
cd shells/photon
cargo +1.100.0 build --locked   # target/debug/photon
PHOTON_DATA=mine ./target/debug/photon   # closing the window quits (and ends any session first)
```

### Whose data a debug build uses

A debug build of the macOS and Linux app does not start until it is told. Otherwise a test or a script
that starts it reads the saved servers and the keychain of whoever is logged in. Without an answer it
ends with status 2 and this line, before it touches a file, a window, the keychain or the network
(`src/platform/whose_data.rs`; `tests/whose_data.rs` measures that in a sandbox):

```
photon: not started: nobody said whose data to use; set PHOTON_DATA=mine to use your own data (a person only), or PHOTON_DATA=<a folder made for this run> PHOTON_TIME_LIMIT_S=<seconds> for a test or a script
```

- `PHOTON_DATA=mine`: your own servers and sign-ins. For a person at the keyboard only: no test, script
  or CI job may set it (`scripts/check/check-photon-starts.py`), and it does not belong in a shell
  profile, where every script would inherit it. `photon-macos-app.sh --run` sets it for that one start,
  if it runs in a terminal, and `--install` in the copy that it puts into `~/Applications`. An agent
  uses neither, also when its shell looks like a terminal: it names a folder.
- `PHOTON_DATA=<folder>` with `PHOTON_TIME_LIMIT_S=<seconds>`: for a test, a script or an agent, e.g.
  `PHOTON_DATA="$(mktemp -d)" PHOTON_TIME_LIMIT_S=600`. The folder has to exist; it becomes `HOME`, so
  the server list, the preferences and the caches are in it. Secrets stay in memory and the keychain is
  not asked. macOS or Linux ends the process at the limit (SIGALRM), even if it hangs. The account's
  own home folder is refused.

A run with a folder starts a game from `--launch` itself: it passes it to no other Photon, which may be
yours. If one already runs in the same folder, the second ends with status 1. What a folder does not
cover:

- AppKit's few window settings, which macOS keeps in the account's
  `~/Library/Preferences/com.quasar.photon.gpui.dev.plist` whatever `HOME` is. Nothing of Photon's is in
  there.
- `PHOTON_DEV_*` in the caller's shell: the run signs in to that server ("Dev sign-in").
- What macOS keeps for an app by its bundle id: a permission for the microphone given to one dev
  `Photon.app` holds for the others that are signed with the same certificate. The clipboard is the account's.
- The other direction: your own `--launch` in a dev `Photon.app` can go to a test's that is running.
- Paths that the caller names: `PHOTON_PREFERENCES_FILE`, `PHOTON_ART_CACHE_DIR`,
  `PHOTON_VIDEO_DUMP_DIR`, the socket of `--automation`.
- Programs that the app starts, such as GStreamer's plugin scanner: the time limit is the app's alone.

A dev `Photon.app` that is opened from the Finder without an answer says so in a window.
Release builds, the Flatpak among them, have none of this: they use the data of the person who opens
them. The iOS, tvOS and Android apps have a container of their own.

`photon --version`, alone on the command line, prints the version and ends, in every build and without
an answer to that question. An argument that the app does not know ends it with status 2 and one line
that names it (a flag without its value, anything else by its place), before it touches anything. What
macOS and Xcode add for AppKit is left alone: `-NS…`, `-Apple…` and `-com.apple.…` with a value, and
`-psn_…`. On macOS the line for a refused argument is in the system log too, for an app that `open`
started: `log show --last 5m --predicate 'process == "Photon"'` (an administrator's account).

The app prints `photon: window number N` on stderr, for `screencapture -l N`.

Target size: a worktree's `target/` can reach tens of GB. Two settings keep it down. Dependencies
get `debug = "line-tables-only"` in dev builds (`[profile.dev.package."*"]` in `Cargo.toml`; the
workspace members and `quasar-client-core` keep full debug info). The gate and mobile build scripts
(`scripts/check/check-photon-*.sh`, `apple-mobile/build.sh`) default `CARGO_INCREMENTAL=0`; set it to
`1` to override. Plain `cargo build` stays incremental. Remove a lane's worktree (and its
`target/`) as soon as its branch is merged.

### Photon.app

```sh
scripts/build/photon-macos-app.sh            # build/photon-macos-dev/Photon.app (from the repo root)
scripts/build/photon-macos-app.sh --run -- …  # build, then exec it with these arguments, on your own data
scripts/build/photon-macos-app.sh --install  # build, then copy it to ~/Applications, for your own data
scripts/build/photon-macos-app.sh --release  # build/photon-macos/Photon.app
```

A self-contained bundle: `scripts/build/stage-gstreamer-macos.sh` copies the curated GStreamer
plugins, their libraries and the plugin scanner in and rewrites every Homebrew path to `@rpath`;
`main` points GStreamer at them before it starts any thread (`prepare_media_runtime`). The script then
signs it and runs `Photon --probe-media-runtime`, which builds every decode branch (H.264, H.265,
AV1, Opus, the Metal tail) from the bundled runtime and fails the build if one does not.

The default is a dev bundle: cargo profile `dev-app` (optimised, `debug_assertions` on, so the
`.dev` Keychain services, `PHOTON_DEV_*` and `--forget-dev-keychain` are in it), bundle id
`com.quasar.photon.gpui.dev`, the patched applemedia plugin (#116; built on demand, needs meson
and ninja). `--release` is the plain release profile, `com.quasar.photon.gpui`, stock applemedia
unless `PHOTON_PATCHED_APPLEMEDIA=1`, and refuses dev features. Neither is notarized.

Signing: `PHOTON_SIGN_IDENTITY`, else an Apple Development / Developer ID identity, else the
self-signed "Quasar Dev" (`scripts/dev/dev-cert.sh`), else ad hoc. Only an Apple-issued identity
keeps Keychain items across rebuilds: the login keychain binds an item to its writer's partition,
which for a signature with no Apple team ID is the binary's cdhash. Measured 2026-11-24 with
"Quasar Dev": the designated requirement stays the same across rebuilds, and the rebuilt binary
still gets -25293 on the earlier build's item. The script prints which case a build is in. The
hardened runtime is applied (to `--release` only) when the identity is Apple-issued: library
validation refuses team-less libraries.

The bundle's `Info.plist` (`macos/Info.plist`) carries the usage strings macOS shows in its
prompts: `NSMicrophoneUsageDescription` (U12) and `NSLocalNetworkUsageDescription` ("Photon
connects to your Quasar server on this network."), which replaces the generic text of the Local
Network prompt the first time Photon reaches a server on the LAN. Photon browses for nothing, so
there is no `NSBonjourServices`.

### Linux

`cargo build --locked` in `shells/photon` builds the Linux app (`target/debug/photon`; GStreamer,
libudev, xkbcommon and Wayland development files from the distribution; the owner's Fedora 44
distrobox has them). Run it in a Wayland session (`WAYLAND_DISPLAY` set); the offline stack runs
as on the Mac (the Platform layer above).

The Flatpak (`packaging/flatpak/`, freedesktop 26.08 runtime with the rust-stable extension, no
GTK) is built and run by its script, which keeps its state, build, repo and bundle in
`~/.cache/photon-flatpak` (`PHOTON_FLATPAK_DIR`):

```sh
flatpak install --user flathub org.flatpak.Builder org.freedesktop.Platform//26.08 \
  org.freedesktop.Sdk//26.08 org.freedesktop.Sdk.Extension.rust-stable//26.08
packaging/flatpak/photon-flatpak.sh build     # flatpak-builder --user, cargo at 4 jobs
packaging/flatpak/photon-flatpak.sh install   # this user, from the local repo
packaging/flatpak/photon-flatpak.sh run       # preflight (vah264dec, webrtcbin, …), then the app
packaging/flatpak/photon-flatpak.sh bundle    # one photon.flatpak file
packaging/flatpak/photon-flatpak.sh runtime   # proof that only the bundled GStreamer is loaded
packaging/flatpak/photon-flatpak.sh size      # installed size, with and without the bundled media
```

It bundles its own GStreamer and libnice (`docs/licenses/gstreamer-linux.md`) and does not use the
runtime's. `photon-portable.yml` builds it on a hosted runner with the `flatpak` input.

The preflight lists the sandbox's VA decoders with their render nodes. The package has no NVIDIA
decoder: the Wayland video surface cannot use one (nvcodec cannot export dmabufs; core picks the VA
decoder on the compositor's GPU). A release Flatpak has no `PHOTON_DEV_*` hooks, no automation and no fake
engine. The manifest's `finish-args` say why each permission is there;
`docs/research/linux-packaging-spike.md` has what was verified.

### The gate: `scripts/check/check-photon-macos.sh`

Run before every photon PR. It stops at once when any package of the installed media runtime is not the
release lock's, and says how to install the locked one (`PHOTON_ALLOW_GSTREAMER_DRIFT=1` overrides, for
emergencies, and the last line then says so). Then fmt, clippy (default, `snapshots`, `automation`,
`automation,fake-engine` and the `fake-quasar` crate), the portable check (the stub platform with
the macOS backend off: `scripts/check/check-photon-portable.sh`), `cargo test` plain, with
`--features snapshots`, with `--features automation`, for `fake-quasar` and with
`--features automation,fake-engine` (the offline stack), every snapshot rendered (dark and light) and
checked for size and pairing, shellcheck, the dev
Photon.app with its media probe, and the offline e2e plans (`smoke-offline`, `failures-offline`;
`PHOTON_SOAK=1` adds `soak-offline-short`, the resource budgets, "Resources")
run by `photon-e2e` (`e2e/README.md`) against an `automation,fake-engine` Photon.app in a real
window, each bundle's path printed; with no GUI session that step says SKIPPED (`--no-e2e` skips
it). Needs the Metal toolchain (`xcodebuild -downloadComponent
MetalToolchain`) and Rust 1.100.0. CI's `photon-macos` job runs the same script (manual dispatch).

### Launching from outside (`--launch`, `photon://`)

`Photon --launch <app-id> [--server <saved-server-id>]`, `Photon --launch-file <path>` and
`photon://launch/<app-id>` start a game on the saved, signed-in server, as a tile's Play does
(`src/launch_link.rs`, `src/model/outside.rs`). With a Photon already running, the command line
hands the request to it and exits. macOS only so far. Rules, formats and what is deferred:
`docs/design/frontend-integration.md`.

### Dev sign-in (debug builds only)

The Rust twin of `shells/macos/.../DevTokenLogin.swift`. Active when `PHOTON_DEV_API` and
`PHOTON_DEV_TOKEN` are set. `PHOTON_DEV_TLS_SHA256` is required for a server the public roots do
not trust, and must be unset for one they do (a pin could not be enforced there, so a set value
aborts rather than being ignored):

```sh
PHOTON_DEV_API=https://<server>:<port> \
PHOTON_DEV_TOKEN=<bearer token> \
PHOTON_DEV_TLS_SHA256=<sha-256 of the server's leaf, from your own openssl s_client; self-signed servers only> \
PHOTON_DEV_APP_ID=<app uuid, optional: launched once the library loads> \
PHOTON_DATA="$(mktemp -d)" PHOTON_TIME_LIMIT_S=3600 \
./target/debug/photon          # after `cargo +1.100.0 build --locked`
```

The certificate is reviewed through the same core path as the add-server screen and pinned only
on an exact fingerprint match; anything else aborts with a `photon-dev-login:` line and leaves the
add-server screen. The token is restored with `RestoreSession` and never printed. A release build
contains none of this (`#[cfg(debug_assertions)]`).

### Input trace (debug builds only)

`PHOTON_INPUT_TRACE=1 PHOTON_DATA=mine ./target/debug/photon` prints every routed key, mouse and pad event, every
wire event handed to core and every capture change to stderr (`photon-input:` lines), only while
core's input gate is open (a session is playing). It is a keystroke log, so `input_trace.rs`
compiles it out unless `debug_assertions` is on: in a release build `enabled()` is a constant
`false` and the variable's name is not in the binary. Check it:

```sh
cargo +1.100.0 build --locked --release
strings target/release/photon | grep -c PHOTON_INPUT_TRACE   # 0
strings target/debug/photon   | grep -c PHOTON_INPUT_TRACE   # non-zero (after a debug build)
```

## Automation (pilot)

Feature `automation`, off by default. A build with it and without `debug_assertions` is a
`compile_error!`, and `photon-macos-app.sh --release` refuses features, so no release bundle
carries it. The dev bundle (profile `dev-app`, `debug_assertions` on) can:

```sh
D=$(mktemp -d)   # a private (0700) directory for the socket, and the app's data
export PHOTON_DATA="$D" PHOTON_TIME_LIMIT_S=3600
scripts/build/photon-macos-app.sh --features automation --run -- --automation "$D/pilot.sock"
# or, unbundled:
cd shells/photon && cargo +1.100.0 run --locked --features automation -- --automation "$D/pilot.sock"
```

The app starts as usual and also serves newline-delimited JSON on that Unix socket. Who can open
it can drive the app and read its state, so it is this user's only: its directory must already be
private, a real directory (not a symlink) owned by this user with no group or other permission
bits (0700, what `mktemp -d` makes), or the driver refuses to start and says why. No other user can
then reach the socket whatever mode it is created with; it is also set to `0600` after the bind.
The process umask is never touched (it is process-wide, so every file the app creates would race
with a swap). What is at the path already decides whether the driver starts (logged when it
does not): nothing, or a dead socket (a probe `connect` is refused), is fine, and the dead socket
is replaced; a live socket (something answers) is refused; a symlink or any other file is refused
and left alone. The socket file is removed at quit and when the driver is dropped, and only if the
path is still the socket this process bound (same device and inode). Without the feature,
`--automation` is logged and ignored.

Each connection's outgoing lines wait in a queue of at most 8192 (more than the event history,
so a replay fits); a client that falls that far behind is cut. A client that sends its requests
and then closes its sending side (`shutdown(SHUT_WR)`, `nc -N`) still gets every reply, including
a `wait_for` answered later; the connection closes after the last one.

```sh
printf '%s\n' '{"id":1,"cmd":"state"}' | nc -U "$D/pilot.sock"
```

```python
import json, os, socket
f = socket.socket(socket.AF_UNIX); f.connect(os.environ["D"] + "/pilot.sock"); f = f.makefile("rw")
f.write(json.dumps({"id": 1, "cmd": "act", "target": "add-server.submit", "kind": "click"}) + "\n"); f.flush(); print(f.readline())
```

### Protocol

Each request line is `{"id": <n>, "cmd": "<name>", ...args}` and gets exactly one response line,
`{"id": <n>, "ok": true, ...}` or `{"id": <n>, "ok": false, "error": "..."}`. A connection that
has subscribed also gets event lines, `{"event": "<name>", "t_ms": <n>, ...}`, interleaved.

| `cmd` | Arguments | Does |
|---|---|---|
| `state` | | `screen` (the `Screen` the model would draw, `{"kind", "props"}`; every password as `{"redacted": true, "length": n}`), `elements` (id, kind, label, `enabled`), `drawn` (the kind of the screen painted last). Userinfo typed into an address (`user:pass@`) is replaced by `<redacted>`, `phase`, `session_id`, `app_id`, `loader_steps_ms`, `timeline_ms`, `can_play`, `art` (what each library tile showed in the last presented frame, by app id: `image`, `skeleton` or `placeholder`; empty off the library), `stats`, `problem` (the player's problem, `null` without one: `kind` (core's `ProblemKind`), `retryable`, `launch_refusal`, `launch_failure` `{stage, failure_kind}`, `retry_after_secs`, names in snake case, and its `message`), `build` (`core_version`, `contract_version`, the dev `features` compiled in, `debug_assertions`), `focused` (the element of the frame's focus map with keyboard focus, `null` for none or outside the frame), `life` (U9: the session lifecycle's named `state`, one of `idle`, `continue_playing`, `launching`, `playing`, `rejoining`, `taken_over`, `host_lost`, `rejoin_expired`, `failed`, `ended`; the `focus` it names, its `session_id` and `app_id`, `rejoin_left_ms` while rejoining, and the end `summary`) |
| `act` | `target`, `kind`: `click`, `focus`, `type` + `text`, `toggle` + `value` | Acts on an element by id, through the same `AppModel` call its action makes (never a pixel click). `type` sets the field's text. Refused when the element is not on the current screen, is disabled (as the UI draws it: "Sign in" while a sign-in is out), or does not take that kind |
| `act` | `kind`: `play` + `app_id`, `end_session`, `hud` | Screen intents: launch from the library (as its Launch button), end the session (as End session), and the summon chord's call (`hud`: opens the HUD's bar at rest, closes it open, releases capture first; answers `hud` with the level now; refused without a session) |
| `act` | `kind`: `navigate` + `to`: `home`, `library`, `search`, `account`, `back`, `forward`, or `game` + `app_id` | Move inside the frame, through the model calls a nav item, ⌘[ and ⌘] make. Refused outside the frame, and when it would do nothing (already on that route, nothing back or forward). A click on a `nav.*` id does the same as its item |
| `act` | `kind`: `couch`, `on` (optional: true or false) | Couch mode: View > Couch Mode's call (⌃⌘C), on if off and off if on; with `on`, set to it (nothing when it already is). Answers `couch`, the state now |
| `act` | `kind`: `minimize`, `deminiaturize`, `system_event` | The window, not an element (OF2-M): `minimize` is Window > Minimize's call (⌘M); `deminiaturize` is a click on its Dock tile (the window back, the app in front); `system_event` posts one `NSEventTypeSystemDefined` event (a mouse click's aux-button report, no buttons) to the app's queue, so it goes through `-[NSApplication sendEvent:]` as AppKit's own do. Answers `t_ms` and `window` (`key`, `visible`) as AppKit last reported them; `window_key` and `window_visibility` say when it took effect. The `act` event names `window` as its target, and no `act_no_change` follows (nothing on the screen changes) |
| `act` | `kind`: `palette` + `command`: `toggle`, `up`, `down`, `run`, `close` | The ⌘K palette: what ⌘K, its arrows, Return and Escape do (`AppModel::palette_command`). Refused outside the frame, and anything but `toggle` while it is closed. Its field is `type` on `palette.search`, a row a click on `palette.item.<n>` |
| `input` | one of `key {keycode, pressed, repeat?, flags?}`, `modifier {keycode, flags}`, `mouse_delta {dx, dy}`, `mouse_position {x, y}`, `mouse_button {button, pressed}`, `scroll {dx, dy, precise?}`, `gamepad {id, buttons?: {south: 1, …}, left_x?, left_y?, right_x?, right_y?}`, `gamepad_removed {id}` | Through core's `InputRouter`, the path the `NSEvent` monitor and the pad poll feed (`game_input.rs`), with the macOS event's own values (`kVK_*` keycodes, `modifierFlags.rawValue`). Answers `disposition`, `capture` and `t_ms`. A synthetic pad is fed with every poll until removed; outside a session it is the UI's, read by its poll as a real pad is (Couch mode's e2e walks the app with it). A keyboard or mouse report the router passes to the UI does not reach GPUI: act on elements with `act`. A keyboard or mouse report is refused without a session view (no game input) |
| `wait_for` | `predicate`, `timeout_ms` (default 10000, at most 600000) | Answers when the predicate holds, or `"error": "timeout"` with `state`. Predicates: `{"screen": "library"}`, `{"phase": "playing"}` (`none` without a session), `{"element": "<id>"}` (on the screen drawn last), `{"frames_at_least": n}`, `{"event": "<name>"}` (recorded after the request), `{"problem": "<kind>"}` (the player has a problem of that `kind`, or any problem with `"any"`), `{"art_settled": true}` (the library presented last has rows, drew at least one tile, and no tile it drew is a skeleton; the grid draws only the rows near its viewport; `false` for the opposite), `{"frame_painted": true}` (a frame was painted after the request; a still screen paints nothing more, so a short timeout is the expected answer there) |
| `screenshot` | `path` | A PNG of the app's window as the window server composites it, video layer included (`CGWindowListCreateImage` on the window number, then ImageIO). Refused when the path is a symlink. Answers `width`, `height` |
| `events` | `subscribe` (default true), `replay` (default true) | Start or stop this connection's event stream. A new subscription first gets every event recorded so far (the last 4096), so `app_started` and `window_shown` are not missed |
| `bench` | `arm` (true: on, with a fresh meter; false: off), `press` (true: send one key, down and up, through game input, and time its echo), `keycode` (the macOS `kVK_*` code `press` sends, default 11, B) | Bench mode (core's `bench`): the engine reads the `quasar-benchapp` marker out of each decoded frame as it goes to the present pacer, and core's meter turns it into glass-to-glass (present + the clock offset − the marker's host time; `offset_unknown` without an offset) and input-to-photon (a `press` to the first frame whose marker shows the echo rising; `i2p_missed` after 2 s). Answers `armed` and, while armed, `report` (`frames`, `decoded`, `no_image`, `skipped_reads`, `located`, `g2g` and `i2p` as `{n, p50_ms, p95_ms, max_ms}`, `i2p_sent`, `i2p_missed`, `missing_indices`, `duplicated`, `reordered`, `offset_ms`, `offset_unknown`, `windows`, `last_window`) and `windows` (one per second, the web client's `bench.window` keys; core also posts each as a `bench.window` trace event). A `press` is refused while not armed, and when the key did not reach the game (capture the input first: `act click session.video`). With the fake engine (`fake-engine`) the frames carry a marker painted 38 to 44 ms before their present and a key lights the echo 45 ms after it arrives. "Present" is the decoded frame's hand-off to the pacer: it excludes the wait for the next refresh and scan-out |
| `privacy` | `mask_identity` (true or false) | While on, every screen draws the account, the e-mail being typed and every server address masked (`account hidden`, `server hidden`, `••••••`), in the screen's own data, so the pixels of a screenshot and `state` carry none of them; text that quotes one (a problem, a certificate's names) has it replaced. `photon-e2e --lab` turns it on before its first screenshot |
| `fake_link` | `link` (`excellent`, `good`, `fair`, `poor`) | `fake-engine` builds only (owner review 2026-11-26): the loss the fake engine reports from now on (0, 1, 5, 20 packets a second), which the HUD's connection glyph reads; answers `link`. `state`'s `audio_hold` says whether the host's sound is held (`held`, core's `stream_audio_held`; `engine`, the fake engine's own word, `null` without it) and `hud_art` what each Switch game cover drew (`image`, `skeleton`, `placeholder`) |
| `fake_audio` | `mic` (`not_determined`, `granted`, `denied`, `restricted`), `prompt_grants` (true or false), `remove` (an output's UID), `restore` (true: the fake's three outputs back) | `fake-engine` builds only (U12): changes the offline stack's fake audio (macOS's microphone permission, what its prompt answers, the outputs); answers `mic`, `prompt_grants`, `devices`. `state`'s `audio` reads it back: `mic_permission`, `mic` (the session's `MicState`), `devices`, `chosen`, `effective` (`system_default`, `device` or `gone`), and with the fake `fake` (`prompts`, `settings_opened`) |
| `frames` | `reset` (true: clear the log after answering) | The frame log, for a smoothness measure (`photon-e2e`'s `catalogue-perf`): `rendered_ms`, when each frame was rendered (the view's `render`, every frame), and `painted_ms`, when each paint was stamped (one per display refresh that put frames on the panel, "Events and timings"), and `turns_ms`, when the pilot took each turn on the main thread (at least every 16 ms while it is free: a longer gap is the main thread busy), and `pad_moved_ms`, when each frame that first drew a controller's focus move was rendered, the last 8192 of each, in ms since `main`; `t_ms`; and `dropped`, the oldest entries left out so the line stays under 512 KiB (well inside the socket's 1 MiB; a full log fits without dropping any). Frames are drawn on demand, so a gap is the app idle or busy: read it over a span the runner keeps the screen moving |
| `activate` | | Brings the app to the front and makes its window key (`NSApp activate` and the window's own), as a click on it would; answers `window` (`key`, `visible`) as AppKit last reported them, and the `window_key` event says when it took effect. For a runner whose window another app covered (`photon-e2e` retries a scenario after it) |
| `key` | `keystroke` (a GPUI keystroke: `cmd-enter`, `p`, `down`) | A key pressed and let go in the window, dispatched to the focused element as AppKit hands GPUI one: the key bindings and the controls' own key handlers get it (unlike `input`, which is the game's). Answers as an act |
| `click` | `target` (an element id) | A real click: the pointer moved to the centre of where the frame drawn last laid the element out, pressed and let go, as `MouseMove`, `MouseDown` and `MouseUp` events through GPUI's hit test (unlike `act` `click`, which calls the model). Only controls drawn inside the focus ring are placed (`theme::placed`, automation builds only). Owner review 2026-11-26: a layer over the element (the account menu's dismiss layer) is met here as a person meets it. Answers as an act; refused when the element was not drawn |
| `menu` | `item` (a menu bar item's name: `Account`, `Settings…`) | The menu bar item chosen as AppKit's menu does: its action dispatched to the window along the focused element's path (the root's when nothing drawn has focus). Refused when no enabled item has that name. Answers as an act |
| `frame_trace` | `frames` (default 240, at most 3600), `scroll` (points a frame, default 0), `hover` (default false) | Frame pacing over a scripted sequence (owner review 2026-11-25): for `frames` frames, each asked for at once, the page on screen scrolls `scroll` points a frame (turning at either end) and, with `hover`, a real mouse move crosses the page a step a frame. Answers `started`; when it ends the `frame_trace` event and `state`'s `frame_trace` carry the report: `refresh_hz` (the display's), `period_ms`, `frames`, `interval_ms` and `cost_ms` (render start to the draw's end; it includes a wait for the drawable, so it reads near the period when presentation waits) as `{p50, p95, max}`, `over_2x` (intervals over 2 × the period: §6's bar is none), `dropped` (refreshes with no new frame), `slow` (the first 20 intervals over 1.5 × the period, with the cost of the frame that started each), `paint_now_draws` (frames drawn at once inside it) |
| `scroll_trace` | `device` (`trackpad`, default, or `wheel`); trackpad: `distance` (points, 600), `gesture_ms` (200), `momentum` (true), `event_hz` (120); wheel: `notches` (20, at most 200), `lines` (3), `notch_ms` (60); `down` (true) | A real scroll (owner review 2026-11-26): the events a trackpad (pixel deltas, gesture phase, then momentum decaying 0.998 a ms) or a mouse wheel (line deltas) sends, made as `CGEvent`s on their own clock by a thread of their own and handed on the main thread to the view under the middle of the page's scroll container as `NSEvent`s (an event posted to the process or its queue arrives with no window and reaches no view), so GPUI's wheel listener scrolls the page as it does for a device. Answers `started`; once every event is in and the page has been still 400 ms, the `scroll_trace` event and `state`'s `scroll_trace` carry the report: `events` (`n`, `precise`, `gesture`, `momentum`, `interval_ms`, `delivery_ms`, `planned_dy`, `seen_dy`, `momentum_dy`), `frames` over the motion (`interval_ms`, `cost_ms`, `over_1_5x`, `over_2x` (intervals over 2 refreshes, idle waits left out: a gap after a frame that asked for no next one (the page landed), with no event that moved anything arriving more than a refresh before its end), `idle_over_2x` (those waits; `trackpad_scroll_smooth` allows at most 1 a scroll), `refreshes`, `still_refreshes` (refreshes in which the page did not move), `coverage`, `judder` (each refresh's step against a five-refresh average, as a share of the mean step; 0 is even), `travelled_pt`, `coasted_pt` (after the fingers lifted), `distinct_steps`, `max_step_pt`), `gaps` (the first intervals over 2 refreshes, with the events inside each and whether it was idle), `event_to_drawn_ms` (each moving event to the end of the draw of the first frame after it; an event pushing the page up past its top, where it draws nothing, is left out), `page` (its screen and scroll container) |
| `quit` | | Quits the app as Cmd-Q does (the session is ended first, the socket file removed). The answer is queued before the app goes, but a client should wait for the process to exit rather than for it |
| `resources` | `threads` (default false) | What the process costs now (`platform::resources`, "Resources"): `footprint_bytes` (`phys_footprint`), `lifetime_max_footprint_bytes` (the high-water mark; one reading can show the footprint briefly above it), `resident_bytes` (both footprints and the resident size are now-values), then cumulative counters `cpu_user_ns`, `cpu_system_ns`, `wakeups_idle`, `wakeups_interrupt`, `timer_wakeups` (`[bin_1, bin_2]`), `gpu_ns` (`task_gpu_utilisation`; reads 0 on Apple silicon), `energy_nj`; with `threads`, `thread_count` and `threads` (`id`, `name`, `cpu_ns`, `main`); `cost_us`, what the reading took. Draws nothing |
| `quiet` | `on` (true or false) | The pump's quiet mode: while on, the pilot follows the model every 10 s instead of every 16 ms (a request still wakes it at once) and the paint stamp's display link pauses, so an idle measure sees the app's own wakeups. Draws nothing. `photon-e2e`'s `idle` turns it on for its hold |

Screen kinds: `servers`, `add-server`, `sign-in`, `session`, and inside the frame its route:
`home`, `library`, `search`, `account`, `game`. A frame's `props` are its page's (the library's
rows stay at `props.items`) with the frame's own beside them: `route`, `can_go_back`,
`can_go_forward`, `account`, `server`, `problem`, `not_remembered`. `state` also carries `route`
(`{name, app_id, can_go_back, can_go_forward}`, `null` outside the frame) and `window`
(`{key, visible}`, each `null` until AppKit reported it; U11 adds `fullscreen`, `frame` `{x, y, width, height}` from the display's top-left, `scale`, `refresh_hz`, `saved` (what the preferences keep) and `launch_fullscreen`) and `menus` (the menu bar as set for this screen: `[{menu, items: [{name, enabled, checked}]}]`), `couch` (Couch mode on), `form` (the form the screens are laid out in: `mac`, or `tv` in Couch mode) and `keyboard` (Couch mode's on-screen keyboard while it is open: `field`, `label`, `length`, `secure` and the `rows` of keys, `{label, wide, on, cursor}`; the text itself never, a password's or not: the field's own value is in the screen's props, a password as its length). Phases are core's
`PlaybackPhase` in snake case (`waiting_for_first_frame`). Names in predicates ignore case, `-`
and `_`.

### Element ids

`photon::elements` (`src/elements.rs`) is the one list; `screens.rs` draws each element with that
id as its GPUI id, and `elements(&Screen)` lists what a screen has (a modal dialog lists only its
own buttons). `tests/element_ids.rs` (`--features snapshots`) draws every fixture screen
offscreen and checks that the toolkit nodes drawn (buttons, fields, checkboxes, by element id,
with their disabled state) are exactly what `elements()` lists; `session.video` is a plain div and
is left out. Fixed ids: `add-server.address`, `add-server.submit`, `add-server.details` (under a
refusal: the raw socket or TLS error), `add-server.saved-servers`,
`certificate.trust`, `certificate.back`, `lan.accept`, `lan.back`, `sign-in.email`,
`sign-in.password`, `sign-in.remember`, `sign-in.submit`, `sign-in.change-server`, `servers.add`,
`remove.confirm`, `remove.cancel`, `couch.leave`, `couch.stay`, `nav.back` (listed only while there is a route to go back to), `nav.home`, `nav.library`,
`frame.account-settings` (the account menu's first item; there is no `nav.account`), `frame.search` (the strip's search field, the one Search entry: opens the
palette; there is no `nav.search`), `frame.account`
(the strip's avatar: opens and closes the account menu), `frame.change-server` and
`frame.sign-out` (in the account menu, listed only while it is open), `home.open-library`, `home.hero.launch`
(Play, or Continue playing a live session (U9), the featured app), `home.hero.open` (its Details), `home.retry`, `game.launch`
(the page's Play; the page has no Back of its own: the strip's `nav.back`), `game.favourite`, `game.settings.change` (opens the launch
options), `game.settings.retry` (in Change's place when the menu or the preferences did not
load), `game.settings.recommended` (Use recommended, while the game's own settings hold the
selection), the launch options panel's `game.options.close`, `game.options.cancel`,
`game.options.default` (Set as default), `game.options.launch` (Play now), `game.retry` (over a
library that failed), `game.missing` (Back to library),
`session.end` (End session, on the HUD), `session.video` (click: capture input), the HUD's
`hud.capture`, `hud.mic`, `hud.mic.settings` (U12: Controller & input's Open System Settings, while macOS has the microphone denied), `hud.sound.here` (Controller & input's Play the sound here, on Android while another app has the sound), `hud.fullscreen`, `hud.menu` (the pill's chevron), `hud.close` (the
bar's), `hud.stats.simple`, `hud.stats.detailed`, `hud.stats.details`, `hud.input.capture`, `hud.input.swap-ab`, the loader's `loader.cancel`,
`loader.keep-waiting`, `loader.details`, `loader.failure.back`, `loader.failure.retry`,
`loader.failure.copy` and `loader.failure.details`, a taken-over card's `loader.failure.take-back`
(U9), the Account page's (U10, Account, below), the end summary's `summary.dismiss`, a refused launch's `toast.action`,
`toast.details` and `toast.dismiss`, `alert.not-remembered.dismiss`,
`library.search` (type: the Search page's "Search your library" field; the Library has none), `library.empty.action`, `library.genre.all`, `palette.search` (type). Per
row: `servers.<server-id>.open`, `servers.<server-id>.remove`, `library.app.<app-id>.open` (the
tile), `library.app.<app-id>.favourite` (its heart), the HUD's `hud.tab.<games|input|stats|display>`,
`hud.games.<app-id>`, `hud.display.<stream|render>.<w>x<h>`, `hud.display.scale.<percent>`,
`hud.prefs.preset.<full|minimal|metrics>`, `hud.prefs.dock.<top|bottom|left|right>`,
`hud.prefs.autohide.<on-capture|always|never>`, `hud.output.<slug>` (U12: a sound output, `default` for System default; the UID lower-cased, other characters `-`), `library.app.<app-id>.launch` (its Play),
`home.<highlights|recent|favourites>.<app-id>.open` (a Home rail's tile; one id per rail, as an
app can sit on several) and its Play `home.<highlights|recent|favourites>.<app-id>.launch`,
`game.related.<app-id>.open` (a game page's More like this tile) and its Play
`game.related.<app-id>.launch` (a tile's Play is listed when the build can play), the
launch options' rows `game.options.codec.<auto|h264|hevc|av1|pyrowave>`, `game.options.fps.<n>`
and `game.options.res.<height>` (listed disabled when they cannot be picked).
Per choice: `library.kind.<all|favourites|games|desktops|launchers>`,
`library.sort.<az|recent|most|added>`, `library.genre.<slug>` (the genre lower-cased, other
characters `-`), `library.index.<A…Z>` and `library.index.num` (`#`; disabled without a
section), `palette.item.<n>` (the n-th result row).

The library's grid is windowed (only the rows near the viewport are drawn), while `elements()`
lists every tile, since an act reaches a tile through the model whether it is drawn or not;
`tests/element_ids.rs` therefore checks that every tile drawn is listed and whole, and that the
first is drawn. The palette is drawn over the frame, which stays drawn behind its scrim (occluded,
and Tab stays in the palette); `elements()` lists only the palette's ids while it is open. The
launch options panel is modal the same way: only its `game.options.*` ids.

Accessibility identifiers (`AXIdentifier`): set only where this shell builds the element itself.
gpui at this rev exposes an AccessKit tree on macOS, and a stateful div can carry an identifier
(`.accessibility_id(id)`, AccessKit's `author_id`). `session.video`,
`session.place` (where the focus rests in it, in a desktop window) and
`alert.not-remembered.dismiss` are such divs and carry their id (with a role and a label), and so
do the frame's bar items (`nav.*`, `frame.*`): built by the shell, each is a button with its
label, the lit nav item `selected`, the back button absent when there is nothing to go back
to, inside a `navigation` group labelled "Primary navigation". The kit's `Button`, `Input` and
`Checkbox` give their own nodes a role and a label but have no way to set an identifier, so every
other element has none; a wrapper div would put the id on a different node, so none is faked.
Needs a kit change upstream (an `accessibility_id` pass-through). The frame adds no motion.

### Events and timings

Every `t_ms` is milliseconds since the `Instant` `main` takes (after
`prepare_media_runtime`), and never goes backwards in the order events are sent. An event whose own
time is earlier than one already sent (an `act` is stamped when the socket thread read it, an
`art_paint` when the hook was called) goes out with the stream's time as `t_ms` and its own as
`source_t_ms`.

**What "painted" means.** `window_shown`, `screen`, `library_visible` and
`screen_changed_after_act` are stamped after paint, not in `render`: `render` hands the frame's
screen to the driver, a callback deferred until the draw is over notes when the frame was handed to
Metal (`Window::present`), and the stamp is the first display refresh after that, from a
`CADisplayLink` of the driver's own pinned to the screen's rate (`PaintStamp`, `src/app.rs`). It
does not wait for the compositor to put the frame on the panel: this gpui rev has no
presented-time hook. So a stamp is at most one refresh late against the present call, and up to a
compositor frame early against the light. (Not gpui's next-frame callback: gpui restarts its
display link around a frame drawn at once, below, and its next tick can then come a refresh or two
after the frame was shown.)

A frame that answers a key or a click the UI handles, an act, or a model job's result or a
runtime's publish that changed the screen is drawn at once, not at the next display refresh: the view asks GPUI's layer to display
(`PaintNow`, `src/app.rs`, GPUI's live-resize path) once the event or update is handled, and commits
the Core Animation transaction it presents in. A runtime's publish also wakes the view at once
(`photon::wake`) rather than at its 100 ms refresh, and a request on the automation socket wakes
the pump at once rather than at its 16 ms turn. Pointer moves and scrolling stay on the display
link.

| Event | When | Fields |
|---|---|---|
| `app_started` | `main` (always 0) | |
| `window_shown` | the first frame painted | |
| `screen` | a frame whose screen kind differs from the last frame's | `kind` |
| `home_visible` | the first painted Home with every section answered (no skeleton left): cold start to Home, the landing page | `hero` (`featured`, `welcome`), `rails` (`kind`, `tiles`) |
| `library_visible` | the first painted frame of a library with rows (cold start to library) | `apps` |
| `act` | an act arrived (stamped when the socket thread read it) | `target`, `kind` |
| `screen_changed_after_act` | the first painted frame whose `Screen` differs from the one last rendered when the act arrived; `latency_ms` runs from the socket thread reading the act to the paint stamp | `target`, `latency_ms`, `kind`; `stage_art` (`image`, `skeleton`, `placeholder`) when that frame is the loader and its game has art: what its stage showed |
| `act_no_change` | an act whose screen did not change within 2 s | `target`, `waited_ms` |
| `phase` | a change of the session's `PlaybackPhase`, `none` when it goes | `phase`, `session_id`, `app_id` |
| `loader.signaling_open` | the first painted frame whose loader rail shows step 1 done (core's `LaunchProgress::signaling_open`: the engine's `SignalingOpened`, counted once the server says `running`) | `session_id`, `index` |
| `loader.pc_connected` | the same for step 2 (the video peer connection connected, `PeerConnected { Video }`) | `session_id`, `index` |
| `loader.first_frame` | the same for step 3 (the engine's first decoded frame, `FirstFrame`) | `session_id`, `index` |
| `loader.input_open` | the same for step 4 (the input data channel open, `InputChannelReady`) | `session_id`, `index` |
| `signal.signaling_open`, `signal.pc_connected`, `signal.first_frame`, `signal.input_open` | the player's published state first says that loader step is done (as the rail counts it, so step 1 also waits for `running`), stamped when the worker sent the publish that first showed it done (`Published::steps_at`): the signal its `loader.*` paint answers. May be sent after that paint (the driver reads the snapshot on its next turn), with its own time as `source_t_ms`. `timings.json` gives each launch's `signal_to_paint_ms` per step | `session_id`, `index` |
| `audio_hold` | a publish of the worker changed the hold of the host's sound, or whether an engine is attached to play it; one event for each such publish since the launch began, with its own time, also when several came between two polls | `held` (core's `stream_audio_held`), `attached`, `engine` (what the fake engine does now, on the latest change; `null` with the real one), `session_id` |
| `loader.revealed` | the first painted session frame after the loader handed off to the stream (every step done and the app presented, or 180 s) | `session_id` |
| `loader.stall` | a painted stall (the step's budget ran out) | `kind` (`phase`, `transport`, `signaling`), `title`, `step`, `elapsed_ms` |
| `loader.waiting` | a painted capacity wait (a refusal core retries) | `title`, `seconds`, `attempt` |
| `loader.failure` | a painted failure card | `title`, `log_tail` |
| `art_paint` | `AppModel::art_painted` was called | `app_id`, `cache` (`hit`/`miss`) |
| `window_key` | the window became key or stopped being key (and once at start) | `key` |
| `window_fullscreen` | the window went into or out of full screen (U11; once per change, when the view saw the resize: the first frame at the new size is drawn then, and AppKit then hides the window for its Space move, ~0.5 s, which `window_visibility` reports) | `fullscreen`, `frame` (`[x, y, width, height]`, points from the display's top-left) |
| `window_visibility` | AppKit reported the window visible or hidden (covered by another app's window, minimized, another Space, display asleep). GPUI draws nothing while it is hidden, so no `screen` event can come then; `photon-e2e` notes a wait that timed out while it was | `visible` |
| `hud` | the first painted frame whose HUD differs in what is drawn (U8) | `level` (`hidden`, `pill`, `bar`, `shelf`), `tab`, and `summon_ms` (from the last `hud` act read to this paint) on the frame that shows the summon |
| `lifecycle` | the lifecycle's named state, its focus or its session changed (U9; not every second of a rejoin's countdown: that is in `state`'s `life`) | `state`, `focus`, `session_id`, `app_id` |
| `problem` | the player's problem appeared, or its classification changed; `kind: "none"` when it went | the classification as in `state`'s `problem`, and `message` |

The phase is read from the runtime's published snapshot on every pump turn (16 ms), so the
timings have that resolution. The `loader.*` steps are stamped when the frame that first shows
them done is painted (the view follows each publish as it happens, `photon::wake`), so each is
when the person could see it; steps that become done together are stamped together. The
`signal.*` event before each is the publish it answers.
`loader_steps_ms` in `state` holds `launch` and the steps above for the session being followed;
`loader` holds what the loader shows (`step`, `rail`, `headline`, `title`, `status`,
`status_figure`, `elapsed`, `details_open`, `line`, `shader_percent`, `stall`, `waiting`,
`elapsed_ms`; or the card's `failure`, `log_tail`, `retryable`).
`launch` is when the launch act (`play`, or a Launch click) was read from the socket; for a session
the driver did not launch, when it was first seen.

Gaps, stated rather than faked:

- **Frames.** `PlayerState` has no running count of presented frames. `stats.frames_in_window`
  and `frames_at_least` use the present-interval sample count in core's stream-health window
  (`stream_health.present_interval_ms.samples`, the last 10 s), so they answer "is video flowing
  at this rate", not a total since the first frame. `stats` also carries the stream's codec,
  size, fps and bitrate, the measured `present_fps`, `frames_dropped_total`, `round_trip_ms` and
  the whole `stream_health` window.
- **Artwork.** `art_paint` is once per tile per visit to the library: the first presented frame
  that draws its image after the library came on screen. `hit` means no request was needed (in
  memory when the visit began, or read from the disk cache), `miss` that it was fetched. A
  placeholder is not a paint. `state`'s `art` says what each tile of the last presented library
  frame showed: `image`, `skeleton` or `placeholder`.

### How it is wired

The socket is served on its own threads (`automation/server.rs`: accept, and per connection a
reader and a writer, so a client that stops reading never blocks the app). Requests reach the main
thread over a channel: the socket's threads raise a wake-up after each message, and the view's
pump task, awaiting it on the main thread (or 16 ms, whichever comes first), hands the batch to
the `Driver` (`automation/driver.rs`) inside a view update, where the model
lives and drains its events. Each request is applied there and answered only after that. The
driver is GPUI-free: the view supplies focus and the window capture (`PilotHost`), and the
headless test (`automation/tests.rs`) drives it over `model::fixture` with no window. A kill
leaves the socket file; the next start finds it dead and replaces it. Artwork paints are kept for
the driver only once one is running (`AppModel::watch_art_paints`); without it the hook does
nothing.

## Resources

PF-1: what the app costs in memory, CPU, wakeups and energy, measured by `photon-e2e` and gated.

**How it is read.** The runner reads the app's process from outside once a second
(`e2e/src/resources.rs`: `proc_pid_rusage` v6 and `proc_pidinfo`): `phys_footprint` (the
`TASK_VM_INFO` ledger Activity Monitor and jetsam count), resident size, CPU time, package-idle and
interrupt wakeups, the thread count and the kernel's energy estimate (`ri_energy_nj`). Each sample
carries the phase the worker set (the scenario's id, or `<id>:settle`, `:play`, `:end`), and every
bundle gets `resources.json` (every sample, a reading at each scenario's start and end, each
phase's summary) and a `resource_summary` in each scenario's `result.json`. The pilot's
`resources` adds what only the app can read (`platform::resources`, `automation` builds only): each
thread's CPU and name with the main thread marked, the timer wakeups, and `cost_us`. The resource
scenarios (`idle`, `launch-cycles`, `stream-hold`, `resource-budget`; `e2e/README.md`) call it at
their edges for the thread split.

**What sampling costs.** Outside: about 27 µs a reading (p50; p95 38 µs, max 59 µs) on the
runner's own thread, with no request to the app, so no work or wakeup in it. In-app `resources`
with threads: 85 to 140 µs on the main thread, at scenario edges only (18 in a short soak), and it
draws nothing. While an `idle` phase holds, the pilot is `quiet`: its 16 ms pump turn and its paint
stamp's display link (automation builds only, about 120 wakeups a second between them) stop, so
the phase measures what a release build does.

**Not read.** GPU time: `TASK_POWER_INFO_V2`'s `task_gpu_utilisation` reads 0 on Apple silicon, so
`gpu_ns` is reported but carries nothing; `powermetrics` needs `sudo`, which the runner does not
have. Energy is the kernel's per-task estimate (`energy_mw`), not a power meter.

### Running the soak

```sh
cd shells/photon && cargo +1.100.0 build --locked -p photon-e2e
./target/debug/photon-e2e run soak-offline-short     # about 6 min
./target/debug/photon-e2e run soak-offline           # about 40 min; by hand
PHOTON_SOAK=1 scripts/check/check-photon-macos.sh    # the gate, with the short soak in step 7
```

The short soak is opt-in in the gate (`PHOTON_SOAK=1`), not part of every run: it adds about 6 min,
and its minimised and background phases read what macOS does with a window out of sight (occlusion,
App Nap), which the Mac's state moves (another window over it, the display it is on, a person at
the keyboard). Run it before a change that touches drawing, the refresh, the runtime cadence or the
vendored GPUI backend, on a quiet Mac (idle for a few minutes).

Both start fake-quasar and the `automation,fake-engine` app as any offline plan does (`--app` skips
the build). `soak-offline` is: sign-in; 5 min idle on Home; a 500-title browse (`catalogue-perf`
without the scrolls: the grid walk, the palette's searches, the art); 20 launch, 20 s hold, end
cycles; a 12 min stream hold with the HUD opened and closed every 2 min and a 3 s `sample`;
3 min minimised; 3 min with Finder in front; 2 min idle on Home again; `resource-budget` (with a
`leaks` scan). The short one has the same shape without the browse: 60 s on Home, 10 cycles of
4 s, a 45 s hold, 40 s minimised, 30 s behind Finder, 30 s on Home. The app is quiet when nothing
moves only if no other agent's run shares the display: check `pgrep -fl photon-e2e` first.

### Budgets

Gated by `soak-offline-short` (and the long soak's last step), in `resource-budget`'s parameters.
Each idle figure is the phase's p95 over its one-second samples, nothing left out, so a periodic
spike (one sample in ten) moves it while one stray sample (a pointer crossing the window) does not;
the max is reported beside it. Every idle phase of the run must be inside the budget. The
footprint's growth is judged end to end across the launch cycles past the warm-up (the median of
the last three cycles less the first three), against a cap with room for the allocator's noise,
rather than a slope a cycle over a handful of cycles.

| Budget | Gate | Short soak, p95 (max) | Long soak, mean (before p95 gating) |
|---|---|---|---|
| Footprint growth across launch cycles (end to end past 2 warm-up cycles) | < 12 MB short (8 cycles), < 24 MB long (18) | −2.5 to 0.27 MB | 0.03 MB a cycle (20 cycles) |
| Idle Home, CPU | < 1 % of a core | 0.32 to 0.48 (1.9) | 0.42 |
| Idle Home, wakeups | < 45 a second | 28 to 29 (84) | 23 |
| Minimised, CPU | < 0.5 % | 0.10 to 0.11 (0.13) | 0.28 |
| Minimised, wakeups | < 12 a second | 6 to 8 (8) | 5.0 |
| Another app in front, CPU | < 1 % | 0.19 to 0.21 (0.22) | 0.39 |
| Another app in front, wakeups | < 45 a second | 24 (26) | 21 |

The short-soak figures are its last two runs on this Mac (window on a 165 Hz display, the Mac idle). Idle Home
draws about once a minute (a periodic publish, or a relative time turning), a one-second sample of
about 80 wakeups: one in sixty samples, so p95 sits at the steady 21 to 28 when the phase is a
minute long (the short soak's Home phases are 60 s for that reason; at 30 s one such sample is the
p95). The minimised ceiling stays clear of what a
minimised app still does by design: core's heartbeat (every 2 s, every 500 ms while it holds an
ended session), the view's 1 s hidden refresh, and the wake each publish gives the model (5 to 8 a
second measured). The pre-PF-1 figures (74 a second on Home and behind Finder, 11.6 minimised) all
fail these ceilings.

Reported, not gated: footprint levels (they swing by about 90 MB with whether the window still
holds its Metal drawables: about 55 MB at rest, 145 MB on Home while drawing, 210 to 380 MB on a
library of 500 covers while drawing), the stream hold (the fake engine decodes nothing), the
thread counts, energy, and `leaks` (0 leaks in every soak run).

### What PF-1 fixed

Each before and after is `soak-offline-short` on this Mac, the pilot quiet:

1. **GPUI's display link ran at rest** (`third_party/gpui_macos`, `PHOTON.md` delta 3). The
   window's `CVDisplayLink` woke the app every refresh while the window was visible. It now parks
   after 30 steps that drew nothing, and GPUI's frame waker restarts it. Idle Home before any
   session: 73 to 28 wakeups a second, 0.72 to 0.62 % CPU.
2. **Every core heartbeat redrew the window** (`AppModel::tick`). Core publishes every 2 s, every
   500 ms while it holds a session (also after the stream ended), and each publish redrew, which
   kept the link running. A publish now redraws only when the state changed or while the session
   screen is up. What moves with time alone off the session screen redraws through its own
   follower (the loader and its stall, the toasts, the rejoin countdown, the audio toast) or, for
   the minute-precision relative times ("Last played 5 minutes ago", Home's "Session live · 3
   minutes", Account's "Last seen"), when that label's own minute turns (`AppModel::clock_turned`).
   A window back in sight ticks and redraws at once. Idle Home after sessions: 74 to 15 wakeups a
   second, 0.65 to 0.18 % CPU; Finder in front: 74 to 12, 0.79 to 0.13 %.
3. **The view's 100 ms refresh ran while minimised** (`view::refresh`). It now ticks once a second
   while the window is out of sight. Minimised: 11.6 to 3.0 wakeups a second, 0.13 to 0.08 % CPU,
   1.9 to 0.2 mW.

### Found, not fixed

- **Core's heartbeat after a session.** Core keeps the ended session in its state (for the
  summary) and with it the 500 ms session heartbeat (`PlayerState::heartbeat_interval`), so after
  the first stream the app beats four times as often as before it, until the next launch or a
  sign-out. Each beat clones the whole `PlayerState`, library included, and compares it with the
  last (`Player::finish_dispatch`, the runtime's `publish`): with 500 titles that is about 0.2 % of
  a core on `photon-player` at rest, and it grows with the library. It is why the long soak's idle
  phases cost more than the short soak's. Two fixes, both core's: the idle cadence once a terminal
  session's release has settled, and a library shared by `Arc` rather than cloned a beat. Left for
  core, since the cadence is the shared runtime's rule.
- **The 100 ms model refresh** (`view::refresh`) is most of what wakes the app at rest on Home
  (10 a second). It drives the loader's and the HUD's time-based steps, so it stays while the
  window is visible.

### The lab run

The offline soak runs the fake engine. A lab confirmation (`--lab`, real video, the same
scenarios) should measure: the stream hold's CPU split (GStreamer's threads, VideoToolbox, the
audio IO thread, the main thread's present tick; `stream-hold` with `sample_s`), its footprint
and wakeups at 1080p and 4K, H.264 and HEVC (the decoder's IOSurface pool), the GPU cost of the
glass over moving video (Instruments' Metal System Trace: `gpu_ns` reads 0 here), energy with
`powermetrics` (`sudo`), the footprint across 20 real launch cycles (pipelines and video
surfaces freed when a session ends), and `leaks` after them.

## Offline (fake) stack

Two dev-only pieces let the whole app run on one Mac with no Quasar and no network:

- **`fake-quasar`** (`fake-quasar/`, its README): a fake control plane on
  `https://127.0.0.1:<port>`, with recorded responses for every route core calls, artwork, and
  scripted launch scenarios (`POST /__fake/scenario`: capacity refusals, home in use, client too
  old, an app that quits early, a lost host, a stalled start, …) and a request log
  (`GET /__fake/requests`).
- **Feature `fake-engine`**: each player is built with core's fake media engine
  (`core/src/media_fake.rs`) instead of GStreamer (`runtime::media_candidate`; the release path is
  untouched). It reports the loader's steps (`PHOTON_FAKE_ENGINE_STEP_MS` apart, default 150) and
  then steady synthetic frame metrics at 60 fps, so the loader, stream health, `phase: playing` and
  the pilot's `frames_at_least` all work. Debug builds only: a release build with it is a
  `compile_error!`, and `photon-macos-app.sh --release` refuses features.

Run it (from the repository root; the fake prints one JSON line, which becomes the dev sign-in):

```sh
(cd shells/photon && cargo +1.100.0 build --locked -p fake-quasar)
shells/photon/target/debug/fake-quasar > "$TMPDIR/fake-quasar.json" &
until [ -s "$TMPDIR/fake-quasar.json" ]; do sleep 0.2; done
eval "$(python3 -I -c 'import json, sys; print("export PHOTON_DEV_API=%(api)s PHOTON_DEV_TOKEN=%(token)s PHOTON_DEV_TLS_SHA256=%(tls_sha256)s" % json.load(open(sys.argv[1])))' "$TMPDIR/fake-quasar.json")"
D=$(mktemp -d)
export PHOTON_DATA="$D" PHOTON_TIME_LIMIT_S=3600
scripts/build/photon-macos-app.sh --features automation,fake-engine --run -- --automation "$D/pilot.sock"
```

For a large library, `scripts/dev/fake-catalogue.sh --apps 2000` serves a generated catalogue of
up to 5000 titles with full-size art and network knobs (slow, throttled or failing art), on a fixed
port with a fingerprint that survives restarts; `--real` serves real titles and art from a local
dev cache instead (`scripts/dev/fetch-sgdb-art.sh`, never committed). See
`fake-quasar/README.md`, "Catalogue mode".

The app opens on Home with nothing typed. Without the `PHOTON_DEV_*` variables, add the
server by its address, trust the certificate, and sign in as `player@fake-quasar.example` /
`fake-password`. Pick a scenario before launching, for example
`curl -sk -H 'X-Fake: 1' -X POST "$PHOTON_DEV_API/__fake/scenario" -d '{"launch":"capacity_exhausted_then_ok"}'`.

Audio is fake too (U12, `model::audio::FakeAudio`): three outputs (Fake Speakers, the default; Fake
Headphones; Fake Display Audio) and a microphone permission that starts as `PHOTON_FAKE_MIC` says
(`granted` unless set), with a prompt that answers yes; the pilot's `fake_audio` changes either.
fake-quasar grants a microphone to a launch that asks for one (`stream.mic`), and the fake engine
acknowledges every `SetMicrophone` and `SetAudioOutput`. No real TCC prompt is ever shown.

What it does not do: the fake engine draws nothing (a test pattern presented through core's
Metal path would need Metal code of its own in core; not done). The shell puts a static test card
of coloured squares in the video layer instead (`fake-engine` builds only, `video_host::test_card`),
so glass over the picture has something to blur. Input goes nowhere (the fake answers each input message with a synthetic 4 ms round trip).
The fake serves its artwork unscaled (every image is smaller than the smallest `w`).

`tests/offline_stack.rs` (`--features automation,fake-engine`) runs it headless: `fake-quasar`
in-process, the app model with core's real runtime (its HTTPS transport pinned to the fake's leaf
after core's own certificate review) and the fake engine, driven by the automation driver: add
the server, trust it, sign in with the form, both library pages, launch, `playing`, frames, end
session; the same with `capacity_exhausted_then_ok` (the refusal retried after `Retry-After: 2`);
and the `PHOTON_DEV_*` sign-in from the fake's own announcement.

`photon-e2e` (`e2e/README.md`) runs whole plans against this stack with the real app and window,
and writes a run bundle (quasar's format 1) with screenshots, the event stream and the council's
timings.

## The loader

The web client's launch screen (`SessionLoader.tsx`, `loaderPhases.ts`, `launchStall.ts`,
`gettingReady.ts`, `launchProgress.ts`, `capacityRetry.ts`, `sessionFailure.ts`, `libraryGrid.ts`'s
`presentLaunchError`). Every rule is in core's session presentation model,
`core/src/session_view/loader.rs` (pure, on a clock passed in, unit-tested with the web client's
cases in `loader_tests.rs` beside it; the shell reaches it as `model::loader`); `model/loading.rs` follows the launch on the
model's clock and holds the toast and the card; `loader_view.rs` draws them.

- **Signals, not prose.** The four steps are core's `LaunchProgress` (`ActiveSession::progress`):
  the engine's signaling socket opening (counted once the server says `running`, as the web
  client counts it), the video peer connection connecting, the first decoded frame, and the input
  data channel opening. A step is done only when its own signal and every earlier one have come
  (the web client also counts a step done when a later signal came first; here no step ever shows
  done before its own signal).
- **The look** (design language §3.2 Loader). The game's stage, full window: the same hero art as
  its page (so the art stays on screen from the tile to the first frame; drawn at Home's hero
  band (the window's width, at least the design's), so the hero Home or a game page shows is the
  image the loader draws at once, and focus resting 250 ms on a library or Home tile, a game page
  or the palette's row, with the grid still, decodes that game's stage art ahead of its Play;
  at most one such image is kept, let go with its queued load when focus rests on another game:
  council round 2), dimmed to 40 %
  luminance (`loader-stage-luminance`) under the 118° scrim, with no title bar or mark over it. At
  the bottom left, "Starting <game>" (`t-h1`, Sora 600) and one plain status line: "Connecting…",
  "Setting up a secure path…", "Waiting for video…", "Connecting your controls…", then "Opening
  your stream…" (`STEP_STATUS`, the web client's phase words said plainly). While the app boots
  (`app_launch_state: starting`, or `state_detail: app booting`) the track holds on its last step
  and the line is a getting-ready phrase that changes every 3 s (the web client's twenty) or
  "Processing shaders" and its figure while Steam reports one above 0 (amendment 39). From 5 s the
  elapsed time follows, `m:ss` in mono (`text-2`). Along the bottom edge the beam's track (§1.1 Track): four
  segments 4 pt apart, a segment lit only once its own signal has come, the one in flight with
  the glint (held still when macOS asks to reduce motion), the rest `loader-track-pending`, 3:1
  against the dimmed stage (`theme` test). The buttons are neutral (the stage's voice is the art's);
  at rest Cancel sits on a subtle glass pill (`glass-control`) so it reads over bright
  art.
- **From the press.** The loader is on screen from Play, before core has published anything for
  the launch, timed on the model's monotonic clock (a sleep or a clock step fires no stall).
- **The handoff.** The loader stays until every step is done and the app has presented. At 180 s
  after Play (the web client's reveal cap: a stuck loader must be impossible) a first frame is
  enough: neither a booting app nor an input channel that never opened holds it. It is opaque over
  the video region, whose layer is attached under it from the start, so the first frame replaces it
  with nothing in between; the stage then fades out over the first frames (`dur-fade`, 250 ms;
  `HANDOFF_MS`, `loader_view::handoff`), so art gives way to the picture with no hard cut (at
  once under reduced motion); the session's title bar waits for the fade, so nothing shifts
  56 pt under it. Latched: a late record cannot bring it back.
- **Stalls** (`resolve_stall`): per phase, host 30 s, game 120 s, stream 45 s, app 120 s, and the
  transport clock, 12 s from the server saying `running` with no media path. The phase comes from
  the server's detail where it names one, else from the step. A stall names what has stopped in
  one plain sentence on the status line (the web client's titles, the signaling one reworded
  without the jargon); its explanation (the web client's copy, with "browser" as "this device":
  UDP, STUN and TURN, the reverse proxy) waits under **Details** (closed at first, closed again by
  Keep waiting). It offers **Cancel and go back** and **Keep waiting** (one more full budget on
  both clocks, the phase's and the transport's); the stalled segment keeps a still glint (the
  beam never carries status). A failed ICE path and a refused takeover end the session in core and show a
  failure card, so they offer no Keep waiting (as on the web).
- **Capacity.** A refusal core retries on its own clock (`capacity_exhausted`, `host_not_ready`,
  a previous session still closing; core's `LaunchProgress::retry`, honouring `Retry-After`) shows
  the waiting phrase on one status line with its countdown in mono ("Waiting for a free slot ·
  retry in 0:03", `waiting_short`; the web client's title and body are what VoiceOver hears), the
  track kept and unlit (every segment pending, no glint); Cancel stops it. Steam restarting
  shows nothing, as on the web. The countdown is core's due time (`LaunchWait::remaining_ms`).
- **Cancel** (the loader's button, Escape, a controller's B; the pilot's `end_session`): always-stop
  (core's launch cancel, then `Stop`, so a session the server created meanwhile is deleted too).
  Works from the press, before core's first publish. The loader goes at once and the frame comes
  back where the launch was pressed (the model keeps the route it was pressed on and the control
  that launched it, from the press through a press waiting for a cancelled session to end, #106):
  from the game's page, that page with Play focused; from a library, search or More like this
  tile, that tile (its Play is drawn only on a focused or hovered tile); from Home, its Play or
  the tile; from a controller's X, the tile or stage it was pressed on, or the game page's Play;
  from My sessions' Resume, that row's Resume while the row is still there; from the palette's
  ⌘Return, the page under the palette (closed), focus on its lit nav item unless that page
  remembers a tile. A game page whose game left the library meanwhile is not brought back: the
  frame stays where the history fell back to, focus on a control drawn there (what the page
  remembers, else its lit nav item). The cancelled session ending later moves nothing.
  Play pressed while it is still ending shows the loader and launches once it has gone.
- **A sign-out or another server** drops every launch, toast and card.
- **Refusals** are toasts over the page (design language §3.2 Toast: level 2, 384 pt wide, the
  tone's icon, the sentence, at most one action), in the web client's words per code
  (`launch_toast`): `home_in_use` (and its Steam reasons), `home_host_unavailable`,
  `compat_tool_missing`, `no_host_available`, `host_not_ready`, a closing wait that ran out, and the
  server's own message for the rest (`session_quota_exceeded`, `client_too_old`, …). No refusal
  toast is timed (only the sound output's toast is): each stays until it is dismissed (its
  **Dismiss**, Escape, B) or resolved (core no longer holds its problem, another launch, a
  sign-out). Every refusal with a recovery offers
  it as the toast's one action, drawn as a primary (the Play pair at the control height, as Details
  beside it, `play_view::primary_compact`):
  **Try again**, the same game launched the same way (`no_host_available`, `host_not_ready`,
  retryable per the contract, a closing wait, the Steam reasons, a retryable generic refusal);
  **Go to your session**, Home with that session's own Continue playing focused (its live card, the hero's
  or its highlights tile; with none on Home, the Home destination, never another game's Play;
  `home_in_use` with no reason,
  `session_quota_exceeded`, said as "You already have a session running"). An incompatible client
  is told "Update Photon to play" with no action; `compat_tool_missing` says to ask the admin
  (no "try again" words without the action). Where the server said more than the body (its raw
  words, an incompatible client's minimum and latest versions), that is under **Details**, in the
  body face. Dismissing gives focus back (to the page's last control, Home's Play, else the lit
  destination); a Try again that the launch guard refuses keeps the toast and its problem. The
  frame's banner does not repeat it; core's problem is dismissed when the toast goes.
- **Failure cards** (`failure_card`, §3.2 Failure card): a session that ends with a failure holds a
  card over the dimmed stage, no track: `app_exited_early` ("The app exited before producing any
  video") and `app_never_presented` ("The game never started") with the server's message; a
  failed record with no known code ("The launch failed"); the host gone ("Host went offline"); a
  takeover, a revoked access, and the device's own: "This device cannot play the stream" when the
  codec or the video decoder is why, else "Could not reach the stream". Never a raw code
  as the title. The title (Sora 600) and the reason, then the primary action in the Play pair
  (its label the secondary's, `metrics::BUTTON_LABEL`: the fill alone carries the emphasis):
  **Try again** (the same launch) when the failure is safe to retry, with a quiet **Back to game**
  beside it, else **Back to game** alone; the primary is focused; Escape and B go back. Under a
  quiet **Details** row, closed at first (it names the log's length): the error code (mono; the
  server's prose in the body face), the app's log tail (monospace, scrolling past 14rem), and
  **Copy details** (title, message, session, detail and log tail), which says "Copied" for 2 s
  after a press. The card is shown from the very publish that ended the session, so the
  frame never flashes in between.
- **Keys and controller**: Escape cancels (or leaves the card), the arrows and the d-pad walk the
  loader's and the card's buttons, Return, Space or A presses. No confirm on Cancel: the web client
  has none.
- **Ids**: `loader` (the loader itself, a plain div with its accessibility id), `loader.cancel`,
  `loader.keep-waiting`, `loader.details` (the stall's Details), `loader.failure.retry`,
  `loader.failure.back`, `loader.failure.details`, `loader.failure.copy` (under the open
  Details); the toast's `toast.action`, `toast.details`, `toast.dismiss`; each step is `loader.step.<0-3>` (a track segment, a list item with its
  name and state, in `loader.rail`).

Where this differs, on purpose: the web client draws an animated quasar in the middle of a dark
scene with a glyph rail; here the game's stage stays under the loader and the track is the beam's
(§1.1). Codes core does not tell apart (`home_not_provisioned`,
`home_conflict`, `capacity_unavailable`) come as the generic "Launch failed" with the server's own
words, as an unknown code does on the web. Core polls `GET /v1/sessions/{id}` on its session
heartbeat (500 ms, the web client's launch poll is 1 s). While input is captured (core's router
captures at `Playing`) Escape reaches the game, not the loader; the loader still shows and the
release chord releases.

## The HUD

The web client's session HUD (`pages/app/hud/`: `Hud.tsx`, `hudAutoHide.ts`, `hudDock.ts`,
`hudItems.ts`, `hudKeys.ts`, the four panes, `settings/overlayPreferences.ts`), in Photon's look
(design language §3.2 HUD row, `docs/design/hud-v3-reference.html`). Rules in `model/hud.rs`
(GPUI-free, tested with the web client's cases in `hud_tests.rs`), the model's state and calls in
`model/session_hud.rs`, the glyphs as vector geometry in `glyphs.rs` (painted by `theme::glyph`),
the drawing in `hud_view.rs`.

- **States.** Hidden; the **pill** at rest (the connection glyph, the codec chip, the figures in
  Geist Mono, and the actions the item set shows: capture, microphone, full screen, End session,
  and the chevron that opens the bar); the **bar** once summoned (the app's name, the four
  sections, the actions, the chevron that closes it, the chord reminder); the **shelf**, the bar
  with one section open on its inward face. Docked to any edge (top, bottom, left, right), the
  beam's edge form along the screen-edge side (§1.1); on a side dock the bar is a 39 pt column of
  glyphs. Pill, bar and shelf are one glass surface (`theme::glass`, HUD level: the picture
  blurred behind it, `glass-hud-tint` over that; "Glass" below), and so are the alert banners,
  the label beside the bar and the tooltips. The bar's controls are 22 pt pills (a 28 pt slot,
  `hud-icon-button`, less the beam's offset, so a focused glyph's ring stays inside the bar and
  clear of the beam's edge line: council round 2) with 16 pt line glyphs, each with an accessible name that carries its shortcut and a tooltip that names it. The
  four sections are glyphs on every dock. A small glass label on the bar's inward side holds a
  refused change's notice for as long as it lasts (an alert), else the focused control's name and
  shortcut (its tooltip, for keyboard and controller focus); in the bar it would move the buttons
  as it comes and goes (#414). A top or bottom bar ends in the chord reminder. On a narrow
  window the reminder gives way first, then the readout; the controls never shrink (`hud-bar-w720`).
- **Compact** (owner review, 2026-11-25; fitted, council round 2). The bar is one row at a fixed
  depth (`hud-bar-h`, 36 pt; never wrapped, its hint line cut short first). On a top or bottom
  dock the shelf is as deep as its content: `hud_view` measures the content as it is laid out
  (`Actions::shelf_fit`), the model keeps the depth per section (`HudView::shelf_key`), and the
  picture's room follows it (`room::hud_depth_fit`), at most `hud-room-max` (29 %) of the region;
  until a section has been measured it opens at `hud-shelf-h` (116 pt). At 1120x700 the open HUD
  takes 144.5 pt (20.6 %) for Stats, 152 pt (21.7 %) for Controller & input, 163 pt (23.3 %)
  for Detailed stats, 203 pt (29 %) for Switch game's two rows, and the 203 pt cap for Display,
  whose content (240 pt) scrolls. What still overflows fades out at that edge with a
  chevron, and a key or pad move onto a control below the fold scrolls it into view
  (`Focus::hud_anchor`, `view::reveal_hud`); a hover does not. A side dock keeps its 320 pt
  shelf (`hud-shelf-w`), at most `hud-room-max-side` (22 %) of the region's width. Bottom is the default dock (the web client's `StripPosition` default and
  the HUD v3 reference): the banners keep the top, and on a landscape window a bottom band costs
  the picture the least height a reachable bar can. Each section is a heading column (its name,
  one short note; `hud-shelf-col-w`) beside dense content: Stats as four cards (values at `t-lg`)
  or, Detailed, every reading four to a column with its figure in Geist Mono at 13 pt and the
  server's verdict beside them; Display as three lines (Stream and Render, UI size and Auto-hide,
  Menu and Dock), choices at `t-sm`. What does not fit a narrow window scrolls in the shelf. The
  shelf sits straight on the HUD's glass: the inner `glass-strong` panel is gone (the picture is
  no longer behind the HUD, so the nested tint only darkened it). Focus targets and order are
  unchanged (`HudView::bar_ids`, `shelf_rows`).
- **The picture makes room** (owner review, 2026-11-25; `model::room`, `video_host`). While the
  HUD is open (bar or shelf) the picture is scaled down, its aspect kept, and centred in what the
  HUD leaves at its dock, on the letterbox (`video-letterbox`); it never sits under the HUD and is
  never scaled up. Closed (the pill at rest, or hidden) it is whole again. The change eases over
  `dur-fade` (250 ms) on `ease-out` from wherever the picture is, instant under Reduce Motion; an
  opening shelf fades in with it. The open HUD enters with the same motion: it is drawn only in
  the band at its edge the picture has already left this frame (anchored at the edge, clipped on
  its inward side, fading in over the bar's depth), so it rises as the picture shrinks and never
  lies over it, mid-motion included. Its depth is at most `hud-room-max` (29 %) of the region
  across a top or bottom dock and `hud-room-max-side` (22 %) across a side one (the shelf scrolls
  past that). The motion is keyed to the
  session and settled whole on any other screen, so a new session never starts from stale insets.
  It is a presentation scale only: the video view keeps the region's size (no surface rebind,
  the stream's resolution untouched); a stage layer inside it, holding the `CAMetalLayer`, is
  scaled and moved. The frame's layout stages the view's frame and the stage's bounds, position
  and transform together with a serial; the frame's present hook captures the newest serial as its command buffer is
  encoded and the scheduled handler applies exactly that one with the glass backdrops
  (`backdrop_host`), so the picture, the backdrops and GPUI's HUD land in the same frame, a
  resize or full screen change included. A frame that never presents leaves its entry for the
  next frame's hook; nothing is applied on a timer. A new size reaches the engine only after the
  present that gave it to the view (that present asks for a layout, `video_host::on_resized`),
  so the view and the stage change first and the drawable follows; until it does the old
  drawable is drawn aspect-fit in the new bounds. The HUD's share is of the laid-out region, or
  of the window's content before one was laid out. While it moves the view asks for every
  frame. Game input maps the pointer through the fitted box, so
  an absolute position lands where the picture is drawn (`room::tests::the_pointer_maps_through_the_scaled_picture`).
  The pilot's `state` carries `video` (`region`, `fitted`, `picture`, `applied` (the stage layer
  as Core Animation holds it, read back), the HUD's own rectangle `hud`, `overlaps_hud`, `moving`,
  `insets`, `duration_ms`, `motions` (motions started, an instant one under Reduce Motion
  included), `reduce_motion`) and `wait_for` takes `{"room_settled": bool}`; the `hud` e2e scenario
  checks every open section leaves the picture centred in the room, never scaled up (a pillarbox
  whose bars hold the dock keeps scale 1), clear of the HUD and held by the layer, the closed HUD
  leaves it whole, Escape (`act kind escape`: a real Escape key through the window) steps back
  without ending the session, and each transition starts a motion (`motions` rose) and paints at
  most one frame
  later than two refreshes (2026-11-25, Mac mini, smoke-offline, 60 Hz display:
  16 frames each, intervals p50, p95 and max 16.7 ms).
- **Visibility** (`hudVisible`): an open shelf or a switch in flight pins it; `never` hides it at
  rest, `always` shows it, `on_capture` shows it while released. While input is captured nothing
  of it is drawn over the picture whatever the preference, only the alert banners; the release
  chord shows at the picture's edge for 3 s after a capture, and stays in the Stream menu. Capturing
  closes it.
- **Summon** (⌃⌥⇧Q): captured, core's router has the chord, releases and asks for the HUD
  (`GameInput::take_hud_request`, read on the next frame); released, GPUI's binding toggles it; a
  pad's Start hold summons too. Escape steps back (shelf to bar, bar to rest) and never ends a
  session. At rest the focus is on the pill's Menu button on the desktop and on the picture
  elsewhere, never on End session: the next Space, Return or A is meant for the game. A focus that
  is lost (a banner pressed away, a session that starts, the bar hidden at rest with `never`) goes
  to the picture, not to Menu: the session's shortcuts work from there, and Tab, Space and
  Return do nothing. As the game takes
  the input the focus goes to the picture too, from Menu and from End session alike, and it is
  there when the input comes back: nobody has a ring then, and the way back into the menu is its
  shortcut. Once the game has had the input in a session, a menu that closes rests the focus on
  the picture, not on Menu, however it was opened, by the keyboard or the mouse; Menu is where it
  rests only in a session the game never had (core takes the input at a session's start if the
  window is key, so that is rare). A session that takes another's place has the focus on its
  picture as well. End session
  keeps the focus only while it is drawn and only for its own session: under a loader or a card, or
  with the bar hidden, the focus goes to where it rests. The bar's chevron is one button with two names (Menu at rest, Close while
  open): a focus that rests on it stays on it as the menu opens or closes, in the frame that
  draws the change, so a key that comes before the next frame still has the menu around it. The summoned bar's hint line lists ⌃⌥⇧Q (closes), ⌃⌥⇧Z (captures and releases; a
  summon while captured released input) and Esc. ⇧S while released opens Stats. ⌃⌘F toggles full screen. ⌃⌥⇧Z while released captures.
- **A shortcut held down** acts once for one press if it turns something on and off: the session
  menu's, the input's, Stats', full screen's, Couch mode's and the palette's
  (`view::install_held_shortcuts`). The next press acts at once. Every other key repeats. On X11,
  where nothing marks a repeat, a held one still acts again and again.
- **Owner review 2026-11-26.** *Sound under the loader*: Play and Continue playing hold the
  host's sound (core's `HoldStreamAudio`, before anything attaches) until the loader hands over
  to the picture, and a quick switch holds it until the new app is on the stream: Steam's
  startup sound is not heard (the web client's `holdAudio`/`releaseAudio`; no fade, as there).
  *Figures from their true sources* (`model::hud::Readout`): frame rate is the stream's decoded
  rate (`framesPerSecond`; the panel's presented rate is its own Detailed row), bitrate the
  received rate (not the launch target), resolution the size encoded now, pacing σ the newest
  second's, and loss, drops and freezes the last second's increase from a 1 Hz history
  (`StatsHistory`, 44 samples), so an old total never reads as a live problem. *Graphs*: Simple
  is the web client's four cards (frame rate, latency, bitrate, jitter buffer), each with its
  44 s sparkline (`sparkPath`, the area at `hud-spark-area`). *Signal*: `signalQuality`'s four
  levels and thresholds; the bars rise with the quality (4, 3, 2, 1: the cue that is not
  colour) and take `success`, `warning` or `danger`; no media path is "No signal". *Switch
  game*: covers through the library's artwork cache, the placeholder with initials when there
  is none. *Display*: the web client's Stream resolution (with the ladder's `Auto ·` chip),
  Render resolution and Interface size, each with its note; the menu layout under a rule.
- **Sections.** *Switch game*: the library, the app playing first; a pick is `POST
  /v1/sessions/{id}/swap` (core's `SwapApp`), drawn as the loader's scene over the target's art
  until core has the new app on the stream, or a refusal in words (`swap_refusal`, the web
  client's `explain`). *Controller & input*: capture, the chords, the controllers connected, the A/B
  swap for menus (local), the microphone's state. *Stats*: Simple (frame rate, latency, bitrate,
  decode) or Detailed (every reading core has), and the server's verdict (`GET
  /v1/sessions/{id}/verdict`, core's `LoadSessionVerdict`, read every 5 s while the section is
  open, quiet on a refusal). Simple shows one plain line with the measured cause (`plain_verdict`,
  `simple_verdict`: "Smooth · 0 drops · 11 ms", "Network is struggling · 7 drops · 48 ms"; a word
  the control plane adds that the client does not know is shown as it came). Detailed is two
  columns that fit the shelf with nothing below the fold (stacked on a side dock): the readings
  left, the server's word, its explanation and the measurements it rests on right, named for a
  player ("Frame pacing jitter", no sample counts; `plain_falsifier`, unknown names made
  readable); `hud.stats.details` (Details) shows the server's own lines. On a side dock the four
  cards stack in one column and the shelf is as tall as its content. Chords read `⌃⌥⇧Z`, `⌃⌥⇧Q`, `Esc`
  everywhere (capture hint, bar, tooltips, key map). *Display*: stream size (the session's rungs), render size (the
  stream's, then the web client's ladder below it at its aspect), interface scale (100–300 %),
  each `PATCH /v1/sessions/{id}/display` shown at once and put back with a notice if the host
  refuses; and this menu's own layout in three labelled groups (Preset, Dock, Auto-hide).
- **Synced presentation.** Preset, item set, dock and auto-hide are `/v1/me/ui-preferences`
  (`session_overlay`), read once per session, shown at once on a change; only the answer to the
  latest change counts, and a refusal puts core's confirmed value back and says so.
- **Alerts** (`healthBanner`, the recovery banners): recovering or a lost host, the device's
  decode health, heavy packet loss, the server's problem while playing.
- **Menus.** The Stream menu holds every session shortcut (Show Session Menu, Capture or Release,
  Show Stats, End Session) and View holds full screen; outside a session the Stream menu leads with
  why its items are greyed out (a note bound to no key, so no shortcut shows beside it;
  `screens::menus`, `every_hud_shortcut_has_a_menu_item`). The Go menu follows the screen
  (`screens::MenuState`): every item is disabled outside the signed-in frame, and Back and
  Forward only while the history has one to go to (`the_go_menu_follows_the_screen_and_the_history`). The Go
  menu lists the frame's navigation (Home ⌘1, Library ⌘2, Search ⌘3, Account ⌘4, Search… ⌘K,
  Search Page, Back ⌘[, Forward ⌘]): ⌘3 ("Focus Search") focuses the strip's search field, and ⌘K
  opens the palette (⌘K also closes it), and Search Page, which has no chord, is the Search
  route's page; each keyed item runs the action its key is already bound to (`GO_SHORTCUTS`,
  `the_go_menu_mirrors_the_frames_navigation_shortcuts`), and the menu shows that binding's keys.
  The whole bar (U11; design language §4): Photon (Settings… ⌘, to Account, Hide ⌘H, Hide Others
  ⌥⌘H, Show All, Quit ⌘Q), File (Search… ⌘F, as ⌘3), View (full screen ⌃⌘F, Launch Games in Full
  Screen, checked), Go, Stream, Window (Minimize ⌘M, Zoom; AppKit adds the window list) and Help
  (Keyboard Shortcuts: a sheet of every chord, `SHORTCUT_SHEET`). Outside the frame the Go menu
  leads with its reason (`Unavailable: sign in first`, or `not during a session`) and Settings…
  and Search… name it in the item. `every_bound_chord_has_a_menu_item_running_its_action` reads
  `bind_keys` and holds every chord to a live item running its action;
  `no_disabled_item_without_its_reason` and `the_shortcut_sheet_lists_every_bound_chord` hold the
  rest. The pilot's `state` carries the table as `menus` (AppKit's menus cannot be read
  offscreen).
- **Window (U11).** A session coming on screen puts the window in native full screen when Launch
  in full screen is on (the default), at the refresh after the loader's first frame (council round
  2: asked before that frame, the loader showed two refreshes after the press, 36 ms, against one
  windowed), or after 100 ms when no frame is drawn (a hidden or covered window;
  `model::window::DeferredToggle`); its end leaves only a full screen the launch entered, so
  ⌃⌘F, the HUD's button or the green button during a session are the person's
  (`model::window::FullscreenFollow`). The display is kept awake while the stream plays (an
  `IOPMAssertion`, prevent display sleep: `photon::awake`), given back when play stops, at quit
  and on drop. The strip's own room and the plain title bar drag the window, and a double-click
  there does what System Settings asks (zoom, minimize or nothing). On another display GPUI
  redraws at its scale, which re-places the video layer; the display link follows the view's
  display.
- **Microphone (U12).** As the web client (`SessionPage`'s `handleToggleMic`, `HudBar`): every
  launch negotiates a microphone channel when this Mac can capture (`mic: true`), and every session
  starts with it **off** (core's session flag too: the send branch attaches muted, its device
  closed). The pill's and bar's microphone button and Stream > Microphone (checked while on) go
  through core's `SetMicrophone`. The first enable asks macOS (TCC, `AVCaptureDevice`); a grant
  turns it on, a refusal leaves it off. Denied: the button reads "Microphone blocked — open System
  Settings" and opens Privacy & Security > Microphone, Controller & input says why and offers
  **Open System Settings** (`hud.mic.settings`), and the menu item is "Microphone Blocked: Open
  System Settings…". Restricted, a session launched without a channel, and a device gone mid-session
  are disabled with their reason (in the button's label, the section and the menu item). Rules in
  `model/audio.rs` (`MicState`, `mic_press`), the flow in `model/audio_ui.rs`; the TCC calls sit
  behind the `Audio` seam (`platform/macos/mac_audio.rs`; `FakeAudio` in tests and the offline stack, which never
  shows a real prompt). The prompt needs the bundle's `NSMicrophoneUsageDescription`
  (`macos/Info.plist`) and, under the hardened runtime, the `audio-input` entitlement; an unbundled
  `target/debug/photon` never asks, and the HUD says so ("Run Photon from its app bundle") instead
  of staying off silently. The pilot refuses `hud.mic` while macOS has not been asked yet in a build
  with the real audio (no `fake-engine`), so an automated run never shows a real prompt.
- **Sound output (U12).** Controller & input lists System default and this Mac's outputs
  (`hud.output.<slug>`, `default` for System default), the one playing selected; the same list is
  Account > Audio's Output. See Account, below.
- **Not here.** The web client's scaling modes (contain, cover, stretch, integer) need the
  presentation adapter to place the picture inside its layer; not built. A microphone device
  picker (core's `SetMicrophone` takes a device; the system default is used).
- **Controller.** While the HUD is summoned and input released it has the pads (core's
  `InputRouter::set_pads_to_ui`: what the host holds goes to rest, nothing more is forwarded but
  the Start hold, which still toggles the HUD; given back on close, on capture and when the
  session goes, each pad waiting for rest). The UI's poll then drives it: the d-pad and stick move
  focus, A presses, B steps back, LB / RB change section.
- **End session** ends at once, as the web client's exit does: no confirmation. So a key or a
  controller's A presses it only where the frame the person saw drew the focus ring on it, and
  the ring came there by a move (Tab, an arrow, the stick) or an earlier press asked for it
  (`screens::seen_ring`): after a click, a pointer that moved, or a focus that no key gave, the
  first Return, Space or A shows the ring and ends nothing, and the next one ends the session
  (a held key's repeats do not count, and a key that presses nothing, as W for the game, arms
  nothing). A click, a tap and a screen reader's own press end it at once.

## The session lifecycle

U9: what happens around the stream, from the web client's Home and session page (`AppHomeNext`'s
live session and Resume, `SessionPage`'s resume, takeover and host-lost screens, `sessionRuntime`'s
mint retry budget, `sessionSummary.ts` and `home/panels.tsx`). Every rule is in core's session
presentation model, `core/src/session_view/lifecycle.rs` (pure, unit-tested in `lifecycle_tests.rs`
beside it); `model/lifecycle.rs` re-exports them and maps each state and card action to its control.
They are followed on the model in `model/session_life.rs`
(`life_tests.rs`); the view draws the cards (`loader_view::failure`), the rejoin alert
(`hud_view`) and the summary (`loader_view::summary`). Every state has a name (`state.life` in the
pilot) and names the control focus goes to in it.

- **Continue playing** (§3.3 Resume: one press from a cold start). Core's `DiscoverSessions`
  (`GET /v1/sessions`) runs after a sign-in, whenever Home or a game page is entered, and when a
  session ends. A live session of a game in the library leads Home's stage, whatever the
  highlights say ("Session live · 24 minutes", "Still running on your server", **Continue
  playing**) and takes focus; the game page's Play says Continue playing for that game; the
  Stream menu lists **Continue Playing** while the page offers it. Pressing it resumes the
  session (core's `ReattachTo`: the record is read again, then a fresh token from
  `POST /v1/sessions/{id}/signaling-token`, and no second launch), under the U7 loader. Its
  Cancel (Escape, B) lets go on this Mac only (core's `Detach`: media and input torn down, no
  `DELETE`), back where it was pressed (Home's Continue playing, the game's page, or My sessions'
  Resume), where it can still be continued: a stray Escape never ends a game running for an hour; ending it is End
  session's. Two live sessions: Home offers the newest, a game page its own. A session
  whose stop core confirmed (`Stopped`) is not offered again from a list read before it; a fresh
  list from the server that still lists it wins. The list is asked for again every 30 s while Home
  or a game page is on screen and the window is key (the web client reads it once per visit;
  Photon's pages stay up for hours). A Continue playing or a Take back the server refuses (the
  session is gone) ends its loader with the card below.
- **Rejoining.** A stream that drops is re-attached by core on a fresh token. The picture's alert
  says so in the web client's words ("Reconnecting to the control plane" while the picture still
  moves, signaling only; "Recovering connection" when it stopped), with the time left in mono as a
  nominal bound ("up to 1:56 left": the web client's 120 s `MINT_RETRY_BUDGET_MS`, core's
  `SIGNALING_REATTACH_BUDGET_MS`, which outlasts the host agent's 90 s grace; the server can end it
  sooner). Focus stays on the picture. While the HUD is docked on the top edge the banners sit at
  the bottom edge, so neither covers the other.
- **Taken over** (`4410`): "This session moved to another device", with **Take back** (focused:
  resumes the session here, which tells the other device the same way) and **Leave** (Home, the
  session left running for the other device, Continue playing focused). Never retried on its own:
  that is a takeover loop.
- **Host lost** (core's own host-lost recovery giving up, or the reaper's `failure_code:
  host_lost`): "Host went offline" with the web client's **Back to library** (focused) and **Launch
  again**.
- **Couldn't rejoin your session**: the session failed while it was being rejoined (the grace ran
  out: the mint's `409 session_not_reconnectable`), or a Continue playing failed before it ever
  played (the server no longer has it). **Launch again** (focused) and **Back to game**.
- **End session** (the HUD's, the Stream menu's, a controller's, the pilot's `end_session`):
  released at once (core's `Stop`, the `DELETE`, re-sent until the server lets go), no
  confirmation, as the web client's exit. The frame comes back with the summary of what was played
  over it, focus on its Dismiss (which gives focus back to the control that launched the session), bottom right where a
  toast would be: Session complete, the game, Played, frame rate and latency p50 / p95 (in mono, the
  web client's nearest-rank percentiles of a sample a second), the end reason, the web client's one
  line of advice, and **Dismiss summary**. It goes with its Dismiss, when the page is left, or
  when another session starts. Not modal.
- **Quick switch** (the HUD's Switch game, U8): its outcomes are the swap's (the new app on the
  stream, or the refusal in words); the session's lifecycle does not change.

Ending a live session without resuming it is Account > My sessions' End (U10, with a
confirmation). Not here yet: a takeover warning before Take back displaces the other device.

## Account

U10: the web client's account area (`pages/app/account/`, its one-page layout `onepage/`), every
section, field, validation, confirmation and error, in Photon's look. The rules and the page are
`model/account.rs` (GPUI-free, tested in `account_tests.rs`), the model's calls and saves
`model/account_ui.rs`, the drawing `account_view.rs`, the fixtures `fixtures_account.rs`.

- **Layout.** "Account", then the section list on the left (the section shown on the control fill, semibold, with no ✓: a
  check marks a chosen value, not where you are) and the
  selected section's level-1 card (`surf-panel`, `line` border, `shadow-sm`, `r-panel`; §3.1
  elevation 1). A card is a column of blocks (identity, facts, notes, fields, switches,
  segmented choices, pickers, a stepper, buttons, figures, device and session rows, the storage
  table); each block is one row of the focus map and its controls that row's columns, so the
  view, `elements()` and the focus map walk the same data. Entering Account (the avatar menu's
  Account settings, ⌘4, Go > Account, LB/RB) reads the profile, devices, ui-preferences,
  region-input, profile-preferences, the profiles, storage and the live sessions, once per
  visit, and focuses the selected section's row (Profile at first; the route keeps the section
  for the run).
- **Keys and controller.** The section list is a leading side column (`FocusMap::side_leading`):
  Up and Down walk it, Return, Space or A select a section and enter its card (its first
  control), Right enters the card, Left from a row's start comes back to the selected section,
  Up from the top reaches the strip. Escape and B close a dialog first, then go back as on every
  page; Escape never ends a session.
- **Dialogs** (modal: only their controls are listed and reachable, Tab cycles inside, a click
  outside cancels; focus goes back to the control that opened them). Revoke device, Sign out of
  this Mac and End session confirm with focus on **Cancel**; Rename device opens on its field; the long lists
  (default profile, timezone, language, region format, keyboard layout and variant) open as a
  picker on the current value.
- **Saves.** Every server write shows at once, is sent on the worker, and only the answer to its
  sequence number counts. A refusal keeps the attempted choice on screen and says what failed
  in plain words from core's typed problem (never the raw message as the line), with **Retry**
  (`account.save.<section>.retry`, the same change sent again) and **Details**
  (`account.save.<section>.details`, the server's own words). Another change in that section or
  the next visit to Account gives the refused attempt up for core's confirmed value; an accepted change
  gives way to core's value at the next publish. Region and Input save one change at a time, as
  the web client (its controls are disabled while one is out), and add "Your idle Steam was
  closed so it picks this up." when the server says so. Stream quality's default is behind
  **Save stream default**, as the web client; Steam dialogs save on pick. The overlay saves
  through the HUD's own path (`session_hud::hud_set_prefs`), so the HUD and Account show the same
  value and the same refusal.
- **One sign-in's page, never the next's.** A sign-out (any: the avatar menu, Sign out of this
  Mac, a password change), Change server, opening another server and a new sign-in reset the
  page (`AccountUi::reset`): its saves in flight, status lines, dialogs, password draft, sequence
  numbers, sessions ending and device revoking all go; only this Mac's theme and A/B swap stay.
  Each reset bumps an **account epoch**; every worker answer is `Event::Account { epoch, .. }`,
  stamped when it is sent (`on_account_worker`), and one from an earlier epoch is dropped
  unread, so a late answer (a save, a revoke, a password change that would sign out) never acts
  on a fresh session.
- **Profile**: the initials, name, role, e-mail and joined date; Role, Last sign-in (this
  device's first seen), Devices, Managed home (the storage total). **Password**: current, new,
  confirm (masked; the automation `state` gives their length only); a mismatch or fewer than 12
  characters is said before anything is sent. A refusal is worded from core's types, never the
  message's wording: `401 invalid_credentials` says "Current password is incorrect.", `400
  validation_failed` (the route's one non-retryable control refusal) the 12-character rule, a
  dead token asks to sign in again, a retryable failure to try again, an HTTPS refusal and a `426`
  give the server's and core's words. The draft is wiped in place (`zeroize`) before each
  keystroke's text goes in, and emptied once the answer is in (whichever it is), on entering
  Account, on leaving it (any route change, Back, the palette, a session taking the frame) and on
  sign-out. Refused while a stream is live (core). A change signs this Mac out (every token is revoked) and the sign-in
  screen says so. **Devices**: name ("Device" and the key's first 8 when unnamed), this device,
  streaming now, the key, last and first seen, **Trusted device** (`PATCH .../devices/{id}`,
  core's `SetDeviceTrusted`), Rename, Revoke. Core never revokes the device in use, so this
  device's card has **Sign out of this Mac** (`account.devices.<uuid>.sign-out`) instead: its
  confirmation says it signs this Mac out and forgets the sign-in here, and once confirmed it is
  the ordinary sign-out (the token revoked, this Mac's sign-in forgotten). The device record
  stays until the server ages it out; the web client deletes the device first, which core
  refuses. The web client's capability
  chips are not shown: core's device record does not carry the measured capabilities.
  **Storage**: apps with storage, total, largest, and per app its share of the largest, size and
  last use (no Clear: there is no self-serve endpoint). **My sessions**: the live sessions
  (`DiscoverSessions`) with host and time, Resume (a running one: U9's Continue playing) and End
  (confirmed, then core's `EndSession`; the U9 "Stop session" deferral).
- **Deliberate deviations from the web client.** End in My sessions asks for confirmation first
  (on Cancel): it stops a game on whichever device is playing it and loses anything unsaved, so
  it gets the same guard as Revoke. Sign out of this Mac keeps the device record (above).
- **Region and Input**: the web client's lists (languages, region formats, keyboards); the
  timezone list is curated (the main zone of each region; the web client lists every zone with a
  world map), and a saved value outside a list shows as itself. Unset reads as the install's
  default. Sensitivity steps in eighths of a power of two between 0.25× and 4× (the web client's
  slider). **Swap A and B in menus (this Mac)** is the UI pad's swap, kept on this Mac.
- **Audio** (U12; the web client has no output choice, a browser plays to the system's): the
  microphone (every session starts with it off; macOS's permission as it stands, with **Open System
  Settings** while it is denied, `account.audio.mic-settings`) and **Output**
  (`account.audio.output`, a picker: System default, naming the device it is now, and each output
  core's device provider lists, by CoreAudio UID). Kept on this Mac and sent to every playing
  session as core's `SetAudioOutput`. The devices are read every 2 s while this section, the HUD's
  Controller & input or a session is up. When the chosen device disappears the sound plays through
  the system default (core's engine falls back on its own too), a toast says so over the frame and a
  banner over the picture ("Fake Headphones disconnected"), the choice is kept and listed "(not
  connected)", and it is used again when the device returns. A device kept from an earlier run
  that is not connected at launch falls back quietly (no toast: nothing went during this run), and
  no device is sent to a session before the first device read says it is there. A resume or a
  takeover taken back (a new launch number), or an engine that lost a confirmed output (a rejoin),
  is told again.
- **Stream quality** also holds **Launch in full screen** (U11; the web client's "Launch in full
  screen and capture input", kept on the device): on until turned off, kept on this Mac. View >
  Launch Games in Full Screen is the same switch (checked while on). Play, Continue playing and
  Take back enter it; a session rejoined with no press (the browser build's reload) does not (#189).
- **Appearance**: **Text size** (council round 1, design language §6), Match system / 100 % /
  115 % / 135 %, kept on this Mac (`text_size` in `preferences.json`): a multiplier on every text
  size the views (`theme::text_len`) and the kit's controls draw, never on lengths, so labels
  reflow instead of truncating. Match system reads macOS's body text style once per run
  (`theme::system_text_scale`, 13 pt is 100 %, held within 100–135 %); System Settings' per-app
  text size has no public API, so on a Mac that keeps the body style at 13 pt it reads 100 %, and
  the page says so ("100 % unless macOS reports a larger body text size"). The TV form (Couch mode)
  keeps its own type scale: the choice is disabled there, and the page says why.
  Line heights scale with the text (`text_len`), and the fixed heights that hold a line (Play,
  the launch options' buttons, Account's buttons, the HUD's bar, the on-screen keys, the ⌘K
  keycap) are minimums that grow rather than clip; `theme::text_room_tests` checks each holds a
  line at 135 % (GPUI's φ leading) and names the keycap, which grows by its shortfall. A text
  field's text, dots, placeholder and caret take the size from `kit::field` (`field-text`, #391), and
  the field grows with its line; a placeholder too long for its field ends in an ellipsis, and
  a screen reader hears it whole after the label while the field is empty. Not
  scaled: the kit's own rem-based sizes (`.text_sm()`, `.text_xs()` inside a kit Input's label and
  error line; Photon draws its field labels itself) and the library and Home tiles' fixed heights,
  which the windowed grids lay out by (their names wrap to a second line instead). Snapshots `<name>-t135` (both themes) draw Home,
  the library, a game page, Account > Appearance, the HUD's bar, the sign-in form and the search
  page at 135 %. Theme, Match system / Dark / Light, **Dark** until the person picks another
  (design language §7; an absent or unreadable preference is Dark too), kept on this Mac (as the web client keeps
  its theme on the device), in `preferences.json` beside `servers.json` (atomic, 0600, a regular
  file only; unreadable reads as the defaults). `AppModel::theme_choice` hands it to the theme.
  Density (the web client's comfortable / dense) is deferred: the views read the density tokens
  as constants, so a dense set needs named lookups first.

## The library

The Quasar web client's library page (`AppHomeNext`, `library/organise.ts`,
`home/librarySources.ts`, `search/match.ts`, `CommandPalette`), as behaviour in the model and
drawing in the view. Every rule is in `model/library.rs` (pure, unit-tested with the web client's
own test cases), the state in `model/browse.rs`, the page built by `model::library_page`; the view
(`library_view.rs`, a child of `screens.rs`) only draws it.

- **Order and filters**, in the web client's order: favourites first then by name; the kind
  filter (segments that would show nothing are not offered, and one that empties falls back to
  All); fuzzy search (every query word must land on a word of the name: exact 3, prefix 2,
  inside the joined name 1.5, a typo within 0/1/2 edits by length 1 down to 0.5; whole-name and
  first-word bonuses; typo hits dropped once anything matches cleanly; a description match last);
  then the genre filter and the sort. Search filters as you type (the page is built once per
  change, cached for the frame's other reads: 1–2 ms for 600 titles in a release build).
- **Sorts**: A–Z (the letter first, so a letter is never split, `#` last), Recently played, Most
  played, Recently added; played or added titles first by their key, the rest A–Z. Without the
  play history (`GET /v1/me/play-history`, asked once the library has loaded) only A–Z is
  offered. Other sorts put a caption on the art (`2 h · yesterday`, `Added last week`).
- **Genres**: a genre is offered with at least 15 titles (`GENRE_MIN`), as chips, alphabetical,
  each with its count over the list before the genre filter; a second press clears it.
- **Grouping**: by source, providers (named after the parent tile when it is in the list, else
  the provider id) A–Z, then Manual, then Desktops. In A–Z with 60 titles or more, each group is
  split into letter sections, and the A–Z index shows at the grid's right: a letter jumps to its
  first section, the section on screen is lit, a letter with no section is disabled.
- **Favourites**: the heart (or F on a focused tile) moves at once; the toggle goes to the worker
  (`PlayerAction::SetFavourite`, which core applies and rolls back on a failure), and the heart
  then shows core's answer until the published library agrees. A refusal puts it back and says
  so above the grid.
- **Empty states**: nothing matching a search, a kind or a genre says which, with a button that
  undoes the filters.
- **No heading, no filter** (owner review 2026-11-26): the strip's lit Library item names the
  page, so it draws no "Library" heading; the page is a region landmark labelled "Library"
  (`library.page`). The filter field went too: the strip's search (⌘K) ranks the games and its
  "See all results" opens the Search page, which keeps the field and the ranked grid. A query
  typed there never narrows the Library. The count, the kind segments, the sorts and the genre
  chips stay: the strip's search does not do their work.
- **The grid**: Home's tile at every width (owner review 2026-11-26: "card sizes are different
  to Home"): one `tile-w` token (128 pt) at 2:3, shared with Home's rails; only the column count
  follows the width (as many as fit), so a resize never rescales a tile. The rows start at the
  page's left edge rather than being centred: the source and letter headings, the head's
  controls and Home's rails all start there, so a centred grid would sit off their line and move
  sideways as the window grows; the room left over is at the right, beside the A–Z index. Each tile
  is the unframed 2:3 cover
  with an inner hairline and the heart in its corner, and no title under it (owner review
  2026-11-25: most covers carry their own title). On hover, or while the tile has the focus ring,
  Play (`play-fill` / `play-ink`) shows in the cover's centre and the name, with one short line
  (a sort's caption), on a scrim rising from the cover's bottom edge, drawn dark in both themes.
  A placeholder (no art) always shows its name. Nothing moves: the chrome is laid over the
  cover. Play (`AppModel::tile_play`) launches the person's default for the game through the
  launch guard (the loader shows): this game's own last settings when it has some, else no
  profile (the account's default launch profile, the server's pick); never anything that depends
  on the game's page having been opened. A refusal is a toast. A click anywhere else, or Return,
  opens the page; `P` or ⌘Return plays the focused tile, X on a controller (the tile's control
  leaves a modified Return to the tile's own keys). Play is drawn at rest, invisible until
  hovered, only where a pointer can hover (the macOS desktop form); a touch or TV form (iOS,
  iPadOS, tvOS, Couch mode) draws it on the focused tile only, so a tap on a bare cover opens the
  page rather than an unseen Play. Windowed: `model::grid` lays every
  heading and row out for the container's width, and the view builds only the rows within one
  viewport of the screen, between two spacers. A focus move to a tile off screen scrolls it in.
- **⌘K palette** (owner review 2026-11-25): it arrives as glass (level Surface, README "Glass";
  the blur fades in through `theme::glass_faded`, which GPUI's `opacity` would not reach, the
  content with it) settling 8 pt down from
  the strip's search field while it lights up, over `dur-palette` (200 ms) on `photon-out`; its
  first frame is already a third lit, so it is on screen within one frame of ⌘K, and under Reduce
  Motion it is simply there. Empty, it lists the recent games first (the played titles in Jump
  back in itself, `home::jump_back`: its order and its cap of ten, with their covers, source and
  when played), then the pages;
  typing replaces them with the matches. A scrim over the frame, the field focused; the ranked games (six at most, each
  with its 32 × 48 cover and its genre and when it was played; a "See all results" row follows
  when there are more, which opens the Search page with the query) and the pages (Home, Library, Search, Account); Return
  opens the game's page or the page; Escape, ⌘K or a click outside closes it, and focus goes back
  to the bar.
- **Steam warm heartbeat** (`PUT /v1/me/steam-warm`, `PlayerAction::Account(KeepSteamWarm)`):
  once when the library opens (Home, Library, Search or a game page), then every 60 s; nothing
  while the window is hidden or not key, a session is on screen, or a launch is out (until it
  shows a session or a problem, at most 180 s); coming back beats at once.

Approximations, stated: names sort by an accent-folded, case-insensitive key (the web client
uses the browser's `localeCompare`), and accents are folded for the Latin letters and the
combining marks (the web client uses Unicode NFD). The plan's "genre filter (≥3)" is the web
client's rule instead: a genre needs 15 titles, and the menu shows when one does.

## Home

The web client's `/app` page (`AppHomeNext`, `homeData.ts`, `home/FeaturedRail.tsx`,
`home/Shelves.tsx`). Every rule is in `model/home.rs` (pure, unit-tested in `home_tests.rs`), the
page drawn by `home_view.rs` (a child of `screens.rs`).

- **Highlights** are `GET /v1/me/highlights`, ranked and labelled by the server: shown in its
  order, never sorted, padded or cut; a highlight for an app not in the library is skipped; each
  reason has the web client's kicker and action (`Most played this week` / `11.5 h on your
  server`, `Pick up where you left off` / `Last played 2 days ago`, `Newly added` / `Ready to
  play`, a live session's `Session live · 24 minutes` / `Resume`, a live desktop's `Running` /
  `Jump to your desktop`), and a reason this build does not know keeps a neutral one. The rail
  shows only when the library is larger than the rail, or a card is live. A failed fetch is no
  rail, silently: core records it without the player's problem banner (a refused token or a
  build below the server's floor is still reported).
- **The hero** is the rail's first card drawn large: the app's wide hero crop (else its cover,
  else its gradient), under a scrim; its name first: set in `t-display` (Sora 600) while the logo
  loads, when there is none, or when the decoded logo is below the minimum legible size
  (`stage-logo-min-w` × `stage-logo-min-h` device pixels, `design::stage_logo_box`), else the
  logo (`logo_url`, its aspect kept in a 56-point box) carrying the name as its accessible label;
  the slot is 56 points tall in both states, so nothing moves when the logo arrives; the kicker
  and the action; **Play** (Continue playing for a live card: it resumes the session, The session
  lifecycle above), which launches
  the default profile through the library's launch path, and **Details**, its game page. With no
  highlight it is the web client's hero copy, "Game on". This differs from the web client on
  purpose: there the hero is that copy beside the rail and nothing is featured; here the
  server's first pick is one press from Play, and its order is kept.
- **Jump back in** is the play history: the library's titles that have one, most recently played
  first, ten at most, each with when and how long on one line (`yesterday · 11 h`). Hidden when
  empty or when the history failed with no earlier answer (a refetch that fails keeps the last
  good one).
- **Favourites**, by name, with their count: the hearts as the person sees them (a toggle in
  the library shows here at once). Hidden when there are none.
- **States**: skeletons for the hero and each rail until its data answers; over a library that
  failed, its message and **Retry** (loads it again); over an empty one, its message. Nothing is
  featured over either (the web client's `showHero`). **Browse the library** ends the page.
- **Refresh**: the highlights are asked for once the library has loaded after a sign-in; entering
  Home from another route asks for them and the play history again, at most every 10 s, never per
  frame; the last highlights stay on screen while a refetch is out. A session ending on Home
  refetches both at once (no throttle), and the live card of the session that ended goes at once.
- **One launch at a time**: Play is refused while a launch is out (until a session or a problem
  shows, at most 180 s) or a session is on screen, from the hero, a tile or the library alike.
- **Rail tiles** (§3.2, owner review 2026-11-25): the library's tile at rail size, the cover
  alone at rest; on hover or focus Play in its centre and the name (`t-sm`, two lines at most)
  with one short line on the bottom scrim: a highlight's reason, Jump back in's when and how
  long (figures in mono). Play goes straight into the game; anywhere else opens its page.
- **Layout and art**: the page scrolls down; each rail scrolls across and is windowed (only the
  tiles in its viewport and one viewport's margin either way are built). Rail tiles are `tile-w` (128 points)
  wide, the library's size too, 2:3 art from the artwork cache (asked for the tiles inside the viewport; the margin shows
  what memory has); the hero asks for its crop at the band's width. Home's art reports no
  `art_paint` (that is the library's measure) and is freed when Home stops drawing it.
- **Keys and controller**: the hero's buttons are one row, each rail a row (Left and Right walk
  it, Up and Down move between sections, to the closest tile), Return opens a tile, and focus
  moving to an element off screen scrolls the page down and the rail across to it. Coming back to
  Home (from another route, or a session) gives focus back to the element focused there last, if
  it is still there, else to the nav item. Skeletons hold
  still under Reduce Motion; nothing else moves.

The web page also shows the whole library's grid under the shelves; here that is the Library, one
press away (⌘2 or Browse the library).

## The game page

The web client's `/app/game/:id` (`game/GamePage.tsx`, `useGamePage.ts`, `parts.tsx`,
`StreamSettings.tsx`, `launchPlan.ts`, `related.ts`). Every rule is in `model/game.rs` (pure,
unit-tested in `game_tests.rs`), the page drawn by `game_view.rs` (a child of `screens.rs`).

- **The hero**: the app's wide art (else its cover, else its gradient and initials) under a
  scrim; Back (where the page was opened from, else the library); the name first, as on Home (the
  logo, its aspect kept in the 56-point box, only once it has loaded and is large enough to read);
  the facts line (the first two genres, the developer,
  the release year); **Play** and the heart; the stream settings line with **Change**; the note
  under it; "Last played yesterday · 11 h" for a title played before.
- **The settings line** names what Play asks for (`model::game::settings_line` over
  `model::launch_options::launch_plan`, the web client's `StreamSettings.tsx` and `launchPlan.ts`).
  The server's own pick for a launch with no profile is the app's pin, else the account's default
  (only while overrides are allowed), else the instance's, whichever the app's menu offers, else
  the recommendation. Where that pick streams cleanly here, Play is the library's and Home's one
  press (no profile, the web client's `oneClick`): the line reads "Default settings (chosen by the
  server at launch)" with the recommendation in the note ("The recommendation here is 1080p at 60
  fps."); when the pick is the account's own default it is named instead ("720p · 60 fps · 8 Mbps
  (your default)"). Otherwise the line names the selection Play sends ("1080p · 120 fps · 25 Mbps
  (codec chosen by the server)") and the note says whether it is the recommendation, a custom
  setting, a quality that may not hold up (amber), or nothing that can stream (red, Play off). A
  selection launched from the panel becomes this game's own on this Mac for the sign-in (a "This
  game" chip, "Your last settings for this game.", and **Use recommended (1080p · 60 fps)** beside
  Change); launching the default selection again forgets it. An admin's lock ("This game's
  settings are fixed by an admin.", "An admin has disabled user profile overrides.") turns Change
  off. While the menu (`GET /v1/me/profiles?app_id=`, core's `PlayerAction::LoadAppProfiles`,
  cached per app in `PlayerState::app_profiles`) or the profile preferences are out it reads
  "Checking this device…", and Play does not wait: it sends no profile, as a tile's Play does. A
  menu that did not load is "Not available" with Retry; preferences that did not load say so
  ("Play lets the server choose") with Retry; a menu with nothing on it is "Not available" with
  Change and Play off.
- **The launch options** (U6, Change; `model/launch_options.rs`, pure and unit-tested with the web
  client's cases, the panel drawn by `game_view.rs`; the web client's `launchOptions.ts`,
  `launchOptionRules.ts`, `useLaunchDraft.ts`, `LaunchOptions.tsx`): a modal sheet over the frame
  (1000 × 620 points), its head the game and the draft's resolution, frame rate, bitrate and codec
  ("Auto · HEVC" names what Auto lands on), then three columns:
  - **Codec**: Auto, then each codec the menu offers and this Mac decodes (H.264, HEVC; AV1 is not
    decoded here, so it is never a row), and Ultra-low latency (PyroWave) (OF2-P,
    `docs/spec/photon-pyrowave-webtransport.md`). That row follows the profile's `pyrowave`
    entry: enabled ("The lowest latency, on your local network") when the server says it is
    available, else disabled with the reason in this app's words and the server's code ("Your
    host's GPU cannot encode it (host_no_pyrowave)", "Your host does not offer it (no pyrowave
    entry)"), so the failing check (profile, host GPU or this device's report) is visible.
    Picking it keeps Auto's rate and resolution and launches
    with `pyrowave: true` and no codec; the session then streams over WebTransport, PyroWave
    decoded on Metal, and falls back to WebRTC on its own. While core's `WEBTRANSPORT_CLAIMS` is
    off the row reads "Needs WebTransport and a PyroWave decoder, which this app does not have
    yet". The hint under the column says what the choice buys, and for Auto what it lands on.
  - **Frame rate** and **Resolution**: every rate and size any codec offers stays listed; one the
    chosen codec cannot reach is disabled and says so ("Not available with H.264"), an ineligible
    row shows the server's reason in the person's words (from its code: "Your connection is slower
    than this quality needs…"; an unknown code falls back to the server's message), a risky row
    keeps its spec line, adds its reason and the Risky tag, and the recommended row the
    Recommended tag. Each row is priced at its own rate and size.
  - **The cascade** (`heal`): a codec keeps the rate and size where it has them, else the nearest
    rate and the recommended (else the tallest selectable) size; a size the rate cannot reach
    moves the rate instead.
  - **The foot**: the verdict for the draft (the server's reason when it gave one, else what it
    needs against the measured network, or that the network was not measured), **Set as
    default**, **Cancel** and **Play now**. Set as default makes the draft's profile the
    account's default (`PATCH /v1/me/profile-preferences`, core's `UpdateProfilePreferences`): it
    reads "Your default" at once, only the answer to the latest change counts, and a refusal puts
    the old default back and says so in the panel; a chosen codec is not part of a default (the
    hint says so). As on the web client's Account page, any profile on the menu can be the default,
    a risky one included. The web client keeps this on its Account page; here it is also in the panel.
    Play now waits ("Checking…") while the preferences Change asked for again, or a default, are
    out.
  - **What Play now sends**, through the launch guard (one launch at a time): the draft when it
    differs from Play's, else what Play sends. Auto sends its profile and no codec
    (`PlayerAction::Launch { profile_id }`); an explicit codec sends the profile and
    `stream.codec` (`LaunchWithCodec`, which core gates on a clean, decodable rung), and a risky
    row with an explicit codec goes as core's manual envelope (`LaunchManual`, where a risky
    verdict is a warning; core still refuses an ineligible rung or a profile the server caps). No
    microphone yet (U12). The panel closes on launch; the game's own settings change only once a
    launch was actually sent.
  - **Keys and controller**: modal, as the palette: focus enters on its Close; the arrows and the
    d-pad walk Close, the three columns (Up and Down within one, Left and Right across) and the
    foot, never the bar or the page; Tab and Shift-Tab cycle its own controls; Return, Space or A
    picks a row; Escape, B, Close, Cancel or a click on the scrim close it, and focus goes back to
    Change. A forced app pin the menu offers freezes the rate and size (the codec stays live).
- **Your history** (last played, total, sessions), **About** (the description, the genres, the
  credits the store gave: developer, publisher when it differs, release date, controller
  support), **More like this**: the library's games sharing the most genres that say something
  (Indie, Free To Play, Early Access, Casual and Massively Multiplayer do not), six at most, as
  Home's rail. The control API serves no popularity rank and no last session, so ties keep the
  library's order and the web client's Last session table is not drawn.
- **States**: the library loading ("Loading…", with Back), failed ("Your library didn't load", Try
  again), or without the app ("This game is not in your library", Back to library).
- **Refresh**: entering the page asks for its menu, the profile preferences and the play history,
  each at most every 10 s; the last answers stay on screen meanwhile. A session ending on the
  page asks for them again at once. A sign-out and a new sign-in start the throttles (and each
  game's own settings) over.
- **Keys and controller**: Play and the heart, then Change, then More like this's tiles, as
  rows (Back is the strip's: the page draws none); P plays from anywhere on the page. A fresh arrival (a tile, Details, the palette,
  a More like this tile) focuses Play (one press plays: Home → Details → Play is three actions).
  Back (the strip's, ⌘[, Escape, B) returns with focus on the element focused there last (the
  library tile the page was opened from, a More like this tile, the page's own heart), and a
  session ending gives focus back to Play. A route change right after a session ends (before the
  model followed that publish) follows the frame's return first, so Back from the page still
  lands on the tile; a return to the library or search restores its tile's focus.

Where this differs, on purpose: the web page reads credits, genres and related titles from
extras that wait for the play history; here they come with the library, so a slow or failed
history hides none of them. This client has no admin flag, so an admin sees the locks a player
sees (the server is the gate either way). The web client's logo readability check
(`logoInk.ts`) is not ported: a logo is drawn when the app has one.

## Artwork

The cache is core's (`core/src/artwork.rs`, feature `artwork`); this shell supplies where it lives
and the image type, and draws.

- **Fetch.** `GET /v1/artwork/<sha256>.<ext>?w=<96|320|480|560>`, unauthenticated, over its own
  `ControlTransport` to the runtime's server (same address and trust as the player's; its own
  client so an artwork failure is never the player's `last_failure`). Only a local artwork path
  is fetched; a `cover_url` written to point elsewhere draws the placeholder. The served width is
  the tile's width (at least 160 pt, `model::grid`) × the window's backing scale rounded up to
  the served set (`w=480` for a 187-pt tile on a Retina display, `w=320` at 1x); the image is then
  decoded down to the slot itself (374×561 at 2x, about 840 KiB).
- **Which rows.** The grid builds only the rows near its viewport (`model::grid`, The library,
  below); of those, the tiles on screen plus one screen's margin either way ask for their art
  (from where the grid's scroll container laid out last; the first 8 rows before any layout).
  The next 8 rows are prefetched, behind the visible ones, and each prefetch replaces the last.
  Every other tile shows its art only if memory already holds it, else its placeholder. A
  library larger than memory therefore settles rather than evicting and reloading forever.
- **Cache.** On disk under `~/Library/Caches/com.quasar.photon.gpui[.dev]/artwork` (debug builds:
  `PHOTON_ART_CACHE_DIR` instead; `photon-e2e` gives each run its own), one file per asset and
  served width, written atomically `0600` in a `0700` directory, never revalidated (the URL is
  content-addressed), least recently used evicted past 200 MiB (a failed write makes room and is
  tried once more; a directory that cannot be opened means memory only, remembered). The disk lock
  covers the index only, never a read, write or sync. Decoded images in memory, least recently
  used evicted past 96 MiB (about 115 grid tiles at 2x; the rows near the viewport stay well
  inside it).
- **Failures.** `400`, `404` and `410`, and a body that still does not decode on a second fetch,
  are no art for that key for the cache's life. Everything else (no network, `401`, `403`,
  `408`, `429`, `5xx`) retries after 5 s, doubling to 5 min, or after `Retry-After` on a `429` or
  `503`; the model wakes when the backoff ends, so a retry happens on a screen nobody touches. A
  panic while loading (a decoder bug) is no art for that key; the worker goes on.
- **Decoding.** The header is read first: more than 8192 a side or about 16 MP is refused before
  any pixel is decoded, and the decoder may allocate at most 64 MiB.
- **Threads.** Three cache workers read the disk, fetch, decode (`image`: JPEG, PNG, WebP; sniffed,
  since a scaled copy may be JPEG whatever the extension) and turn the pixels into gpui's
  `RenderImage` (BGRA). The UI thread only asks: `AppModel::tile_art` answers from memory or says
  "loading" and queues it (one fetch per key however often it is asked). While anything is on its
  way the model wakes every 16 ms and redraws when a load finished.
- **GPU memory.** An image a frame no longer draws, every image when the library leaves the
  screen or the server changes, and every image the cache evicts goes to `Window::drop_image`,
  which frees its atlas texture; drawn again, it is uploaded again.
- **Painted.** `AppModel::art_painted` is called from the frame callback after the frame that
  first drew a tile's image (README above, "Events and timings"). A frame presented after the
  library left the screen reports its paints but does not restore what the tiles showed.

Measured offline (`photon-e2e run smoke-offline`, fake-quasar on loopback, this Mac at 1x so
`w=96`; 11 of 14 tiles have art, 7 rows on screen report a paint): art on screen 24-33 ms after
the library's rows were painted on a miss (fetch, decode, next frame), 17 ms from a disk cache an
earlier run filled (`PHOTON_E2E_ART_CACHE_DIR`), and in the same frame as the library (0 ms) from
memory on a second visit. The council's target is under 300 ms on a hit.

## Design language

The look, motion and layout follow `docs/spec/photon-design-language.md` (on the
`docs/macos-gpui-plan` branch until it lands). What is built:

- **Tokens** (delta 1). `design/photon.tokens.json` adds what the web base has no notion of:
  `beam-fallback` / `glow-fallback` (the brand accent when there is no art), `play-fill` /
  `play-ink`, `glass-fallback`, `stage-scrim`, each for the dark and the light theme; the motion
  tokens (`dur-press` 90, `dur-micro` 150, `dur-fade` 250, `dur-surface` 360, `glint` 1200 ms;
  `ease-out` = photon-out `cubic-bezier(.2,.85,.25,1)`, `ease-in` `(.4,0,1,1)` at 0.6 × the
  arriving duration; `focus-scale`); the beam, glow and stage measures; the type faces; the form
  scale profiles (desktop, pad, phone, TV). `build.rs` writes them, with the base, to
  `tokens.rs` (dark, the default, plus everything theme-independent) and `tokens_light.rs`;
  `design.rs` includes both (`design::tokens`, `design::tokens::light`) with the curve
  evaluator and the form scale. Views read `theme::{color, len, ms, ease_out, …}` over these;
  a value the web base has no token for is added to `design/photon.tokens.json` (so other
  shells read it too) and named by role in `theme::metrics` / `theme::loader`, never written as
  a number in a view. `scripts/check/check-photon-view-literals.py` (run by
  `scripts/check/check-design-tokens.sh`) scans the views, `view.rs` and `elements.rs` and fails
  on a colour (`rgb(0x…)`, `color(0x…)`, gpui's named colours), a length (`px(N)` other than
  0–2 pt hairlines, the kit's numbered sizing, `text_*()`, `border_N()` thicker than 1), any
  float literal other than 0.0 and 1.0 (radii, angles, opacities, literal arithmetic), a
  duration, or a view-local numeric `const`; it stops only at a `#[cfg(test)] mod`.
- **One Play**. `play_view.rs` is the only Play: `play-fill` / `play-ink`, `t-lg` 500, 44 points
  high (`play-h`), the `r-md` radius, a leading play glyph; Home's hero, the game page and the
  launch options panel's Play now all draw it (`play_body`, in the control each needs). Busy
  ("Starting…", "Checking…") drops the glyph and takes no press; off is the `surf-control` fill.
- **One selected look** (§3.2). The neutral `surf-control` surface, the strong text and a ✓: library segments and chips, the A–Z index, launch-option rows (the check is a `play-fill` disc), the HUD's Display and layout choices. Brand violet is not a fill (the avatar is neutral too); kickers are `text-3` everywhere. The strip has no ⌘-digit hints (the Go menu lists them); compact, its destinations are `glyphs.rs` icons at the avatar's size in `text-2`. Palette rows name the game's source ("via Steam", "Manual", "Desktop").
- **Mixed lines**. Mono is for figures only (numbers and their units); words, codec names
  ("Auto", "H.264", "Ultra-low latency (PyroWave)") and "today" are the body face.
  `design::face_runs` splits a string into word and figure runs and `theme::mixed` draws them as
  one text element ("1920×1080 · 20 Mbps at 60 fps"); punctuation around a reading (`(15 Mbps),`) stays in the body face. The unit is spelt `Mbps` everywhere.
  Kickers are uppercase 600 (`theme::kicker`); no view uses a weight above 600.
- **Contrast**. `design.rs` tests hold the text token pairs to WCAG 2 AA (4.5:1) on the surfaces
  they are set on, both themes: `text-2` and `text-3` on the options panel and the canvas, a rail
  tile's lines, and a disabled launch-option row's reason. A disabled row dims its label, tags and
  check only; its reason stays at full opacity in `text-2`.
- **Faces**. Sora (headings, kickers, titles), Geist Mono (figures, tabular) and Michroma (the
  wordmark only) are bundled in `resources/fonts` (versions, sources and sha256 in
  `docs/licenses/fonts.md`, OFL texts beside it), loaded into GPUI's text system by
  `theme::load_fonts` from `Photon.app/Contents/Resources/Fonts` (staged by
  `photon-macos-app.sh`) or, unbundled, from `resources/fonts`. Body text is the platform UI
  face. Only the type tokens (`FACE_*`) name a face. The snapshot renderer fails if a bundled
  face is not loaded.
- **Art accent** (delta 2). Core's `art_accent::ArtAccent` (§3.1: 32 × 32 OKLCH histogram, 12
  hue buckets weighted by chroma, brand fallback under 8 % colourful pixels) is computed by the
  artwork cache's worker when an image is decoded, from a strided sample (2 × 2 per grid cell,
  about 4 000 reads whatever the image's size), and kept with it (`ArtworkCache::accent`, same
  key; a key not held at its slot after a resize or an eviction answers with the same asset's
  accent at another held slot, so the beam does not flip to the brand's while the new size
  loads). `AppModel::art_accent` reads it; `ArtSet::accent` carries the subject's (Home's hero, the
  game page's and the loader's game) to the screens. `design::beam` / `design::glow` turn it
  into colours, falling back to `beam-fallback` / `glow-fallback`; a unit test holds every hue's
  beam to 3:1 on the canvas in both themes. The canvas glow (`theme::glow_layer`, a soft point
  shadow since GPUI has no radial gradient) is drawn from it at the content area's top-left.
- **Beam** (delta 3). The focus ring is the beam's ring form (`theme::beam_ring`): a 2 pt line
  in the beam colour 2 pt outside the focused element, with a 12 pt bloom at alpha .35 (masked
  to the outside of the ring, since GPUI's drop shadow fills its box); with Increase Contrast or
  Reduce Transparency (`theme::HighContrast`, read from `NSWorkspace` at launch and whenever the
  window becomes key) the bloom is off and the line 3 pt. The lit destination in the bar carries
  the underline form (`theme::beam_underline`) instead of a fill. Only the beam's forms read it:
  `theme::beam_readers_tests::only_the_beams_forms_read_it` scans the views, `view.rs`,
  `elements.rs`, `snapshot.rs` and `design.rs` (reads across lines, any `fn` prefix) and fails
  on any other reader. A 1 pt keyline in the canvas colour (`beam-keyline`) runs along both sides of the
  line, so the ring holds 3:1 over art too (`design` tests: every hue against the canvas, and
  every fixture image's accent against the keyline, both themes); `Beam::new` takes the
  appearance. The snapshot renderer (only it records rings: `snapshots` feature) fails a fixture
  that draws more than one ring, a ring off the focused element, or any ring with nothing
  focused.
- **Stage** (delta 4). Home's hero and the game page's are stages (`home_view::stage`): the wide
  art bleeds to the window's top and sides, under the strip (the strip is laid over the page on
  every route; pages without a stage start below it), lit from the left by the 118° scrim
  (`stage-scrim`, `surf-canvas` at .92, to clear at 62 %) and faded into the canvas over the
  bottom 96 pt. The block sits at the bottom left, at most 440 pt wide: kicker, logo (≤ 56 × 320
  pt) or the name in `t-display` Sora 600, facts, Play and the secondary action. Heights come from
  `design::stage_height`: Home 56 % of the window (320–620 pt), a game page 62 % (360–680 pt).
  The stage is an art surface and is dark in every theme, like the session surfaces: Home's hero
  (featured, welcome and loading) and the game page's stage are built under
  `theme::dark_surface`, so the scrim, the top fade, the bottom fade, the block and its actions
  draw their dark values, and the ring on Play is the dark beam (`Ui::beam` follows the drawing),
  which holds 3:1 against the dark keyline. A light theme changes the browse chrome (the strip once
  it is over the page, the pages, the cards), not the stage. In light the bottom fade still fades
  the art into the dark canvas, and the stage ends on a straight seam against the light page:
  fading into the light canvas instead would lighten the ground under the block's light text at
  the stage's bottom. The strip, clear over a stage at the page's top, is drawn dark with it;
  `home-loaded-light` and `game-loaded-light` show both;
  `HomeLayout::of` takes it so focus scrolling agrees, and reveals allow for the strip over the
  page's top. On the game page Back sits below the strip and the settings line, its note and
  the history line follow the stage. Home's focus lands on the stage's Play as soon as it is
  drawn, once per visit (`AppModel::take_focus`); the offline `home` scenario checks it
  (`focus_on_stage_play`). The placeholder gradient now uses the one angle, 118°.
- **Strip** (delta 5). One bar (`screens::bar`), laid over the page: Back, the PHOTON wordmark
  (Michroma, `theme::wordmark`), the destinations with the lit one's beam underline, the search
  field (`frame.search`: opens the palette, as ⌘K; centred in the window at every width, owner
  review 2026-11-25: the strip is three columns, the two sides sharing what the field leaves
  equally, each side's spare room the title bar) and the account avatar (`frame.account`),
  whose menu holds the identity, Change server and Sign out (`frame.change-server`,
  `frame.sign-out`; Back, Escape or B closes it, focus back on the avatar; a route change closes
  it). There is no sidebar and no other server switch. Over a stage at the page's top the strip
  is clear (the stage's top fade, `stage-top-scrim` over 112 pt, keeps its labels on a scrim);
  once the page scrolls under it, glass (blur and tint, `theme::glass_faded`) fades in over
  `dur-micro`; over a page with
  no stage it is the opaque `surf-chrome`. The window's minimum is 720 pt and the full strip
  measures 990 pt with its search field at full width (`strip-full-w`, from the snapshots), so
  the spec's 720 pt cannot be the threshold: as the window narrows the search field shrinks from 240 to 140 pt
  (`design::strip_search_width`), and below 890 pt (`design::strip_compact_below`; the width
  comes from `theme::Viewport`, set by the app when it changes) the strip goes compact: the
  destinations are glyphs, the wordmark and hints go, and the search field is the magnifier
  glyph alone. The account avatar and the leading inset
  (clear of the traffic lights) hold at every width. ⌘1–4, ⌘K, ⌘[ and the controller's bumpers
  are unchanged. The menu closes on Escape/B (focus back on the avatar), ⌘K, its items, focus
  leaving it, the window losing key, a click outside, and a route change. Snapshots:
  `frame-account-menu`, `home-strip-w720`, `home-strip-w800` (compact), `home-strip-w900`
  (full, search shrunk); a `-wNNN` fixture is drawn in a window NNN points wide.
- **Glass** (OF-C, 2026-11-25; replaces the 2026-11-24 "no blur" finding). Real backdrop blur,
  §3.1's 22 pt at saturate 150 %, behind every glass surface: the palette, the HUD's pill, bar and
  shelf, the strip once a page scrolls under it, the launch-options panel, the toasts (loader
  toast and session summary). One function draws all of them, `theme::glass(level, radii)`
  (`src/glass.rs`; `theme::glass_faded(level, radii, opacity)` for the strip's cross-fade), which
  returns the surface as a `Div`: rounded, `glass-border` hairline, blur, tint, top edge. Callers
  lay it out and add children; they do not set its background or radii. Levels: `Surface`
  (`glass-tint`, the web's `glass-strong`) and `Hud` (`glass-hud-tint`, the web's `hud-glass`).
  Tokens (`design/photon.tokens.json`): `glass-blur` 22, `glass-saturate` 1.5, `glass-edge-w` 1,
  colours `glass-tint`, `glass-hud-tint`, `glass-edge` (`glass-highlight`) in both themes.

  **Decision: (c), both paths, no fork change.** The probe of 2026-11-24 was right that `Styled`
  has no backdrop filter, but the fork already has the primitive approach (a) needs: an
  embedder custom draw (`window.paint_custom`, `gpui_apple::custom_metal::MetalCustomDraw`), which
  the Metal renderer calls in scene order with its command buffer and drawable. So:
  - **Over what GPUI draws** (palette over browse, strip, launch panel, toasts): a custom draw
    (`src/platform/macos/glass_metal.rs`, shader `src/platform/macos/glass.metal`, compiled at
    run time). At its place in scene order the drawable holds what is behind the surface; it copies that rectangle plus 3σ of
    margin out, box-downsamples it by a power of two (8 at 2x), runs a two-pass Gaussian, then
    composites the saturated blur, the tint and the top edge back inside the rounded shape. A
    surface an ancestor clips (`overflow_hidden`, a scroll view) is drawn only where the content
    mask shows it, with the whole surface's shape (`Style::clip`; `tests/glass.rs`).
  - **Over the stream** (the HUD, the capture hint): GPUI's drawable is clear over the picture
    (the video is a view below GPUI's, `video_host`), so there is nothing for it to blur. A glass
    surface inside the shown video's region (`glass::set_video_region`, set before each paint)
    skips the Metal blur and draws only its tint and edge; after each paint the app puts an
    `NSVisualEffectView` (within-window blending, HUD material, dark) between the video view and
    GPUI's at each one (`src/platform/macos/backdrop_host.rs`), with the surface's opacity as its
    alpha. The blur radius and saturation there are the system material's, not the tokens'. The views move in
    step with GPUI's frame: a paint stages their frames, and a hook draw in the same frame applies
    them on the main queue from the command buffer's scheduled handler (GPUI presents from the
    GPU, not in the main thread's Core Animation transaction); a stage its frame never ran is
    applied at the next paint. Resizes, dock-edge changes and a full screen Space move restage
    through the same path (every frame recomputes the frames from GPUI's bounds). One corner
    radius per view: a surface whose rounded corners differ gets the largest (none here does).

  **`framebufferOnly`.** The blur reads the drawable, which needs `framebufferOnly` off on GPUI's
  `CAMetalLayer`. That costs the layer Core Animation's direct-to-display path and the GPU its
  lossless framebuffer compression, so the app turns it off only for frames that paint blurred
  glass and back on otherwise (browse with no glass, a stream with no HUD or only backed glass,
  the solid look), setting it after each paint (`glass_metal::set_readable`; retried at the next
  paint while GPUI's view has no layer). The first frame a surface appears in may still get a
  framebuffer-only drawable; that frame draws `glass-fallback`, the next the blur. The scratch
  textures are dropped at the first paint 5 s after the last blur (sign-out, a session with no
  HUD).

  **Determinism.** The Gaussian weights are computed on the CPU and handed to the shader, and the
  glass library is compiled with fast math off, so GPUs differ only in rounding. Every screen is
  compared with ±1 per channel by the gate and the regen script (`photon-snapshots --near-pixels`):
  glass rounds apart most, but plain screens' antialiasing can move a pixel by one level too. The
  renderer still lists the glass screens in `glass.list`. The renderer prints the GPU and macOS version it drew on.

  Neither path needed a toolkit change, so nothing goes upstream for it; the fork's custom-draw
  hook is the upstream contract this relies on. Increase Contrast or Reduce Transparency: no blur,
  the tint opaque (`design::paint`). iOS and tvOS draw `glass-fallback` (the custom draw is the
  macOS Metal path's; `apple-mobile` has not wired it). A shadow on a glass surface is the
  caller's and GPUI draws it under the whole box, so it darkens the backdrop slightly. The draw
  cache is least-recently-used by frame and never drops a draw the current frame painted, so a
  long fade cannot lose a surface for a frame.

  **What stays a plain tint.** The tile chrome (the heart and the caption chip on a cover) is
  `glass-strong` without the blur: inside the scrolling grid a custom draw takes the grid off
  GPUI's scroll tile layer and would run one blur per visible tile per frame, and under a 28 pt
  chip the blurred cover reads as the tint. The HUD shelf has no inner panel (README, "The HUD":
  Compact).

  **Cost** (2026-11-25, Mac mini, 3840×2160 drawable at 165 Hz, `dev-app` build, offline stack,
  `PHOTON_GLASS_BENCH=1`, 5 s windows the window stayed key in): palette open over the library
  grid scrolling every frame, frame interval p50 6.06 ms, p95 6.4 to 7.8 ms; GPU time per frame
  p50 2.9 to 3.1 ms against 2.4 ms with `PHOTON_GLASS=off` (the blur costs about 0.6 ms). HUD bar
  over the moving test card: 825 frames in 5 s (165 Hz), p95 6.1 to 7.6 ms, no frame later than
  1.5 refreshes; the video's own present interval p50 and p95 16.67 ms (60 fps), as with the blur
  off. Frames this Mac's other load delayed showed alike with the blur on and off. After the
  review round (CPU weights, fast math off, `framebufferOnly` per frame, HUD glass backed by the
  system view only), the same Mac at 1920×1080 and 60 Hz: palette 300 frames per 5 s, p95 18.4
  ms, no late frame, GPU p50 0.90 ms; HUD bar over the test card p95 17.9 ms, GPU p50 0.36 ms
  (the HUD no longer runs the Metal blur over the picture).

  **Measuring it again.** `PHOTON_GLASS_BENCH=1` (automation builds) makes every frame ask for the
  next, scrolls the library grid up and down by 6 pt a frame, slides the offline stack's test card,
  and every 5 s logs `photon: glass-bench t=… blur=… frames=… interval_ms p50/p95/max late=…
  gpu_ms p50/p95/max` (GPU time from the command buffers, timed by a probe draw painted in every
  frame, blur or not). `PHOTON_GLASS=off` draws the same without the blur. The fake engine
  presents nothing, so `fake-engine` builds put a test card of coloured squares in the video
  layer (`video_host::test_card`) for glass over the picture to blur.

  **Evidence.** The snapshots draw the GPUI path (`library-palette`, `options-*`, `frame-toast*`,
  `frame-summary*`, `hud-*` over the snapshots' flat picture). The offscreen renderer cannot
  capture the `NSVisualEffectView` over the picture (it is a Core Animation view, not GPUI's
  drawable); a real window can: `photon-e2e`'s `hud-02-bar` screenshot in a `smoke-offline`
  bundle shows the HUD over the blurred test card. `tests/glass.rs` checks the blur in the
  headless renderer: hard stripes smooth under the panel and hard beside it, the backdrop visible
  through the tint, and Reduce Transparency solid.
- **Light theme and the system settings** (delta 12). Views still name the dark tokens
  (`theme::color(tokens::SURF_PANEL)`); `theme::color` draws what `design::paint` makes of it for
  the frame being built (`theme::Drawing`, a UI-thread value `theme::sync` sets at the top of
  every render). In light that is the token's light value (`design::light_of`, through a table
  `build.rs` writes: a dark value the view drew as it is maps to its light value, one whose alpha
  the view replaced to the light rgb at the view's alpha). Every dark value stays exactly the
  base's or the overlay's, so the dark snapshots do not move. A dark value shared by tokens whose
  light values differ (`surf-raised` / `pop-bg`, `core` / `ink-0`, `fg-strong` / `play-fill`)
  names one of them in the lookup: the overlay's `light-prefers` (`play-fill`, `play-ink`, the
  ones the views name) first, then base before overlay, opaque before translucent. The others are
  listed in `tokens::SHADOWED`, and `design::tests::no_view_names_a_shadowed_token` fails on a
  source that names one other than through `theme::color_pair(dark, light)` (the palette's
  `pop-bg` is drawn so). `glass-border` follows `line-2` in light (alpha .14 for .12) rather than
  being shadowed by it. The beam and the glow, already made
  per appearance by `design::beam` / `design::glow`, take `theme::raw`. The web client's
  dark-only game-page ink (`d-ink*`, `d-glass*`, `d-danger`) follows the regular roles in light
  (`light-follows` in `design/photon.tokens.json`). The person's theme is
  `design::ThemeChoice` (`System`, the default, `Dark`, `Light`; `name()`, `label()`), held in the
  `theme::Preference` global and set with `theme::set_preference(cx, choice)`. `theme::sync(cx,
  system, session_surface)` resolves it against the window's appearance (`Window::appearance`,
  observed, so a system switch redraws), draws `Screen::Session` dark in every theme (the loader,
  the stream, the HUD, the failure cards) and every other screen in the resolved appearance, and
  swaps the kit's `Theme` (`kit_theme(appearance, contrast)`, a `ThemeVariant::Light` theme from
  the light values) only when that changes; `theme::appearance(cx)` (the beam's) is the
  effective one. The iOS host follows the system too; tvOS stays dark. Increase Contrast and
  Reduce Transparency are read separately from `NSWorkspace` (`theme::HighContrast`, at launch and
  whenever the window becomes key): either turns the bloom off, the beam 3 pt and glass (`glass*`,
  `glass-fallback`, the HUD's and the strip's) into its opaque surface; Increase Contrast also steps
  `line-faint`, `line`, `line-2`, `border` and `glass-border` up to `line-contrast`, an overlay
  token at 3:1 against the canvas and a panel in both themes (`line-3`, the first choice, holds
  about 2:1 dark and 1.6:1 light). Either setting changing while the app is in the background is
  read when the window becomes key again and redraws it.
  Reduced motion, audited site by site: the skeleton pulse (Home, a library tile), the strip's
  glass fade, the capture hint's and the handoff's fades are opacity, which gpui draws still under
  `reduce_motion` (an instant change, within the `dur-micro` cap); the loader's glint travels, so
  it rests when `theme::motion_reduced()`. There is no focus scale, HUD dock or toast animation.
  `theme::motion_audit_tests` fails on an animation site not on its audited list, and on one that
  moves or scales without reading the setting. `design` tests hold the light pairs: `text`,
  `text-2`, `text-3` at 4.5:1 on the light canvas, panel, raised and control surfaces and the
  glass fallback over black, white and the canvas; the light beam 3:1 for every hue on the keyline
  and those surfaces; Play's light pair (white on `text`). Both themes: `accent-text` on the
  canvas and a panel, and each status's text (`danger`, `success`, `warning`, `info`) on its `-bg`
  and on a panel, 4.5:1; the kit input's placeholder (`text_muted`, mapped to `text-3`: `text-4`
  held 3:1, and a placeholder here names what the field takes) on the canvas, a panel and a
  control, 4.5:1; a disabled Play (`text-2` on `surf-control`), 3:1; `line-contrast`, 3:1. A kit
  button disabled with `Button::disabled` (Sign in, Account's fields) is the kit's opacity .5
  over the whole control: 2.6:1 dark, 1.9:1 light, held to that floor and left to the kit
  upstream. The person's theme is set at the top of each render (`theme::set_preference`, which
  asks for no redraw; the act that changed it already does). Every screen is drawn light by the
  gate; the key screens' light files are committed (below).

## Couch mode

Design language §7.4 (owner answer 4): a controller and full screen mode that runs the TV layout
of §4 over the same model and views. The rules are `model/couch.rs` (GPUI-free, unit-tested), the
model's calls `model/couch_ui.rs` (`couch_tests.rs`).

- **Not under a session.** While a session, its loader or a failure card holds the window, Couch
  mode neither starts nor ends (`AppModel::couch_held`): View > Couch Mode reads "Couch Mode (not
  during a session)", greyed, and ⌃⌘C, the pilot's act and `set_couch` do nothing. While input is
  captured the chord never reaches the UI: core's router sends it on with every key but ⌘Q.
- **On or off for the run**, never kept: a full screen Couch mode entered is not written as the
  window's state either (`AppModel::kept_fullscreen`), so a quit in Couch mode opens windowed. a launch starts with it off, so no saved state (and no
  e2e run) depends on it.
- **In**: View > Couch Mode (⌃⌘C, checked while on), Account > Appearance's **Couch mode** switch
  (`account.appearance.couch`), a controller's Home button, the pilot's `couch` act.
  **Out**: the same menu item, chord and switch, and Back at Home's root, which in Couch mode opens
  "Leave Couch mode?" (`couch.leave`, focused, and `couch.stay`; modal, B or Escape is Stay), once
  nothing over the page (the launch options, a dialog, the account menu, a toast) is left for Back
  to close. Home (Guide) waits while the palette, a dialog, the menu, a toast or the prompt is open.
  The keyboard and the prompt go as soon as their field or Home's root does (a screen or route
  change, a sign-out). The
  TV form's Back there exits to the system; a desktop app does not quit from a stray Back.
- **Entering** lays the screens out as the TV form (`AppModel::layout_form`; the words stay this
  Mac's, `AppModel::form`), draws them dark (`AppModel::theme_choice` reads Dark while on; the
  person's choice is never overwritten) and puts a windowed window in full screen through U11's
  follow, as a person's toggle, so a launch's full screen never undoes it. **Leaving** gives the
  device's form and the person's theme back and takes the window out of the full screen Couch mode
  entered; a full screen the person had before, or made again after leaving it by hand, stays.
- **The Home button rule.** GameController reports Home (`buttonHome`, W3C 16) as a plain press;
  no long-press is exposed. Photon asks for its presses while in front
  (`preferredSystemGestureState` disabled, `gamepad.rs`), otherwise macOS keeps it for Launchpad.
  Outside a session a press enters Couch mode, and in Couch mode goes to Home's page. While a
  session is on screen the UI reads no pads: Home reaches the game as W3C 16 and the HUD keeps its
  own summon (Start held), so Home never toggles Couch mode mid-session (nor on the loader).
- **The TV layout on the same views.** Every length a view draws goes through `theme::len`,
  which multiplies by the frame's layout scale (`theme::Layout`, set at the top of each render by
  `theme::sync_layout`, which also scales the window's rem and swaps the kit's design system, so
  kit controls and type grow with it). The desktop form's scale is 1.0 (every snapshot is
  unchanged). The TV form is laid out for its 1920 × 1080 canvas at scale 1.93 (§3.1) fitted into
  the window (`design::layout_scale`: 1.93 on a 1920 pt wide display, the smaller ratio
  otherwise, so a smaller Mac keeps the TV's proportions; body text is the TV's 29 pt on its
  canvas), never below the legible floor `tv-scale-floor` (1.2): a window made small after
  leaving full screen stays readable and stays in Couch mode (chosen over leaving Couch mode with
  full screen, which would undo the person's mode for a window move). The model's geometry stays in token points: measured bounds and scroll offsets come
  back through `theme::unscaled`. The TV profile's canvas values are over its scale
  (`design::tv_points`): the library has six fixed columns with the 40 pt gap
  (`model::grid::Fit::Tv`, the focus map's columns too), the page has the 80 / 60 pt
  overscan-safe margins (`screens::Chrome::couch`, which also lets arrow keys move focus on every
  screen) and the ring is the beam's 4 pt (`design::beam_width`).
- **The TV strip** (§4): shown while focus is in it or on the page's first row; otherwise drawn
  as the lit destination's name alone (`Ring::strip_faded`, `view::strip_faded`), still laid out,
  so Up brings it back.
- **No pointer.** The pointer hides on entering and at every controller input
  (`NSCursor setHiddenUntilMouseMoves`); a mouse move shows it again until the next controller
  input, and the layout stays the TV's. The ring shows from the start. The views draw no hover
  style in the TV layout (`theme::PointerHover`); the kit's own controls keep theirs.
- **The on-screen keyboard** (`model/keyboard.rs`, GPUI-free; `model/keyboard_ui.rs`;
  `keyboard_view.rs`). In Couch mode A on a text field (the address, the e-mail and password, the
  library's search, Account's fields) opens a keyboard over the screen instead of the caret, and
  Y opens Search with it already on the palette's field. Outside Couch mode a controller's A
  does the same on every desktop text field, and A on the strip's search field opens the palette
  with the keyboard on its field (council round 1: a pad has no keys to type with); a click
  still puts the caret there (`AppModel::pad_activate`, `sign-in-keyboard`). A grid: the digits, three letter rows
  with `@ . - _`, a symbol layer, and Shift, `#+=`, Space, Delete, Close keyboard (the text kept as
  typed, nothing submitted), Done; the d-pad or stick walks
  it (wrapping), A types the key under the cursor (it wears the beam's ring, `osk.key`), B deletes
  and closes when there is nothing left, X is a space, Y is Done, LB Shift (one letter), RB the
  symbol layer, Guide closes (the hint says so); Escape closes and a hardware key types as it is. Every key is a button with its
  name for VoiceOver, and the text line says the field and its text (a password's length only).
  Account's rename field starts from its draft. Every change goes to the field
  through the call its keystroke makes, so search filters as it is typed. Done submits where
  Return would (the address; the password signs in; the e-mail goes on to the password; the rename
  dialog and a described text setting save). A
  password is drawn masked as its field is, the keyboard's `Debug` and the pilot's `keyboard` give
  its length only, and nothing typed is logged. Modal: its key context takes the keys, the UI's
  pad poll gives it every press. Leaving Couch mode closes it, the text as typed.
- **Not yet**: the TV's focus scale (1.08): GPUI has no element transform, and growing the
  focused tile would move its neighbours, so the ring alone marks the target, as on the desktop.

## Toolkit components, keyboard, and what is hand-built

Components from `gpui-ui-kit`: `Input` (address, email, password; the password is masked by the
kit's `password(true)`), `Button`, `Card` (panels, library rows, the session overlay), `Dialog` (certificate review), `MetadataList` (the offer's
subject, names, expiry), `EmptyState` (library status), `FocusTrap` (forms).

Keyboard (`tests/keyboard.rs` drives it with simulated keystrokes):

- Tab / Shift-Tab cycle the fields and buttons of a form (kit `FocusTrap` over the kit inputs'
  and buttons' focus handles) and the two buttons of the certificate dialog (kit `Dialog` trap).
- Return submits the focused form. It is a key binding in the `PhotonForm` context
  (`screens::bind_keys`) because the kit's `Input` does not report Return separately from losing
  focus.
- Return in Account's rename field and in a described text setting is that field's Save
  (`kit::Field::on_submit`): the key going down, not the repeats that the platform marks. X11 marks
  none (#413), so there a held Return opens and closes the rename dialog in turn. Save on a name that
  is shown and was not refused makes no request; one that the server refused is sent again.
- Space (or Return) on **Remember password** toggles it; it does not submit.
- Tab cycles **Remove** / **Cancel** in the remove dialog; Escape cancels it, from anywhere in it
  (same `PhotonDialog` binding as the certificate dialog).
- Escape backs out of the certificate dialog, from anywhere in it. Also a key binding
  (`PhotonDialog`): the kit's dialog only handles Escape while its container, not a button, has
  focus.

The frame (`PhotonFrame` context, `screens::bind_keys`; `tests/frame_keys.rs`):

| Keys | Does |
|---|---|
| ⌘1 / ⌘2 / ⌘4 | Home / Library / Account (Account has no strip item: the avatar menu's Account settings) |
| ⌘3 / ⌘K | Search: ⌘3 focuses the strip's search field (Return there opens the palette); ⌘K opens the palette with its field focused, and closes it again. The Search page itself: the palette's "Go to Search" row, or "Search page" under a query that matched nothing (the query goes in its field), or Go > Search Page |
| ⌘[ or Esc | Back |
| ⌘] | Forward |
| Arrows | Move focus by the spatial rule (`model/spatial.rs`): along the bar, down the page, Up from the page's top to the lit nav item |
| Return or Space | Press the focused control |
| Tab / Shift-Tab | Next / previous control in reading order: the strip, then the page, then a toast; with the account menu open, its items follow the avatar, before the page. The strip and the menu are a gpui tab group that sorts before the page's (`screens::STRIP_TAB_GROUP`): gpui inserts tab stops at paint, where the strip, painted over the page, comes last. Which control a screen focuses when it opens is unchanged |
| F / P or ⌘Return on a tile | Toggle its favourite / Play it (a rail tile: P or ⌘Return) |
| Escape in the search field | Clear it (Left and Right move the caret there, not focus) |

The palette (`PhotonPalette` context): Up / Down (and Tab / Shift-Tab) move the selection, Return
goes where the selected row goes and closes it, Escape or ⌘K closes it. Focus stays in the
field; the selected row carries the beam while the keyboard or a controller drives it (the
renderer counts it as the field's ring, `elements::rings_for`), the control tint under the pointer.

A controller, while no session plays and the window is key (`model/ui_input.rs`): d-pad or left
stick moves focus as the arrows do (a held direction repeats after 400 ms, then every 110 ms), A
(Cross) presses, B (Circle) goes back, LB / RB step to the previous / next strip item (Home,
Library, Account: the Search page has no item, so they step over it). Spec §4's three more:
**X** (Square) Plays the focused game: a library or Home tile, a More like this tile, the hero, or
the game page's own controls (the page plays what its settings line says, as P does); nothing on
anything else, in the palette, or on a build that cannot play. **Y** (Triangle) goes to Search:
the palette opens, as ⌘3 and ⌘K do. **Menu / Start** opens the focused game's actions: the app has
no tile menu, so it is the one action A (Details) and X (Play) do not already cover, the favourite
heart, on a tile, the hero, or the game page; again to undo it. X, Y and Menu are positions, not
labels: the A/B swap leaves them. A press still held when the frame appears (B from the game) does
nothing until it is let go. The A/B swap is `UiPad::swap_ab`: Account > Input's "Swap A and B in
menus (this Mac)" and the HUD's Input pane set it, and it is kept on this Mac (off by default). A controller's moves draw the focus ring as a key does; a
click hides it.

The two forms before the frame are driven by a pad too (`model/pad_actions.rs`; outside Couch
mode typing stays the keyboard's, Couch mode has its on-screen keyboard, above): their fields and buttons are one
column in drawing order (`elements::focus_map`), and the d-pad or stick walks it (Up and Left to
the previous control, Down and Right to the next). A on a button presses it as a click does, on a
field puts the cursor in it, on Remember password ticks it. B is the form's Back: Sign in's
Change server, the address form's Saved servers (when there are some; otherwise nothing), the
certificate dialog's and the LAN warning's Back. Escape does the same on every one of them
(`Cancel` in the `PhotonForm` context). The saved servers list and its remove confirmation are
the same column (B cancels the confirmation, which opens on Cancel). The "not remembered" alert's
Close is a real button: Tab and the d-pad reach it, and it wears the ring. Opening the launch
options focuses the selected row (else Play now), not Close; Back to the Search page lands on
its field.

The focus ring is the screens' own (`screens::Ring`), on every button of every screen (fields and
checkboxes keep the kit's focus style): the accent token, outside the focused
control as the web client's `:focus-visible` outline, drawn after a key or a controller's move
and not after a click. It is drawn from the focus map rather than from GPUI's focus-visible state,
because a controller moves focus without a key event. Which element is focused is asked of each
spot's focus handle (`view::focused_in`): `Window::focused_element_id` answers `None` for an
element of a view whose prepaint was reused (the fork's `reuse_prepaint` does not copy the
element-focus registry); to report upstream. On first showing the frame, focus goes to the lit
nav item, so the shortcuts work at once.

Still hand-built, because the kit has nothing that fits: the problem and warning boxes (the kit's
`Alert` does not wrap long messages, which cuts off the LAN acknowledgement), the type scale (kit `Text` sizes are not
the `t-*` tokens), the monospace fingerprint block (kit `Code` uses the UI font family), the title
bar that clears the traffic lights, the library's grid, tiles, segments, chips and index (the kit
has no windowed grid, and its `ScrollArea` needs a fixed height; the segments and chips need the
bar items' selected state and element-id accessibility), and the palette (the kit's
`CommandPalette` keeps its own query and results, where these are the model's).

Known differences from the old hand-built widgets: the kit input has caret movement, selection,
mouse placement and undo (per its docs and source; only typing, Tab, Return and Escape are
tested here), which the old field lacked. Return in a kit input
blurs it, so a refused address re-focuses the field explicitly. Kit controls use the kit's own
sizes, not the `control-h` token.

## Screen snapshots

Every screen from fixed state to a PNG, with no real server and no window server session:

```sh
cd shells/photon
cargo +1.100.0 run --locked --features snapshots --bin photon-snapshots
# options: -- --out DIR      (default ../../docs/evidence/gpui-screens)
#          -- --only NAME    (substring of a fixture or file name: --only sign-in-empty draws
#                             both themes, --only sign-in-empty-light the light one; naming a
#                             light file draws it even for a screen whose light is not committed)
#          -- --all-light    (light for every screen, not only the key screens)
#          -- --list         (print the file names a run writes, drawing nothing)
#          -- --same-pixels A.png B.png   (exit 0 when the two decode to the same pixels)
#          -- --near-pixels A.png B.png   (the same within ±1 per channel: the gate's comparison)

# the committed set, keeping the base ref's bytes for every PNG within ±1 per channel of it:
scripts/dev/photon-snapshots-regen.sh        # from the repo root; PHOTON_SNAPSHOT_BASE=<ref>
```

What is committed in `docs/evidence/gpui-screens`: every screen dark, and light only for the key
screens (`snapshot::committed_light`): `home-loaded`, `library-loaded`, `game-loaded`,
`options-default`, every `account-*` section and dialog, `sign-in-empty`, `add-server-empty`,
`servers-list`, and one loader (`loader-step-2`) and one HUD (`hud-bar`), which show the session
surfaces stay dark. That is what the renderer writes with no flag: 123 dark and 24 light, 147
PNGs (about 103 MiB; the set of every screen in both themes was 224 PNGs, 191 MiB). The gate
draws the full set, every screen dark and light, into a temporary directory and checks it there
(below), so every screen exists in both themes without committing them all. The encoding is
deterministic: a screen drawn twice is the same file, which the gate checks on a few screens.
`scripts/dev/photon-snapshots-regen.sh` renders the committed set into the directory, removes
what is no longer drawn, and puts back the base ref's bytes for every PNG whose decoded pixels
are within ±1 per channel of the base's, so a regeneration changes only the screens that changed.

**Screens compare with a tolerance.** Any screen may move by one level per channel on another GPU
(blurred glass most, the renderer lists those in `glass.list`; plain screens' antialiasing too: on
2026-12-06 two library screens drawn on an M4 Pro differed from the committed set by one pixel), so
the gate accepts it when `photon-snapshots --near-pixels` (±1 per channel) holds and the regen
script keeps the base's bytes then. Each run prints
`photon-snapshots: drawing on GPU …, macOS …` on stderr, so a log says what drew it.

Regenerate the whole set, never a few: `scripts/check/check-photon-macos.sh` (step 4) renders
every screen dark and light into a temporary directory (the count must be `--list --all-light`'s,
every PNG 1400 px tall at its window's width, every dark file with its light one, session
surfaces identical in both), draws four screens again and requires byte-identical files, and
then checks the committed set in `docs/evidence/gpui-screens` against that render: every
committed PNG must be byte-identical to the file the renderer draws now or within ±1 per channel
of it (above; a mismatch names the file: regenerate snapshots), a committed PNG the renderer no longer draws
fails, and so does a key screen (`--list`: every screen dark, the key screens light) that is not
committed. A code change that alters no screen therefore needs no snapshot commit; one that alters
a screen fails until the set is regenerated. The tolerance has a cost: a deliberate change of one
level per channel (a 1/255 colour or alpha tweak) passes unnoticed and is not re-committed. The renders are byte-deterministic on the gate's Mac;
a macOS release that changes the encoder's bytes shows as every file mismatching, and the answer
is the same regeneration.

There are one hundred and twenty-three screens, each drawn dark (`<name>.png`) and, as above, light
(`<name>-light.png`, the system appearance light and the theme `Match system`), 1400 px tall (the
app's 1120x700 at 2x). Session surfaces (`loader-*`, `hud-*`, `session-*`, the `lifecycle-*`
cards) are dark in their light file too, and the renderer fails if one is not pixel-identical to
its dark file whenever it draws both. The
ring and zero-chrome assertions hold in both. The screens: `servers-{list,set-aside,remove-confirm}`,
`launch-restoring`, `add-server-{empty,with-saved,unreachable,unreachable-details,untrusted-certificate,lan-http}`,
`sign-in-{empty,remember,error,saved-elsewhere,not-remembered}`,
`library-{loaded,grouped,filtered,genre,search,search-empty,palette,focus-tile,art,art-loading,art-placeholders,not-remembered,empty}`,
`home-{loaded,empty,loading,focus-tile,logo-loading,logo-tiny,continue-playing}`,
`game-{loaded,minimal,loading,focus,logo-loading,logo-tiny,continue-playing}`,
`options-{default,cascade,ineligible,risky,focus}`,
`frame-{focus-nav,search,account-menu,toast,toast-details,toast-info,toast-quota,toast-audio,summary,summary-focus}`,
`lifecycle-{taken-over,host-lost,rejoin-expired,rejoining,rejoining-dropped}`,
`session-{connecting,problem,captured}`,
`hud-{pill-bottom,pill-top,pill-left,pill-right,signal-good,signal-fair,signal-poor,bar,bar-left,bar-focus-tab,captured,shelf-games,shelf-input,shelf-input-focus,shelf-stats,shelf-stats-detailed,shelf-stats-details,shelf-stats-right,shelf-display,shelf-focus,shelf-left,alert,alert-captured,swap,mic-off,mic-on,mic-denied}`,
`loader-{step-1,step-2,step-3,step-4,shaders,stalled,stalled-details,capacity,failure,failure-log}`,
`account-{profile,streaming,region,input,audio,overlay,appearance,devices,password,storage,sessions,password-error,revoke-confirm,end-confirm,focus}`,
`couch-{home,home-down,library,game,leave,sign-in-keyboard}` (Couch mode's TV layout, dark in
both passes, the ring from the start: Home's Play; a Highlights tile with the strip faded; a
library tile; the game page's Play; Leave Couch mode; the on-screen keyboard over the sign-in, on
its masked password). The
lifecycle fixtures (U9) each show a named state with the ring on the control it names: `home-continue-playing` and `game-continue-playing` (a session left running, the ring on Continue playing), the cards `lifecycle-taken-over` (Take back), `lifecycle-host-lost` (Back to library) and `lifecycle-rejoin-expired` (Launch again), the rejoin alert with its time left (`lifecycle-rejoining`: the picture still moving; `lifecycle-rejoining-dropped`: it stopped), and the end summary over Home (`frame-summary`: the ring on its Dismiss, where focus lands; `frame-summary-focus`: on Play, moved away from it). The loader
fixtures go through the loader's own rules on a fixed clock (`quasar_client_core::session_view::loader::Loader`): each step of
the track, Steam's shaders at 42 % while Rally Forever boots, the transport stall at 12.5 s (its Details closed and open), the
capacity wait's countdown, and the failure card of a boot that never presented with fake-quasar's
log tail, its Details closed (the ring on Try again) and open (the ring on Copy details); the toasts are a `no_host_available` error with Try again (closed and open Details) a `host_not_ready` info toast and a `home_host_unavailable` warning (`frame-toast-warning`); `add-server-unreachable` says the plain sentence with the socket error under Details (closed and open). The Home fixtures go through the model's own rules
(`model::home::home_page`) over the fake server's library, highlights and play history
(`home-empty`: no highlight, no history, no favourite; `home-loading`: the library on its way;
`home-focus-tile`: the ring on a Highlights tile; `home-logo-loading` and `home-logo-tiny`: the hero's logo still loading, and decoded below the legible size, so the name stands in its slot, as on `game-logo-loading` and `game-logo-tiny`). The game page fixtures go through
`model::game::game_page` over the same library with each app's description and store facts
(`game-loaded`: Rally Forever, every section; `game-minimal`: an app with nothing but its name;
`game-loading`: the menu, preferences and history on their way, the art loading; `game-focus`: the
ring on Play) and the launch options over it (`options-default`: on the recommendation, the ring
on the selected row, where opening puts it; `options-cascade`: HEVC at 1440p; `options-ineligible`: H.264, where 1440p and 4K say why
they cannot be picked; `options-risky`: 120 fps, the Risky tag and the amber verdict;
`options-focus`: the ring on a resolution row). The library fixtures go through the model's own rules
(`model::library_page`) over the fake server's library (`fixtures::fake_items`, its play
history) or a made-up 78-title one (`library-grouped`: letter sections and the index;
`library-genre`: the genre filter). `frame-focus-nav` and `library-focus-tile` show the
focus ring as a key or a controller leaves it. `library-art` decodes the fake server's in-tree
images (`fixtures/fake-quasar/artwork/`) through core's decoder, as the cache would;
`library-art-loading` shows the skeletons and `library-art-placeholders` the gradients. `library-tile-hover` and `home-tile-hover` move the
pointer over a tile (`fixtures::hover`, a mouse move dispatched before the last draw): Play and
the name on the cover; the placeholder beside it shows its name at rest. The
renderer sets gpui's reduce-motion, so a skeleton is its still frame. Fixtures are in `src/fixtures.rs`; every name, address
and fingerprint is made up, and addresses are documentation ones only (`*.example`,
`192.0.2.0/24`).

How it works: the toolkit's own offscreen path (the one `gpui-component-lab` uses for its visual
baselines). gpui's `HeadlessAppContext` is a test platform with the real macOS text system; the
Metal `MetalHeadlessRenderer` draws the window to an image. No `NSWindow` exists, so nothing
appears on screen and a locked display does not matter. It needs a Metal device. It is behind the
`snapshots` feature because it turns on gpui's `test-support`; the default build does not.

What a PNG is: the same element tree the app draws (`screens::render`) from fixed state, inert
actions, and a fake frame where the session's video layer would be (one token colour at the
stream's aspect, fitted into the room the open HUD leaves, on the letterbox; `screens::fake_frame`).
It is not a capture of the running app.

**Which tests a plain `cargo test --locked` runs, and which need `--features snapshots`** (gpui's
`test-support`; their targets are skipped without it, silently): the plain run has the unit tests
(`--lib`: the app model, the runtime, `frames`, `device`), `tests/exports_guarded.rs` (every
function the iOS/tvOS staticlib exports runs in the panic guard, the header declares exactly
those, and the create, frame, background and foreground entry points go through `frames::Scene`), `tests/model_start.rs` (building the model does not initialize the media engine) and
`tests/video_layer.rs`. Only `--features snapshots` runs `tests/keyboard.rs`, `tests/frame_keys.rs` (the frame's
shortcuts, arrows, Return and Tab), `tests/touch.rs`
(taps on the phone's form with the keyboard up and down), `tests/library_launch.rs` (Launch drawn
and focused only when the build can play), `tests/a11y_press` (a press asked for by a screen reader
acts on the control it names, once, #274), `tests/list_scroll.rs` (a list that outgrows its room
scrolls and follows the selection), `tests/field_scroll.rs` (a text longer than its field moves with
its caret, #429, and the sentence that quotes a search without matches wraps inside the page, #453), `tests/field_size.rs` (what is in
a text field follows the person's text size, #391), `tests/setup_scroll.rs` (every control of the setup forms is in
reach on a phone held sideways, #393), `tests/stats_depth.rs` (the connection
line of the detailed statistics on a top or bottom dock, at every text size: in a 1120 x 700 window it
takes no room of its own and needs no scrolling; there, in narrow windows, on a pad and on a phone with
side insets it ends inside the HUD's width), `tests/capture.rs`, `tests/overlay_press.rs` (a press on
a floating layer never reaches the page behind it), `tests/element_ids.rs` (the
element ids drawn are the ids `elements()` lists) and `tests/a11y_tree.rs` (VoiceOver evidence, below).

**VoiceOver evidence** (`tests/a11y_tree.rs`, council round 1; design language §6): the key screens
(the forms, Home, the library, a game page and its launch options, Account's Profile, Appearance
and a refused save, the layers over the frame (the palette, the account menu, a toast, the couch
prompt), the loader and its failure card, the HUD's bar, and a session with its menu closed, without
and with the input) are drawn offscreen and the
accessibility tree the toolkit registered is dumped in the order it was built to
`docs/evidence/a11y-tree/<name>.txt` (role, name, id, states, politeness), and the native tree gpui
hands VoiceOver for the same frame, depth first (VoiceOver's reading order), to `<name>.native.txt`
(gpui builds it only while an assistive client is connected; `GPUI_A11Y_ACTIVE=1`, gpui's
`test-support`, builds it headless as though one were). The test fails when a
dump changes (`PHOTON_A11Y_BLESS=1` rewrites them), when a reachable node has no name, when an id
`elements()` lists has no node with a role or a drawn one is not listed, when the interactive
nodes leave the focus map's order, or when an alert is not assertive or a status not polite.
Only status lines are live (`Block::Note::live`): Account's Saving…, a save's answer (a status,
polite) and a refusal (an alert, assertive); hints, idle lines and Details are plain text. The
loader's failure card is an assertive alert, a toast an alert or a status, and the HUD's hint chip
an alert only for a refused change (the focused glyph's name is a plain label). Each announcement
keeps its id and words when the frame is rebuilt, so it is said once; the test counts them per
screen and draws each screen twice to check. The strip is read first in both trees (#393): the
test fails if any node of the page, or of a layer over it, comes before one of the strip's. In
the native tree a layer over the frame is read last and whole (strip, then page, then the layer,
its nodes together, its controls in the focus map's order). The kit's tree is checked for the
strip only: a kit control registers there as it is laid out, after Photon's own controls register
as they are built, so a page's kit button can follow a layer's row. Both
trees follow the element tree, and so does paint, but the strip must be painted over the page (it
scrolls under its glass): `screens::framed` builds the strip first (the kit's tree is registered
as the screen is built) and prepaints it first with gpui's `with_dynamic_prepaint_order` (the
native tree is built at prepaint), and still paints it last. Limits: these are the trees, not a
recording of VoiceOver itself. Only `--features automation` runs the
automation driver's unit tests (`--lib`: the protocol, a scripted driver over `model::fixture`,
the socket's round trip, half-close and refusals). Only `--features automation,fake-engine` runs
`tests/offline_stack.rs` (Offline (fake) stack, above). The model tests and these build
only on a Mac; CI runs them only in the `photon-macos` job (`scripts/check/check-photon-macos.sh`).

`cargo +1.100.0 test --locked --features snapshots --test keyboard` runs the keyboard checks;
`--test capture` the capture checks (click-to-capture, ⌃⌥⇧Z, Escape, Cmd-Q while captured, Tab
and Return while released, and the storage screens' Tab, Space and Escape while released), each event routed through `GameInput` before GPUI as the monitor
does;
`cargo +1.100.0 test --locked --lib` the app model's wiring, the runtime's threading and storage;
`--test video_layer` the per-player video layer.

## Dependencies

`gpui` and `gpui_macos` come from `pierreaubert/sotf-3rdparties`, and `gpui-ui-kit` from
`pierreaubert/gpui-toolkit` (pinned by `rev`). The kit's crates name `gpui` from that same URL
with no `rev`; a different `rev` here would be a different Cargo source and compile `gpui` twice,
with types that do not unify. So `Cargo.toml` uses the identical spec (no `rev`) and `Cargo.lock`
holds the single commit. That makes the lock file the pin, so every command above passes
`--locked`: a build that would move it fails instead of quietly resolving a newer `gpui`. Check
with `cargo tree --locked -i sotf-gpui-toolkit-gpui` (one entry) and `cargo tree --locked -d`.
Bump with `cargo update -p sotf-gpui-toolkit-gpui`, a deliberate lock change.

The kit rev was the newest commit that built on Rust 1.96.0, CI's pin before 1.100.0; later commits
use `Option::map_or_default`, stable only from 1.97. The toolkit's `[patch.crates-io] block` entry is
copied, because patches do not propagate through git dependencies.

`gpui_macos` itself is vendored (`third_party/gpui_macos`, through `[patch]`) at the locked
commit with one fix the fork does not have yet: its `sendEvent:` override dereferenced a nil key
window, so a system-defined event with the window minimised aborted the app (OF2-M).
`third_party/gpui_macos/PHOTON.md` has the delta and the upstream report. Bumping `gpui` means
re-vendoring it from the new commit first; once the fork carries the fix, the entry and the
directory go.

`gpui-ui-kit` is vendored the same way (`third_party/gpui_ui_kit`, through `[patch]`) at the
pinned `rev`, with one change the toolkit does not have yet (council round 1): its Button, Input
and Checkbox carry their element id as the native `AXIdentifier` (the ids in `elements.rs`, so
VoiceOver and UI automation can address them), and a Button's `render` sets its native role and
name, which it registered only in the kit's own tree. `third_party/gpui_ui_kit/PHOTON.md` has the
delta and the upstream report (not filed). Moving the kit's `rev` means re-vendoring it first.
