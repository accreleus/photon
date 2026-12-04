# Photon build/release/CI audit — HEAD e0c1e64 (main)

Scope: feature builds, protocol hygiene, UniFFI bindings, Swift shell, CI/release workflows,
repo hygiene, test infrastructure. Read-only on repo files; all commands run locally against
Homebrew gstreamer 1.28.6 / libnice 0.1.23 already installed on this machine. Nothing touched
192.0.2.4 / 192.0.2.8, nothing signed or notarized. Every file this audit modified as a side effect
of regeneration (`shells/macos/Generated/quasar_client_coreFFI.h`,
`shells/macos/Sources/QuasarCore/quasar_client_core.swift`) was `git checkout`'d back to HEAD
before finishing; `git status` is clean.

---

## Findings

| ID | Severity | File:Line | Problem |
|---|---|---|---|
| BLD-01 | **High** | `scripts/gen-bindings.sh:1-126` (default `PHOTON_MEDIA_FEATURE`) | Default `--media` invocation regenerates bindings from the wrong candidate feature and silently drops a symbol the shipped Swift app calls |
| BLD-02 | **High** | `.github/workflows/ci.yml` (whole file) | Neither `gstreamer-macos` nor `media-macos` feature is ever built, clippy'd, or tested in CI on any PR |
| BLD-03 | **High** | `core/Cargo.toml` `[dependencies] libwebrtc = "0.3.37"` | `media-macos` pulls a prebuilt libwebrtc binary from an uncontrolled third-party GitHub release at build time; it is invisible to `cargo audit`/OSV, absent from the SBOM, and absent from `docs/licenses/*` |
| BLD-04 | Medium | `scripts/build/stage-gstreamer-macos.sh:20-24`, `scripts/release/verify-gstreamer-release-toolchain.sh` | "Reproducible from a clean machine" depends on a specific Homebrew bottle (gstreamer 1.28.6, libnice-gstreamer 0.1.23) and a specific `homebrew/core` commit still being fetchable; there is no vendored/cached fallback |
| BLD-05 | Medium | `scripts/gen-bindings.sh:97-108` | Whitespace hygiene fix (`sed -i '' -E 's/[[:space:]]+$//'`) is applied to the generated `.h` but not to the generated `.swift`, so every regeneration leaves cosmetic trailing-whitespace diffs even when the API is unchanged |
| BLD-06 | Medium | `docs/phase9/*`, `docs/spec/phase{1,2,3,4,10}-*.md` | Marked superseded only by one line in `AGENTS.md`; nothing inside `docs/phase9/` or the phase-N spec docs themselves signals they're historical, so a reader who opens the directory directly has no warning |
| BLD-07 | Low | `scripts/release/generate-gstreamer-sbom.sh:24` | `libX11*` and `libX11-xcb*` case patterns are redundant (`libX11*` already matches everything `libX11-xcb*` would) — shellcheck SC2221/SC2222; harmless today because both map to the same SBOM package, but worth cleaning up before it silently masks a real future mismatch |
| BLD-08 | Low | `scripts/gen-bindings.sh`, `scripts/release/generate-gstreamer-sbom.sh`, `scripts/dev/dev-app.sh`, `scripts/build/stage-gstreamer-macos.sh`, `scripts/codegen/gen-api.sh` | Only 3 of 14 scripts are shellchecked in CI (`ci.yml`'s `Release scripts pass shellcheck` step); the rest, including the two most complex (bindings + SBOM generation), have no CI lint coverage |
| BLD-09 | Low | `.github/workflows/ci.yml` `dependency-audit` job | `cargo audit` / OSV only scan `Cargo.lock`; they cannot and do not see the libwebrtc binary's own bundled third-party code (BoringSSL, libvpx/libaom, Opus, etc. — see BLD-03) |

Two items in the audit brief turned out **not** to be current problems — recorded here so they
aren't re-flagged next time:

- **CI "manual-only" trigger**: `ci.yml` was switched to `workflow_dispatch`-only in commit
  `143866d` (#20), but commit `8bf6d22` ("ci: enforce release and dependency gates") restored
  `pull_request:` / `push: {branches: [main]}` triggers. Current `ci.yml:6-9` gates PRs correctly.
- **`contracts/` snapshot / license mismatch**: no top-level `contracts/` directory exists (only
  the canonical `protocol/` submodule + `fixtures/quasar-wire/{p9-02,git-14bc428}/`, which is an
  intentional two-pack compatibility fixture set, documented in
  `fixtures/quasar-wire/README.md`). `README.md` makes no MIT claim and there is no `LICENSE`
  file, so it doesn't contradict `Cargo.toml`'s `license = "UNLICENSED"`.

---

### BLD-01 — `gen-bindings.sh --media` default drops `media_runtime_probe` (High)

**Evidence.** `core/src/ffi_media.rs:47-61` gates the whole `FfiMediaRuntimeProbe` type and
`media_runtime_probe()` function behind `#[cfg(feature = "gstreamer-macos")]` only — it does not
exist under `media-macos` (libwebrtc). `shells/macos/Sources/QuasarClient/QuasarClientApp.swift:112`
calls `mediaRuntimeProbe()` unconditionally at startup.

`scripts/gen-bindings.sh:90` defaults the media feature to
`MEDIA_FEATURE="${PHOTON_MEDIA_FEATURE:-media-macos}"`. Running the script exactly as its own
usage comment documents (`scripts/gen-bindings.sh [out_dir] [--media]`, no env var) regenerates
`shells/macos/Generated/quasar_client_coreFFI.h` and
`shells/macos/Sources/QuasarCore/quasar_client_core.swift` from `media-macos`:

```
$ bash scripts/gen-bindings.sh /scratch/out --media
...
==> Building media-macos cdylib for the shell bindings
...
$ git diff --stat shells/macos/Generated shells/macos/Sources/QuasarCore
 shells/macos/Generated/quasar_client_coreFFI.h     |  12 -
 .../Sources/QuasarCore/quasar_client_core.swift    | 933 ++++++++++-----------
 2 files changed, 426 insertions(+), 519 deletions(-)
```

```diff
-#ifndef UNIFFI_FFIDEF_UNIFFI_QUASAR_CLIENT_CORE_FN_FUNC_MEDIA_RUNTIME_PROBE
-#define UNIFFI_FFIDEF_UNIFFI_QUASAR_CLIENT_CORE_FN_FUNC_MEDIA_RUNTIME_PROBE
-RustBuffer uniffi_quasar_client_core_fn_func_media_runtime_probe(RustCallStatus *_Nonnull out_status
-);
-#endif
```

Regenerating instead with `PHOTON_MEDIA_FEATURE=gstreamer-macos` (the value `scripts/dev/dev-app.sh:39`
and `scripts/release/package-macos.sh:117` actually use for the shipped app) reproduces the committed
`.h` **exactly** (0-line diff) and the committed `.swift` **exactly modulo trailing whitespace**
(`diff -q` after `sed -E 's/[[:space:]]+$//'` on both sides → no output). So the tracked bindings
are correct today — they were generated with the right feature — but the script's own default and
its own usage banner will produce a binding set that is missing a symbol the real app calls, the
moment someone follows the documented invocation without knowing to override the env var.

**Proposed fix.** Change the default in `scripts/gen-bindings.sh` to
`MEDIA_FEATURE="${PHOTON_MEDIA_FEATURE:-gstreamer-macos}"` (matching what `dev-app.sh` and
`package-macos.sh` actually ship), and add a CI job mirroring `api-codegen` that runs
`PHOTON_MEDIA_FEATURE=gstreamer-macos scripts/gen-bindings.sh ... --media` and fails on
`git diff --exit-code` against the checked-in `Generated/` and `Sources/QuasarCore/` — there is
currently no drift gate for these files at all (see BLD-02).

---

### BLD-02 — CI never builds either macOS media feature (High)

**Evidence.** `ci.yml`'s `lint-test` job runs on `ubuntu-latest` with **no** `--features` flag
(`cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`) — default
features only, so `media-macos` and `gstreamer-macos` code never compiles there (both are
`target_os = "macos"`-gated besides). `macos-shell` runs on `macos-latest` but only calls
`scripts/check/typecheck-macos-shell.sh` (Swift-only, no Rust build), `swift run ... GamepadMapperSelfTest`,
and `scripts/release/test-gstreamer-compliance.sh` (pure jq/shasum validation of the approval-JSON format,
does not touch gstreamer or cargo). Grep confirms no workflow file references the feature flags
except the release workflow's plain `brew install`:

```
$ grep -n "gstreamer-macos\|media-macos\|candidate-gstreamer\|candidate-libwebrtc" .github/workflows/ci.yml
(no output)
```

The only place either feature is exercised in CI is `release.yml`, which builds
`--features gstreamer-macos --release` (via `package-macos.sh`) and only on a `v*.*.*` tag push —
i.e., after merge, not as a PR gate. `media-macos` (libwebrtc) is **never built anywhere in CI**,
including on release tags.

I ran the builds locally as the audit required them to confirm they at least currently work:

```
$ cargo clippy -p quasar-client-core --features gstreamer-macos --all-targets -- -D warnings
   ...
    Checking quasar-client-core v0.0.0 (...)
    Finished ...    (23.9s wall, cold-ish cache; Homebrew gstreamer 1.28.6 via pkg-config)
$ cargo test -p quasar-client-core --features gstreamer-macos     # 25.6s, all green
$ cargo clippy -p quasar-client-core --features media-macos --all-targets -- -D warnings
   ...  (50.8s; libwebrtc 0.3.37 prebuilt binary, cached from a prior fetch)
$ cargo test -p quasar-client-core --features media-macos          # 26.8s
test result: ok. 167 passed; 0 failed; 1 ignored
$ cargo clippy -p quasar-harness --features candidate-gstreamer --all-targets -- -D warnings   # 2.1s, clean
```

All four pass clean today on this machine, but nothing prevents a PR from breaking either one —
including the exact `mediaRuntimeProbe` drift in BLD-01, which `cargo clippy --workspace` (default
features) cannot see.

**System deps required and pin status:**

| Feature | System dep | Pinned? |
|---|---|---|
| `gstreamer-macos` | Homebrew `gstreamer` (1.28.6), `libnice-gstreamer` (0.1.23), via `pkg-config` | Yes — enforced by `stage-gstreamer-macos.sh:26-33`/`verify-gstreamer-release-toolchain.sh` at *packaging* time, but plain `cargo build`/`clippy`/`test` links against whatever `pkg-config` resolves and does **not** itself check the version |
| `media-macos` | `libwebrtc` crate 0.3.37 → `webrtc-sys-build` 0.3.18 fetches a prebuilt zip from `https://github.com/livekit/rust-sdks/releases/download/<WEBRTC_TAG>/webrtc-<triple>.zip` (see BLD-03) | Pinned by `WEBRTC_TAG` inside the `webrtc-sys-build` crate, i.e. pinned transitively via `Cargo.lock`'s `libwebrtc = "0.3.37"`, but this pin is never verified against a checksum in this repo the way GStreamer's Homebrew bottle is |

**Proposed fix.** Add a `macos-media` CI job (or extend `macos-shell`) on `macos-latest` that
installs the pinned Homebrew gstreamer/libnice bottle and runs
`cargo clippy -p quasar-client-core --features gstreamer-macos --all-targets -- -D warnings` +
`cargo test -p quasar-client-core --features gstreamer-macos`, and decide explicitly whether
`media-macos` needs the same treatment or should be dropped from `Cargo.toml` now that #76 shipped
gstreamer as "the playable macOS client" — right now it is dead weight that inflates the audit
surface (BLD-03) without any CI coverage to justify keeping it live.

---

### BLD-03 — `media-macos` downloads an unaudited prebuilt libwebrtc binary (High)

**Evidence.**

```
$ grep -A3 'name = "libwebrtc"' Cargo.lock
[[package]]
name = "libwebrtc"
version = "0.3.37"
source = "registry+https://github.com/rust-lang/crates.io-index"

$ grep -rn "download_url" ~/.cargo/registry/src/*/webrtc-sys-build-0.3.18/src/lib.rs
pub fn download_url() -> String {
    format!(
        "https://github.com/livekit/rust-sdks/releases/download/{}/{}.zip",
        WEBRTC_TAG, format!("webrtc-{}", webrtc_triple())
    )
}
```

`webrtc-sys-build`'s `build.rs` fetches this zip (a compiled Google WebRTC checkout, itself
bundling BoringSSL, libvpx/libaom, Opus, and dozens of other third-party components) at build
time from LiveKit's GitHub releases — a supply chain this repo does not control or mirror.
`docs/licenses/gstreamer-macos.md`, `gstreamer-macos-runtime.tsv`, and
`gstreamer-macos-release-lock.json` cover the GStreamer runtime in detail (21 pinned packages,
SPDX SBOM, redistribution-approval gate). None of the three license docs, nor
`generate-gstreamer-sbom.sh`'s `package_for_file()` mapping, mention `libwebrtc`, LiveKit,
BoringSSL, or any of libwebrtc's third-party notices:

```
$ grep -in "libwebrtc\|webrtc-sys\|livekit" docs/licenses/*.md docs/licenses/*.tsv docs/licenses/*.json
(no output)
```

`cargo audit` and the OSV lockfile scan only see `Cargo.lock` entries; they have no visibility
into what the downloaded binary itself contains, so a CVE in the bundled BoringSSL/libvpx would
not surface in either scanner (BLD-09).

**Proposed fix.** If `media-macos`/libwebrtc is staying in the tree as a bake-off candidate
(AGENTS.md: "Neither GStreamer nor libwebrtc is selected until the bake-off gate is recorded"),
extend the SBOM/license process to cover it — at minimum record the exact `WEBRTC_TAG`/commit
being fetched and its own third-party notices, the same way `gstreamer-macos-release-lock.json`
pins Homebrew's `homebrew_core_commit`. If the bake-off is effectively settled by #76 shipping the
GStreamer candidate as "the playable macOS client," consider removing `media-macos` (and the now
partially-dead `crate::media_macos` module + `p9-05-playback` binary) rather than carrying an
unaudited, uncovered dependency indefinitely.

---

### BLD-04 — "clean machine" reproducibility depends on a moving Homebrew bottle (Medium)

`stage-gstreamer-macos.sh:26-33` and `verify-gstreamer-release-toolchain.sh` fail closed if the
installed `gstreamer`/`libnice-gstreamer` version doesn't match the pin — good, that's a real
gate, not just a comment. But there's no vendored copy of the bottle or a documented fallback: if
Homebrew's `core` tap has moved past `gstreamer` 1.28.6 (formulae are typically pruned to the
latest 1-2 versions), a clean-machine contributor following `AGENTS.md`'s build instructions has
no path to get the exact pinned bottle short of manually pinning brew or building GStreamer from
source. `release.yml:130-140` handles this correctly for the *release* job by checking out
`homebrew/core` at a locked commit before `brew install`, but `stage-gstreamer-macos.sh` (used by
local dev via `dev-app.sh`) has no equivalent — it just runs `brew --prefix gstreamer` against
whatever's currently installed and fails if it disagrees with the pin, with no remediation
built in beyond the error message.

