# Walk: the first look

The launcher icon, the launch screen, the window's edges, text weight, the person's settings and the tablet
form, on an emulator. Much of it has run on the Android 15 emulator, on 2026-12-26; pull request #317 lists what
was seen and what was not tried. On the emulators for Android 9 and 11 the app opens no window (#416).
What is decided without Android is tested on a host (`gpui_android`'s `insets` and `font_weight`, `platform::android_rules`); this walk is for what is not.

Three images, because the calls differ: **A** Android 15 phone with gesture navigation, **B** Android 15 tablet
(`-d pixel_tablet`), **C** Android 11 (API 30: the launch screen and the fonts are the old ones, the insets
come as on 15), **D** Android 9 or 10 (API 28 or 29: the insets and the bars go by other calls altogether).
**C and D are owed:** the emulators show no window there. What C passes says nothing about D's rows. Rows name the image
where it matters; everything else is on A.

```sh
P=dev.accreleus.photon.debug
scripts/build/photon-build.sh android --fake-quasar
start() { adb shell am start -S -W -a android.intent.action.MAIN -c android.intent.category.LAUNCHER \
    -n $P/dev.gpui.mobile.GpuiActivity "$@"; }
night() { adb shell cmd uimode night "$1"; }          # yes, no
adb logcat -s gpui-android RustStdoutStderr > "$W/log.txt" &    # W: a directory of yours
```

`start --es photon.seed library` (also `sign-in`, `home`, `launch`) opens a screen with no server. Record with
`adb shell screenrecord`; one frame is what most of 1 is about, so step through the recording.

## 1. Icon and launch screen

| # | Do | Expect | Record |
|---|---|---|---|
| 1.1 | The home screen and the app list, after installing | Photon's icon, filling the launcher's shape, its tail not cut. The label is "Photon" | screenshot |
| 1.2 | Another icon shape, if the launcher has the choice | still whole | screenshot |
| 1.3 | Themed icons on (Wallpaper & style) | the ring and the photon in the launcher's tint, with the gap where the ring passes in front | screenshot |
| 1.4 | A new install, `night no`, start from the icon | `#040509` with the icon, then the first frame on the same colour. No white, no home screen between, not for one frame | recording |
| 1.5 | The same with `night yes`; then with the light theme chosen in Account | the same; with the light theme the launch screen is still dark (known) and gives way to the light page once | recording |
| 1.6 | 1.4 and 1.5 on C; on D (image owed) | the same (the icon is the window's background there) | recording |
| 1.7 | Home, then the app again; lock and unlock | no flash on the way back, and no wait: the screen is there within a second | recording |
| 1.8 | Start from the icon and lock at once (`adb shell input keyevent 26`), five times, sooner and later; unlock | the display goes off at once, not after 2 s; after unlocking the launch screen or the app, never an empty window | recording |

## 2. The edges

| # | Do | Expect | Record |
|---|---|---|---|
| 2.1 | Library, upright, in the light and the dark theme (Account > Appearance) | the page runs under both bars. The strip and the last row are clear of them. The status icons and the handle can be read: dark over light, light over dark | two screenshots |
| 2.2 | A cutout (developer options, "Tall cutout", then "Double"); upright, and on its side both ways | nothing to read or press is under the cutout, on whichever side it is; the page's colour is, with no black band | screenshots |
| 2.3 | Three-button navigation (`adb shell cmd overlay enable com.android.internal.systemui.navbar.threebutton`), upright and on its side | clear of the buttons, at the foot and at the side | screenshots |
| 2.4 | 2.1 and 2.3 on C; on D (image owed), with the log's `safe area` | the same | screenshots |
| 2.5 | `--es photon.seed sign-in`; tap Password | the field, and Sign in after scrolling if need be, are above the keyboard. Dismiss it with Back: the form takes the room again | recording |
| 2.6 | 2.5 on its side, on B, on C, and on D (image owed), where the keyboard is told from the navigation bar by its height (`log`: `safe area` has the keyboard's height at the bottom) | the same | log |
| 2.7 | Account, Appearance, the theme that is not the system's | the icons on the bars follow the theme that is drawn | screenshot |

## 3. A session

| # | Do | Expect | Record |
|---|---|---|---|
| 3.1 | `start --es photon.seed launch` | the bars go with the loader. The session has the whole display; its HUD and the on-screen pad are clear of the cutout and the home strip | recording |
| 3.2 | On 1080 × 2400, upright, each from the outermost pixels: `adb shell input swipe 540 2398 540 1600 200`; wait until the bars are gone; `adb shell input swipe 2 1200 600 1200 200` | the bars show for a moment, and the app is not left. The same swipe again while they show goes Home, or Back, which opens the session's menu. A swipe that starts further in (`540 2000`, `200 1200`) shows no bars and is the game's | recording |
| 3.3 | Drag the on-screen stick from close to the left edge | it is the stick's: no Back | `walk-input.md` 1 with the input trace |
| 3.4 | End the session | the bars are back, and the library is clear of them | screenshot |
| 3.5 | In the session: pull the notification shade down and close it; open the power menu (hold the power key) and dismiss it; Home and back; lock and unlock | after each the bars are hidden again without a touch, and the edges are the game's | recording |
| 3.6 | A launch that fails (`walk-lifecycle.md` 1.3, or the fake server stopped during the loader) | the card has the whole display, as on iOS. When it is dismissed the bars are back, with icons that can be read | recording |
| 3.7 | 3.1 to 3.6 on C; on D (image owed), where the bars are flags of the window and come back most easily. On Android 9 a swipe at the side is no Back | the same | |

## 4. What stands on the edges

| # | Do | Expect | Record |
|---|---|---|---|
| 4.1 | Library: tap the first and the last tile, the strip's Search, the corner controls | what was tapped, not its neighbour | |
| 4.2 | TalkBack on; move through the strip and a row (or `agent-device snapshot`) | each frame is around its control, on A, C and D (image owed), upright and on its side | screenshot |
| 4.3 | `photon-build.sh android --video-probe`; rotate, with a cutout | the bars of the probe are centred in the display, and its frame meets GPUI's | screenshot |
| 4.4 | Search, with a keyboard that puts a window of its own at the cursor (a Japanese or Chinese one, with a hardware keyboard) | that window is under the cursor, upright and on its side. The app tells the position since #449; not tried yet | screenshot |

## 5. Text weight

| # | Do | Expect | Record |
|---|---|---|---|
| 5.1 | `log` after a start on A | `Roboto: 3 heavier faces made in …`: write the time down (a debug build is slower) | log |
| 5.2 | Account: the chosen section, a button, a title beside its note | semibold and medium are heavier than regular, and no letter is misshapen or badly spaced | screenshot, enlarged |
| 5.3 | The same on C | `Roboto: 0 heavier faces`, and the same weights from the static files | screenshot |
| 5.4 | A title with ♥ or Japanese in semibold | the character is drawn | screenshot |

## 6. The person's settings, while the app is in front

| # | Do | Expect | Record |
|---|---|---|---|
| 6.1 | `adb shell settings put system font_scale 1.3`, then `2.0`, then `1.0` | the text grows at once, to 135 % at most, and shrinks back; nothing else does. Account > Appearance is at "Match system" | recording |
| 6.2 | `adb shell settings put global animator_duration_scale 0`, open a game's page and the session's menu; then `1` | they appear without moving; then they move again | recording |
| 6.3 | In the library, focus a tile and then a button (Tab, `adb shell input keyevent 61`; the ring is drawn only for keys and controllers); `adb shell settings put secure high_text_contrast_enabled 1`, then `0` | the ring is thicker and glass is opaque, then as before | screenshots |
| 6.4 | Account > Appearance at "Match system"; `night yes`, `night no` | the page, the text and the bars' icons change together | recording |
| 6.5 | Settings, Display size, one step up, back to the app; and `adb shell wm density 480`, then `reset` | everything is larger and still fits. Taps land on what is drawn, at the far corner of the screen too, a drag scrolls as far as the finger, and a mouse (`walk-input.md` 4) points where its cursor is; then as before | screenshots |
| 6.6 | 6.1 to 6.3 and 6.5 in a session | the same, and the session goes on | log |
| 6.7 | 6.4 in a session | nothing changes: a session is dark in every theme, and its bars are hidden. After it, the library is in the new one | recording |
| 6.8 | 6.1 to 6.3 with the app stopped, then started | the first frame has them | screenshot |

## 7. Phone and tablet

| # | Do | Expect | Record |
|---|---|---|---|
| 7.1 | A: library, a game's page, Account, sign-in, both ways up | the phone's layout both ways, words "this phone" | screenshots |
| 7.2 | B: the same | the tablet's layout both ways, words "this tablet" | screenshots |
| 7.3 | B: start on its side, turn it; start upright, turn it | the same two pictures | screenshots |
| 7.4 | A foldable (`-d pixel_fold`): start folded, open it; start again | the page fills the display; the tablet's layout comes with the next start (known) | screenshots |

## Result

Commit, images and date; every row as passed, failed or not run; `$W/log.txt` and the recordings. A row that
fails is a finding, not a reason to try another way round.
