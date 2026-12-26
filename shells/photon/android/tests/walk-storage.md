# Walk: secret storage on the Android emulator

For whoever next has the emulator (ADR-0008, slice A3). Part A has passed on the Android 15 emulator, on
2026-12-26. Part B could not be done on the screen: the Android 11 emulator offers Photon no usable graphics
(#416), and only `KeystoreChecks` have passed there. The design it checks is
[`docs/security/android-secret-storage.md`](../../../../docs/security/android-secret-storage.md).

Do all of it on Android 15 (part A), then on Android 11 (part B), which is the only place the probe key
runs on a real Keystore. One emulator at a time. If you must give the screen up, stop after a numbered
section, never inside one.

Use the T3 device tools for everything a person does with the screen: `device_list`, `device_open`, then
the bound `agent-device` command, called `ad` below. `adb` is only for what they cannot do: installing,
logs, `run-as`, `am instrument`. Things to know about `ad`:

- `ad open <package> --relaunch` stops the app and starts it. An intent extra needs the `=` form:
  `--launch-args=--es --launch-args=photon.seed --launch-args=library`. The app reads its `photon.*`
  extras only from a start whose action is MAIN: if the log says one was ignored, use `adb shell am start
  -a android.intent.action.MAIN` as `photon-build.sh` does.
- `ad press 'label="Sign in"' --settle` presses by the name a snapshot shows.
- `ad record start --scope device <file>` may save into the current directory whatever path it is given:
  look at what `ad record stop` prints, and move the file.

## 0. Set up, once

`JAVA_HOME`, `ANDROID_HOME`, and `CARGO_TARGET_DIR` if you share one, as in [`README.md`](../README.md).
Run everything from the repository's root.

```sh
export P=dev.accreleus.photon.debug  W=$(mktemp -d)  EVIDENCE=<a directory outside the repository>
export PATH="$ANDROID_HOME/platform-tools:$ANDROID_HOME/emulator:$ANDROID_HOME/cmdline-tools/latest/bin:$PATH"
checks() { adb shell am instrument -w --no-hidden-api-checks "$@" $P.test/dev.accreleus.photon.KeystoreChecks; }
```

The fake server, which listens on this machine only and takes `player@fake-quasar.example` /
`fake-password`. Leave it running for both parts: a new one has another certificate unless it gets the
same `--tls-dir`.

```sh
(cd shells/photon && cargo +1.100.0 build --locked -p fake-quasar)
"${CARGO_TARGET_DIR:-shells/photon/target}/debug/fake-quasar" --port 47443 --tls-dir "$W/tls" \
    > "$W/fake.json" 2> "$W/fake.err" &  FAKE=$!
```

The `KeystoreChecks` package, with no emulator needed:

```sh
(cd shells/photon/android/gradle && ./gradlew assembleDebugAndroidTest)
T=shells/photon/android/gradle/app/build/outputs/apk/androidTest/debug/app-debug-androidTest.apk
```

| # | Expect | Record |
|---|---|---|
| 0.1 | The Java compiles, the checks' and the app's own | the commit, and any compiler error whole |
| 0.2 | `$W/fake.json` holds one line with `api`, `tls_sha256` and `token` | nothing: the token is what step 6 looks for |

## A. Android 15 (API 35), the AVD `photon-a1`

```sh
R="$W/api35"; mkdir "$R"        # this part's log and files
emulator -avd photon-a1 -no-window -no-audio -no-boot-anim -no-snapshot -gpu host > "$R/emulator.log" 2>&1 &
adb wait-for-device; until [ "$(adb shell getprop sys.boot_completed | tr -d '\r')" = 1 ]; do sleep 2; done
```

(`photon-a1` is any `google_apis` `arm64-v8a` image of API 35: README.) Then sections 1 to 7.

### 1. Install as a new install

```sh
adb uninstall $P; adb uninstall $P.test
adb logcat -c; adb logcat -v time > "$R/logcat.txt" &  LOG=$!
adb reverse tcp:47443 tcp:47443
scripts/build/photon-build.sh android
adb install -r "$T"
```

After 1.1, the log is read with:

```sh
grep -e 'sealed by the Android Keystore' -e 'no secret is kept' "$R/logcat.txt"                              # 1.2
grep -e 'FATAL EXCEPTION' -e 'PANIC at' -e NoSuchMethodError -e ClassNotFoundException "$R/logcat.txt"      # 1.3
```

"Unknown package" from the two uninstalls is fine. `photon-build.sh android --fake-quasar` does as well: it
makes the same forward, and also lets a game be played, which this walk does not need. A launch that names
no seed uses the app's real storage. **Never pass
`photon.seed` in this walk:** a seed keeps its secrets in memory and proves nothing here.

| # | Do | Expect | Record |
|---|---|---|---|
| 1.1 | The script finishes; `device_screenshot` | "Add a Quasar server" is drawn, not a black window | screenshot |
| 1.2 | The first command | `photon: secrets are sealed by the Android Keystore`, and not the WARNING | the line |
| 1.3 | The second, now and again at the end of section 4 | nothing from Photon's process (the emulator's Bluetooth service may crash by itself) | any hit |

