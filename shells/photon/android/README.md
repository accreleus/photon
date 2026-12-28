# Photon on Android

The same app model and screens as every other platform, in a GPUI window on a `NativeActivity`
([ADR-0008](../../../docs/adr/0008-android-client-route.md)). Early: emulator only, debug builds only.

| Piece | Where |
|---|---|
| The window host: `android_main`, the view, the software keyboard, the safe area, Back | `src/lib.rs` |
| `photon://` links, the activity's own calls, the Keystore's JNI | `src/links.rs`, `src/activity.rs`, `src/keystore.rs` |
| The launcher icon and the launch screen's colour, made from Photon's icon and tokens | `icon/generate.py` |
| The Java video views as the backend asks for them, and a debug-only probe of them | `src/video.rs`, `src/video_probe.rs` |
| The device's video decoders, read from `MediaCodecList` for core to choose from | `src/decoders.rs`, `DecoderList.java` in `gradle/` |
| The platform backend, and the list of what Android does not have yet | `../src/platform/android/` |
| GPUI's Android backend and its Java activity, vendored | `../../../third_party/gpui_android/` |
| The APK, and the Keystore's Java (`KeystoreVault`) | `gradle/` |

It is a member of the `shells/photon` workspace, so it shares that `Cargo.lock` (one `gpui`), but not
a default member: `cargo build` in `shells/photon` stays the macOS shell.

## Build and run

```sh
scripts/build/photon-build.sh doctor android      # what is missing, with the command for each
scripts/build/photon-build.sh android             # build, install and launch on the running emulator
scripts/build/photon-build.sh android --no-install   # stop at the APK
```

Every session of that build is played by core's fake engine. For the real one, over a
`libgstreamer_android.so` that was built before:

```sh
scripts/build/photon-build.sh android --gstreamer path/to/libgstreamer_android.so
```

