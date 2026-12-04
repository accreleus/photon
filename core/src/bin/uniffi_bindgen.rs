//! `uniffi-bindgen` entrypoint for this crate (proc-macro mode).
//!
//! Building the generator from the same crate that links `uniffi` pins the bindgen version to
//! the library version, so the generated bindings can never drift from the scaffolding. Invoked
//! by `scripts/build/build-ios-core.sh` as:
//!
//! ```text
//! cargo run --features cli --bin uniffi-bindgen -- generate \
//!     --library <path-to-libquasar_client_core.dylib> --language swift --out-dir <dir>
//! ```
//!
//! Only built when the `cli` feature is on (see `Cargo.toml`).

fn main() {
    uniffi::uniffi_bindgen_main()
}