### 2. The first sign-in, which makes the key

Start a recording. "No key" reaches Rust as the name of a Java exception; if that name does not match,
nothing can be kept, and this is where it shows.

| # | Do | Expect | Record |
|---|---|---|---|
| 2.1 | Type `https://127.0.0.1:47443`, Continue | the certificate review; its fingerprint is `tls_sha256` of `$W/fake.json` | screenshot |
| 2.2 | Trust this certificate; e-mail, password; tick "Remember password on this phone"; Sign in | Home. No "This sign-in will not be remembered", no message with "keychain" in it | screenshot |
| 2.3 | `adb shell run-as $P ls -l no_backup/com.quasar.photon.gpui.dev` | four files, `-rw-------`: `device-key.device_key`, and `token.`, `password.` and `pin.` with one id | the listing |
| 2.4 | `grep PhotonKeystore "$R/logcat.txt"` | `the key is not in a StrongBox: android.security.keystore.StrongBoxUnavailableException`: **once in part A, twice in part B** (the probe's key is made first). No "the Keystore key is lost" | the lines |

If 2.2 shows an error, copy its text and stop. `KeystoreVault$NoKeyException` in it means that the names in
`src/keystore.rs` do not match the Java. `ProviderException` means that this image says "no StrongBox"
another way, which `KeystoreVault.create` no longer accepts.

### 3. Restart

| # | Do | Expect | Record |
|---|---|---|---|
| 3.1 | `adb shell am force-stop $P`, then `ad open $P` | Home, signed in, with nothing asked | screenshot; keep recording |
| 3.2 | The log since then | `opening saved server https://127.0.0.1:47443`; no "can no longer be opened"; no new `PhotonKeystore` line | the lines |

While the app is signed in, the system's Back. In 3.3 to 3.5 press it **right after a tap**, with no arrow
key or Tab in between: a tap can leave no control focused, or one that is no longer drawn. It is the
system's Back (`ad help` names the press), never a Back button that the app draws.

| # | Do | Expect | Record |
|---|---|---|---|
| 3.3 | From Home: tap Library, tap a game, Back, Back. Then tap the avatar, Account settings, Back | the library, Home, and Home again: one page for each press, and the app stays | keep recording |
| 3.4 | Open the search from the library, Back. The same with the account menu, with Change on a game's page, and with a picker in Account (Streaming, default profile) | what was opened closes, and the page behind it stays | any that differs |
| 3.5 | Restart as in 3.1. Tap Library, then tap Home, Back | the library: Home has a page to go back to, as on tvOS | screenshot |
| 3.6 | Back, to Home; Back once more; then `ad open $P` without `--relaunch` | the app leaves the screen only at the last press, and comes back on Home, signed in | screenshot |
| 3.7 | Tap the magnifier, choose "Go to Search", tap the field, type `rally`. Back. Back again. Then the same way to Search | the first Back hides the keyboard and the page stays; the second goes to the page before; the field still has `rally` | keep recording |
| 3.8 | On Search, tap the field, Back, then a keyboard's Escape (`adb shell input keyevent 111`) | the field is cleared and the page stays: Escape is not Back | screenshot |
| 3.9 | The same two Backs in the search palette's field, in Account's "rename a device", and in the sign-in's e-mail field | the keyboard hides, then that layer closes, and the page behind it stays; from the sign-in, the form before it | any that differs |
| 3.10 | From a game's page reached through the library, hold Back (`adb shell input keyevent --longpress 4`) | one page back | any that differs |
| 3.11 | With no saved server, tap the address field, then `adb shell input keyevent 111` (Escape) and `adb shell input keyevent --longpress 111`; then tap beside the field and Escape again | the app stays while the field has the focus; the last one leaves it, once | keep recording |
| 3.12 | On Search with `rally` in the field and the keyboard up, a Back that the input method sends itself: from an on-screen keyboard with a Back key (Hacker's Keyboard has one) | the page before, once, and the search keeps its text | which keyboard |

### 4. The key is deleted

| # | Do | Expect | Record |
|---|---|---|---|
| 4.1 | `checks -e forget com.quasar.photon.gpui.dev.vault` (it stops the app) | `ok: forgot the key …`, `OK` | the output |
| 4.2 | `ad open $P` | the sign-in form for the saved server, no crash | screenshot |
| 4.3 | The log since then | "the stored … can no longer be opened; treated as not stored" for the device key, the token, the pin and the password; **one** new StrongBox line, in part B too (the probe's key is still there) | the lines |
| 4.4 | Sign in, without adding the server again | refused: "no certificate is pinned for this server". A lost pin is never trust | screenshot |
| 4.5 | Change server; Remove, and Remove in the dialog; add the server again as in 2.1 and 2.2 | Home | screenshot |
| 4.6 | Repeat 3.1 | Home, signed in. Stop the recording | the recording |

### 5. The Keystore's own answers

```sh
checks | tee "$EVIDENCE/keystore-checks-api$(adb shell getprop ro.build.version.sdk | tr -d '\r').txt"
```

| # | Expect | Record |
|---|---|---|
| 5.1 | **13** lines that start with `ok:`, two in brackets, no `FAILED`, and `OK` at the end | the whole output |
| 5.2 | In brackets: `in secure hardware: false`, and the exception for a key deleted while it is held. Part A: `KeyPermanentlyInvalidatedException`, or another that the check still takes for a lost key. Part B: a plain `InvalidKeyException`, which is not taken for one | as 5.1 |
| 5.3 | `checks -e forget com.quasar.photon.gpui.dev.vault.probe`. Part A: `FAILED`, which is right, because Android 12 and later never makes a probe key. **Part B: `OK`: the probe ran in the app** | the output |

`FAILED (java.lang.NoSuchMethodException)` on the check "only a corrupted or missing key is lost" means the
hidden constructor it uses is another one on this image, or that the flag was left out: record it as "not
checked", not as a fault of the vault.

### 6. Nothing in the clear

```sh
secret() { python3 -I -c 'import json,sys; print(json.load(open(sys.argv[1]))[sys.argv[2]])' "$W/fake.json" $1; }
kill $LOG; mkdir "$R/data"; adb exec-out run-as $P tar cf - files no_backup shared_prefs 2>/dev/null | tar xf - -C "$R/data"
for s in fake-password "$(secret token)" "$(secret tls_sha256)" player@fake-quasar.example access_token; do
  printf '%.9s…  logcat %s  files %s\n' "$s" "$(grep -aiFc -- "$s" "$R/logcat.txt")" \
      "$(grep -raiFl -- "$s" "$R/data" | wc -l | tr -d ' ')"
done
echo "control: $(grep -c 'photon: ' "$R/logcat.txt") log lines, $(grep -rlF 127.0.0.1:47443 "$R/data" | wc -l) file"
```

| # | Expect | Record |
|---|---|---|
| 6.1 | 0 and 0 for all five. The control is above 0 log lines and exactly 1 file (`servers.json`, which holds the address in the clear by design) | the printed table |

It does not look for the device key, whose value nothing here knows. Do not keep `$R/logcat.txt` as
evidence, only the lines a step asks for.

### 7. Backup

```sh
"$ANDROID_HOME"/build-tools/35.0.0/aapt2 dump xmltree --file res/xml/data_extraction_rules.xml \
    shells/photon/android/gradle/app/build/outputs/apk/debug/app-debug.apk > "$R/rules.txt"
grep -c -e 'E: cloud-backup' -e 'E: device-transfer' -e 'E: cross-platform-transfer' "$R/rules.txt"          # 7.1
adb shell dumpsys package $P > "$R/package.txt"; grep -c ALLOW_BACKUP "$R/package.txt"                       # 7.2
grep -i -e 'data.extraction' -e XmlPullParser "$R/logcat.txt"                                                # 7.3
adb shell bmgr backupnow $P                                                                                  # 7.4
```

| # | Expect | Record |
|---|---|---|
| 7.1 | 3 | the count |
| 7.2 | 0 | the count |
| 7.3 | nothing about Photon: the app was installed and started with a section this Android does not know | any hit |
| 7.4 | "Backup is not allowed", or that the backup manager is disabled on this image | the output |

Then clean up this emulator and stop it (part B: only after B.4):

```sh
adb uninstall $P; adb uninstall $P.test; adb reverse --remove-all; adb emu kill
```

## B. Android 11 (API 30), an AVD of its own

```sh
echo no | avdmanager create avd -n photon-api30 -k "system-images;android-30;google_apis;arm64-v8a" -d pixel_7
R="$W/api30"; mkdir "$R"
emulator -avd photon-api30 -no-window -no-audio -no-boot-anim -no-snapshot -gpu host > "$R/emulator.log" 2>&1 &
```

Wait for the boot as in part A, and use `device_list` again: the device has another name. The order is
**sections 1 to 5, then B.2 to B.4, then sections 6 and 7**. What differs in the sections is marked "part B"
there, and:

| # | Do | Expect | Record |
|---|---|---|---|
| B.1 | 1.1 | The same screen. Photon has not been seen on Android 11 before. If the window stays black, record the `gpui-android` lines about the GPU, skip what needs the screen, and still do 5.1 and 5.2: they need no window | screenshot, the lines |
| B.2 | After 5.3: `checks -e forget com.quasar.photon.gpui.dev.vault`, then `ad open $P` | 5.3 removed the probe's key, so now neither is there: the sign-in form, and **two** new StrongBox lines, the probe's key and then the vault's | the lines |
| B.3 | Remove the server, add it, sign in, restart (4.5, 4.6) | Home, signed in | screenshot |
| B.4 | `checks -e forget com.quasar.photon.gpui.dev.vault.probe`, then `ad open $P` | `OK`, then Home, signed in, with **no** new `PhotonKeystore` line: a key that is found needs no probe | the lines |

What part B cannot show is a Keystore that fails and comes back while a key is there. Nothing on an
emulator provokes it safely; `android_vault`'s host tests cover the rule.

When section 7 has stopped the emulator, remove the AVD this part made:

```sh
adb devices        # must list none: an AVD that runs is not deleted
avdmanager delete avd -n photon-api30
```

## Afterwards

```sh
kill $FAKE; rm -r "$W"; adb devices        # no emulator left
```

`W` is the directory `mktemp` made in section 0, and nothing else goes there. Leave the `photon-a1` AVD and
the system images as they were.

Report each numbered step as passed, failed (with its line) or not done. When both parts pass, take "Not
yet run as the code is now" out of `docs/security/android-secret-storage.md`.
