# Platform parity

What works on each platform Photon runs on, how that is known, and what is missing. First written
on 2026-12-25 for 0.6.9, stage 1: both Apple mobile platforms were built for the simulator and
walked as far as the tools allowed. Closing the gaps is later work.

## How to read a cell

| Word | Meaning |
|---|---|
| works | Seen working, or held by an automated test. The cell says which |
| built, not verified | The code is there and compiles; nobody has checked it here |
| missing | A player cannot do it on this platform |
| n/a | The platform has no such thing |
| owed | Needs a real server, a real device or this Mac's screen, none of which this pass had |

- **"walk"** is a person-like walk through the app on simulators, 2026-12-25: iPhone 18 Pro and
  iPad Pro 11-inch (M5), iOS 27.2, a debug build with core's fake media engine, against
  `fake-quasar` on the same Mac. The fake engine makes synthetic frames: **no real picture, sound,
  network or controller was involved.**
- **"smoke"** is `scripts/check/check-photon-mobile-sim.sh`, run the same day on iOS 27.2 and
  tvOS 27.2. It reads the app's log and the fake server's request list; it sees no pixels.
- **"emulator"**, in the Android column, is the Android 15 emulator as a phone and a tablet, 25 and 26
  December 2026, a debug build with core's fake media engine against `fake-quasar`: no real picture,
  sound, network or controller there either. **"engine run"** is the same phone on 27 December 2026 with
  core's real engine and a stand-in host on the same Mac
  ([test plan](testing/android-test-plan.md#the-real-engine-on-the-emulator)); no build with that engine is
  given out yet: [#374]. **"focus run"** is that arrangement on 28 December 2026, with a test app that takes the
  sound and with calls ([test plan](testing/android-test-plan.md#the-audio-focus-on-the-emulator)); nobody
  listened, the level is Android's mixer's. On the emulators for Android 9 and 11 the app starts but
  shows no picture, for lack of Vulkan: [#416].
- **"by test"** names a test in this repository that covers the behaviour; **"by code"** means it
  was read in the source. The tests and builds for macOS, Linux and /play were **not run** for
  this document. Most model tests run on every platform's shared code, but they are not a run of
  that platform's app.

## Matrix

| Feature | macOS | Linux | /play (browser) | iOS / iPadOS | tvOS | Android |
|---|---|---|---|---|---|---|
| Sign in with e-mail and password, certificate review | works (by test `sign_in_library_launch_play_and_end_against_the_fake`) | built, not verified (by code: shared model) | n/a (the web app's own sign-in; by code `seed.rs`) | works (walk, 2026-12-25), with two faults: [#253], [#254]. AutoFill missing: [#262] | works through the model (smoke, 2026-12-25); typing with the remote not verified | works (emulator); a password manager filling the form was not tried |
| Sign in with a QR code or short code | missing (by code) | missing (by code) | n/a (signed in by the web app) | missing: [#263] | missing: [#263] | missing: [#263] |
| Saved servers | works (by test `started_for_a_launch_the_named_server_opens_first`) | built, not verified (by code) | n/a (one server: the page's own) | works (walk, 2026-12-25: list, open, add offered) | built, not verified; kept where tvOS may delete it: [#264] | works (emulator: add, open, switch by a link, kept over a restart) |
| Home | works (by test `home_follows_the_servers_custom_layout_end_to_end`) | built, not verified (by code: shared screens) | built, not verified (by code; last browser run 2026-12-17, `docs/evidence/play-parity-2026-12-17.md`) | works (walk, 2026-12-25) | built, not verified (smoke passed through it unseen) | works (emulator) |
| Library and search | works (by test `library_launch.rs`, `y_opens_search_and_the_other_buttons_do_nothing_in_the_palette`) | built, not verified (by code) | built, not verified (by code) | works (walk, 2026-12-25); names missing from iPhone results: [#256] | library loads (smoke, 2026-12-25); search built, not verified | works (emulator); a long text ran out of its field, repaired since and not seen on the emulator yet: [#429] |
| Game page | works (by test `the_game_page_of_a_live_game_continues_it`) | built, not verified (by code) | built, not verified (by code: the shared screens draw it); opening it by its own link: [#186] | works (walk, 2026-12-25); launch options unusable on an upright iPhone, cramped on iPad: [#255] | built, not verified | works (emulator), launch options included, on a phone and a tablet both ways up |
| Launch and the wait cards | works (by test `a_refused_launch_is_retried_and_then_plays`, `the_loader_follows_a_launch_from_play_to_the_handoff`) | built, not verified (by code) | built, not verified (by code) | works (walk, 2026-12-25: loader, "Waiting for a free slot", Cancel) | built, not verified | works (emulator: loader, Back and Cancel); waiting for a free slot not tried |
| Play: picture | owed (real server; by code: GStreamer and VideoToolbox, PyroWave over WebTransport) | owed (real server; by code: VA or NVDEC, Wayland only) | owed (real server; by code: the browser's WebRTC) | works with synthetic frames (walk, 2026-12-25); real stream owed (real server and device) | owed (real server and device) | works against a stand-in host (engine run: H.264 at 720p30 and 1080p60, H.265 at 720p30); real stream owed (real server and device) |
| HUD | works (by test `the_hud_summons_changes_the_display_syncs_its_dock_and_switches_game`) | built, not verified (by code) | built, not verified (by code) | works (walk, 2026-12-25: bar, Display and Controller panels, Leave) | built, not verified | works (emulator); a section cannot be read on an upright phone with the bar at the side: [#409] |
| Recovery after a network drop | works (by test `player_policy.rs`, `lifecycle_torture.rs`); real drop owed (real server) | built, not verified (by code: the same core) | works (by test `media.test.mjs`: reattach and rebuild); real drop owed (real server) | owed (real server): the fake engine has no network to drop. "Moved to another device" and Take back work (walk, 2026-12-25) | owed (real server) | the picture came back 31 s after the stand-in host was dropped (engine run, once); a real network drop owed (real server). "Moved to another device" shows (emulator) |
| Session end summary | works (by test `end_session_stops_at_once_and_leaves_its_summary_until_dismissed`) | built, not verified (by code) | built, not verified (by code) | works (walk, 2026-12-25); runs off an upright iPhone's left edge: [#257] | built, not verified | works (emulator) |
| Settings and Account | works (by test `account_tests.rs`) | built, not verified (by code) | built, not verified (by code) | works (walk, 2026-12-25: Profile, Audio, Devices, Password and Storage opened, sign out; nothing was changed); no app names in Storage: [#256] | built, not verified; settings kept where tvOS may delete them: [#264] | works (emulator); Return did not save a new device name, repaired since and not seen on the emulator yet: [#423] |
| Audio output | works (by test `the_sound_goes_to_the_chosen_device_while_it_is_there`); sound owed (real server) | built, not verified (by code: PipeWire or PulseAudio, with a choice of device) | built, not verified (by code: the browser's output, no choice in Photon) | built, not verified: the audio session turns on with the stream (walk, 2026-12-25, log); the device is chosen in Control Center. Sound owed (real server) | built, not verified (by code: the system's output). Sound owed (real server) | built, not verified: the sound branch ran, and nobody listened (engine run). Silent while another app has the audio focus, and back afterwards or by a button: works (focus run). No choice of device: by code |
| Microphone | works (by test `the_microphone_states_follow_core_and_macos`); capture owed (real server) | built, not verified (by code: PipeWire or PulseAudio) | missing: [#265] | missing: [#261] | n/a (no microphone for apps) | missing: [#248] |
| Controllers and their numbering | works (by test `erratum_1_every_controller_above_the_one_that_left_moves_down_one_number`); real pad owed (device) | built, not verified (by code: gilrs, the same numbering in core) | works (by test `connected pads are reported, standard or not, with button values and axes`); real pad owed (device) | built, not verified (by code: GameController, the same numbering); real pad owed (device) | built, not verified (by code); real pad owed (device) | works (emulator, virtual controllers: two at once, unplugged and plugged in again); a real one owed (device) |
| Touch, on-screen and remote controls | n/a | n/a | missing (by code: no on-screen pad) | works (walk, 2026-12-25: the pad is drawn, HUD and menus answer touch); placed badly upright and on iPad: [#258]. The pad's presses reaching a game: owed (real server) | owed (screen): remote and focus navigation could not be driven, see below | works (emulator: the pad's presses and a drag on the picture reach the app's input trace); a remote not tried |
| Keyboard and pointer capture | built, not verified (by code: `macos_input.rs`); owed (screen) | built, not verified (by code: Wayland only, X11 missing) | works (by test `the keyboard lock follows captured and full screen together`); owed (screen) | iPhone: n/a. iPad with a keyboard or mouse: missing: [#260] | n/a | works (emulator, virtual keyboard and mouse, several layouts); real ones owed (device) |
| Full screen | works (by test `the_launch_enters_and_its_end_leaves`); owed (screen) | built, not verified (by code) | works (by test `full screen is asked of the page's root, and left when the page is already in it`) | n/a (always full screen; the status bar hides in a session, walk, 2026-12-25) | n/a (always full screen) | n/a (always full screen; the system's bars hide in a session, emulator) |
| Launch link and launcher export (#205) | works (by test `a_link_launches_a_known_game_as_a_tile_does`, `the_exported_files_launch_their_games`) | missing (deferred: [#230]) | n/a | missing (deferred: [#230]); `photon://` is refused by the system (walk, 2026-12-25) | missing (deferred: [#230], by code) | links work (emulator: `photon://launch/`), but one that starts the app was not followed up to the running game; launcher files: n/a |
| Notifications | none on any platform (by code) | none (by code) | none (by code) | none (by code) | none (by code) | none (by code) |
| Leaving the app during a session | built, not verified (by code: the stream carries on) | built, not verified (by code) | built, not verified (by code: a reload rejoins; the only test near it, `a_reloads_rejoin_asks_for_no_full_screen`, checks full screen alone) | works (walk, 2026-12-25: three seconds on the Home screen, the session was kept and played again on return) | built, not verified (by code: the same rule) | works (emulator: Home, lock, the notification shade, 131 seconds away, swiped away; engine run: Home 21 times, screen off and on 6 times, the lock screen 20 times, the picture back each time) |
| Update-required notice | works (by test `a_client_too_old_rejection_carries_both_versions_to_the_problem`) | built, not verified (by code) | built, not verified (by code) | works (walk, 2026-12-25: "Update Photon to play"); cut off on iPhone: [#257] | built, not verified | built, not verified |
| VoiceOver or another screen reader | works (by test `a11y_tree.rs`: the tree, not VoiceOver itself) | built, not verified | missing (by code: the web toolkit backend builds no accessibility tree): [#274] | missing: [#259] | missing (by code): [#259] | part: TalkBack reads and presses by swiping (emulator). It finds nothing under a finger and does not follow the keyboard: [#415], [#420], [#425] |
| Secure storage for the sign-in | built, not verified (by code: the login keychain) | built, not verified (by code: the Secret Service, or a private file with a warning when there is none) | n/a (the web app keeps the sign-in) | built, not verified (by code: the app's Keychain; keeping a sign-in across a relaunch was not tried) | built, not verified (by code: the app's Keychain) | works (emulator: Android's Keystore, kept over a restart); a device's secure hardware owed |

## Gaps, worst for the player first

1. [#253] iOS/iPadOS: secure text fields are not isolated from the shared text input.
2. [#255] iOS/iPadOS: the launch options sheet does not fit an upright iPhone or iPad.
3. [#254] iOS/iPadOS: the first tap on Continue or Sign in is lost while the keyboard is up.
4. [#258] iOS/iPadOS: the on-screen pad's main controls are out of thumb reach upright and on iPad.
5. [#256] iOS/iPadOS: game names are missing from search results and Account > Storage.
6. [#259] iOS/iPadOS/tvOS: VoiceOver has nothing to read.
7. [#263] tvOS/iOS: no sign-in with a QR code or a short code.
8. [#264] tvOS: the server list and settings are kept where tvOS may delete them.
9. [#260] iPadOS: a hardware keyboard, mouse or trackpad does not reach the game.
10. [#186] /play: a game page cannot be opened by its own link.
11. [#257] iOS: notices and the session summary run off the left edge of an iPhone.
12. [#261] iOS/iPadOS: the microphone is not sent to the game.
13. [#265] /play: the microphone is not sent to the game.
14. [#262] iOS/iPadOS: no password AutoFill.
15. [#230] Linux, iOS and tvOS: no launch link or launcher files (deferred there).
16. [#274] /play: a screen reader has nothing to read.

Not a parity gap, because macOS lacks it too: nothing shows the advisory that a newer Photon is
available, and there is no About or Diagnostics screen (`docs/legacy-shell-parity.md`).

## What this pass could not check

- **Everything a person does with the remote on tvOS.** The tool that drives simulators here lists
  no tvOS simulators and refused one by its id, so the tvOS app was built, installed and launched
  and signed in by its own test seed, and no screen of it was looked at.
- **The real media engine on iOS and tvOS.** Both builds used the fake engine; the GStreamer build
  (`scripts/build/photon-build.sh ios|tvos --simulator`) was not made in this pass.
- **Anything on a real iPhone, iPad or Apple TV**, and an iPhone Duo's fold.

The iOS and tvOS apps are not built by CI either: `macos-26` runners have Xcode 26, and the iOS
host needs the iOS 27.1 SDK (`UIHingeInteraction`).

## How to run the simulator smoke

Needs Xcode 27 with the platform's simulator runtime, `xcodegen` and the Rust targets. This names
whatever is missing:

```sh
scripts/build/photon-build.sh doctor ios      # or: doctor tvos
```

Then, one platform at a time (each is a heavy build the first time):

```sh
scripts/check/check-photon-mobile-sim.sh ios
scripts/check/check-photon-mobile-sim.sh tvos
scripts/check/check-photon-mobile-sim.sh ios --no-build    # again, with the app already built
```

It makes a simulator of its own, boots it without opening a window, launches the app with
`--seed offline`, and passes when `fake-quasar` has answered the app's sign-in and then its app list
and the app's log says it showed both screens. It deletes the simulator afterwards. The logs are in
`build/photon-mobile-sim/<platform>/`.

`--seed offline` exists in debug builds only (the `seed` feature, which a release build refuses to
compile) and takes only an address on `127.0.0.1`.

To walk the app by hand on a simulator, with the fake engine so that Play works:

```sh
(cd shells/photon && cargo +1.100.0 run -p fake-quasar -- --port 18469 --catalogue 60)
shells/photon/apple-mobile/build.sh ios --fake-engine
xcrun simctl install <udid> shells/photon/apple-mobile/xcode/build/ios/Build/Products/Debug-iphonesimulator/Photon.app
xcrun simctl launch <udid> dev.photon.ios --controls on
```

Add the server `https://127.0.0.1:18469` and sign in as `player@fake-quasar.example` with
`fake-password`. `--controls on` shows the on-screen pad, which a simulator otherwise hides because
it reports a connected controller. A launch refusal can be asked for with
`curl -k -H 'X-Fake: 1' -d '{"launch":"capacity_exhausted"}' https://127.0.0.1:18469/__fake/scenario`.

[#186]: https://github.com/accreleus/photon/issues/186
[#230]: https://github.com/accreleus/photon/issues/230
[#253]: https://github.com/accreleus/photon/issues/253
[#254]: https://github.com/accreleus/photon/issues/254
[#255]: https://github.com/accreleus/photon/issues/255
[#256]: https://github.com/accreleus/photon/issues/256
[#257]: https://github.com/accreleus/photon/issues/257
[#258]: https://github.com/accreleus/photon/issues/258
[#259]: https://github.com/accreleus/photon/issues/259
[#260]: https://github.com/accreleus/photon/issues/260
[#261]: https://github.com/accreleus/photon/issues/261
[#262]: https://github.com/accreleus/photon/issues/262
[#263]: https://github.com/accreleus/photon/issues/263
[#264]: https://github.com/accreleus/photon/issues/264
[#265]: https://github.com/accreleus/photon/issues/265
[#274]: https://github.com/accreleus/photon/issues/274
[#248]: https://github.com/accreleus/photon/issues/248
[#374]: https://github.com/accreleus/photon/issues/374
[#409]: https://github.com/accreleus/photon/issues/409
[#415]: https://github.com/accreleus/photon/issues/415
[#416]: https://github.com/accreleus/photon/issues/416
[#420]: https://github.com/accreleus/photon/issues/420
[#423]: https://github.com/accreleus/photon/issues/423
[#425]: https://github.com/accreleus/photon/issues/425
[#429]: https://github.com/accreleus/photon/issues/429
