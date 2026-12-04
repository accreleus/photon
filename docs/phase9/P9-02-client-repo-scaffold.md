# P9-02 — `quasar-client` repo scaffold

> **SUPERSEDED** — predates the native client architecture reset (2026-09-02). See [../spec/native-client-architecture-reset.md](../spec/native-client-architecture-reset.md) for the current architecture and plan.

- **Tier:** Sonnet — mechanical, well-specced; no latency-path or contract risk.
- **Depends on:** nothing (runs **parallel** to P9-01). The submodule *pin* updates to
  P9-01's tag once it lands, but scaffolding does not wait.
- **Touches:** new repo `quasar-client` (fresh seed). No monorepo code.

## Read first
- `docs/phase9/P9-00-overview.md` — repo decision (separate repo, protocol-as-submodule).
- `spike/native-client/` (read-only reference) — Cargo layout, `gstreamer-rs`/`glib`
  versions, the `signaling/`, `input.rs`, `latency.rs` modules to port later.
- The monorepo `protocol/` directory — what becomes the submodule.

## Scope
- Create `quasar-client` (private, `origin = git@github.com:accreleus/photon.git`).
- **Cargo workspace**: `core/` (the shared Rust crate), `harness/` (headless CLI, later),
  `shells/` (placeholder for native shells). Edition 2021; `cargo fmt` + `clippy -D
  warnings` clean.
- **`protocol/` contracts via the `quasar-protocol` submodule** (topology decided
  2026-06-20 — a submodule can't reference a monorepo *subdirectory*, so the contracts are
  extracted into their own repo; see P9-00 §7). Add `quasar-protocol` as a git submodule
  pinned to the P9-01 contract tag, plus a **CI drift check** that fails if the pinned
  commit diverges from the contract version recorded in the workspace.
  **Gated:** the extraction + submodule wiring happens **after** the P9-01 amendment
  (#234 / PR #239) merges into the monorepo (so the split carries the amendment). Until
  then the scaffold (workspace, crates, CI, README) lands without the submodule, and core
  development (P9-04) reads the monorepo `protocol/` at the pinned tag directly.
- **CI**: fmt + clippy + `cargo test`, plus **cross-compile checks** for the five targets
  (`aarch64-apple-darwin`, `x86_64-apple-darwin`, `aarch64-apple-ios`,
  `aarch64-linux-android`, `x86_64-pc-windows-msvc`, `x86_64-unknown-linux-gnu`) — compile
  only at this stage, no link against libwebrtc yet.
- README documenting the build model + submodule update procedure.

## Acceptance
- Repo builds green in CI; submodule drift check passes.
- Cross-compile checks pass for all listed targets (empty/stub crate is fine).
- `protocol/` is referenced, never copied.