It plays video and sound, without the microphone yet. It has run on the emulator against a stand-in host, not
against a real server and not on a device
([`android-test-plan.md`](../../../docs/testing/android-test-plan.md#the-real-engine-on-the-emulator)).
`photon-build.sh` says at its end which engine the APK has. The library goes into the APK as it is. Such an APK
must not leave the machine before the licence check has passed on that very file (#374).

The NDK is r29 (`29.0.14206865`), the one GStreamer's Android binaries are built with, for the Rust
build, Gradle and CI alike.

An emulator, once (`sdkmanager` and `avdmanager` are in `$ANDROID_HOME/cmdline-tools/latest/bin`):

```sh
sdkmanager emulator "system-images;android-35;google_apis;arm64-v8a"
avdmanager create avd -n photon -k "system-images;android-35;google_apis;arm64-v8a" -d pixel_7
"$ANDROID_HOME/emulator/emulator" -avd photon -gpu host        # -no-window to run it headless
```

The package is `dev.accreleus.photon.debug`, `arm64-v8a`, Android 9 (API 28) and later, linked for
16 KB pages (the NDK's default since r28). `PHOTON_ANDROID_ID_SUFFIX=.two` in Gradle's environment adds
to the package's name, to install one build beside another. Photon's log lines are under the logcat tag
`RustStdoutStderr`, GPUI's under `gpui-android`.

## Seeds

The build has the fixture seeds and core's fake engine (features `seed` and `fake-engine`, refused
without debug assertions), so every screen can be reached with no server and no network:

```sh
PHOTON_ANDROID_SEED=library scripts/build/photon-build.sh android
```

`photon.seed` is a string extra on the launch intent. The `photon.*` extras are debug test hooks: only
debug builds read them, and not from a link, nor when Android starts a finished task again from the recent
apps. Any app on the device can start a debug build with them; debug builds are not for distribution. The
names are the iOS host's
(`../apple-mobile/src/seed.rs`, the same file): `sign-in`, `library`, `home`, `game`, `search`,
`account`, and `launch`, which plays the first game with the fake engine: the loader, then a session
with its HUD and no picture. Without a seed the app starts as a new install would.

## Against fake-quasar

With the offline server ([`../fake-quasar`](../fake-quasar/README.md)) running on this machine, the
real sign-in, library and launch, over HTTPS:

```sh
scripts/build/photon-build.sh android --fake-quasar   # PHOTON_FAKE_QUASAR_PORT if not 47443
```

It forwards the port to the emulator and prints the address to type and the test account; it starts
no server. It also launches the app with the string extra `photon.fake_engine` = `1`, which lets the
fake engine play without a seed. That is a debug-only test hook, **never for a real server**: the
app then claims decoders it does not have, to a server on this machine only, and logs a warning
that it does. Without the extra (or a
seed) the app claims none and offers no Launch.

[`docs/testing/android-test-plan.md`](../../../docs/testing/android-test-plan.md) lists what has been
checked this way and what still needs a real server or a device.

## The first look

Their rules are tested on a host, and they have run on the Android 15 emulator, on no real device
([`tests/walk-first-look.md`](tests/walk-first-look.md)).

- **Icon and launch screen.** The adaptive icon's planes are the iOS icon's, from the same source;
  `python3 icon/generate.py` writes them, and the launch screen's colour, into `gradle/`'s
  resources (it needs `rsvg-convert`); what it writes is committed. The launch screen is the canvas the first
  frame is painted on, and stays until that frame. It is always the dark one, as Photon's own theme is:
  Android draws it before the app runs, so someone who chose a light theme sees it change.
- **Edge to edge.** The window is the whole display. The screens keep clear of the bars, the cutout, the
  home gesture's strip and the keyboard through the safe area, as on iOS (`gpui_android::insets`).
- **The system's bars** have dark icons over the light theme and light ones over the dark theme, the one
  drawn and not only the system's. A session, from its loader on, hides them and takes the swipes that begin at the
  edges; the first such swipe shows the bars for a moment, and Back or Home works from there.
- **Text weight.** Android 12 and later have Roboto as one variable file. Its medium, semibold and bold are
  made from it at start-up (`gpui_android`'s `PHOTON.md`, 35).
- **The person's settings** are followed while the app runs: the font size (up to the 135 % the screens go to),
  "Remove animations", "High contrast text", light and dark, and "Display size".
- **Phone or tablet** is the display's smallest width (`sw600dp`), so it does not change as the device is turned.
  The model takes it once: a foldable opened while the app runs, or a "Display size" that crosses the line,
  keeps the form it started with until the app starts again.

## Input

| What | Outside a session | In one |
|---|---|---|
| Touch | taps and scrolling | the on-screen pad, and the rest of the picture as a trackpad, as on iOS |
| Controllers | move the focus and press, as elsewhere | the game's; core numbers them |
| Hardware keyboard, Escape too | the screens' | the game's |
| Mouse | cursor, buttons, wheel | captured: relative motion, five buttons, wheel; after a release, a click on the picture captures again; after a return the session has them again if it had them |
| Back | closes what is open or goes back a screen, and at the first one leaves the app | the session's menu: opens it, closes it a step |
| Volume, power, media keys | Android's | Android's |

The activity's events reach the backend (`../src/platform/android_input.rs`, `android_pads.rs`,
`android_keys.rs`) before GPUI, through `gpui_android::raw_input`; the three files need nothing of
Android's and are tested on any host. It has run on the Android 15 emulator, on no real device: the steps are in
[`tests/walk-input.md`](tests/walk-input.md).

- In a session the window is none of the input method's (`FLAG_ALT_FOCUSABLE_IM`): Android offers it every
  hardware key first, and it could keep one. A session's screens have no text field.
- A keyboard's keys reach the game by their place on it (the scan code), whatever the layout types,
  as games expect. What a game still cannot have: Back; the system's keys (volume, power, media,
  brightness and the like); and Q or Z with Control, Alt and Shift held, which open the menu and give
  the keyboard and mouse back. While the game does not have the keyboard, Escape does what Back does.
- Outside a game a key types what the layout chosen for that keyboard in Android's settings says, with
  AltGr, Caps Lock and dead keys, and shortcuts go by its letters. A held key types and moves the cursor
  on, but presses a button, submits a form or runs a shortcut once.
- A device is a controller when it has an A button and either sticks or a gamepad source on
  something other than a full keyboard; a TV remote is none, and its keys stay Android's. It keeps its
  identity when it is unplugged and comes back.
- `--es photon.input_trace 1` on the launch intent (debug builds, and with `-a android.intent.action.MAIN`:
  `tests/walk-input.md` 0) logs every raw event and every event sent to the game, under `photon-input:`.

## The video surface

It has run on the Android 15 emulator, on no real device. The proof is
[`tests/walk-video-surface.md`](tests/walk-video-surface.md).

Video is a `SurfaceView` **behind** the activity's window, at its default order. GPUI draws the window's
own surface (`NativeActivity` takes it from the view hierarchy) and paints nothing in the session's video
region, so the system composes the video there and the HUD over it. It is iOS's `CAMetalLayer` under
GPUI's view, and Linux's `wl_subsurface`. GPUI never redraws for video.

| Piece | Where |
|---|---|
| The view, its place and its surface's callbacks | `GpuiVideoLayer.java`, `GpuiActivity.gpuiVideo*` (vendored) |
| JNI both ways | `gpui_android::android::video_surface` (vendored) |
| `Video`: where the view goes, the display link (`AChoreographer`) | `../src/platform/android/video.rs`, `../src/platform/android_video.rs` |
| Core's engine: the pipeline's branch, `AMediaCodec`, the choice of a decoder | `../../../core/src/media_gstreamer/android.rs` and `android/`; the decoder's thread and rules, which any host tests, in `../../../core/src/media_android/` |
| What an engine is given: a handle that names a target, which lends out one surface at a time | `../../../core/src/media_candidate/android_target.rs` |

What was compared (read in AOSP's sources for Android 9 and 15, not tried):

| | (a) `SurfaceView` behind the window (chosen) | (b) `ASurfaceControl` child of the window | (c) no second surface |
|---|---|---|---|
| Exists at API 28 | yes, all of it | no: API 29, so Android 9 needs (a) anyway | yes |
| What the codec draws into | the view's `Surface`, straight | an `AImageReader`; each `AHardwareBuffer` is then put on the control by hand, with its fences | an `AImageReader` or `SurfaceTexture`, sampled by GPUI |
| Needs from the backend | a window format with alpha, a transparent clear, empty scenes drawn | the same, and the control made again with every window surface | a video texture in `gpui_wgpu`, which has none (YCbCr import), and a GPUI frame for every video frame |
| Placement | the UI thread, a frame or two after GPUI's layout | GPUI's own thread, in step with its frame if both go in one transaction | in GPUI's frame |
| Present timing | `releaseOutputBufferAtTime` | also `setDesiredPresentTime`, and frame timelines from API 33 | GPUI's |

(a) is the least code, works on every version Photon installs on, and is what the codec is built to draw
into. (b) is the way forward if placement or timing turns out to matter, behind the same `Video`. Also
turned down: `TextureView`, which needs the hardware-accelerated view drawing a taken window does not
have, and a `SurfaceView` above the window, which would cover the HUD.

What makes (a) work in a `NativeActivity`, each a line that looks removable:

- `NativeActivity` asks for an RGB_565 window, which the system composes as opaque whatever alpha is in
  it. `GpuiActivity` asks for `TRANSLUCENT` before the window has a surface, and again whenever the
  window's attributes change: the system sets an opaque format back when the window is attached, and any
  window flag (keeping the screen on, say) would push it.
- GPUI's window is transparent only while a screen has a video region (`platform::android::shows_video`),
  and opaque everywhere else. Only the colour a frame starts from changes; no surface is made again.
- A `SurfaceView` asks its window to be left out wherever only the video is, by the views above it.
  GPUI's UI is no view, so the HUD would be left out too. `GpuiVideoLayer` does not pass the request on.
- The view hangs off the decor view, whose origin is the surface GPUI draws into.
- GPUI's Android backend skipped empty scenes. A session with its HUD away is one, and the last HUD would
  have stayed on the video.
- The system stretches a codec's buffers over the view, so the view has the picture's shape, not the
  region's. Around it is the black behind the window.

What an engine has to do (`AndroidSurfaceTarget`'s documentation has the contract): take a `Lease`,
connect the codec to its window, look at `is_current` between frames, stop the codec, then drop the lease.
The UI thread waits up to 500 ms for that when a surface goes. Never `ANativeWindow_lock` a product
surface: it stays connected to the CPU, and no codec can be put on it. Call no function newer than
API 28 directly: a library that names a symbol Android 9 does not have does not load there.

### The probe

```sh
scripts/build/photon-build.sh android --video-probe         # moving bars painted by the CPU, no codec
scripts/build/photon-build.sh android --video-probe=codec   # an H.264 fixture through AMediaCodec
```

A debug build then shows the probe's one screen instead of the app, and logs a warning. It is compiled
only with `fake-engine` and debug assertions. The launch extra is `photon.video_probe` (`1` or `codec`).

## Life cycle

The rules are iOS's, through the same shared entry points (`photon::frames::Scene`,
`AppModel::{window_key_changed, entered_background, entering_foreground}`), and live in
`../src/platform/android_lifecycle.rs`. They are tested on a host from Android's own events, and in part on
the Android 15 emulator ([`tests/walk-lifecycle.md`](tests/walk-lifecycle.md) says which steps).

| What Android does | What the app does |
|---|---|
| Pause, or the focus goes: a dialog, the notification shade, another app beside it | Input stops, and what is held is let go: pads, keys, the captured mouse, a scroll. The stream and the frames go on |
| Stop: the home screen, another app, the lock screen | Frames, timers and the display link stop. A session playing stays on the host and its media is dropped; a launch on its way is ended. At most 5 s of work, then the wake hold is given back |
| Start | Frames and timers again |
| Resume, with the focus | Input again, the keyboard and the mouse too if the session had them. A session left running is rejoined within 120 s of leaving, and past that the could-not-rejoin card shows. The keyboard comes back if a field has the focus, unless the person had closed it a second or more before leaving |
| The surface goes and comes, or changes size | The renderer is parked and recovered with its glyphs; the video view gets a new surface. It decides nothing about the session |
| A configuration change the manifest lists (rotation, theme, font size, …) | Taken in place |
| The activity is destroyed: swiped away, or made again for a change no manifest can list | What the stop began is finished first, so a session left running stays; then storage is drained, all within 3 s, and the process ends at once, without exit handlers (`host::end_process`): gpui-android's handles are set once per process |
| The process is killed, then started | Home offers the live session as Continue playing. Nothing rejoins by itself, as on iOS |
| Memory is short | Nothing, as on iOS: decoded artwork has a budget of its own, and off screen the surface and the stream are gone |

- **The network.** There is no `ConnectivityManager` callback and no `ACCESS_NETWORK_STATE`. No platform
  has such a signal, and core has nowhere to take one: it recovers from what it sees fail (the
  signalling socket, ICE, no media), each with its own retries and limits, and that is the same on every
  platform. A callback here would need a new input to core, shared by all of them.
- **Not covered.** Android may cut the network of an app that is off screen within those 5 s, which can
  lose the `DELETE` of a launch being ended; the server's own limits end it then. Leaving again while a
  rejoin is still on its way ends the session, on iOS too: the shared model takes it for a launch
  ([#304](https://github.com/accreleus/photon/issues/304)).
- **Known: a floating keyboard on Android 9 and 10.** Android reports a keyboard there only by the room it
  takes from the window, and a floating one takes none. Closed by hand, it comes back after a return.
- **Known: Java is let go before the renderer.** The glue tells Android the surface is free as soon as the
  event loop has read that it goes; the renderer gives it up just after, on GPUI's thread. The renderer
  holds a reference on the window, so its memory stays valid, and no frame is drawn in between. The same
  held before the app followed the life cycle.
- **Back** is Escape: it closes what is open or goes back a screen, one step per press, whether or
  not a control has focus. At the first screen, or at Home with nothing to go back to, it leaves the
  app, which stays in Recents and keeps running; at Home with a history it goes to the page before,
  as on tvOS. With the on-screen keyboard up, Android's keyboard takes the first Back and hides;
  the next is a step back from the field, which keeps its text. A hardware keyboard's Escape in a
  field is the field's (it clears a search), and a Back held down is one step. In a session it opens
  the session's menu.
- **What a text field tells the keyboard.** The keyboard gets the text that stands in a field, and where the
  cursor is, as soon as the field has the focus, as from every ordinary field of Android's: suggestions,
  corrections and capitals go by it (#436). That is meant for a server's address and an e-mail address too.
  Of a password it gets nothing, neither the text nor its length; Photon has no switch that shows one.
- **The display** stays on while a stream plays (`FLAG_KEEP_SCREEN_ON`).
- **`photon://launch/<app-id>`** starts the app, or comes to the one running, and launches the game,
  by the same rules as on macOS ([`frontend-integration.md`](../../../docs/design/frontend-integration.md)).
  Reopening the app from Recents does not open its link again. The log shows a link's scheme and host
  only.
- **Split screen** is not offered yet: the activity is not resizable, because the display's size and
  the phone or tablet form are taken once, when the window opens.

## Sound

While a stream is on screen the app holds Android's audio focus, for a game's sound (`USAGE_GAME`, which has the
volume of the engine's "Media" stream). The rules are in `../src/platform/android_audio_focus.rs`, the calls in
`src/sound.rs` and `SoundFocus.java`. The rules are tested on a host. On the Android 15 emulator most of the table
was seen on 2026-12-28, beside a test app and with calls; nobody listened, the level is the one Android's mixer
reports ([`tests/walk-sound.md`](tests/walk-sound.md) says which steps). Not seen: a request that fails, an alarm,
a real voice-chat app, Android 9, a device.

| What happens | What the app does |
|---|---|
| A stream starts to play | It asks, once. A drop that core recovers from and a quick switch are the same stream and ask for nothing |
| **Refused at the start** | The stream starts all the same. *Delayed* (the focus is locked, by a call): silent until Android grants it. *Failed*: the sound plays, since no word from Android would ever end a silence. It asks again after 1, 2, 3, 4 and 5 s, as iOS does, and anew when the app comes to the front; never off screen |
| Lost for a while: a call, an alarm, a voice chat | Silent; picture, input and session go on. The sound comes back with the focus. Meanwhile the session's menu, Controller & input, says first of all that another app has the sound, with "Play the sound here" |
| **Lost for good**: another app plays | Silent, and Android gives nothing back by itself. A notice says so, and the menu has the same button |
| "Play the sound here" | A new request, each time. If the sound does not come, a notice says so and the button stays. A request that fails leaves the one before in force, so a call that ends still gives the sound back |
| **May duck**: a notification, a navigation voice | Nothing. Android lowers the volume itself, from Android 8 on, for sound that is not speech ([Automatic ducking](https://developer.android.com/media/optimize/audio-focus#automatic-ducking)) |
| **It comes back in the background** | Behind the notification shade the picture goes on, and the sound comes back at once. Off screen there is nothing to come back: the media is gone and the focus given back. The return rejoins the session and asks anew, also after a loss for good: the person came back to the game, so it takes the sound back |
| The stream ends, or another replaces it, meanwhile | The silence ends with it. The next stream asks for itself, and what Android still says of the old request changes nothing |
| The person changes the volume meanwhile | It stays as they set it: the app never touches Android's volume. Photon has no mute of its own for a stream's sound |

- **The silence** is the one of the launch loader and the quick switch, core's `HoldStreamAudio`; one function
  decides it (`model::audio::stream_audio_held`), so the end of one reason does not end another's.
- **Known: "multi audio focus".** With this hidden setting of Android's a request of the same app may be granted
  without being listed, so a later call might not silence the game (by reading, Android 12 and 15).
- **The sink matters to ducking.** Android does not duck a player of AAudio (`PlaybackActivityMonitor`,
  `UNDUCKABLE_PLAYER_TYPES`, read in Android 9, 12 and 14). The engine's sink is OpenSL ES; with an AAudio sink the
  app would have to lower the volume itself.

## What is kept

| What | Where, in the app's private storage |
|---|---|
| The server list and the preferences | `files/photon-dev/` |
| The device key, tokens, remembered passwords, trusted certificates, plain-HTTP acknowledgements | `no_backup/com.quasar.photon.gpui.dev/`, each file sealed by an Android Keystore key |
| Artwork | `cache/photon-dev/artwork/` |

(A release build's directories have no `-dev` or `.dev`.) Nothing is backed up or moved to another
phone. [`docs/security/android-secret-storage.md`](../../../docs/security/android-secret-storage.md)
has the design and its limits.

### Checking the secret storage

[`tests/walk-storage.md`](tests/walk-storage.md) is the whole check on an emulator, step by step. In short:

The file format and the rules are tested on any machine: `cargo test --lib platform::android_vault`
in `shells/photon`. The Keystore itself needs an emulator with the app installed:

```sh
cd shells/photon/android/gradle && ./gradlew assembleDebugAndroidTest
adb install -r app/build/outputs/apk/androidTest/debug/app-debug-androidTest.apk
adb shell am instrument -w --no-hidden-api-checks \
    dev.accreleus.photon.debug.test/dev.accreleus.photon.KeystoreChecks
```

It prints a line for each check, then `OK` or `FAILED`, and uses a key of its own. (One check makes the
Keystore's own exceptions, whose constructor is not public: hence the flag.) To see what losing
the app's key does, delete it and start the app, which should ask for a sign-in:

```sh
adb shell am instrument -w -e forget com.quasar.photon.gpui.dev.vault \
    dev.accreleus.photon.debug.test/dev.accreleus.photon.KeystoreChecks
```
