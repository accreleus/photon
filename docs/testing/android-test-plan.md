# Android test plan

What of Photon on Android ([ADR-0008](../adr/0008-android-client-route.md)) has been checked on the
emulator with no real server, and what waits for one or for a device. "Seen" means on an arm64
Android 15 phone emulator (API 35). No physical device has run any of this.

## Set up

The JDK, SDK, NDK and emulator are in [`shells/photon/android/README.md`](../../shells/photon/android/README.md);
`scripts/build/photon-build.sh doctor android` says what is missing.

```sh
scripts/dev/fake-catalogue.sh --apps 50                     # one terminal: the fake server
scripts/build/photon-build.sh android --fake-quasar         # another: build, forward, launch
```

The first prints a certificate fingerprint and the test account. The second forwards the emulator's
`127.0.0.1:47443` to the server and prints the address to type. `fake-quasar` listens on this
machine's loopback only, so without the forward the emulator cannot reach it. For the small
fixture library instead, run `fake-quasar` itself on a port and set `PHOTON_FAKE_QUASAR_PORT`.

`--fake-quasar` also sends the launch extra `photon.fake_engine` = `1`. **It is a debug-only test
hook, never for a real server.** With it the app claims decoders it does not have, to a server on this
machine (a loopback address) only, so that the fake engine is offered a Launch. The app logs
`fake engine opted in: decoder claims are synthetic` when it is on, and only a debug build with the
`fake-engine` feature contains it. The `photon.*` extras are debug test hooks. They are not read from a
link, nor when Android starts a finished task again from the recent apps, but any app on the device can
start a debug build with them: debug builds are not for distribution.

## Offline, on the emulator

| Step | Expect | State |
|---|---|---|
| Start a new install | the Add a server form | seen |
| Type `https://127.0.0.1:<port>`, Continue | the certificate review, with the fingerprint the server printed | seen |
| Trust this certificate | the sign-in form | seen |
| Sign in as the test account | Home, with no "This sign-in will not be remembered" | seen with the first version of the secret storage; owed (below) |
| Library | 14 apps for the fixtures, with covers; two pages are fetched | seen |
| Open a title | its hero, logo and details | seen |
| Play, launched with `--fake-quasar` | the loader, then a session: HUD, on-screen controls, no picture | seen |
| End session | the title's page, with the session summary | seen |
| Play, launched any other way | no Play button, "Streams cannot be played here yet" | seen |
| Artwork cache | files under the app's `cache/` directory | seen |
| Password field input type and accessibility | those of the platform's password field, with Gboard | seen before the rewrite; owed (below) |
| Search, typing with Gboard: letters, delete, glide, and a suggestion picked for the word being typed | each edit lands once, and the pick replaces the word | seen before the rewrite; owed (below) |
| Stop the app and start it again | Home, still signed in | seen with the first version of the secret storage; owed (below) |
| The toolkit's unit tests (below) | all pass, 10 ignored | 131 passed before the rewrite; owed (below) |
| Tablet and rotation (below, `walk-first-look.md` 7), a catalogue of thousands, slow or failing artwork | as on iOS | not run |
| Failure scenarios (`POST /__fake/scenario`) | as in the macOS `failures-offline` plan | not run |

**Where the launch stops.** Create, poll and end go to the server over HTTPS. The fake engine then
stands in for the media engine: it makes up its numbers, draws nothing and never opens the signalling
WebSocket. `fake-quasar` serves no signalling either. So none of the rows above made a WebSocket, WebRTC or
WebTransport connection. The real engine has a section of its own.

**After a restart.** The server list is a file. The device key, the sign-in, a remembered password and
the certificate the person trusted are kept too, each in a file sealed by an Android Keystore key
([`android-secret-storage.md`](../security/android-secret-storage.md)), so the app starts signed in. If
that key is lost they count as not stored: the server is still listed but refused, before anything is
sent to it: "no certificate is pinned for this server". To go on: Change server, Remove, and add it
again. A server with a public certificate only asks for the password.

## Owed on the emulator

