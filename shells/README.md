# shells/

Player shells over the shared Rust `core`.

Direction (ADR-0004): one Rust UI on GPUI on every platform.

- `photon/`: the GPUI shell (macOS, Linux; iOS and tvOS in `photon/apple-mobile/`). Its own Cargo
  workspace; links `core` directly. All screen work goes here.

The SwiftUI shells (`macos/`, `ios/`, `tvos/`, `apple-shared/`), the GTK4 shell (`linux/`) and the
UniFFI layer they used were deleted on 2026-12-06. `c882d603` is the last commit that has them;
`docs/legacy-shell-parity.md` lists what they did and what the GPUI app still lacks.
