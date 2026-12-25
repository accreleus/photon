# Walk: input on the Android emulator

For whoever next has the emulator (ADR-0008, slice A2). **Written without a device: nothing below has
been run**, and the APK has not been built with this code, `GpuiActivity.java` included. Expect the
first step to find something.

Use the T3 device tools for everything a person does with the screen: `device_list`, `device_open`,
then the bound `agent-device` command (`open`, `snapshot`, `press`, `screenshot`). `adb` is only for
what they cannot do: a controller, a keyboard, a mouse, logs. Element ids are the ones a snapshot
shows; the on-screen pad's are `session.touch.<control>` (`a`, `b`, `x`, `y`, `l1`, `r1`, `l2`, `r2`,
`l3`, `r3`, `view`, `menu`, `hud`, `dpad`, `left-stick`, `right-stick`).

## 0. Build, install, start a session

```sh
PHOTON_ANDROID_SEED=launch scripts/build/photon-build.sh android
adb logcat -c
adb shell am start -S -W -n dev.accreleus.photon.debug/dev.gpui.mobile.GpuiActivity \
    --es photon.seed launch --es photon.input_trace 1
adb logcat -s RustStdoutStderr gpui-android AndroidRuntime        # leave it running
```

Expect the loader, then a session with its HUD, no picture and the on-screen pad. No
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
| 1.4 | Hold the left stick, press A with a second finger | both in one `gp`; lifting A leaves the stick held |
| 1.5 | Drag across the picture, off the controls | sends `mm`; no `mb` |
| 1.6 | Drag from the picture on to a control | `mm` all the way; the control is not pressed |
| 1.7 | Drag from A on to the picture | A stays held until the lift; no `mm` |
| 1.8 | Tap the picture | sends `mb` 272 down and up |
| 1.9 | Hold A, press Home (the system's) | a `gp` at rest. Come back: nothing is held |
| 1.10 | Press `session.touch.hud` | the HUD's bar opens; touches on the picture send nothing |

## 2. Back and Escape

| # | Do | Expect |
|---|---|---|
| 2.1 | Back, in the session | the HUD's bar opens, `capture SummonHud` in the trace, the session goes on |
| 2.2 | Open a section, Back, Back | the section closes, then the bar; touch moves the pointer again at once |
| 2.3 | `adb shell input keyevent 111` (Escape), twice | as 2.1, then closed. No `k` with code 1 is ever sent |
| 2.4 | `adb shell input keyevent --longpress 111` | the bar opens and stays open |
| 2.5 | Start again with `photon.seed launch`, Back while the loader shows | the launch is cancelled, as before this change |
| 2.6 | In the library: open a game, Back | the library, as before this change |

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
| 3.10 | with no controller plugged in, `adb shell input gamepad keyevent 96` | no `gp`; the on-screen pad stays |
| 3.11 | a second shell with its own fifo and another product id, press A on it | `i` 1. Unplug the first: `i` 1 rests and the second goes on as `i` 0 (amendment 80) |
| 3.12 | outside a session: d-pad, A, B | the focus moves with a ring, presses, goes back; each acts once, not twice |

The other axis convention: register with `"vid":6353,"pid":1` (no layout file of its own), replace
codes 3 and 4 by 2 and 5 for the right stick, and use 10 and 9 (brake and gas) as the triggers. 3.4
and 3.5 hold with those codes.

## 4. A keyboard and a mouse

`adb shell input` sends these; turn the emulator's own host keyboard on for typing by hand.

| # | Do | Expect |
|---|---|---|
| 4.1 | in the session, `adb shell input keyevent 51` | sends `k` 17 down and up |
| 4.2 | `adb shell input keycombination 113 57 59 54` (Control+Alt+Shift+Z) | `capture DeliberateRelease`; the next key goes to the screens |
| 4.3 | with the HUD open, the arrows and Enter | no `k`. They move and press once something in the HUD has the focus; if nothing has it when the HUD opens, say so (only a dialog takes the focus by itself on Android) |
| 4.4 | `adb shell input keyevent 24`, in and out of a session | Android's volume panel; no `k` |
| 4.5 | `adb shell input mouse tap 500 500` outside a session | presses what is there once |
| 4.6 | `adb shell input mouse scroll 500 1000 --axis VSCROLL,-1`, over the library | it scrolls down |
| 4.7 | in the session, `adb shell dumpsys input` (`PointerCapture`) | the window has it; after 2.1 it does not; after Home it does not |
| 4.8 | a mouse: `uinput` with relative axes (`{"type":102,"data":[0,1,8]}`, buttons 272 to 276), `ev 2,0,10` | sends `mm` with dx above 0; no cursor. 272 → `mb` 272, 273 → 273, 274 → 274; `ev 2,8,1` → `ms` with dy -120 |
| 4.9 | its side button, `ev 1,275,1` | `mb` 275 and no HUD, though Android sends Back with it |
| 4.10 | text fields: type in Search with a hardware keyboard | each letter once |

## 5. Say what happened

Record each row as seen, failed (with the log line) or not run, in `docs/testing/android-test-plan.md`.
Still owed after this walk, on a device: controllers over Bluetooth and USB, several fingers of a real
hand, a real mouse and its feel, and rumble, which does not exist yet.
