# Kickoff prompt — Native Client Full Specification session

Copy-paste the prompt below into a fresh Claude Code session started in `/Users/dev/code/quasar-client` (branch `docs/native-client-spec-kickoff` exists with the seed assessment).

---

Produce the **Quasar Native Client — Full Specification**: the single authoritative end-state spec the client is built and audited against, replacing the scattered Phase-9 ticket scopes.

**Start here:**
1. Read `docs/spec/00-completeness-assessment-2026-07-04.md` (the seed — verified inventory, gaps, and the agreed 7-section spec shape).
2. Read the wire contracts in `protocol/` (submodule; run `git submodule update --init`): `control-api.md`, `signaling.md` (note the `pc` separate-audio-PeerConnection field — the host ships it, the client ignores it: sharpest contract drift), `input.md`, `native-client.md`.
3. Read the existing code to ground every "implemented" claim: `core/` (control, signaling, session, input, capability, media traits, ffi), `core/media_macos/`, `shells/macos/`, `harness/`.
4. Cross-repo context lives in the `quasar` monorepo at `/Users/dev/code/quasar` — `docs/phase9/` tickets, `CLAUDE.md` invariants (frozen-contract process: `protocol/` changes need Opus + human sign-off, made in the `quasar-protocol` repo then pin-bumped), and open issues quasar#241 (P9-07), quasar#236 (P9-08), quasar-client#4, quasar-client#9.

**Deliverable:** `docs/spec/native-client-spec.md` (split into files under `docs/spec/` if any section exceeds ~400 lines), with the 7 agreed sections: platform matrix, contract-conformance checklist (one auditable table — every contract surface → required behavior → current status), UX spec (session-FSM-state → screen matrix), media pillars (audio incl. separate-PC, fullscreen/HDR/VRR/multi-display, playout boundary vs libwebrtc), input roadmap (gamepad `input.md` amendment as a *proposal*, clipboard as a *proposal* — do NOT edit `protocol/`), observability/telemetry parity, distribution/update channel.

**Rules:**
- Spec what IS and what MUST BE — every current-status claim needs a code reference (file:line). Where the seed assessment and code disagree, the code wins; note the discrepancy.
- Contract amendments (gamepad, clipboard, handshake enforcement) are written as clearly-marked PROPOSALS with rationale — the frozen `protocol/` contracts are not edited in this session.
- Interview me (the owner) on genuine product decisions before finalizing: platform priority order, gamepad scope for v1, update-channel preference (Sparkle vs App-Store-first), multi-server UX. Batch the questions; don't trickle.
- Derive a **phased implementation plan** as the final section: order the gaps into shippable milestones (suggested: 1. `pc` audio + runtime-verified audio; 2. P9-07 observability parity; 3. shell FSM-UX completion; 4. P9-08 handshake; 5. gamepad; 6. next platform), each with acceptance criteria.
- Work on branch `docs/native-client-spec-kickoff`, commit incrementally, open a draft PR at the end. Do not merge.