The text input bridge was rewritten after the runs above. It has host tests and its Rust is
type-checked for Android; the app has not been built or run with it. To do, with Gboard unless said
otherwise, first after `photon-build.sh android --fake-quasar`:

1. Build the APK, and run the toolkit's unit tests (below).
2. The whole flow of the table, from Add a server to End session, typing with the on-screen keyboard.
3. Library search: type `night`, pick another suggestion, delete with the key held down, glide a
   word, tap in the middle and type, slide on the space bar to move the cursor, select a word and
   type over it. Each edit lands once and where the cursor is drawn. The suggestions do not blink
   from letter to letter: `adb shell dumpsys input_method` shows no new connection for each.
4. Password field: with it focused, `adb shell dumpsys input_method` shows `inputType=0x80081` and
   `imeOptions=0x11000001`, and with Email focused `0x21` and `0x10000001`. The keyboard shows its
   password layout and no suggestions.
5. Sign-in, Enter: type the password and press Enter at once, ten times over with a wrong and a right
   password. Every attempt sends the whole password. Only typing by hand on the
   on-screen keyboard tests the order of its text and its Enter. `adb shell input text …` and
   `adb shell input keyevent 66` are a hardware keyboard to the app: try them too, for that route.
   Enter on the last field submits the form, once: from the on-screen keyboard and from a hardware
   one. Try it with Gboard and with AOSP's LatinIME or HeliBoard, and in Add a server and the
   library's search too. Tab moves to the next field, and Space presses a focused button.
6. Sign-in, change of field: type in Email, tap Password at once and go on typing; then back. Every
   letter is in the field it was typed in. On the Account page, move between the two new password
   fields, which are of one kind, by tapping and with Tab from a hardware keyboard.
7. Emoji and other characters of two units, in search and in the password field: type three with a
   letter between them, delete one by one with the key, then hold it down. Each press removes one
   character and nothing is left half.
8. Hardware and on-screen keys mixed, in the password field: type `abcdef` on screen, delete two with
   `adb shell input keyevent 67`, move left with `21`, delete one on screen, type `x` on screen. The
   field has the length that gives, and signing in with the same steps for the real password works.
9. Leave with Home while a word is being composed, come back, and type without tapping first. Do the
   same with the notification shade and with the screen turned off and on. The word is whole, and
   typing goes on.
10. The keyboard after Back. Focus a field and press Back: `adb shell dumpsys input_method` shows
    `mInputShown=false`. Tap the field: `mInputShown=true`, and typing works. Twice more, since the
    field keeps its focus. In a form, in the library's search field, in the search palette (the
    strip's magnifier) and in a dialog with a field (Account, rename a device); the palette and the
    dialog are layers over the page. Do the Account page's password fields too. Then, each time
    after focusing the field and pressing Back, with `mInputShown=false` throughout, no
    `showSoftInput` in the log and no flash of the keyboard:
    - in the palette, tap a group's title, the panel's padding and the footer; scroll the results;
      tap a result row; tap the scrim;
    - in the dialog, tap its title and its padding, and a button that leaves it open, if it has one;
    - in a session, tap the picture and the HUD's controls.
11. The accessibility tree of the sign-in form and of the library (`agent-device snapshot`): every
    control is there after repeated reads. Turn TalkBack on and move through both.
12. Steps 3 and 5 with a keyboard that composes, for example one for Japanese or Chinese. The app
    never calls `InputMethodManager.updateSelection`, so also with one that relies on it (AOSP's
    LatinIME, or HeliBoard): after a tap in the middle and after an arrow key, the next letters and
    deletes land at the cursor.
13. No keyboard without a field. Android shows one by itself for a text editor that has the focus when the
    window opens, and gives the focus at the start only after a hardware key, not after a touch. So, signed
    in: `adb shell am force-stop` the app, `adb shell input keyevent 3`, `adb shell input keyevent 61` (a Tab
    for the launcher, which leaves touch mode), then `adb shell am start` it, ten times. Home shows, and no
    keyboard: `mInputShown=false`, and no `onRequestShow` in
    `adb logcat -s ImeTracker`. Then `adb shell input keyevent 61` (Tab) once: the focus ring shows at the
    first press, and no keyboard. Go to Search, type, leave the field and press Home and Photon's icon: no
    keyboard, and `adb shell dumpsys input_method` shows `inputType=0x0` and not the field's.

