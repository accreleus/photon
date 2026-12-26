# Walk: leaving, coming back and losing the network, on the Android emulator

For whoever next has the emulator (ADR-0008, slice A6). The rules are tested on a host against the real
model (`../../src/platform/android_lifecycle/tests.rs`); the walk is for whether Android sends what they
expect, and whether the surfaces come back.

**What has run**, on 2026-12-26 on the Android 15 phone emulator with the fake server, each time on the
build of that moment:

| Steps | Outcome |
|---|---|
| 1.1 (once Home showed for about 0.1 s before the loader), 1.3 to 1.5, 2.1, 2.3, 3.4, 3.5, 4.1 to 4.3 | as expected. 4.3 twenty times, after one crash at the process's end that was then fixed |
| 3.1 | as expected, three times in the session; not in the library |
| 1.11 | failed: the pad stood under the pill. Repaired, then as expected |
| 3.8 | failed with Home: the closed keyboard came back. Repaired, then 5 of 5 |
| 3.9, 3.10 | as expected; the last time 5 of 5, with no `Stopped` in three of each five |
| 3.11, 3.12 | as expected, twice each |
| 5.1 | says nothing: the open connection outlived the cut |

Everything else has not run, and nothing on Android 9 or with a real server.

Use the T3 device tools for everything a person does with the screen: `device_list`, `device_open`, then
the bound `agent-device` command, called `ad` below (`help` lists what it has for Home, lock, rotation,
screenshots and recording). `adb` is only for what they cannot do: logs, the network, killing the
process, `curl`. Run it on Android 15 (API 35), then sections 1 to 3 on Android 9 (API 28). One emulator
at a time. Element names are the ones a snapshot shows.

Steps marked **real server** cannot be done here: the fake engine opens no connection, so nothing can be
cut under it.

## 0. Set up

From the repository's root, with the environment of [`README.md`](../README.md):

```sh
export P=dev.accreleus.photon.debug  W=$(mktemp -d)
scripts/dev/fake-catalogue.sh --apps 50 --port 47443                  # leave it running; it prints the account
scripts/build/photon-build.sh android --fake-quasar
adb logcat -c; adb logcat -v time RustStdoutStderr:V gpui-android:V AndroidRuntime:E '*:S' > "$W/log.txt" &
fake() { curl -sk -H 'X-Fake: 1' "$@"; }
asked() { fake https://127.0.0.1:47443/__fake/requests | jq -r '.requests[] | "\(.t_ms) \(.method) \(.path) \(.status)"' | grep /v1/sessions; }
```

Sign in, open a title and Play. Wait for the session: the HUD and the on-screen controls over black. Start
a screen recording, and `fake -X DELETE https://127.0.0.1:47443/__fake/requests` before each section.

What to look for in the log, in this order when leaving and coming back:

| Line | Meaning |
|---|---|
| `app: Deactivated`, `app: Hidden` | the rules heard it; each once, never the second without the first |
| `photon: left the foreground: the session was left running for a return` | the stream's media is gone, the session is not |
| `photon: display may sleep again` | the wake hold is given back |
| `app: Shown`, `app: Activated` | back |
| `photon: display kept awake while the stream plays` | the hold is taken again |

In every step no `PANIC at`, no `AndroidRuntime`, no `renderer not recovered`, no `destroyed with its
producer still on it`, and no black window for longer than a second after a return.

## 1. Leaving and coming back

