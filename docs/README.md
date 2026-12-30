# docs/

## Current native-client direction

[`spec/native-client-architecture-reset.md`](spec/native-client-architecture-reset.md) is the
approved production direction from 2026-09-02 and is published as GitHub issue #52. It treats the
existing client code and Phase 9 plan as prior experiments. Supporting primary-source evidence is
in [`research/native-client-architecture-options.md`](research/native-client-architecture-options.md),
and hard-to-reverse choices are recorded under [`adr/`](adr/).

## Releases

[`release-checklist.md`](release-checklist.md) says what has to be true before a release, and what to do when a check stops one.
[`versioning.md`](versioning.md) is the rule for version numbers and for releases that only fix something.

## phase9/ — historical Phase 9 design-of-record (mirror)

The `phase9/` files are a historical **mirror** of the design-of-record that lives in the
**server monorepo** at [`accreleus/quasar` → `docs/phase9/`](https://github.com/accreleus/quasar/tree/main/docs/phase9).
They are retained as evidence for the initial experiment; they do not constrain the current
architecture reset.

- **Canonical:** the monorepo. Substantive design changes happen there (it's part of the
  project's `docs/phaseN` convention) and are then mirrored back here.
- **Here:** read-only reference for implementation. Don't let this copy drift from the
  monorepo's; if you must change Phase 9 *design*, change it in the monorepo and re-copy.

The frozen wire **contracts** (`signaling.md`, `input.md`, `control-api.md`, `schema.md`,
`native-client.md`, `agent-api.md`) are *not* here — they live in the `protocol/` submodule
(`quasar-protocol`); see the top-level README.

## spec/ — native-client product and implementation plans

`spec/` contains the native client's local product/architecture decisions and resumable execution
plans. The current Phase 10 sources are:

- [`product-ux-specification.md`](spec/product-ux-specification.md) — approved product-experience
  north star.
- [`phase10-product-decisions.md`](spec/phase10-product-decisions.md) — binding terminology, the
  seven closed product decisions, and the Phase 10 Must Ship/Deferred boundary.
- [`phase10-information-architecture.md`](spec/phase10-information-architecture.md) — Phase 10
  navigation, flows, multimodal interactions, failure ownership, and approved contract-gap register.
- [`phase10-responsive-wireframes.md`](spec/phase10-responsive-wireframes.md) — responsive
  low-fidelity wireframes for the Library, target, server/settings, and session surfaces.
- [`p10-03-secure-transport-evidence.md`](spec/p10-03-secure-transport-evidence.md) — implementation
  and verification record for the Wave 1 transport/secret-lifecycle gate.
- [`plan-2026-07-15-product-experience-hardening.md`](spec/plan-2026-07-15-product-experience-hardening.md)
  — implementation plan for the Product UX specification plus the 2026-07-15 security, quality,
  maintainability, performance, and live-UX audit findings.
