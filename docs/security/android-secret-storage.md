# Secret storage on Android

Photon keeps the same secrets on every platform: the device key and, for each saved server, the
session token, the remembered password (only when asked to), the pinned certificate and the
plain-HTTP acknowledgement. What is stored and when is core's (`core/src/storage.rs`). This page is
about where Android puts it.

## Design

| Piece | Where |
|---|---|
| Files, names, what a failure means | `shells/photon/src/platform/android_vault.rs` |
| The cryptography, in Java's own API | `shells/photon/android/gradle/app/src/main/java/dev/accreleus/photon/KeystoreVault.java` |
| The JNI between them | `shells/photon/android/src/keystore.rs` |

- **The key.** One AES-256 key per build, made in the Android Keystore on first use, for GCM only.
  It cannot be exported: Photon asks the Keystore to encrypt and decrypt and never holds the key. It
  is made in a StrongBox if the device has one, else in the Keystore's usual place (the TEE on most
  phones), which the log says. The debug build has another alias, and another package, than a release.
  A second key, `….vault.probe`, seals nothing that is kept (see "Is there a key?").
- **A file per item** in the app's no-backup directory (`getNoBackupFilesDir()`), mode 0600 in a
  0700 directory: a version byte, the 12-byte IV the Keystore chose, the ciphertext and the 16-byte
  tag. The version and the item's name (app, build, kind, server) are bound to it as associated
  data, so a file renamed to another item, or changed anywhere, does not open.
- **Writes** go to a temporary file that is synced and renamed over the item. That file holds
  ciphertext only, has one fixed name per item, and goes with the item when it is deleted.
- **Never in the clear** on disk, in a log line, in an error message or in a `Debug` output. The
  vault passes secrets as byte arrays, not Java strings, and overwrites its buffers after use.

## When something cannot be read

| What happened | What the app does |
|---|---|
| No file; a damaged file; a file from another item or build | treats that item as not stored. The file is replaced by the next write |
| The key is lost: missing, invalidated or, on Android 13 and later, reported corrupted | treats every item as not stored: the person signs in again, and there is a new device key. What is left of the old key is removed, and the next write makes a new one. The old files stay, unreadable, until they are replaced or deleted |
| The Keystore fails to answer, or rejects the key it holds (an error, not a lost key) | an error. No file and no key is deleted or replaced, and no second device key is made |
| No Keystore at all | every read and write is refused, and there is no unencrypted fallback. Saved servers stay listed but cannot be opened, because their pins and acknowledgements cannot be read, and no new one can be saved |

A lost pin or acknowledgement is never read as trust. The server is refused, before anything is sent
to it, until it is removed from the saved servers and added again, which is where its certificate is
reviewed.

**Which errors mean a lost key.** On every version: Android says the key does not exist or is
permanently invalidated. On Android 13 and later also: the Keystore's public error code is
`ERROR_KEY_CORRUPTED` or `ERROR_KEY_DOES_NOT_EXIST`, and it does not call the failure transient.
Everything else is a Keystore that failed to answer, and never removes a key.

**Is there a key?** Android 12 and later says "not found" and means it. On Android 9 to 11 the same
answer also comes from a Keystore that cannot be reached, and making a key then would replace a good
one. So there the vault first has the Keystore use a key of another name, the probe's, making it if
needed. Only if that works, and the real key is still not found when it is looked for again, is there
none. If the probe fails, the call is an error and nothing is made or removed. This makes the mistake
unlikely, not impossible ("Limits").

## Backup and transfer

Nothing leaves the device. The vault's directory is excluded from backup by Android itself. The
manifest also sets `allowBackup="false"`, which covers cloud and `adb` backup, and
`dataExtractionRules` that exclude every domain Android names (the app's own, external and
device-protected storage) from cloud backup and from the transfer to a new phone on Android 12 and
later, and from the transfer to an iPhone on Android 16 QPR2 and later. Copied files would not open
elsewhere anyway.

## Limits

- **A key the secure hardware rejects stays an error,** on every Android version, until the app's
  data is cleared. Until then no secret can be read or kept and saved servers cannot be opened.
  Android 9 to 12 has no public code for it, nor for a corrupted key. Android 13 and later reports it
  with the code of a general KeyMint failure, and a key is never removed for that. A "reset secure
  storage" action that the person confirms is a follow-up.
- **On Android 9 to 11 a good key can still be taken for a missing one.** It takes a Keystore that fails
  between the probe and the second look, or, on Android 11, one that cannot read that key's own file
  while the probe's works. The secrets are then lost and the person signs in again. No public call tells
  these cases from a key that is not there, so this cannot be fully closed.
- **No unlock is asked for.** The key is not bound to a fingerprint or a PIN
  (`setUserAuthenticationRequired` is not used), so a sign-in is restored without a prompt. Whoever
  holds the unlocked phone can use the app as its owner. It is also usable while the screen is
  locked, once the phone has been unlocked since it started.
- **A rooted device, or code running as Photon,** cannot take the key out, but can ask the Keystore
  to decrypt with it, and can read the app's memory.
- **Debug builds** can be entered with `adb` (`run-as`, a debugger), which is the same as running as
  Photon. They are for development, not for a real account.
- **Hardware is the device's.** Where there is no secure hardware (the emulator), Android keeps the
  key in software. The app does not refuse such a device.
- **An older file put back** under its own name opens: a file says which item it is, not how new it
  is. It takes code running as Photon or root to do that.

## What is not protected

- **The server list and the preferences** are plain files, as on every platform: names, addresses and
  settings. Core does not trust the list (`core/src/storage.rs`).
- **Which items exist.** File names show the kinds of secret and the servers' random ids, and file
  sizes the secrets' lengths.
- **Memory while in use.** A token is in the app's memory while it is signed in. Java's collector
  and the Keystore's own service may have copied a buffer before it was overwritten.
- **What is typed.** A password typed on the software keyboard passes through the input method and
  Java strings before it reaches the vault.

## Tests

`cargo test --lib platform::android_vault` runs on any machine, against a stand-in for the Keystore. It
covers the format, the names, and what the vault does in each case of the table above and in "Is there a
key?". The stand-in is told when a key is missing, lost or out of reach. That Android's own answers are
classified that way is checked only on a device, by `KeystoreChecks`
([`shells/photon/android/README.md`](../../shells/photon/android/README.md#checking-the-secret-storage)).

Not yet run as the code is now
([`walk-storage.md`](../../shells/photon/android/tests/walk-storage.md) has the steps):

- `KeystoreChecks`, all 13 checks, on Android 13 or later: which errors mean a lost key, no key found
  without one being made, and a new key made without a StrongBox.
- The same on Android 9 to 11, and there a sign-in, a restart, and a restart after the key is deleted,
  which is the only way the probe runs on a real Keystore.
- In the app: a sign-in that survives a restart, then signed out after the key is deleted, then signed
  in and kept again.
- A start with these backup rules, whose last section Android 15 does not know.
