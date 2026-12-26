# Dependency advisory policy

P10-04 makes dependency risk a required pull-request and release gate. CI scans three lockfiles with
both RustSec (`cargo-audit` 0.22.2) and OSV Scanner 2.3.8: the root `Cargo.lock` (core and the
harness), `shells/photon/Cargo.lock` (the native apps) and `shells/photon-web/Cargo.lock` (`/play`).
The shells' lockfiles are the ones the shipped builds use. RustSec vulnerabilities at low severity or
above, informational advisories (unmaintained, unsound, and notice), and yanked crates fail the gate.

Run it from the repository root, with `--file` for each shell: cargo-audit reads `.cargo/audit.toml`
from the directory it runs in, so inside `shells/photon` it would miss the policy.

## Allowlist

The allowlist is `ignore` in `.cargo/audit.toml`; its entries are under "Current exceptions" below.
An exception must be narrow and temporary. The PR adding it must record all of the following in this
document:

- advisory ID and affected package/version;
- owner and approval date;
- why upgrading, replacing, or removing the dependency is not currently viable;
- actual exposure in Quasar Client, including whether the affected code is built or reachable;
- compensating controls;
- expiry date or a concrete removal condition.

An exception in `.cargo/audit.toml` does not suppress the OSV result: OSV Scanner needs its own entry
in `osv-scanner.toml`, for the same advisory and covered by the same record here. If the scanners
disagree, treat the finding as unresolved until the dependency is fixed or the discrepancy is
documented here with equivalent review evidence.

### Current exceptions

Recorded 2026-12-25 for #217, approved by the merge of the PR that adds them. Owner of all six: the
repository owner; #220 tracks their removal. Each is an "unmaintained" notice: no vulnerability is
reported, and the advisory covers every version, so no upgrade within the crate clears it.

| Advisory | Crate | Why it stays for now | Built and reachable in | Removal condition |
|---|---|---|---|---|
| RUSTSEC-2026-0543 | `chrono` 0.4.45 | core's generated API models type every timestamp with it, and `shells/photon` and gpui-toolkit depend on it: replacing it needs code changes | macOS, Linux and `/play`: parses server timestamps | none of the three resolves `chrono` |
| RUSTSEC-2026-0192 | `ttf-parser` 0.25.1 | gpui-toolkit uses it directly and through `fontdue`: needs a toolkit change | linked into macOS, Linux and `/play` | the pinned toolkit no longer resolves it |
| RUSTSEC-2024-0436 | `paste` 1.0.15 | a proc macro of `metal` 0.33, which `shells/photon` and gpui-toolkit use | macOS build only; it runs at compile time and is not in the binary | a `metal` release without it |
| RUSTSEC-2026-0370 | `zvariant` 5.15.1 | part of `zbus` 5; merged into `zbus` 6, which `ashpd`, `accesskit_unix` and the toolkit's `oo7` fork must adopt first | Linux only: D-Bus messages on the local session bus | the Linux build resolves `zbus` 6 |
| RUSTSEC-2026-0371 | `zbus_names` 4.3.5 | as `zvariant` | as `zvariant` | as `zvariant` |
| RUSTSEC-2026-0372 | `zvariant_derive` 5.15.1 | as `zvariant` | Linux build only; a proc macro | as `zvariant` |

- **Compensating control:** a vulnerability found in one of these crates gets its own advisory ID,
  which the exception does not cover, so it still fails the gate.
- **OSV:** OSV Scanner reports the same six; `osv-scanner.toml` carries the matching entries.

## Baseline established by P10-04

- `anyhow` was upgraded from 1.0.102 to 1.0.103, addressing RUSTSEC-2026-0190.
- `quinn-proto` was upgraded from 0.11.14 to 0.11.15, addressing RUSTSEC-2026-0185.
- `cxx` and its companion crates were upgraded from 1.0.194 to 1.0.197, addressing the
  RUSTSEC-2026-0202 unsoundness warning.
- `cargo audit` passed with no allowlisted advisories.

## Known blind spots (documented, not fixed by this policy)

Both are build-hygiene audit findings (BLD-04, BLD-09); they are recorded here rather than closed
because closing either is a toolchain/process change bigger than this document, not something a
`.cargo/audit.toml` entry can express.

### BLD-09 — `cargo audit`/OSV cannot see inside prebuilt binaries

RustSec and OSV Scanner only parse `Cargo.lock` entries. `media-macos` (the libwebrtc bake-off
comparator, see `docs/licenses/libwebrtc-macos.md`) pulls a prebuilt Google WebRTC binary from a
third-party GitHub release at build time; that binary bundles BoringSSL, libvpx, libaom, Opus,
FFmpeg, and roughly twenty other third-party components, none of which appear in `Cargo.lock` and
none of which either scanner inspects. A CVE in any bundled component (BoringSSL is the highest-
risk one — it's a TLS/crypto stack) would not surface in this project's dependency gate at all.
There is no scanner integrated into this pipeline that audits prebuilt/vendored binary
dependencies; adopting one (or dropping `media-macos` once the bake-off gate is recorded) is a
prerequisite for closing this gap, not something the advisory-exception process above covers.

### BLD-04 — the macOS media runtime pin, and how to install it

The release lock (`docs/licenses/gstreamer-macos-release-lock.json`) names one `homebrew/core` commit,
and `docs/licenses/gstreamer-macos-runtime.tsv` the version and revision of every package a release
bundles, GStreamer 1.28.10 and libnice 0.1.24 among them. Homebrew serves only the newest version of
a formula, so a plain `brew install` drifts from the lock as soon as one of them moves on.

`scripts/build/install-locked-gstreamer.sh` installs exactly the locked packages from that commit.
Everything that has to match the lock uses it: the release workflows, and the `macos-gstreamer` and
`photon-macos` jobs of `ci.yml`. The checks behind it are `scripts/lib/gstreamer-lock.sh`, which the
local gate (`scripts/check/check-photon-macos.sh`) runs first and
`scripts/release/verify-gstreamer-release-toolchain.sh` runs before a release build; the latter also
compares the two main formulae's bottles with the lock. A development build
(`scripts/build/stage-gstreamer-macos.sh`) still accepts a newer 1.x runtime, with a warning.

What remains is availability: the bottles are downloaded from Homebrew's registry, and Photon keeps no
copy. A bottle that disappears from there cannot be installed from the lock, only built from its source.
