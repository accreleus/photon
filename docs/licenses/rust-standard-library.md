# The Rust standard library in what Photon ships

The Rust compiler links its standard library, and the crates inside that, into every program and library it
builds. They are in no `Cargo.lock` of Photon's, so `cargo-about` does not list them. Their notices are the
`rust-std` rows of `packaging/licenses/embedded-notices.tsv`: one record for every output, by exact version
of Rust, each text with its source and SHA-256. `rust-std-wasm32` has what only the browser build adds.

Every licence text and notice that the library requires is there. The record is no list of the library's parts:
some of them (`library/unwind`, `library/panic_unwind`) are not named, because they are under the library's own
licence and have no holder of their own.

`scripts/release/third-party-notices.sh` puts the rows for the compiler of the output into its file, with the
line `Rust standard library: <version> (commit <commit>)`. It stops when there are no rows for exactly that
compiler. It never takes another version's instead. It also stops when `RUSTC`, `CARGO_BUILD_RUSTC` or
`build.rustc` in a cargo config would make cargo take another compiler than the toolchain's.

For the Rust plugin that Homebrew built, `scripts/release/runtime_notices.py` adds the rows and the line when the
macOS app is staged, for the compiler that the library names. Without rows for that one, a release build stops.

| Output | Which Rust, and where the script reads it | Compared with the build |
|---|---|---|
| macOS app | the pinned one: `TOOLCHAIN` in `scripts/build/photon-macos-app.sh`, or `PHOTON_RUST_TOOLCHAIN`, as the build itself | `check-macos-bundle-licences.sh` |
| `/play` | the pinned one: `TOOLCHAIN` in `scripts/web/build-play.sh`, or `PHOTON_RUST_TOOLCHAIN` | no: its standard library is built from source, and the module names no commit |
| Android | the pinned one: `TOOLCHAIN` in `scripts/build/photon-build.sh` | no |
| Flatpak, the app | the one in the freedesktop SDK's rust-stable extension: `photon-flatpak.sh rust` asks it | `check-flatpak-runtime.sh` |
| Flatpak, the `rsrtp` plugin | the same | `check-flatpak-runtime.sh` |
| macOS app, Homebrew's `libgstrsrtp.dylib` | Homebrew's own, which built the bottle: 1.100.1 for GStreamer 1.28.10. `runtime_notices.py` reads the commit in the library when the app is staged | `check-macos-bundle-licences.sh` |
| iOS, tvOS | not pinned | open: their notices are a later unit |

The comparison is `scripts/release/rust_std.py check`: the strings of a binary name the compiler's commit and
some of the crates inside its standard library. A path to a crate in a form that the check does not know fails.

## A new version of Rust

The pinned toolchain moves when Photon moves it. The SDK's moves with Flathub, so **before any Linux
release** look at the version that Flathub has now, in `org.freedesktop.Sdk.Extension.rust-stable.json` on the
branch `branch/26.08` of <https://github.com/flathub/org.freedesktop.Sdk.Extension.rust-stable>.

1. Take the version and the commit from the message of the script that stopped, or from `rustc -vV`.
2. Get `https://static.rust-lang.org/dist/rust-src-<version>.tar.xz`, compare it with the `.sha256` beside
   it, and its `git-commit-hash` with the commit. It has `library/`, with the crates in `library/vendor/`, and
   `LICENSE-MIT`. `LICENSES/Unicode-3.0.txt` is only in `rustc-<version>-src.tar.xz`.
3. Compare each text of the record with the file that its row names, and the crates with `library/Cargo.lock`:
   those that `library/std/Cargo.toml` has for the targets above.
4. Look for new holders in the files of `library/` that changed.
5. Add a block of rows for the new version. Take one out when nothing is built with it any more.

Compared so far, with the SHA-256 of the archives:

| Rust | Commit | `rust-src-<version>.tar.xz` | `rustc-<version>-src.tar.xz` |
|---|---|---|---|
| 1.100.0 | `0ef1bc386059596dada8fb65b50425aab2ea637a` | `107afa7819b500c573b21a160b08f1a20bc2dfd99550717e1ffbbdb09da7ec6e` | not used: the Unicode text is the one that the toolchain installs |
| 1.100.1 | `20ddd01716a87c0fcf06ae4752d85a4abc15bcdf` | `7fa2b6310c255785f6567c5745b38a7c75070703f777d0c8c53a867019b31128` | `0478d9d8c0e462dfc51bc277c77dab80de8f93d83a39ad8f258bf92e6678a5ad` |

In `library/` the two differ in six files of `core` (`iter/range.rs`, three in `iter/traits/`, `slice/cmp.rs`
and `slice/mod.rs`), none of which has a notice.