| # | Do | Expect | Record |
|---|---|---|---|
| 1.1 | In the session, Home; wait 10 s; the app again, from its icon | the loader at once, **never Home first**, then the session. `asked` has one `POST …/signaling-token` after the return, no `DELETE`, no second `POST /v1/sessions` | the log lines above, `asked` |
| 1.2 | As 1.1, from the recent apps | the same | the same |
| 1.3 | Home, wait 130 s, come back | the card "Couldn't rejoin your session", with Launch again on it. No `signaling-token`, no `DELETE` from the app | screenshot |
| 1.4 | Launch again | a new session | |
| 1.5 | Play, Home **while the loader shows**, come back | no session: the launch was ended. The log says `the session was released`, or `no session was held` | the line |
| 1.6 | Session, Home and back within one second, five times | the session, or the loader and then the session. Never two `POST /v1/sessions`, and **no `DELETE` on the server**. Expected to fail until [#304](https://github.com/accreleus/photon/issues/304) is fixed: leaving while the loader of a rejoin is up ends the session | `asked`; if there is a `DELETE`, which return it followed |
| 1.7 | `fake -X POST https://127.0.0.1:47443/__fake/scenario -d '{"launch":"rejoin_grace_expired","fail_after_ms":600000,"rejoin_after_ms":1}'`, Play, Home, 10 s, back | the fake refuses the rejoin (`503`, then `409`): the card, not an endless loader. Then `-d '{"launch":"ok"}'` | screenshot, `asked` |
| 1.8 | Home, and wait 60 s with nothing touched. `adb shell top -b -n 3 -d 5 -p $(adb shell pidof $P)` | near 0 % CPU in all three. The figures decide: the loop logs its `heartbeat` at most once in 5 s however fast it spins, so those lines say nothing | the three CPU figures |
| 1.9 | `adb shell am force-stop $P`, start it from its icon and press Home at once, before anything is drawn; 5 s; back. Ten times, a little later each time. The same with the lock in place of Home | the app each time, never a window that stays blank | recording; the log of any blank one |
| 1.10 | In the library, scroll with a fling, Home at once, 10 s, back | the library where it stopped, no jump | recording |
| 1.11 | The on-screen pad, with the menu's pill at the top, where the fake account has it: in the session after a first Play, 1.1, 2.1, Launch again (1.4), a link, and 4.1. No rotation before the screenshot | LT, LB, RB and RT stand below the pill, wholly clear of it, each time. The pill may be at the bottom for a frame first, until the account's settings are there | a screenshot of each; a recording of 1.1 |
| 1.12 | In a session: End session, Play on another game at once, Home before its loader ends (#361); 30 s; back. Five times, a little later each time | `asked` has no `POST /v1/sessions` after Home. Back: the page Play was pressed on, no session, and the next Play works | `asked`, log |

## 2. Lock, dialogs, the notification shade

| # | Do | Expect | Record |
|---|---|---|---|
| 2.1 | In the session, lock; 10 s; unlock | as 1.1 | log |
| 2.2 | Lock, wait 130 s, unlock | as 1.3 | screenshot |
| 2.3 | Session, pull the notification shade down, wait 5 s, close it | `Deactivated` and `Activated` with **no** `Hidden`; the session goes on, `asked` is empty. With the shade half open the HUD under it is still drawn | log |
| 2.4 | Hold a control of the on-screen pad and pull the shade down (start the app with the command below) | the game gets the release at once | the `gp` line at rest |
| 2.5 | A system dialog over the session: hold the power key for the power menu, dismiss it | as 2.3 | log |
| 2.6 | A mouse captured by the session (`walk-input.md` 4), then Home and back | the pointer is free on the home screen; back, a click captures it again | |
| 2.7 | Session for longer than the screen's timeout; then Home, and the timeout again | the display stays on in the session, and sleeps on the home screen | `adb shell dumpsys window \| grep -i KEEP_SCREEN_ON` in both |

For 2.4, the input trace on the same fake server and sign-in; then Play again:

```sh
adb shell am start -S -W -a android.intent.action.MAIN -c android.intent.category.LAUNCHER \
    -n $P/dev.gpui.mobile.GpuiActivity --es photon.fake_engine 1 --es photon.input_trace 1
```

## 3. The surface, rotation, the keyboard

| # | Do | Expect | Record |
|---|---|---|---|
| 3.1 | Rotate in the library and in the session, both ways, five times | the screen follows, the text is there, the session goes on. A `SurfaceLost` with a `SurfaceCreated` is allowed; `Hidden` is not | log |
| 3.2 | Lock on its side, turn upright, unlock | the right shape, text and all | screenshot |
| 3.3 | `photon-build.sh android --video-probe`: Home and back, lock and unlock, rotate, three times each (`walk-video-surface.md` 5 to 7, then in codec mode) | the bars, then the fixture, each time. The codec stopped before its surface went | `let go in N ms` |
| 3.4 | Library search with the keyboard up, type `ni`, Home, back | the field still has `ni` and the focus, the keyboard comes up by itself, typing goes on | recording |
| 3.5 | As 3.4 with the notification shade instead of Home; then again after dismissing the keyboard with Back | nothing is lost; a keyboard that was dismissed **stays away** | recording |
| 3.6 | A change the manifest lists, in the session: dark theme (`adb shell cmd uimode night yes`, then `no`), font size (`adb shell settings put system font_scale 1.3`, then `1.0`) | taken in place: no `Destroyed`, the session goes on | log |
| 3.7 | A change nobody can list: another system font or icon shape (Settings, or `adb shell cmd overlay enable-exclusive --category <package>` with one of `adb shell cmd overlay list`) in the session | the activity may be made again, which ends the process (`the activity is gone`). Then as 4.1: `asked` has **no** `DELETE` | log, `asked` |

In 3.8 to 3.13 the search field has the focus and the log is kept: the time between `activity: the keyboard
shows: false` and `activity: Paused` says whether a second is enough (`KEYBOARD_GOES_WITH_APP`). So far a
keyboard that was up went 40 to 683 ms after `Paused`, or was not reported at all, and never before it.

| # | Do | Expect | Record |
|---|---|---|---|
| 3.8 | Close the keyboard with Back, wait 2 s, Home, 5 s, back; then tap the field | the field has the focus and the keyboard **stays away**; the tap brings it. The same with the keyboard's own close button, and with the display off and on in place of Home | recording, both log lines |
| 3.9 | Keyboard up, then leave and come back: by `adb shell input keyevent HOME`, by a quick swipe up, by a slow one held for 2 s before the app is let go, by the display off and on | the keyboard is back each time. The slow swipe is the doubtful one | recording, both log lines of each |
| 3.10 | Keyboard up, Home, and the icon as fast as it goes, five times (no `Stopped` in the log in some of them); the same with the keyboard closed 2 s before | up: it is back each time. Closed: it stays away, and `adb logcat -s ImeTracker` has no `SHOW_AUTO_EDITOR_FORWARD_NAV` (from Android 14 on; before it there are no such lines, and what is seen has to do) | log |
| 3.11 | From the home screen's own search with its keyboard up, open Photon: on Home, and in a session left running | no keyboard over Photon | screenshot |
| 3.12 | Keyboard up in the search, the notification shade down, `adb shell am start -a android.intent.action.VIEW -d photon://launch/<app-id>`, the shade up. Then: close the keyboard with Back and pull the shade down within a second, and up | the first: the game's screen or its loader, and no keyboard. The second: it stays away | recording |
| 3.13 | 3.8 and 3.9 with a floating keyboard | as there from Android 11 on. On Android 9 and 10 it is not reported, so in 3.8 it comes back: known | recording, log |

## 4. The process goes

| # | Do | Expect | Record |
|---|---|---|---|
| 4.1 | Session, Home, 5 s, `adb shell am kill $P` (as Android does when it needs the memory), then the start line below | the start, Home signed in, and **Continue playing** on the stage, as on iOS after a kill: nothing rejoins by itself. Pressing it plays | screenshot, `asked` |
| 4.2 | Session, `adb shell am force-stop $P` with the app in front, then the start line below | as 4.1 | |
| 4.3 | Session, the recent apps, swipe Photon away **at once** | the log ends with `left the foreground: the session was left running`, then `the activity is gone`. No `DELETE`: the session is the server's until its grace ends. Twenty times, half of them from the library: `adb logcat -b crash -d` stays empty | log, `asked`, the crash buffer |
| 4.4 | `adb shell am send-trim-memory $P RUNNING_CRITICAL` in the session; `COMPLETE` from the home screen | nothing changes, no crash | log |
| 4.5 | Developer options, "Don't keep activities"; session, Home, 10 s, then the start line below. Put it back | as 4.1: Android destroys the activity as it stops | log, `asked` |

**Starting the app again with the fake engine.** Without the `photon.fake_engine` extra the app has no
engine and says "Streams cannot be played here yet", so 4.1, 4.2 and 4.5 start it as the build script does,
with the line below. Other ways should differ like this; none has been tried, so record it if one does not:

| Start | The extra |
|---|---|
| Recents, after only the process went (4.1) | still there: Android makes the activity again with its first intent, and the hook is read |
| The icon, after only the process went | gone: the launcher's own intent takes its place |
| Recents or the icon, after the task was finished or the app force-stopped (4.2) | not read: from Recents Android marks the intent as history, and the icon's has none |

```sh
adb shell am start -W -a android.intent.action.MAIN -c android.intent.category.LAUNCHER \
    -n $P/dev.gpui.mobile.GpuiActivity --es photon.fake_engine 1
```

The fake lists sessions left running, so 4.1 works here. If it does not offer one, add it:
`fake -X POST https://127.0.0.1:47443/__fake/live -d '{}'`.

## 5. The network

The forward goes over adb, not the emulator's network, so airplane mode does not reach the fake. Cut the
forward for that.

| # | Do | Expect | Record |
|---|---|---|---|
| 5.1 | Session. `adb reverse --remove tcp:47443`, 10 s, `adb reverse tcp:47443 tcp:47443` | the session goes on (its media is the fake engine's), nothing on screen but what a lost control plane shows; requests come back by themselves | screenshot, `asked` |
| 5.2 | `fake … /__fake/scenario -d '{"launch":"rejoin_in_grace","fail_after_ms":15000,"rejoin_after_ms":8000}'`, Play | at 15 s "Reconnecting to the control plane" with a countdown, at 23 s the session again | recording |
| 5.3 | The same with `rejoin_grace_expired` | the countdown, then the card | screenshot |
| 5.4 | Forward cut, Home, 5 s, back, forward restored after 10 s more | the loader, then either the session or the card. Never an endless loader | log |
| 5.5 | Airplane mode on and off (`adb shell cmd connectivity airplane-mode enable`, then `disable`) in the library and in a session | no crash, nothing lost | log |
| 5.6 | **Real server.** A stream; airplane mode on for 10 s, then off | the alert, then the picture, as on the Mac | recording, seconds to the picture |
| 5.7 | **Real server.** The same for 130 s | the card | screenshot |
| 5.8 | **Real server.** A stream on Wi-Fi with mobile data on; `adb shell svc wifi disable`, then `enable` | the alert or nothing, then the picture, twice | recording, seconds each |
| 5.9 | **Real server.** 1.1, 1.3, 2.1, 4.1 and 4.3 once more | the same; on the server the session's state while away, and its end after the grace | the server's session record |

## Result

Commit, image and date; every row as passed, failed or not run; `$W/log.txt` and the recording. A row that
fails is a finding, not a reason to try another way round.
