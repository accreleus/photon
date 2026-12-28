# Walk: a stream's sound among other apps', on the Android emulator

For whoever next has the emulator (#473). The rules are tested on a host
(`../../src/platform/android_audio_focus.rs`); the walk is for whether Android sends what they expect.

**What has run**, on 2026-12-28 on the Android 15 phone emulator, at `1bd956d97` (a commit of #473 before its
merge, with the same app code), with the real engine and the stand-in host. **Nobody listened:** where a step says "heard", the level of Android's mixer was read instead. The
second app was a test app, see below.

| Steps | Outcome |
|---|---|
| 1.1 to 1.4, 1.6, 2.1 to 2.3, 2.5 | as expected; so was an app that borrows the sound for a while. 1.1 on Home and in the library, not on a game's page. The volume keys of 1.2 were not tried |
| 1.7 | as expected, once the row was scrolled into view: it lay below the section's edge. It comes first since (#537): in sight and pressed without a scroll, also with Photon's text at 135 % |
| 1.9 | as expected, in an accepted call: `Delayed`, the notice, and the sound when the call ended |
| Beside the list: the display off and on; the button 1.1 s after the loss | given back, then `Granted`; `Granted` |
| 1.5, 1.8, 1.10, 2.4, 2.6, 2.7 | not run |

Nothing ran on Android 9 or on a device, and no real voice-chat app was tried. No request was answered `Failed`.

Use the T3 device tools for everything a person does with the screen (`ad` below, as in
[`walk-lifecycle.md`](walk-lifecycle.md)), and `adb` for logs, calls and media keys. Run it on Android 15
(API 35), then 1.1 to 1.5 on Android 9 (API 28): from Android 12 on the system also fades the loser out by
itself; on older versions only the app does.

## 0. Set up

As in `walk-lifecycle.md` 0. The fake engine makes no sound, but asks for the focus as the real one does, so it
is enough for what the log and the screen say. **What is heard needs the real engine** (`photon-build.sh
android --gstreamer …` over the stand-in host), and a recording with the emulator's sound or somebody who
listens: those steps say **heard**.

The second app takes the sound while Photon stays in front, so it plays from the background. In the run it was a
small test app that is not in this repository: a foreground service that plays a tone and asks for the focus as it is
told, for good (`AUDIOFOCUS_GAIN`), for a while (`AUDIOFOCUS_GAIN_TRANSIENT`) or lowering the others
(`AUDIOFOCUS_GAIN_TRANSIENT_MAY_DUCK`), and gives it back. A music player that is told to play from outside should
do for 1.6; none was tried.

```sh
focus() { adb shell dumpsys audio | sed -n '/Audio Focus stack/,/^ *$/p'; }                 # who has it, and with which usage
level() { adb shell dumpsys media.audio_flinger | grep -A12 'Signal power history'; }       # the mixer's level, in dB
adb shell cmd statusbar expand-notifications                                                # the shade; `collapse` after
```

In the run the stream alone was at about -58 dB in the mean of a second, and at -120 dB while a call had the sound.

| Line in the log | Meaning |
|---|---|
| `photon: audio focus: request N, Granted` (`Delayed`, `Failed`) | asked for, and the answer |
| `photon: audio focus: request N, change -1` | lost for good. `-2`: for a while. `1`: it is back. `-3`: may duck |
| `photon: audio focus: given back` | the stream ended or the app left the screen |

## 1. The four points of the issue

| # | Do | Expect | Record |
|---|---|---|---|
| 1.1 | Music plays. Photon's library, a game's page, five seconds each | the music goes on; no `audio focus` line | log |
| 1.2 | Play | the music stops when the stream plays; one request, `Granted`; `focus` shows Photon with `USAGE_GAME`. The volume keys move "Media", and the stream with it (**heard**) | log, `focus`, recording |
| 1.3 | End session | `given back`, once. `focus` has no Photon | log, `focus` |
| 1.4 | Session. `adb emu gsm call 5551234`, let it ring 10 s, `adb emu gsm cancel 5551234` | `change -2`, no sound (**heard**), the picture goes on and no notice shows; the session's menu, Controller & input, has the row "Sound" first, with **Play the sound here** in sight without a scroll. Then `change 1`, the sound, and the row is gone. No new request | log, recording |
| 1.5 | As 1.4 with an alarm of the clock app that goes off, then is dismissed | the same | log, recording |
| 1.6 | Session. The second app plays, for good | `change -1`, no sound of the game (**heard**), the picture goes on, "Another app took the sound" for 10 s. From Android 12 on the system fades the game out first, and `change -1` comes about 2 s after the music | log, recording |
| 1.7 | After 1.6, on a phone held upright, the bar at the top or the bottom (at the side: #409): the session's menu, Controller & input, **Play the sound here** | the button is in sight without a scroll. A new request, `Granted`; the music stops, the game is heard, the row is gone and the focus is on the section's button | log, recording |
| 1.8 | 1.6, then a call that is accepted (2.1), back to Photon, **Play the sound here** | no sound, and the notice again. `Delayed`: the call ended, the sound by itself. `Failed`: it stays silent until the next press, since nothing is left to come back | log, recording |
| 1.9 | 1.4, and **Play the sound here** while it rings or during the accepted call | `Delayed` in the log (by Android's source; `Failed` is not expected during a call, so only the tests cover a failed press): no sound and the notice. The call ended: the sound by itself. `Granted`: the sound at once | log, recording |
| 1.10 | 1.6 and 1.7 with a controller alone, then with TalkBack | the button is reached and pressed; TalkBack says "Play the sound here, button" | recording |

## 2. The other cases

| # | Do | Expect | Record |
|---|---|---|---|
| 2.1 | `adb emu gsm call 5551234`, `adb emu gsm accept 5551234`, back to Photon with the call going on, Play | `Delayed`, a stream without sound. `adb emu gsm cancel 5551234`: `change 1` and the sound. If the answer is another one, write it down | log, recording |
| 2.2 | Session. Something that may duck: the second app, a notification with a sound, or a navigation app's voice | the game is quieter and then as before (**heard**); no `audio focus` line. A line with `-3` changes nothing | log, `level` during it |
| 2.3 | 1.4 with the notification shade down while the call ends | the sound is back with the shade still down | recording |
| 2.4 | 1.6, then a switch of game in the session's menu, and once more under the loader of a launch | no sound comes out when the switch or the loader ends | log, recording |
| 2.5 | 1.6, then Home, 5 s, back | `given back`; the session is rejoined and asks anew, `Granted`: the music stops. Unlike the shade, a return is a return to the game | log |
| 2.6 | 1.6, then End session, then Play | silent until the end; the new session asks for itself and is heard | log |
| 2.7 | Volume keys to zero, 1.4, volume up again | Android's volume stays as it was set throughout | recording |

## Result

Commit, image and date; every row as passed, failed or not run; the log and the recordings. A row that fails is a
finding, not a reason to try another way round.
