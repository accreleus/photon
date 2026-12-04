# ADR-0001 — OpenAPI → Rust codegen tool (Track A2 spike)

**Status:** DECIDED AND OPERATIONAL. The original tool-selection spike is retained below as
decision history. NCR-01 made the pipeline authoritative against the repository's pinned
`protocol/` submodule and regenerated the control models from that revision.

## Current operation (NCR-01)

- `protocol/openapi.yaml` is the only OpenAPI source. Photon does not keep a second snapshot.
- `protocol.pin`, the `protocol/` gitlink, its initialized checkout, and
  `core::CONTRACT_VERSION` must agree. `scripts/check/check-protocol-contracts.sh` is the local and CI
  entry point for this invariant.
- `scripts/codegen/gen-api.sh` always reads the canonical submodule spec and writes
  `core/src/api/generated.rs` unless an alternate output path is supplied for comparison.
- CI pins `cargo-typify` 0.7.0 and PyYAML 6.0.3, tests the extraction compatibility layer,
  regenerates the models, and rejects any artifact diff.
- The pinned baseline (amendment 69, git-ab2f4ac) contains 320 component schemas. Its comparison-operator enum uses symbolic
  wire values that `cargo-typify` 0.7.0 cannot turn into unique Rust variant identifiers. The
  extractor deterministically represents that enum as named, exact-match string alternatives;
  the serialized values remain `>=`, `<=`, `>`, `<`, and `==`, and Rust tests cover valid
  round-trips plus rejection of unknown values. Generated pattern validators require the
  `regress` runtime dependency.

The remainder records the original spike and its historical source counts; those counts are not
current invariants.

## Context

`plan-2026-07-14-client-next.md` Track A decision: generate **models + endpoint metadata
only** from the pinned `openapi.yaml`, keep the hand-rolled `Client::send` transport (a full
generated client such as `progenitor`'s default output would weld a `reqwest` stack into the
core and fight the UniFFI boundary — the core is deliberately networking-light per spec §1).
Tooling order to evaluate, per the plan: (1) Oxide `typify` — consumes JSON Schema
2020-12, which *is* OpenAPI 3.1's schema dialect, so it's the strongest first bet for
models-only generation against a 3.1 document; (2) `openapi-generator` `rust` models-only;
(3) `progenitor`, only if its types output proves cleanly separable from its client scaffolding.

