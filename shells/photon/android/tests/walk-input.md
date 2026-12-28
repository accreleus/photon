# Walk: input on the Android emulator

For whoever next has the emulator (ADR-0008, slice A2). Written without a device. Most of it has run since,
on 2026-12-25 and 26 on the Android 15 emulator; pull requests #282 and #322 list what was seen and what was
not tried.

Use the T3 device tools for everything a person does with the screen: `device_list`, `device_open`,
then the bound `agent-device` command (`open`, `snapshot`, `press`, `screenshot`). `adb` is only for
what they cannot do: a controller, a keyboard, a mouse, logs. Element ids are the ones a snapshot
shows; the on-screen pad's are `session.touch.<control>` (`a`, `b`, `x`, `y`, `l1`, `r1`, `l2`, `r2`,
`l3`, `r3`, `view`, `menu`, `hud`, `dpad`, `left-stick`, `right-stick`).

## 0. Build, install, start a session

Against the offline server, which `walk-lifecycle.md` 0 starts and signs in to:

```sh
scripts/build/photon-build.sh android --fake-quasar
adb logcat -c
adb shell am start -S -W -a android.intent.action.MAIN -c android.intent.category.LAUNCHER \
    -n dev.accreleus.photon.debug/dev.gpui.mobile.GpuiActivity \
    --es photon.fake_engine 1 --es photon.input_trace 1
adb logcat -s RustStdoutStderr gpui-android AndroidRuntime        # leave it running
```

The app reads the `photon.*` extras only from a start with `-a android.intent.action.MAIN`; without it the
log says that they were ignored. Sign in, open a title and Play. Expect the loader, then a session with
its HUD, no picture and the on-screen pad. No
`UnsatisfiedLinkError` or `NoSuchMethodError` for `nativeInputDevice`, `nativeInputDeviceGone`,
`nativePointerCapture` or `gpuiSetPointerCapture`: those names meet only at run time.

A line `photon-input: … send {"t":"gp",…} gate=open` is what reached the game. Below, "sends" means
such a line. In `gp`, `buttons` is in W3C order (A 0, B 1, X 2, Y 3, LB 4, RB 5, LT 6, RT 7, View 8,
Menu 9, sticks 10 and 11, d-pad up, down, left, right 12 to 15, Guide 16) and `axes` is left x, left
y, right x, right y, with y down-positive.

## 1. Touch and the on-screen pad (phone, then a tablet image; upright, then on its side)

| # | Do | Expect |
|---|---|---|
| 1.1 | Screenshot | every control inside the safe area, none under the HUD's pill |
| 1.2 | Press `session.touch.a` | sends `gp` `i` 0 with button 0 at 1, then at 0 |
| 1.3 | Drag up from the middle of `session.touch.left-stick` | `axes[1]` goes to -1, back to 0 on the lift |
| 1.4 | Two fingers at once, the first at the stick's top edge, the second on A (see below) | a `gp` with `axes[1]` below 0 and button 0 at 1; then button 0 at 0 with the stick still held; then rest |
| 1.5 | Drag across the picture, off the controls | sends `mm`; no `mb` |
| 1.6 | Drag from the picture on to a control | `mm` all the way; the control is not pressed |
| 1.7 | Drag from A on to the picture | A is let go as the finger leaves it; no `mm` |
| 1.8 | Tap the picture | sends `mb` 272 down and up |
| 1.9 | Hold A for six seconds, `agent-device longpress <A x> <A y> 6000 &`, and meanwhile `adb shell input keyevent HOME` (the device tool is busy holding) | a `gp` at rest at once. Open the app again: nothing is held |
| 1.10 | Press `session.touch.hud` | the HUD's bar opens; touches on the picture send nothing |

