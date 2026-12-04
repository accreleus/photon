# GPUI shell with storage: macOS evidence (2026-11-15)

Branch `feat/photon-gpui-storage`, owner's MacBook Pro (Apple Silicon, macOS 27.3, rustc 1.96.0).
No Quasar server was used.

- `launch-signed-out.png`: the debug app launched with no saved server and no `PHOTON_DEV_*`
  variables, captured with `screencapture -x -o -l <window number the app logged>`, then quit
  with Cmd-Q. It opens at **Add a server**. The launch read the (absent) server list and made no
  Keychain call; afterwards no `com.quasar.photon.gpui.*.dev` item and no
  `~/Library/Application Support/com.quasar.photon.gpui.dev` directory existed.
- The screens with saved servers, the remove confirmation, the remember-password opt-in and
  Sign out are offscreen renders in `../gpui-screens/`.
- Real Keychain: `cargo +1.96.0 test --locked --test keychain -- --ignored --test-threads=1`
  created, read, replaced and deleted one item of each per-server kind under the `.dev` services
  (2 passed), and the data-protection keychain refused the unsigned test binary with OSStatus
  -34018 (`errSecMissingEntitlement`). `security find-generic-password` found none of the five
  `.dev` services afterwards, and no `SecurityAgent` (Keychain dialog) process was running.