### Secret storage, links, Back and the display

The first version was seen on Android 15; what came after its review has not been run. The steps for
storage are in [`walk-storage.md`](../../shells/photon/android/tests/walk-storage.md), on Android 15 and
again on Android 11.

| Step | Expect |
|---|---|
| Sign in on a new install, stop the app, start it (walk 2 and 3) | the key is made without a StrongBox; Home, still signed in |
| Delete the Keystore key, start the app (walk 4) | the sign-in form and no crash; the saved server is refused until it is removed and added again, then kept again |
| `KeystoreChecks` (walk 5) | 13 of 13; on Android 11 the probe key was made and used |
| Look for the password, the token and the pin in the files and in logcat (walk 6) | none |
| Backup (walk 7) | refused, and the app starts with the backup rules |
| `photon://launch/<app-id>`: app stopped, app running, malformed, and reopened from Recents | the game is launched, once each; a malformed one is refused; Recents does not open it again |
| Tap a tile and press Back at once; the same from the library and from Account (walk 3.3) | one page back for each press |
| Back with the search palette, the account menu, the launch options or an Account dialog open (walk 3.4) | that closes, and the page behind it stays |
| Back on a form and on the loader: the certificate dialog, the sign-in, a game that is starting | the dialog closes; the form before; the launch is cancelled and its page is back |
| Back twice in a field with text: Search, the palette, a dialog, the sign-in (walk 3.7 and 3.9) | the first hides the keyboard; the second goes one step back, and the search keeps its text |
| A keyboard's Escape in the search field; Back held down (walk 3.8 and 3.10) | the search is cleared, as on a desktop; one step |
| Back at Home after visiting other pages (walk 3.5) | the page before, as on tvOS; the app stays |
| Back at Home with no page to go back to, and at the first screen, then the app from Recents (walk 3.6) | the app leaves the screen, keeps running and comes back as it was |
| Play for longer than the screen's timeout, then end the session | the display stays on while the stream plays, and sleeps as usual afterwards |

### Touch, controllers, keyboard and mouse

Nothing of it has run on Android. The steps, and a controller and a mouse made with Android's `uinput`,
are in [`walk-input.md`](../../shells/photon/android/tests/walk-input.md).

| Step | Expect |
|---|---|
| Start with the new Java (walk 0) | no `UnsatisfiedLinkError` or `NoSuchMethodError` for the input methods |
| Touch and the on-screen pad, phone and tablet, both ways up (walk 1) | the game's events; leaving the app lets everything go |
| Back and Escape, in and out of a session (walk 2) | Back opens and closes the session's menu; Escape is the game's while it has the keyboard; at Home both leave the app |
| A controller, two, unplugged and back, and a TV remote (walk 3) | the right buttons and axes, core's numbers, nothing left held |
| A mouse plugged in during a session, and the first hardware key of one (walk 3a) | no cursor and no on-screen keyboard over the picture, and the key reaches the game |
| A hardware keyboard and a mouse (walk 4) | keys by their place, the pointer capture and its return after a click, the volume keys left to Android |
| Text and then a click or a controller's A at once (walk 4.15) | the whole text is sent |
| A key held: Enter, Space, Escape, a letter, Backspace (walk 4.16, 4.17, 4.24 to 4.26, 4.30) | one form sent, one launch, one step back and one press of the button, and no space in a field the button opened; the letter and Backspace repeat, but not after Home and back |
| A French, German or Turkish F layout in text fields (walk 4.18 to 4.21, 4.27, 4.29) | the layout's characters with Shift, AltGr and Caps Lock, accents by dead key and in their own field only, Control+A on Turkish F's A; a change of layout counts at once |
| The keypad with and without Num Lock (walk 4.22, 4.31, 4.32) | digits; then Home, End and the arrows, and a 5 that does nothing |
| A hardware and the on-screen keyboard by turns in one field (walk 4.23, 4.28) | each edit is made where the cursor is, in text the input method never saw too |