**Syntax to confirm at walk time (1.4).** `agent-device` 0.22.13, as published on npm, documents
`gesture tap <x1> <y1> <x2> <y2> --hold-ms <ms>`: 2 to 5 points held together, lifted in reverse
order. The version `device_open` hands out may differ, so read its `help gestures` first. The stick's
point goes first and A's second, with `--hold-ms 1500` and the centres from the snapshot. If it has no such
gesture, `gesture pan <x> <y> <dx> <dy> <ms> --pointer-count 2` from the pad's middle at least shows two
contacts followed apart. Failing both, record 1.4 as not run and leave it for a device.

## 2. Back and Escape

`adb shell input keyevent` has no scan code, which is fine here: Back and Escape go by their key code.

| # | Do | Expect |
|---|---|---|
| 2.1 | Back, in the session | the HUD's bar opens, `capture SummonHud` in the trace, the session goes on |
| 2.2 | Open a section, Back, Back | the section closes, then the bar; touch moves the pointer again at once |
| 2.3 | `adb shell input keyevent 111` (Escape) while the game has the keyboard | sends `k` 1 down and up; the HUD stays closed. Then 4.2's chord, and Escape again: the HUD's bar opens and no `k` goes |
| 2.4 | `adb shell input keyevent --longpress 4` (Back), and after the chord `--longpress 111` | each opens the bar once, and it stays open |
| 2.5 | End the session, Play again, Back while the loader shows | the launch is cancelled, as before this change |
| 2.6 | In the library: open a game, Back | the library, as before this change |
| 2.7 | In a session: the menu, Switch game, another game, and Back twice while its scene stands; then once the new game plays | nothing during the switch, the session goes on, and no menu stands over the new game: touch and keys are its own at once. Then Back opens the menu |
| 2.8 | Press Play, and Back in the moment in which the picture replaces the loader; and Back in the moment in which a session ends. Ten times each | the menu, or the launch is cancelled; after the end one page back, never a step that belongs to the screen before |

Do 2.1 before touching anything too: with nothing focused is where a missed key would show.

## 3. A controller

The emulator has none. Android's own `uinput` tool makes one, a real `InputDevice` with a descriptor,
until its input ends. These shell functions keep it plugged in and press things:

```sh
W=$(mktemp -d); mkfifo "$W/pad"
plug() {    # plug <name>: an Xbox 360 layout (vendor 0x045e, product 0x028e)
  adb shell uinput - < "$W/pad" & exec 9> "$W/pad"
  cat >&9 <<JSON
{"id":1,"command":"register","name":"$1","vid":1118,"pid":654,"bus":"usb",
 "configuration":[{"type":100,"data":[1,3]},
  {"type":101,"data":[304,305,307,308,310,311,314,315,316,317,318]},
  {"type":103,"data":[0,1,2,3,4,5,16,17]}],
 "abs_info":[
  {"code":0,"info":{"value":0,"minimum":-32768,"maximum":32767,"fuzz":16,"flat":128,"resolution":0}},
  {"code":1,"info":{"value":0,"minimum":-32768,"maximum":32767,"fuzz":16,"flat":128,"resolution":0}},
  {"code":3,"info":{"value":0,"minimum":-32768,"maximum":32767,"fuzz":16,"flat":128,"resolution":0}},
  {"code":4,"info":{"value":0,"minimum":-32768,"maximum":32767,"fuzz":16,"flat":128,"resolution":0}},
  {"code":2,"info":{"value":0,"minimum":0,"maximum":255,"fuzz":0,"flat":0,"resolution":0}},
  {"code":5,"info":{"value":0,"minimum":0,"maximum":255,"fuzz":0,"flat":0,"resolution":0}},
  {"code":16,"info":{"value":0,"minimum":-1,"maximum":1,"fuzz":0,"flat":0,"resolution":0}},
  {"code":17,"info":{"value":0,"minimum":-1,"maximum":1,"fuzz":0,"flat":0,"resolution":0}}]}
{"id":1,"command":"delay","duration":1500}
JSON
}
ev() { echo "{\"id\":1,\"command\":\"inject\",\"events\":[$1,0,0,0]}" >&9; }   # ev type,code,value
unplug() { exec 9>&-; }
```

