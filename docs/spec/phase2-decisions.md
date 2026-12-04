# Phase 2 — autonomous execution decisions log (observability parity / P9-07)

> **SUPERSEDED** — predates the native client architecture reset (2026-09-02). See [native-client-architecture-reset.md](native-client-architecture-reset.md) for the current architecture and plan.

Branch: `docs/native-client-spec-kickoff`. Phase 2 per `native-client-spec.md` §8: **observability
parity — P9-07 first increment** (capability report already exists; the open client work is live
metrics, health self-classification, and the metric wire-name mapping). Executed autonomously.

**Environment:** builds default + `media-macos` here, but **no live host / no audio device**, so the
runtime-flowing bits (real metric values, actual g2g from `abs-capture-time`, a live stats POST) stay
**device/host-gated for the human + Fable pass**. Pure logic (classifier, producers, mapping) is
built + unit-tested here.

**Contract correction found while grounding:** `control-api.md` states glass-to-glass is now measured
from the **`abs-capture-time` RTP header extension** (hardware-independent — *no per-frame luma
overlay*), which **supersedes** the removed overlay instrument. The spec §4.3/§6 language about
"feed `record_overlay_g2g` from a real overlay" is therefore stale: the modern path is
libwebrtc's abs-capture-time, surfaced per-sample as `glass_to_glass_ms` on the stats endpoint. Folded
this into the stats model docs; the overlay `record_overlay_g2g` remains only a test seam.

---

## D6 — Live session-stats producer (`POST /v1/sessions/{id}/stats`, `client:"native"`)
**Files:** `core/src/control/model.rs`, `core/src/control/mod.rs`
**Added:** `SessionMetrics` (all schema-dictionary keys, each `Option`, `skip_serializing_if`),
`MetricSample { ts_unix_ms, metrics }`, `SessionStatsBatch { client, samples }` + `::native()`,
`MAX_STATS_SAMPLES_PER_REQUEST = 64`, and `Client::post_session_stats(session_id, batch)`.
**Decisions:**
- **Omit-not-fabricate:** every metric is optional and omitted when unmeasured (same #146/#147 rule
  as the capability report). The server persists only dictionary keys; omission is the correct
  "not measured" signal. No synthesized zeros.
- **Auto-chunking:** the producer splits a batch into ≤64-sample requests (the contract cap), so
  callers can hand it an arbitrary backlog. Empty batch ⇒ no request.
- **`client:"native"` only:** unlike `client_type` on launch (lenient), an unknown `client` on stats
  is *rejected* server-side, so `SessionStatsBatch::native()` is the sole constructor; omitted ⇒
  server default `"browser"`.
- **429 surfaces** as `ApiError::RateLimited` for caller backoff (does not silently swallow).
**Tests (+4):** native batch shape + 202; chunking 150→3 requests each ≤64; empty no-op; 429 → RateLimited.
**Host-gated remainder:** wiring a real per-second sampler off the live `LatencyInstrument` and
actually POSTing during a session needs a live host — the producer is ready; the pump is Phase-2
runtime work (D8).

## D7 — Client health self-classification (`core/src/health.rs`) — port of AS10-11
**File:** `core/src/health.rs` (new module, registered in `lib.rs`)
**Decision:** faithful, **pure stateless** port of `quasar` `web/src/webrtc/clientHealth.ts` — the
five classes (`smooth`/`decode_degrading`/`presentation_degrading`/`backgrounded_or_hidden`/
`client_unsupported`), the exact constants (SD 28ms, p95 45ms, freeze ≥2, decode budget ×0.85 else
25ms ceiling), and the exact 5-step precedence with `>=` comparisons and null-skip semantics.
**Preserved invariants (as doc comments citing clientHealth.ts):**
- **hidden-first** — `backgrounded_or_hidden` preempts all perf classes (hidden tab collapses
  present fps → #1 false positive).
- **never drives ABR** — surfacing/diagnostics only; HARD INVARIANT.
- **stateless recovery** — immediate return to `smooth` on healthy inputs; any last-class memory is
  the caller's (mirrors `telemetry.ts`), not the classifier's.
**Divergence from web (intentional):** dropped the web type's reserved-but-unused inputs
(`frames_dropped`, `playout_target_ms`) rather than carry dead fields; they re-add additively if the
web classifier ever consumes them.
**Tests (+10):** nominal→smooth; all-null→smooth (recovery); hidden preempts even failed-decode+freezes;
decode budget (profile vs abs ceiling, `>=` boundary); decode preempts presentation; each presentation
trigger; just-below thresholds smooth; wire-string/serde conformance.

## D8 — Health classifier exposed over UniFFI + Swift bindings regenerated
**Files:** `core/src/ffi.rs`, `shells/macos/Sources/QuasarCore/quasar_client_core.swift`,
`shells/macos/Generated/quasar_client_coreFFI.h`
**Decision:** exposed the classifier over the FFI boundary (`FfiClientHealth` enum, `FfiHealthInputs`
record, `FfiHealthResult` record, `classify_health()` export) so the SwiftUI shell can classify each
telemetry snapshot without reimplementing the rules. Regenerated the checked-in Swift bindings via
`scripts/gen-bindings.sh target/uniffi-swift --media`; `swiftc -typecheck` PASSED.
**Why FFI now:** the classifier is only useful once the shell can call it; exposing it is pure,
compile-verified, and keeps the "one source of truth" (the shell must NOT reimplement the thresholds).
Mirrors how the capability-report builder is already FFI-exposed.
**Not done (host/shell-gated):** the shell wiring that samples live metrics → `classify_health` →
displays + posts via `post_session_stats` needs the running shell + a live host; the pure pieces it
binds to are all in place. `+1` FFI test (`ffi_classify_health_bridges_to_core`).

## Metric wire-name mapping (spec §2.4) — resolved by construction, not a translation layer
Considered a `LatencyReport → SessionMetrics` mapper, but `LatencyReport` is a **decode-cadence
summary** (honestly labelled `decode_cadence_*`) while `SessionMetrics` is a **per-sample** shape;
forcing the map would mislabel decode cadence as presentation metrics. Instead the new
`SessionMetrics` producer type already carries the **exact contract wire-names**
(`decode_ms`/`present_fps`/`present_interval_sd_ms`/`glass_to_glass_ms`/…), which *is* the §2.4 fix:
the wire boundary now speaks the contract. The internal summary keeps its accurate decode-labelled
names. The live sampler that fills `SessionMetrics` from real per-frame instrumentation is the
host-gated runtime piece (D6 remainder).

## Phase 2 status summary

| Item (spec §6 / P9-07) | State | Evidence |
|---|---|---|
| Health self-classification (port AS10-11) | ✅ done, +10 tests | D7 |
| Health reachable by shell (FFI + bindings) | ✅ done, typecheck-passed | D8 |
| Live-stats producer (`POST .../stats`, `client:"native"`, chunking) | ✅ done, +4 tests | D6 |
| Metric wire-names match contract | ✅ by construction | above |
| Live metric sampler wired into a session (real values, POST during play) | ⏸ host-gated | D6/D8 |
| True glass-to-glass from `abs-capture-time` RTP ext | ⏸ device-gated (libwebrtc runtime) | contract note |
| Honest `hdr`/`vrr` from `NSScreen` probe | ⏸ shell-gated (Swift) | spec §4.2 |
| Server `session_metrics.source` widening migration | ⏸ other repo (quasar) | spec §6 |