### The video surface

A `SurfaceView` behind GPUI's window shows on the Android 15 emulator: a test clip, and the real engine's
picture (below). The walk has not been run on Android 9. The steps, with a probe that needs no server, are in
[`walk-video-surface.md`](../../shells/photon/android/tests/walk-video-surface.md).

| Step | Expect |
|---|---|
| `photon-build.sh android --video-probe` (walk 1 and 2) | moving bars behind GPUI's panel, text and chip |
| Hold the screen on and let it go, with the call a playing stream makes (walk 3) | nothing changes: the window keeps its alpha |
| Resize, rotate, leave and return, lock, the keyboard, end and start (walk 4 to 9) | the picture follows, and a lost surface comes back |
| The same with `AMediaCodec` (walk 10 to 12) | the decoded fixture |
| The app itself, `launch` and `library` seeds (walk 13 and 14) | no loader or HUD left on the picture; the ordinary screens as before, though every window now has alpha |
| Start on Android 9 (API 28), where the walk is run a second time | the library loads |

### Leaving, coming back and the network

The rules are tested on a host. The steps are in
[`walk-lifecycle.md`](../../shells/photon/android/tests/walk-lifecycle.md), on Android 15, and the first
three sections on Android 9 too. Its first table says which have run on the Android 15 emulator, and how
they went; none has on Android 9.

| Step | Expect |
|---|---|
| Home or lock for 10 s in a session (walk 1.1, 2.1) | the loader and then the session, one rejoin, nothing ended |
| The same for 130 s (walk 1.3, 2.2) | the could-not-rejoin card |
| Home while a launch is on its way (walk 1.5) | the launch is ended |
| Home or lock before the first frame of a launch (walk 1.9) | the app is there on the return, never a blank window |
| The on-screen pad after a return, Launch again, a link and a kill (walk 1.11) | no control under the menu's pill, without a rotation |
| A keyboard closed, or left open, and then Home (walk 3.8 to 3.13) | closed it stays away, open it is back |
| The notification shade, a dialog (walk 2.3 to 2.5) | the session goes on and is drawn; what is held is let go |
| A minute off screen (walk 1.8) | near no CPU; the display sleeps as usual |
| Rotation, lost surfaces, the video probe (walk 3.1 to 3.3) | the picture and the text come back |
| The keyboard over a return (walk 3.4, 3.5) | it comes back with its field; one that was dismissed stays away |
| The process killed, swiped away, "Don't keep activities" (walk 4) | Continue playing, and no `DELETE` |
| The control plane cut and back, and the fake's `rejoin_*` scenarios (walk 5.1 to 5.4) | the alert, then the session or the card |

### Test hooks, Back and keys

| Step | Expect |
|---|---|
| `photon-build.sh android --fake-quasar`; Home, `adb shell am kill`, the app from Recents; the same, from its icon; then `am force-stop`, from its icon | the fake engine is on; after the kill it is still on from Recents (Android keeps the first intent) and off from the icon; after the force-stop it is off (`walk-lifecycle.md` 4) |
| `adb shell am start -a android.intent.action.VIEW -d photon://launch/<app-id> --es photon.fake_engine 1`, app stopped | the link works, the hook is ignored |
| With `--fake-quasar`, open a server on another machine | its capability report names no codec, and the log says that none is claimed to it. Play may still be offered; do not press it |
| Hold Back from a game's page (`adb shell input keyevent --longpress 4`), in the library and in a session | one page back, the session's menu opened once; the app is never left |
| Volume keys, and volume or media keys of an on-screen keyboard that has them | the volume changes |

### The first look

Nothing of it has run on Android; the rules are tested on a host. The steps are in
[`walk-first-look.md`](../../shells/photon/android/tests/walk-first-look.md), on Android 15 (a phone and a
tablet), on Android 11, and on Android 9 or 10, which take other calls and for which no image is installed yet
(owed).

