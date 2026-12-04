# shells/

Player shells over the shared Rust `core`.

Direction (ADR-0004): `photon/` replaces the other directories below. Start no new screen work in
those.

- `photon/`: the ADR-0004 GPUI shell (macOS first). Its own Cargo workspace; links `core`
  directly. New screen work goes here.
- `macos/`, `ios/`, `tvos/` and `apple-shared/`: the SwiftUI shells, over `core` through UniFFI.
  They are Xcode / SwiftPM projects, not Cargo workspace members.
- `linux/`: the GTK4/libadwaita shell, a Rust crate that links `core` directly.
