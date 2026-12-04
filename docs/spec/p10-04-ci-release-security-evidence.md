# P10-04 CI, Release Integrity, and Dependency Security — Evidence

**Status:** IMPLEMENTATION COMPLETE; FIRST HOSTED PR RUN PENDING

**Date:** 15 July 2026

**Branch:** `feat/P10-04-ci-release-security`

## Implemented boundary

- Pull requests and pushes to `main` automatically run the required Rust gates, protocol-pin
  check, OpenAPI drift check, macOS shell typecheck, gamepad mapper self-test, RustSec audit, and
  OSV lockfile scan.
- OpenAPI generation uses a reviewed, read-only snapshot whose tag, protocol commit, and SHA-256
  digest must match the frozen submodule pin. This keeps PR validation secret-free even though the
  separate protocol repository is private.
- The six-target cross-compile matrix remains manual because it uses billed macOS and Windows
  runners. It is not allowed to substitute for or block the automatic core gate.
- Release signing is blocked behind a secret-free provenance job. The job proves that the exact
  tag SHA is reachable from `origin/main` and that each required CI check concluded successfully
  for that SHA.
- Every third-party Action reference is pinned to a full commit SHA. Rust 1.96.0,
  `cargo-typify` 0.7.0, Python 3.12, PyYAML 6.0.3, `cargo-audit` 0.22.2, and OSV Scanner 2.3.8 are
  explicit rather than floating tool versions.
- `.cargo/audit.toml` fails on low-or-higher RustSec vulnerabilities, informational advisories,
  and yanked crates. The reviewed allowlist is empty; the exception requirements are documented
  in `docs/security/dependency-advisory-policy.md`.
- The lockfile patches `anyhow` to 1.0.103, `quinn-proto` to 0.11.15, and the `cxx` family to
  1.0.197. CI's stale libwebrtc comment now accurately describes the optional macOS media feature.

## Local verification evidence

Passed:

```text
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace                              # 110 core + 7 harness
scripts/check/typecheck-macos-shell.sh
swift run --package-path shells/macos GamepadMapperSelfTest
scripts/codegen/gen-api.sh + generated artifact no-drift
protocol.pin + gitlink + CONTRACT_VERSION consistency
cargo audit                                         # 343 dependencies, no findings
OSV Scanner 2.3.8 against Cargo.lock                 # 343 packages, no findings
actionlint 1.7.7                                     # both workflows
git diff --check
```

## Remaining hosted proof

The first PR from this branch must show all five required named checks running automatically and
passing. That hosted run validates GitHub-side trigger, permission, runner, and check-name behavior
that cannot be proven locally. No release tag or signing secrets are required for this proof.