| Step | Expect |
|---|---|
| Install; the home screen, the app list, a themed home screen (walk 1.1 to 1.3) | Photon's icon in the launcher's shape, whole, and one the launcher tints |
| Start, with the system light and dark (walk 1.4 to 1.7) | the dark launch screen, then the first frame on the same colour: no white and no home screen between |
| The bars, the cutout and the home gesture, both ways up (walk 2.1 to 2.4) | the page runs under them, and nothing to read or press does |
| Sign-in with the keyboard up (walk 2.5, 2.6) | the field and its button are above it |
| A session (walk 3) | the whole display; a swipe from an edge shows the bars for a moment; they are hidden again after a dialog, the shade or a return, and back with the library |
| Where taps, TalkBack's frames and the video land (walk 4) | on what is drawn |
| Semibold and medium text (walk 5) | heavier than regular, on Android 15 as on Android 11 |
| Font size, "Remove animations", "High contrast text", dark theme and "Display size" while the app runs (walk 6) | each is followed at once, the session goes on |
| A phone and a tablet, both ways up (walk 7) | each its own layout, the same both ways |

### The build with NDK r29

| Step | Expect |
|---|---|
| `photon-build.sh android`, Gradle included | an APK; `build.rs`'s guard against undefined symbols passes |
| `llvm-readelf -l` on the built `libphoton_android.so` | every LOAD segment aligned to `0x4000` |
| Start on Android 15 and on Android 9 (API 28) | both load the library: at API 28, r29 packs its relocations in a way r27 did not |

## The vendored toolkit's unit tests

The four files that need nothing of Android's run on any host
([`PHOTON.md`](../../third_party/gpui_android/PHOTON.md), "Checking it"). The rest of
`third_party/gpui_android`'s tests build only for Android. From `shells/photon`, with an emulator
running and `ANDROID_HOME` set:

```sh
ndk=$(sed -n 's/^ANDROID_NDK=//p' ../../scripts/build/photon-build.sh)
bin=$(echo "$ANDROID_HOME/ndk/$ndk"/toolchains/llvm/prebuilt/*/bin)
export CC_aarch64_linux_android="$bin/aarch64-linux-android28-clang"
export CXX_aarch64_linux_android="$bin/aarch64-linux-android28-clang++"
export AR_aarch64_linux_android="$bin/llvm-ar"
export CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER="$CC_aarch64_linux_android"
cargo +1.100.0 test --locked --target aarch64-linux-android -p gpui-android --lib --no-run
adb push <the executable it names> /data/local/tmp/gpui_t
adb shell /data/local/tmp/gpui_t
```

Ten are ignored, each with its reason in the output: `clipboard_overwrite`, `clipboard_round_trip`,
`credentials_delete`, `credentials_missing_returns_none` and `credentials_round_trip` need an
activity; `bounds_origin_is_zero`, `debug_format_contains_dimensions`, `display_list_primary`,
`headless_display_geometry` and `logical_size_divides_by_scale` expect a size that the toolkit's
headless display ignores.

## The real engine on the emulator

Run once, on 2026-12-27, on the Android 15 emulator, at the head of #496 (`72bac258e`, merged by rebase): a
debug APK built with `photon-build.sh android --gstreamer`, `fake-quasar` for the sign-in and the launch, and a
stand-in host on the same Mac for the stream. That host is a test program of its own and not in this
repository. The decoders were the emulator's, `c2.goldfish.h264.decoder` and `c2.android.hevc.decoder`, not a
phone's hardware decoder. The run was before #500 was repaired, so each stream still kept memory and open
files. Every row but the last is from that one APK.

| What | Seen |
|---|---|
| H.264 and H.265 at 1280x720 and 30 frames a second, H.264 at 1920x1080 and 60 | the picture moves |
| Home and back, 21 times | the picture is back each time |
| Screen off and on, 6 times; the lock screen, 20 times | the picture is back each time |
| 55 short sessions in a row | a picture in each |
| 110 decoders opened and closed in all | no crash; the slowest took 19 ms to close |
| The host dropped in a stream | the picture is back after 31 s |
| A decoder that fails its trial (another APK, changed to refuse every trial until told otherwise) | the card says that the video decoder failed; Try again brings the picture once a trial passes |