The discriminator is OpenAPI **3.1** support — `quasar/protocol/openapi.yaml` is
hand-authored 3.1 (`openapi: 3.1.0`), 98 `components.schemas`, 2142 lines, and uses 3.1-only
syntax throughout (`type: [string, null]` nullable unions instead of 3.0's `nullable: true`).

## Options tried

All three were run against the real spec, not a toy fixture.

### 1. `typify` (via `cargo-typify` 0.7.0) — WINNER

`typify`/`cargo-typify` speak **JSON Schema**, not the OpenAPI envelope — there is no
`--openapi` flag, and pointing it directly at `openapi.yaml` fails
(`Failed to parse input file as JSON Schema`). The bridge is a ~15-line extraction step
(`scripts/codegen/extract-openapi-schemas.py`) that lifts `components.schemas` into a
`{"$schema": "…2020-12", "$defs": {...}}` document and rewrites internal
`#/components/schemas/X` refs to `#/$defs/X`. This is a one-time, mechanical transform — it
does not touch `paths`/operations, so it stays valid regardless of how the API surface grows.

Given that extraction, `cargo typify schemas.json -o generated_models.rs` produced **147
top-level types** from the 98 source schemas (some schemas collapse to newtype wrappers or
inline enums, e.g. `App` is `allOf: [AppListItem]` in the source and becomes
`pub struct App(pub AppListItem)` with `Deref`/`From` — a correct, zero-duplication rendering
of "type alias with intent").

**Fidelity — nullable handling (the concrete discriminator).** The 3.1-only
`type: [string, null]` syntax appears throughout, e.g. `AppListItem.cover_url`:

```json
"cover_url": { "type": ["string", "null"] }
```

(and `cover_url` is simultaneously in the schema's `required` array — "key must be present,
value may be null", the correct 3.1 reading). typify renders this exactly right:

```rust
pub struct AppListItem {
    pub cover_url: ::std::option::Option<::std::string::String>,
    pub default_bitrate_kbps: i64,
    ...
    #[serde(default, skip_serializing_if = "::std::option::Option::is_none")]
    pub display_stream: ::std::option::Option<Stream>,
    pub enabled: bool,
    pub id: ::uuid::Uuid,
    ...
}
```

**Fidelity — `oneOf` handling.** Two shapes appear in the spec: nullable-via-oneOf
(`ConsoleConfig.mode: oneOf[null, ConsoleModeSelection]`,
`DrmOutputCapability.active_mode: oneOf[DrmModeCapability, null]`) and true tagged unions
(`MetricPoint.metrics: oneOf[AgentMetrics, BrowserMetrics]`). typify collapses the former to
plain `Option<T>` (`pub active_mode: ::std::option::Option<DrmModeCapability>`) and renders
the latter as an untagged Rust enum with `From` impls both ways:

```rust
pub enum MetricPointMetrics {
    AgentMetrics(AgentMetrics),
    BrowserMetrics(BrowserMetrics),
}
```

**Session/launch/signaling fidelity** (the plan's named acceptance schemas), all clean:
`LaunchRequest` (`app_id: Uuid`, optional `client_type`/`profile_id`/`stream`),
`LaunchResponse { session: Session, signaling: SignalingCoords }`,
`SignalingCoords { expires_at: DateTime<Utc>, token: String, url: String }` (the single-use
signaling token — correctly a plain required `String`, no accidental `Option`), `Session`
(all 14 fields incl. `health_state`/`health_reason` optionals from AS10-06), `ErrorEnvelope {
error: Error }` with `Error.code`/`message` required and `live_sessions` optional (the
uniform error body), and `ProfileEvaluation` (capability/eligibility report — 20 fields incl.
`eligibility`, `reasons: Vec<ProfileReason>`, `codecs: Vec<{codec, status}>`).

**Dependency footprint:** `uuid` (`format: uuid` → `uuid::Uuid`) and `chrono`
(`format: date-time` → `chrono::DateTime<Utc>`) — both pure-Rust, no new system deps, but
**neither is currently a `core` dependency**; the hand-rolled `control/model.rs` uses `String`
for IDs and timestamps today. Adopting typify's defaults is a one-time addition of two crates
to `core/Cargo.toml`, or a config knob (`--map-type`/replace-map, not explored here) to keep
strings if the A3 migration prefers zero new deps. Called out as an A3 decision, not resolved
here.

**Effort to wire into `core/src/control/`:** low. The transport (`Client::send`, `error.rs`)
is untouched by design; A3's job is deleting `model.rs`'s hand-rolled structs and re-pointing
`mod.rs`'s method bodies (`login`, `list_apps`, `get_app`, `launch`, `get_session`,
`delete_session`, `post_devices`, `post_stats`) at the generated types. The generated types
already derive `Serialize`/`Deserialize`/`Clone`/`Debug` (matching `model.rs`'s current derive
set) plus an optional builder API `typify` adds for free.

**Output stability:** regenerated the same input twice — **byte-identical** output both times.
Confirmed again through the final `scripts/codegen/gen-api.sh` prototype (diffed against the earlier
manual run: identical). A CI no-diff gate (per the plan's step 2) is viable as-is.

**Compiles clean, first try.** A standalone verification crate
(`spike/openapi-codegen/verify-crate`, deps: `serde`+derive, `serde_json`, `uuid`+`serde,v4`,
`chrono`+`serde`) built the full 147-type, 19643-line output with `cargo check` — zero errors,
zero warnings, no hand-editing.

### 2. `openapi-generator` (`rust` generator, models-only, via Docker — no local JDK)

No system JDK was present (`java -version` → "Unable to locate a Java Runtime"); installing
one is a system change out of scope for a spike, so this ran via
`docker run openapitools/openapi-generator-cli generate -g rust
--global-property models,modelDocs=false,apis=false,supportingFiles=false`. It **did** accept
the 3.1 document (openapi-generator downconverts internally) and produced 131 model files.

**Fidelity regression found — the same `cover_url` nullable case:**

```rust
#[derive(Clone, Default, Debug, PartialEq, Serialize, Deserialize)]
pub struct App {
    #[serde(rename = "id")]
    pub id: uuid::Uuid,
    ...
    #[serde(rename = "cover_url")]
    pub cover_url: String,   // WRONG — source is `type: ["string", "null"]`
    ...
}
```

openapi-generator's rust generator drops the 3.1 `type`-array nullable-union entirely and
emits a plain non-optional `String`. This is a **silent correctness bug**: a `null` from the
server would fail to deserialize (or panic, depending on serde config) where the contract
explicitly allows it. It also fully duplicates `App` and `AppListItem` as two independent
structs (the source's `App = allOf[AppListItem]` relationship is not preserved as
inheritance/newtype the way typify preserved it), which is its own drift risk between two
copies of the same 12 fields.

**Dependency footprint:** heavy — requires either a JDK or Docker; no pure-cargo path. Output
uses `i32` for integer fields (vs. typify's `i64`, both defensible against `type: integer`
with no explicit `format`, but a discrepancy to note if precision ever matters, e.g.
`bitrate_kbps`).

Given the concrete nullability bug, disqualified despite parsing 3.1 successfully.

### 3. `progenitor` (via `cargo-progenitor` 0.14.0)

Failed outright on this document:

```
Error: components.schemas: invalid type: sequence, expected a string at line 1025 column 5
```

`progenitor`'s underlying `openapiv3`-derived deserializer expects `type` as a single string
(3.0 semantics) and chokes on the 3.1 `type: [string, null]` array form the very first time
it appears (`SessionState` around line 1025). It cannot even parse the document, so the
"types output separable from the client" question in the plan is moot — it's excluded on
3.1-compatibility grounds alone, independent of the models/client-coupling concern the plan
already flagged as a reason to avoid it.

## Decision

**Use `typify` / `cargo-typify` for models-only generation**, fed by a small
`components.schemas → JSON Schema $defs` extraction script
(`scripts/codegen/extract-openapi-schemas.py`), orchestrated by `scripts/codegen/gen-api.sh` (this repo,
prototype landed in this spike). No 3.1→3.0 downconvert or schema-diff fallback is needed —
typify handles the pinned spec's dialect directly and correctly.

Rationale, in order of weight:
1. **Only tool that got 3.1 nullable unions right.** openapi-generator silently drops them
   (a real bug); progenitor can't parse them at all.
2. **Zero-touch on the OpenAPI envelope** — the extraction script is a small, stable,
   independently-testable indirection; no forked/patched generator template needed.
3. **Deterministic, pure-cargo, no JDK/Docker.** Fits a `cargo install` CI step cleanly.
4. **Compiles clean out of the box** against dependencies already acceptable for `core`
   (`uuid`, `chrono` — both already common in the Rust ecosystem `core` could pull in; neither
   present today, flagged as an A3 decision).

## Consequences

- **A3 migration** (deleting `control/model.rs`'s hand-rolled structs) needs to decide: adopt
  `uuid::Uuid`/`chrono::DateTime<Utc>` typing (two new `core` deps, stronger types) vs.
  configuring typify to keep `String` (zero new deps, matches today's hand-rolled types
  exactly, less type safety). Not decided here — recommend the stronger typing given `core`
  already has a light dependency policy but not a zero-new-deps one (see `media-macos`'s
  dependency list).
- **`App` vs `AppListItem`** duplication in the *source spec* (`App = allOf[AppListItem]`
  with no distinguishing fields) is itself slightly odd — typify's `Deref`-newtype rendering
  is a faithful, non-duplicating translation of that, but if `App`'s only purpose is "same
  shape as `AppListItem`", a future contract cleanup could consider dropping the alias
  schema. Out of scope here; noting for whoever does A3/A4.
- **Endpoint metadata** (the "+ endpoint metadata" half of the plan's models-only decision)
  was **not** spiked — this pass covered `components.schemas` only, per the plan's Track A2
  scope (App/Session/Launch/Error/capability-report schema fidelity). Deriving endpoint
  metadata (path, method, request/response schema per operation) from `paths` is straightforward
  to script similarly (walk `paths.*.*` and emit a table/enum) but is A3/A4 work once the
  method surface is being migrated, not a codegen-tool selection question.
- **CI no-diff gate** (plan step 2, deferred to post-A1 per the plan's sequencing) is
  low-effort given confirmed determinism: `scripts/codegen/gen-api.sh` + `git diff --exit-code` on the
  output path.
- **Nothing is committed under `core/src/api/` by this spike** — deliberately. The
  `protocol/` submodule pin here still predates `openapi.yaml` (A1 is an external blocker in
  `quasar-protocol`), so there is no pinned, in-repo spec to generate *against* yet; committing
  now would mean checking in Rust code generated from a monorepo path that isn't actually the
  submodule this repo tracks. `scripts/codegen/gen-api.sh` is complete and tested (via
  `QUASAR_OPENAPI_SPEC` pointed at the monorepo checkout) but its default
  `protocol/openapi.yaml` path correctly fails loudly until A1 lands. Sample output lives at
  `spike/openapi-codegen/generated_models.rs` (git-ignored-worthy scratch, kept in this branch
  for reviewer inspection) plus the standalone `verify-crate` that proves it compiles.

## Untestable / not exercised

- **CI wiring** (a real no-diff gate in `.github/workflows`) — deferred; the plan explicitly
  sequences the CI gate after the A1 pin bump, since there's no committed spec path to diff
  against yet.
- **`paths`/operation → endpoint-metadata generation** — not spiked (see Consequences); no
  tool comparison was done for this half since typify (a pure JSON-Schema tool) doesn't
  address it at all and would need a separate small generator regardless of which schema tool
  wins.
- **A live conformance check** (plan step 5, `deploy/apitest`-equivalent) — out of scope for a
  codegen-tool spike.
