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
  phones). The debug build has another alias, and another package, than a release.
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
| No file; a damaged file; a file from another item or build; the key deleted or invalidated | treats the item as not stored: the person signs in again, and there is a new device key. The file is replaced by the next write |
| The Keystore fails to answer (an error, not a lost key) | an error. Nothing is deleted or replaced, and no second device key is made |
| No Keystore at all | nothing is kept and the app says so. There is no unencrypted fallback |

A lost pin or acknowledgement is never read as trust. The server is refused, before anything is sent
to it, until it is removed from the saved servers and added again, which is where its certificate is
reviewed.

## Backup and transfer

Nothing leaves the device. The vault's directory is excluded from backup by Android itself. The
manifest also sets `allowBackup="false"`, which covers cloud and `adb` backup, and
`dataExtractionRules` that exclude every directory from cloud backup and from the transfer to a new
phone on Android 12 and later. Copied files would not open elsewhere anyway.

## Limits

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

`cargo test --lib platform::android_vault` covers the format, the names and every row of the table
above against a stand-in for the Keystore, on any machine. The real Keystore is checked on an
emulator or a device by `KeystoreChecks`
([`shells/photon/android/README.md`](../../shells/photon/android/README.md#checking-the-secret-storage)).