**Open from that run:** in 3 of this APK's 10 streams that ran longer than 3 s, sound and picture stopped for 3 to 5 s
soon after the start. The same host with the Mac's engine showed no stop longer than 1 s in 12 streams of about
10 s, so the emulator's network is looked at next. Not checked: whether the
sound is heard, frames that come late, the microphone (not built), and any real server or device.

## The audio focus on the emulator

Run once, on 2026-12-28, on the Android 15 emulator, at `1bd956d97`, a commit of #473 before its merge with the
same app code: the real engine as above, the stand-in host with H.264 at 1280x720 and a tick each second, a test app that takes the sound, and calls through the
emulator's console. **Nobody listened:** the level is the one Android's mixer keeps a history of. The steps and
their numbers are [`walk-sound.md`](../../shells/photon/android/tests/walk-sound.md)'s.

| What | Seen |
|---|---|
| Music while Photon shows its library; then Play; then End session (1.1 to 1.3) | the music goes on; it stops for the stream; the focus is given back once |
| A call that rings and is cancelled (1.4), also under the notification shade (2.3); an app that borrows the sound | the stream is silent meanwhile and comes back by itself |
| An app that takes the sound for good; "Play the sound here" (1.6, 1.7) | silent, with the notice for 10 s; picture and input go on. The button brings the sound back, also 1.1 s after the loss |
| The button during a call (1.9), Play during a call (2.1) | `Delayed`: silent, and the sound comes when the call ends |
| An app that may lower the others (2.2) | Android lowers the stream and raises it again; the app hears nothing of it |
| Home and back after a loss for good (2.5); the display off and on | given back, and asked for anew: the game has the sound |

Not run: an alarm, the button by a controller and with TalkBack, a switch of game, a new session after a loss, the
volume keys, a real voice-chat app, Android 9, a device. No request was answered "failed".

**Found:** on a phone held upright the row "Sound" was below the edge of its section (#537). It comes first since. Seen
on the same day with that change, the bar at the top: the button is in sight and works without a scroll, also with
Photon's text at 135 %. The log names the decoder that the engine reports, once for each stream and each return:
`c2.android.hevc.decoder` as not hardware, `c2.goldfish.h264.decoder` as hardware (#470).

## Needs a real Quasar server

- Signing in with a real account, with a public certificate and with a self-signed one.
- The signalling WebSocket over TLS, with a pinned certificate.
- WebRTC with a real host's offer, over a real network. WebTransport, which has not been tried on Android.
- The capability report: it is sent now that the device key is kept, and must claim only what the
  device decodes. A run with `photon.fake_engine` claims more, one more reason never to use it
  with a real server.
- Airplane mode, and Wi-Fi to mobile data and back, under a stream; leaving the app during one and coming
  back, with the server's own session record beside it (`walk-lifecycle.md` 5.6 to 5.9).
- A large real library, and artwork over a real network.

An emulator reaches a server on the local network; none of this has been tried with a real one.

## Needs a physical device

- Hardware decode: H.264, HEVC, 10-bit and AV1, and vendor decoder faults.
- Latency and frame pacing against ADR-0008 §2's gate, at 60 and 120 Hz.
- Audio output and its latency, Bluetooth audio, the microphone and its permission.
- Controllers over USB and Bluetooth, several at once, and rumble.
- A hardware keyboard and mouse, and touch with several fingers. The keyboard with the layout printed on it:
  Android picks that by the keyboard's country code or its settings, which an emulator's do not have.
- Android 9 (API 28), the oldest version the APK claims: its library now imports nothing newer, but
  it has not been started there.
- The Keystore key in a StrongBox or other secure hardware, and a backup or a move to another phone.
- 16 KB pages, GPUs that lack Vulkan, display cutouts, heat and battery.
- The input methods and password managers people use; only Gboard has been looked at.