**Proposed fix.** Either point local dev at the same locked `homebrew/core` commit checkout the
release job uses (extract that logic into a shared `scripts/lib/pin-homebrew-core.sh`), or
document in `AGENTS.md`/README exactly how to obtain gstreamer 1.28.6 once brew has moved on
(e.g. `brew extract`/reinstalling an old bottle SHA).

---

## What a clean-machine contributor must do to build and run — reconstruction

1. `git clone` + `git submodule update --init --recursive` (protocol pin `git-14bc428` /
   `14bc4283af0e7ce15e8089de7353d97a5574c069`, verified matching by `check-protocol-contracts.sh`).
2. Install Rust `1.96.0` (pinned in both workflows and matching this machine's `rustc --version`).
3. `cargo fmt --all -- --check && cargo clippy --workspace --all-targets -- -D warnings && cargo test --workspace`
   — all pass out of the box, no system deps beyond the Rust toolchain. **Verified.**
4. To touch the macOS media path: `brew install gstreamer libnice-gstreamer` — works if brew still
   serves 1.28.6/0.1.23; breaks silently (well, loudly — `stage-gstreamer-macos.sh` fails closed)
   the day brew moves past those versions, with no documented recovery (BLD-04).
5. `cargo clippy -p quasar-client-core --features gstreamer-macos --all-targets -- -D warnings` +
   `cargo test -p quasar-client-core --features gstreamer-macos` — **works, verified, 24-26s.**
   Nothing in CI would have told the contributor if it didn't (BLD-02).
6. To build the Swift shell: `scripts/check/typecheck-macos-shell.sh` — **works, verified.**
   `swift build --package-path shells/macos` alone — **fails to link**, exactly as expected
   (no Rust cdylib on the linker path yet); this is by design, not a bug — **verified**, produces
   ~40 `_uniffi_quasar_client_core_*` undefined-symbol errors.
7. `scripts/dev/dev-app.sh` is the actual documented path: builds
   `quasar-client-core --features gstreamer-macos --release`, regenerates bindings with
   `PHOTON_MEDIA_FEATURE=gstreamer-macos` (the *correct* value — see BLD-01), links, stages
   GStreamer plugins, ad-hoc/dev-cert signs, and produces a runnable `.app`. This script is
   internally consistent and was not run end-to-end here (would produce a runnable app touching
   real dylibs/codesign state) but every sub-command it calls was individually verified above.
8. A contributor who instead runs `scripts/gen-bindings.sh --media` on its own — which is exactly
   what its own top-of-file usage comment documents — gets bindings that compile but are missing
   `mediaRuntimeProbe()`, which `QuasarClientApp.swift` calls unconditionally at launch. That
   would only surface as a **link error at `swift build` time**, not at bindings-generation time,
   which makes it a confusing failure to debug from a cold start (BLD-01).
9. Release packaging (`scripts/release/package-macos.sh` → `release.yml`) is gated behind
   `release-preflight` requiring the release SHA to be an ancestor of `main` with 5 named CI
   checks green, a `GSTREAMER_COMPLIANCE_APPROVAL_JSON` secret validated by
   `validate-gstreamer-compliance.sh`, and a locked `homebrew/core` commit + bottle SHA. This is
   well-built and was **not** run (would sign/notarize) — read-only review only, matching the
   audit's constraints.

---

## Section-by-section notes

**1. Feature builds** — see BLD-01–BLD-04, BLD-09 above. Default-feature `fmt`/`clippy`/`test`
were pre-verified per the task brief and not re-run. All four requested feature/candidate
combinations (`gstreamer-macos` clippy+test, `media-macos` clippy+test, harness
`candidate-gstreamer` clippy) were run fresh in this session and pass. `candidate-libwebrtc` on
the harness was not separately run (harness feature just re-exports `quasar-client-core`'s
`media-macos`, already verified at the core-crate level) — low marginal value given the effort
budget; flag if you want it run explicitly too.

**2. Protocol hygiene** — clean. `protocol.pin`, the submodule gitlink, and `CONTRACT_VERSION`
all agree at `git-14bc428`/`14bc4283af0e7ce15e8089de7353d97a5574c069`
(`check-protocol-contracts.sh` passes). `scripts/codegen/gen-api.sh` regeneration is **byte-for-byte
deterministic** — a fresh run against `protocol/openapi.yaml` reproduces
`core/src/api/generated.rs` (44,137 lines) with a **zero-line diff**. `ci.yml`'s `api-codegen` job
correctly regenerates and `git diff --exit-code`s this file — a real, working drift gate. No
duplicate `contracts/openapi.yaml` snapshot exists (`check-protocol-contracts.sh` also asserts
this). `scripts/check/check-wire-fixtures.sh` passes both the `p9-02` and `git-14bc428` fixture packs
(13 tests, all green).

**3. Bindings** — see BLD-01, BLD-05. The DEFAULT (non-media) bindings path in `gen-bindings.sh`
was not separately diffed (lower risk — no feature ambiguity there since there's only one build);
media bindings were diffed both ways as described above.

**4. Swift** — `typecheck-macos-shell.sh` passes (all ~35 `QuasarClient` sources + `QuasarCore`
bindings typecheck). `swift build` in `shells/macos` fails to link exactly as expected without the
Rust cdylib present, confirmed above. `dev-app.sh` and `package-macos.sh` were read, not executed
end-to-end (would require signing/mutating local keychain state); their cargo feature usage
(`gstreamer-macos`), rpath handling (`stage-gstreamer-macos.sh`'s `@rpath` rewriting, explicit
`LC_RPATH` scrubbing/allowlisting), and codesign flags (`--options runtime`, entitlements applied
inside-out, hardened runtime, empty-but-justified entitlements file) all look correct on
inspection — no findings there. `release.yml` matches: tag-triggered, `release-preflight` requires
5 named checks green + ancestry-of-main, imports a P12 into a throwaway keychain, notarizes,
staples, uploads a `.dmg`, cleans up the keychain unconditionally (`if: always()`).

**5. CI workflow quality** — see BLD-02. Triggers are correctly PR-gated today (the "manual-only"
regression from #20 was fixed by `8bf6d22`). `cross-check` (6-target matrix) is intentionally
`workflow_dispatch`-only per its own comment — reasonable, it's an expensive cross-compile smoke
test, not a required gate. `dependency-audit` runs both `cargo-audit` 0.22.2 and OSV Scanner
2.3.8, both pinned by exact version/SHA; `cargo audit` passes clean locally (1,239 advisories
loaded, 378 crates scanned, no findings). `.cargo/audit.toml` has an empty ignore-list and a
documented, sane exception policy in `docs/security/dependency-advisory-policy.md`. Only 3 of 14
shell scripts are shellchecked in CI (BLD-08); the ones that are, are clean.

**6. Repo hygiene** — clean. `shells/macos/.build`, `build/`, `/target`, `.DS_Store` are all
correctly gitignored and none are tracked (`git ls-files` confirms zero matches for all four).
`spike/native-client/` is tracked but small and intentional (source + `GATE-RESULT.md` + evidence
logs from a documented libwebrtc-binding spike, referenced by `.gitignore`'s own comments) — not a
hygiene violation. License claim mismatch alleged in the task brief does not exist in the current
tree (no `LICENSE` file, README makes no MIT claim). `docs/phase9/` and `docs/spec/phase{1-4,10}-*`
superseded-status gap is real — see BLD-06. Workspace lints (`[workspace.lints.clippy] all =
"warn"`) are wired into both `core/Cargo.toml` and `harness/Cargo.toml` via `[lints] workspace =
true` — correctly shared. Dependency versions: `uniffi` 0.31.2, `libwebrtc` 0.3.37, `gstreamer`
0.25.3 / `gstreamer-webrtc` 0.25.2 (matches the task brief's expectations); Rust toolchain
`1.96.0` pinned identically in both workflow files and matching the local `rustc --version`.

**7. Test infrastructure** — `fixtures/quasar-wire/README.md` clearly documents provenance
(synthetic, source-derived from Quasar's pipeline semantics at the pinned revision, not live
recordings; secret-free by construction; verified by `check-wire-fixtures.sh` regenerating
`sdp/signatures.json` through the same Rust normalizer). Harness fakes were not deeply audited
beyond confirming they build/clippy clean under both candidate features. No XCTest — only CLT
(`typecheck-macos-shell.sh`, `swift run GamepadMapperSelfTest`). Recommendation: since Xcode CLT
alone can't run true unit tests (no test bundle infra without a full Xcode project/XCTest target),
either (a) add a minimal `Package.swift` test target using `swift test` (SwiftPM supports XCTest
without a full Xcode project), which `ci.yml`'s existing `macos-latest` runner could run directly,
or (b) keep growing self-test binaries like `GamepadMapperSelfTest` for logic that doesn't need
UI, but be explicit that this trades real assertion/XCTest tooling (failure diffs, parameterized
cases, Xcode test-plan integration) for a hand-rolled pass/fail binary.
