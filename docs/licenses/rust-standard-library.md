# The Rust standard library in what Photon ships

The Rust compiler links its standard library, and the crates inside that, into every program and library it
builds. They are in no `Cargo.lock` of Photon's, so `cargo-about` does not list them. Their notices are the
`rust-std` rows of `packaging/licenses/embedded-notices.tsv`: one record for every output, by exact version
of Rust, each text with its source and SHA-256. `rust-std-wasm32` has what only the browser build adds.

## A new version of Rust

The pinned toolchain moves when Photon moves it. The SDK's moves with Flathub, so **before any Linux
release** look at the version that Flathub has now, in `org.freedesktop.Sdk.Extension.rust-stable.json` on the
branch `branch/26.08` of <https://github.com/flathub/org.freedesktop.Sdk.Extension.rust-stable>.

1. Take the version and the commit from `rustc -vV`.
2. Get `https://static.rust-lang.org/dist/rust-src-<version>.tar.xz`, compare it with the `.sha256` beside
   it, and its `git-commit-hash` with the commit. It has `library/`, with the crates in `library/vendor/`, and
   `LICENSE-MIT`. `LICENSES/Unicode-3.0.txt` is only in `rustc-<version>-src.tar.xz`.
3. Compare each text of the record with the file that its row names, and the crates with `library/Cargo.lock`:
   those that `library/std/Cargo.toml` has for the targets that Photon builds for.
4. Look for new holders in the files of `library/` that changed.
5. Add a block of rows for the new version. Take one out when nothing is built with it any more.

Compared so far, with the SHA-256 of the archives:

| Rust | Commit | `rust-src-<version>.tar.xz` | `rustc-<version>-src.tar.xz` |
|---|---|---|---|
| 1.100.0 | `0ef1bc386059596dada8fb65b50425aab2ea637a` | `107afa7819b500c573b21a160b08f1a20bc2dfd99550717e1ffbbdb09da7ec6e` | not used: the Unicode text is the one that the toolchain installs |
| 1.100.1 | `20ddd01716a87c0fcf06ae4752d85a4abc15bcdf` | `7fa2b6310c255785f6567c5745b38a7c75070703f777d0c8c53a867019b31128` | `0478d9d8c0e462dfc51bc277c77dab80de8f93d83a39ad8f258bf92e6678a5ad` |

In `library/` the two differ in six files of `core` (`iter/range.rs`, three in `iter/traits/`, `slice/cmp.rs`
and `slice/mod.rs`), none of which has a notice.
