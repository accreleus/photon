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

### BLD-04 — the GStreamer/libnice pin has no offline fallback for local dev

`scripts/release/verify-gstreamer-release-toolchain.sh` and `release.yml` pin GStreamer/libnice-gstreamer
to exact versions (1.28.10 / 0.1.24) by checking out a locked `homebrew/core` commit
(`docs/licenses/gstreamer-macos-release-lock.json`) before `brew install` — this is a real,
enforced gate for *release* builds. Local dev (`scripts/build/stage-gstreamer-macos.sh`, and the new
`macos-gstreamer` CI job added for BLD-02) instead runs a plain `brew install gstreamer
libnice-gstreamer` against whatever Homebrew's `core` tap currently serves, and only fails closed
*after* installing if the resulting `pkg-config --modversion` disagrees with the pin. Homebrew
formulae are typically pruned to the latest one or two versions, so once brew moves past 1.28.10/
0.1.24 a clean-machine contributor (and, eventually, this CI job) has no documented path to the
exact pinned bottle short of manually pinning `homebrew/core` the way `release.yml` does, or
extracting an old bottle by SHA. This is a reproducibility gap, not a known-vulnerable-dependency
gap — recorded here per the audit's request rather than under the RustSec/OSV allowlist above,
since it isn't a `cargo audit`/OSV finding. Fix direction (not implemented here): extract
`release.yml`'s locked-`homebrew/core`-checkout logic into a shared script both the release job
and local dev/CI use, or document a manual bottle-pinning recovery procedure in `AGENTS.md`.
The manual procedure now exists: `scripts/check/check-photon-macos.sh` refuses another GStreamer or
libnice version and prints the commands that install the locked one (`scripts/lib/gstreamer-lock.sh`).
