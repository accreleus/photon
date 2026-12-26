---
title: "Vendored crates' unit tests need their own runner: Cargo will not test a non-member package that has dev-dependencies"
author: Salty2011
date: 2026-12-25
branch: fix/276-secure-text-fields-desktop-web
cost: { minutes: 1, tokens: 2062 }
id: l-0419c850
scope: repo
status: active
src: agent
touches:
  - scripts/check/check-photon-secure-fields.sh
  - third_party/gpui_macos/Cargo.toml
  - third_party/gpui_ui_kit/src/input/secure.rs
---

## Decided
- `scripts/check/check-photon-secure-fields.sh` runs the unit tests of the vendored `gpui_ui_kit` and `gpui_macos`. The gates' `cargo test` never reaches them: the crates are path dependencies through `[patch]`, outside both workspaces.
- The kit and the macOS backend are built with `cargo test -p photon -p gpui-ui-kit -p sotf-gpui-toolkit-gpui-macos --features photon/snapshots --lib --no-run`, and only their own test binaries are run. Selecting `photon` with `snapshots` is what turns on `gpui/test-support` for the kit (three of the kit's test modules need it); `--features` cannot name a non-member package's feature.
- `gpui_web`'s rules for a secure field live in `src/secure_mirror.rs`, plain `std` on purpose, and are compiled with `rustc --test` on the host. Since ADR-0009 the crate is in Photon's fork, and `scripts/check/check-photon-web-fork.sh` does it.
- gpui core is not vendored, so a per-field flag cannot ride on its `InputHandler`. The kit exports `secure_text_input(WindowId)` and each backend has `set_secure_text_input_source`; the shell passes one to the other. The rule is written once, in `third_party/gpui_ui_kit/src/input/secure.rs`.

## Tried and ruled out
- `cargo test -p sotf-gpui-toolkit-gpui-macos`: "cannot be tested because it requires dev-dependencies and is not a member of the workspace". The vendored manifest's two dev-dependencies (they only enabled `test-support`) were removed. `gpui_web` keeps its dev-dependencies (its other tests use them), hence `rustc --test` for its one pure module.
- `impl Drop for EditState` (to overwrite a secure buffer on drop): breaks struct-update syntax (`..Default::default()`) that existing kit tests use. The state is overwritten explicitly where it is removed.
- Keying the flag by `FocusId`: `FocusHandle` has no public id accessor in the pinned gpui, so the kit cannot name it. It is keyed by `WindowId`, and a backend also requires an installed input handler.

## Watch out
- `cargo fmt --all` does not format the vendored crates; run `rustfmt --edition 2024 --check <file>` on what you touch there (two older hunks in `input.rs` and `gpui_macos/src/window.rs` already differ).
- A wiring line next to `MacPlatform::new` in `shells/photon/src/main.rs` conflicts when picked onto `develop` (the lines around it differ); inside the `run` closure after `bind_keys` it does not.