If `uinput` refuses the registration, read the image's own
`frameworks/base/cmds/uinput/README.md`: the format has changed between versions. Without it,
`adb shell input gamepad keyevent 96` sends a press from no device, which by design presses nothing
(3.10) and so checks only that.

| # | Do | Expect |
|---|---|---|
| 3.1 | `plug pad`, then `adb shell dumpsys input` | listed with sources including GAMEPAD and JOYSTICK; the on-screen pad goes away by itself; a `gp` `i` 0 at rest |
| 3.2 | `ev 1,304,1`, `ev 1,304,0`; the same for each code | button 0; then 305 → 1, 307 → 2, 308 → 3, 310 → 4, 311 → 5, 314 → 8, 315 → 9, 317 → 10, 318 → 11, 316 → 16 |
| 3.3 | `ev 3,1,-32768` | left y is -1 (pushed up); no `mm`, no tap at the window's corner |
| 3.4 | `ev 3,3,16384`, `ev 3,4,32767` | right x about 0.5, right y 1 |
| 3.5 | `ev 3,2,64`, `ev 3,5,255` | button 6 about 0.25, button 7 at 1 |
| 3.6 | `ev 3,17,-1`, `ev 3,16,1`, then 0 | buttons 12 and 15 |
| 3.7 | hold `ev 1,315,1` for a second | the HUD opens (core's Start hold). `ev 3,17,1` then moves the focus, `ev 1,304,1` presses, `ev 1,305,1` closes |
| 3.8 | hold A, `unplug` | a `gp` `i` 0 at rest; the on-screen pad comes back |
| 3.9 | `plug pad` again | `i` 0, nothing held |
| 3.10 | with no controller plugged in, `adb shell input gamepad keyevent 96` | no `gp`; the on-screen pad stays. Outside a session Android may turn it into the d-pad's centre |
| 3.11 | a second shell with its own fifo and another product id, press A on it | `i` 1. Unplug the first: `i` 1 rests and the second goes on as `i` 0 (amendment 80) |
| 3.12 | outside a session: d-pad, A, B | the focus moves with a ring, presses, goes back; each acts once, not twice |
| 3.13 | hold a stick (`ev 3,0,32767`), press Home, come back, then `ev 1,304,1` | a `gp` at rest on leaving; coming back, button 0 goes out at once with the axes at 0 (Android's cancel does not leave the stick held) |
| 3.14 | a TV remote: `plug` with keys `[103,108,105,106,353]`, no axes (drop type 103 and `abs_info`), its own vendor and product. `ev 1,103,1`, `ev 1,103,0`, then 353 | `dumpsys input` lists it, and the on-screen pad stays. Outside a session the arrows move the focus and 353 presses. In one, 103 sends `k` 103, 353 sends nothing, and neither presses anything on screen |

The other axis convention: register with `"vid":6353,"pid":1` (no layout file of its own), replace
codes 3 and 4 by 2 and 5 for the right stick, and use 10 and 9 (brake and gas) as the triggers. 3.4
and 3.5 hold with those codes.

## 3a. Nothing of Android's over the session

The mouse is 4.8's. Android's own cursor and keyboard are in a screenshot, so a picture decides these.

| # | Do | Expect |
|---|---|---|
| 3a.1 | plug the mouse in (register it) while the session has the capture, then `ev 2,0,10` | no cursor after a second, `mm` as in 4.8. Without the fix it stands in the middle of the screen, where Android puts a new one, does not move, and goes after 15 s |
| 3a.2 | the same with the mouse plugged in before Play; and unplugged and plugged in again in the session | no cursor either |
| 3a.3 | in 3a.1, `adb shell dumpsys input` | `Pointer Capture Requested: true` and our window as the one that has it, now and ten seconds later: the capture is given up and taken once for each mouse, not over and over |
| 3a.4 | open the HUD with Back, move the mouse | the cursor is there and moves |
| 3a.5 | the first key: with 4.11's keyboard plugged in before Play, start a session by a tap on Play, wait for the picture, `ev 1,17,1`, `ev 1,17,0`. Ten sessions; then five with a controller plugged in and Start held, and five with Home and back to Photon by its icon | `k` 17 down and up every time, and no on-screen keyboard. `adb shell dumpsys window` has `ALT_FOCUSABLE_IM` in our window's `fl=` in the session and not after it |
| 3a.6 | after 3a.5 end the session and tap the search field; again right after the session's page has gone | the keyboard comes up and types |
| 3a.7 | only if 3a.5 fails: `adb logcat -s ImeTracker` across the key, and the same step with the extra `photon.input_trace` | the `reason` of the line `onRequestShow` says who asked for the keyboard, and a missing `raw` line that the press was kept before it got to the app |

## 4. A keyboard and a mouse

`adb shell input` sends these; turn the emulator's own host keyboard on for typing by hand.

| # | Do | Expect |
|---|---|---|
| 4.1 | in the session, `adb shell input keyevent 51` | sends `k` 17 down and up |
| 4.2 | `adb shell input keycombination 113 57 59 54` (Control+Alt+Shift+Z) | `capture DeliberateRelease`; the next key goes to the screens. The chord again: the next key is the game's. Then open the menu, a section too, and the chord: the menu closes, and the next key is the game's |
| 4.3 | with the HUD open, the arrows and Enter | no `k`, whether Back, Start held or a tap on the menu's own button opened it; closed again, the next key is a `k`. They move and press once something in the HUD has the focus; if nothing has it when the HUD opens, say so (only a dialog takes the focus by itself on Android) |
| 4.4 | `adb shell input keyevent 24`, in and out of a session | Android's volume panel; no `k` |
| 4.5 | `adb shell input mouse tap <x> <y>` on a control, outside a session | presses it once. It has no button, so it is a touch: a real click is 4.8's |
| 4.6 | over the library, on an Android 15 image (`input` has no `scroll` before it): `adb shell input mouse scroll 500 1000 --axis VSCROLL,-1`. On an older one: 4.8's mouse, `ev 2,8,-1` | it scrolls down |
| 4.7 | in the session, `adb shell dumpsys input` (`PointerCapture`) | the window has it; after 2.1 it does not; after Home it does not |
| 4.8 | a mouse: `uinput` with relative axes (`{"type":102,"data":[0,1,8]}`, buttons 272 to 276), `ev 2,0,10` | sends `mm` with dx above 0; no cursor. 272 → `mb` 272, 273 → 273, 274 → 274; `ev 2,8,1` → `ms` with dy -120 |
| 4.9 | its side button, `ev 1,275,1` | `mb` 275 and no HUD, though Android sends Back with it |
| 4.10 | text fields: type in Search with a hardware keyboard | each letter once |
| 4.11 | places, not letters: a keyboard through `uinput` (`{"type":100,"data":[1]}`, `{"type":101,"data":[1,16,17,28,30,31,32,42,44,57,86]}`), its layout set to French in Settings > System > Physical keyboard. In the session `ev 1,16,1`, `ev 1,16,0`, then 86 | sends `k` 16 (what a US keyboard calls Q, though it types A), and `k` 86. In Search the same key types `a` |
| 4.12 | after a return: Home during a session, back, and no click. Then the notification shade down and up. Then with the HUD open, Home and back. Then 4.2's chord, Home and back; and the HUD open and the shade | after the first three, once the picture is there: a line `back in the app: the session had the input`, `dumpsys input` shows the pointer capture, no cursor, and `ev 2,0,10` sends `mm`. After the chord, and with the HUD still open, neither: a click of 4.8's mouse on the picture (`ev 1,272,1`, `ev 1,272,0`) sends no `mb`, closes the HUD and captures, and then `mm` goes |
| 4.13 | after Home and back, tap the picture with a finger | touch works as in 1.8 |
| 4.14 | a key held through Home: with 4.11's keyboard `ev 1,17,1`, Home, `ev 1,17,0`, back | `k` 17 goes up on leaving; nothing is held on return, and the next `ev 1,17,1`, without a click, sends one press |
| 4.15 | on the sign-in form against `fake-quasar` (`photon-build.sh android --fake-quasar`), type the password on the on-screen keyboard and at once click Sign in with 4.8's mouse; again with a controller's A on the focused button | the whole password is sent each time: what was typed is delivered before the click and before the controller |
| 4.16 | a held key, against `fake-quasar`: a keyboard through `uinput` as in 4.11, with the keys 1, 2, 3, 14, 15, 16, 18, 26, 28, 29, 30, 33, 42, 43, 57, 58, 69, 76, 79, 83, 100, 105 and 106. On the sign-in form with a wrong password, the focus in Password: `ev 1,28,1`, two seconds, `ev 1,28,0` | one attempt in `fake-quasar`'s log and one message |
| 4.17 | the same with Space (57) held on a focused button that toggles something; then in Search a letter (30), Backspace (14) and Left (105) held | the button toggles once. The letter, Backspace and the arrow repeat until they are let go |
| 4.18 | 4.16's keyboard set to French, in Search: 16; 3; Shift (42) with 3; AltGr (100) with 18 | `a`, `é`, `2`, `€` |
| 4.19 | dead keys on it: 26 then 18; 26 then 57; 26 twice; 26 then 16 with a pause and Shift between; 26 then 28 | `ê`; `^`; `^`; `Â`; `^` and then one search |
| 4.20 | the layout set to Turkish F: in Search type a word, Control (29) with 33, then 33 alone | all is selected, and `a` replaces it. Android calls this key F, and only the layout says that it is the A: by its code it would be the shortcut for Find games. (French and German prove nothing here: they give their letters the right codes themselves) |
| 4.21 | change the layout to German in Settings while Photon stays open, come back, and press 26, 16 and 43 in Search | `ü`, `q` and `#`, at the first press |
| 4.22 | the keypad's 1 (79) in Search, with Num Lock on and after 69 | `1`; then the cursor goes to the end and nothing is typed |
| 4.23 | in Search type `ab🔑` on the on-screen keyboard, Left (105) on the hardware one and at once Backspace on the screen; then 26 and a letter on the screen | `a🔑`; then the letter alone, with no accent |
| 4.24 | Escape (1) held for two seconds, two screens away from Home; then with a dialog open there | back one screen; then the dialog closed and the screen still there, however long it is held |
| 4.25 | Enter (28) held for two seconds on Play | one launch in `fake-quasar`'s log. The loader and the session that follow get nothing from it: no Cancel is pressed, no `k` 28 is sent |
| 4.26 | Space (57) held on a button that opens a screen or a dialog with the focus in a text field | the button acts once and the field stays empty. Let go and press again: one space |
| 4.27 | Caps Lock (58) pressed and let go, on the German layout, in Search: 16; Shift (42) with 16; 3. Then 58 again and 16 | `Q`, `q`, `"`, `q` |
| 4.28 | a key through the input connection: type `abc` in Search with 4.16's keyboard, tap the field, and press Backspace on the on-screen keyboard three times, then hold it with more text there | one character each time, though the input method never saw the text; held, it goes on. Gboard may ask for a deletion instead of sending the key: `adb shell dumpsys input_method` names the one in use; try AOSP's too |
| 4.29 | a dead key and then another field, French, on the sign-in form with the focus in Email: 26, Tab (15), 18. Again with a tap on Password instead of Tab | with Tab, `^` in Email and `e` in Password. With the tap, nothing in Email and `e` in Password: never `ê` |
| 4.30 | a key held through Home, outside a session: a letter (30) down in Search, two seconds, Home, back to Photon, one second, and up. Again with Space on a focused button | Android goes on repeating it, but nothing is typed or pressed after the return until the key is pressed anew |
| 4.30a | the same with the notification shade instead of Home: the letter down in Search, `adb shell cmd statusbar expand-notifications`, two seconds, `adb shell cmd statusbar collapse`, one second, and up. On a French layout also 26, the shade, back, 18 | nothing is typed after the shade has gone; `e` and not `ê` |
| 4.31 | the keypad without Num Lock: 5 (76) on a focused button and in Search; the dot (83) in Search with the cursor before a letter. Then with Num Lock | 5 does nothing and presses nothing; the dot deletes the letter. Then `5` and the layout's `.` |
| 4.32 | Shift (42) with the keypad's 1 (79) in Search, the cursor in the middle, without Num Lock and with it | selects to the end; then `1` |

The layout of such a keyboard can be chosen only by hand in Android's settings (System, Physical keyboard):
`adb` has no command for it. **What an emulator cannot show:** the emulator's own keyboard sends the host's
keys as an American one, so typing on the host proves nothing about layouts; a real keyboard that names its
own country; and an on-screen keyboard's own handling of a hardware keyboard other than that of the image's.
4.23's first part has to fall within one frame, so seeing it work once proves little: the rule is in the host
tests (`text_input.rs`).

## 4a. What the keyboard knows of a field (#436)

With Gboard, its suggestions on, in Search unless a row says otherwise. "On the screen" is a tap on Gboard's
keys, "hardware" `adb shell input keyevent` or 4.16's keyboard. What Android was told is in
`adb shell dumpsys input_method` (`initialSelStart`, `mCursorSelStart`). Do it on an image of Android 9 or 10
and on one of Android 11 or later: the first has no initial text and has to ask for it.

| # | Do | Expect |
|---|---|---|
| 4.33 | the case of the issue: `h` on the screen, Back (the keyboard closes), tap the field, `el` on the screen | the field has `hel`, and the suggestions are for `hel` (`hello`, `help`), not for `el`. Pick one: it takes the place of `hel` |
| 4.34 | 4.33 again, looking only at the keyboard while it opens; a screen recording at full rate helps | it comes up once. Say so if it flickers or its row of suggestions changes twice: the field's second connection follows one frame after the first |
| 4.35 | `one twoo` on the screen, hardware Backspace (67), `r` on the screen, pick a suggestion | suggestions for `twor`; the suggestion takes the place of `twor` alone, and `one ` stays |
| 4.36 | `he` on the screen, `l` hardware (40), `l` on the screen, pick `hello` | `hello `, not `hellol ` |
| 4.37 | `one hel` on the screen, hardware Left (21) twice, `a` on the screen | `one hael`; no letter is lost or there twice |
| 4.38 | `blue hel` on the screen, tap between `bl` and `ue`, `a` on the screen | `blaue hel`, and no space in the middle |
| 4.39 | `he` on the screen, Home, back to Photon, `l` on the screen | suggestions for `hel` |
| 4.40 | clear the field; ten letters hardware, with the keyboard up, one every half second | each letter once. Gboard stays as it is, without a flicker for each letter; its suggestions follow the word. Then a letter on the screen goes on with the same word |
| 4.41 | `hello` on the screen, then clear the search with its own button; that takes the focus and the keyboard closes. Tap the field again, `w` on the screen | the field has `w`, and the suggestions are for `w` |
| 4.42 | `ab🔑cd` in the field, tap on each side of the key in turn and type `x` on the screen | `x` stands where the cursor was, and the key is whole |
| 4.43 | the sign-in form: an e-mail address is there, tap in the middle of it, type a letter | it stands there. The same with a server's address |
| 4.44 | the sign-in form: type a password, close the keyboard, tap the field again, type one more letter; then `adb shell dumpsys input_method` and `adb logcat -d` | no suggestions at any time; `initialSelStart=0`; neither the password nor any part of it is in the two outputs |
| 4.45 | the sign-in form: a letter in the e-mail field, Home at once, back to Photon with the focus in the password field; type a letter | no suggestions, and `adb shell dumpsys input_method` has a password's type (`inputType=0x80081`). `adb logcat -d` has no `no secure text input source` |

## 5. Say what happened

Record each row as seen, failed (with the log line) or not run, in `docs/testing/android-test-plan.md`.
Still owed after this walk, on a device: controllers over Bluetooth and USB, several fingers of a real
hand, a real mouse and its feel, and rumble, which does not exist yet.
