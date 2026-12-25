//! Generated OpenAPI model types (Track A3).
//!
//! [`generated`] is produced **mechanically** from the pinned `protocol/openapi.yaml`
//! (`components.schemas`) by `scripts/codegen/gen-api.sh`, which extracts the schemas into a
//! JSON-Schema-2020-12 document (`scripts/codegen/extract-openapi-schemas.py`), runs `cargo typify`
//! over them, and then applies `scripts/codegen/postprocess-api.py`. See
//! `docs/spec/adr-0001-openapi-codegen.md` for the tool-selection rationale (typify is the only
//! evaluated generator that renders OpenAPI 3.1 nullable unions correctly).
//!
//! ## Additive decoding (POL-07)
//! typify renders `type: string, enum: [...]` as a *closed* Rust enum, so an unrecognized value
//! is a hard decode failure — one new server-side `state` would make `GET /v1/sessions/{id}`
//! undecodable and kill the session. The post-processing step gives every such enum a trailing
//! `#[serde(untagged)] Unknown(String)` variant, which decodes an unmodelled value instead of
//! failing and re-serializes it verbatim. `FromStr`/`TryFrom` stay strict: those parse
//! caller-supplied strings, where a typo should still be rejected. Policy is responsible for
//! projecting `Unknown` onto a benign default (see `player::project_session`).
//!
//! ## Unknown fields and a missing `kind` (ACC-35 / P06-009)
//! typify also emits `#[serde(deny_unknown_fields)]` wherever the schema says
//! `additionalProperties: false`, which would turn any additive server field into a decode
//! failure. The post-processor removes every occurrence; the `codegen_*` test below fails if one
//! returns. It also gives `Session.kind` (required since protocol `ab2f4ac`) a serde default of
//! `play`, so a pre-0.6 server's session still decodes. That rule is the only one of its kind: see
//! `MISSING_FIELD_DEFAULTS` in `scripts/codegen/postprocess-api.py`.
//!
//! ## Budgets that are no bound (#240)
//! Every `SessionBudgets` field decodes to `Some` only for a positive integer; anything else (a
//! control plane before 0.6.9 serves `reveal_cap_s: 0` for a cap that is off) is `None` for that
//! field, and the session still decodes. See `apply_lenient_budgets` in the same script. The reader
//! picks the fallback: [`crate::player::lifecycle::Budgets`].
//!
//! ## Regeneration
//! ```sh
//! scripts/codegen/gen-api.sh            # regenerates core/src/api/generated.rs from protocol/openapi.yaml
//! ```
//! Needs `cargo-typify` (`cargo install cargo-typify --locked`) and PyYAML on `python3`.
//!
//! ## Do NOT hand-edit `generated.rs`
//! It is a build artifact checked into the tree (matching the web client's committed
//! `schema.d.ts` convention). Any manual change is erased on the next regeneration and is
//! caught by the CI no-diff gate (`.github/workflows/ci.yml`), which regenerates from the
//! submodule spec and fails on a `git diff`. To change a model, change the contract in
//! `quasar-protocol`, bump the `protocol/` pin, and regenerate.
//!
//! The control-plane client ([`crate::control`]) is built over the subset of these types
//! re-exported below; the `uuid::Uuid` / `chrono::DateTime<Utc>` typing they carry is
//! internal to the core and converted to `String` where a shell needs one.

// `generated.rs` is a generated artifact (`cargo typify` + `scripts/codegen/postprocess-api.py`, both run
// by `scripts/codegen/gen-api.sh`). It is rustfmt-clean but is not written to the workspace clippy lint
// profile, so the whole module is exempted here rather than by editing the generated file (which
// the no-diff gate forbids).
#[allow(clippy::all, clippy::pedantic, clippy::nursery)]
pub mod generated;

// The client-facing subset the control-plane client is built on. Kept as an explicit list (not a
// glob) so it is obvious which generated types the native-client surface actually uses.
pub use generated::{
    App, AppKind, AppListItem, BrowserMetrics, CatalogCodec, Codec, Device, DeviceUpsert,
    H264Profile, Highlight, HighlightList, HighlightReason, HomeLayout, HomeLayoutSource,
    HomeSection, LaunchProfileEvaluation, LaunchProfileEvaluationEligibility, LaunchRequest,
    LaunchRequestClientType, LaunchRequestStream, LaunchResponse, LoginRequest, LoginResponse,
    LoginResponseTokenType, ProfileEvaluation, ProfileEvaluationEligibility, ProfileNominal,
    ProfileReason, ProfilesResponse, ProfilesResponseConfidence, Role, Session, SessionEnvelope,
    SessionList, SessionState, SignalingCoords, SignalingEnvelope, StatsRequest,
    StatsRequestClient, StatsRequestSamplesItem, StatsRequestSamplesItemClientHealth, Stream,
    StreamExternalOwner, Transport, TransportOptions, TransportPreference, User,
};

#[cfg(test)]
mod session_budgets_tests;

#[cfg(test)]
mod tests {
    use super::generated::FalsifierOp;
    use super::{Codec, SessionState};

    #[test]
    fn codegen_leaves_no_deny_unknown_fields_on_any_generated_type() {
        // ACC-35 / P06-009 (#277). The attribute makes a type reject any field the contract adds
        // later; `scripts/codegen/postprocess-api.py` strips it from the typify output.
        let generated = include_str!("generated.rs");
        let offenders: Vec<usize> = generated
            .lines()
            .enumerate()
            .filter(|(_, line)| {
                line.trim_start().starts_with("#[serde(") && line.contains("deny_unknown_fields")
            })
            .map(|(index, _)| index + 1)
            .collect();
        assert!(
            offenders.is_empty(),
            "generated.rs carries deny_unknown_fields at lines {offenders:?}; \
             rerun scripts/codegen/gen-api.sh"
        );
    }

    #[test]
    fn symbolic_comparison_operators_preserve_their_wire_values() {
        for value in [">=", "<=", ">", "<", "=="] {
            let operator = FalsifierOp::try_from(value).expect("known operator must parse");
            assert_eq!(serde_json::to_value(operator).unwrap(), value);
        }

        assert!(FalsifierOp::try_from("!=").is_err());
        assert!(serde_json::from_str::<FalsifierOp>(r#""!=""#).is_err());
    }

    #[test]
    fn an_unmodelled_enum_value_decodes_instead_of_failing() {
        // POL-07. `scripts/codegen/postprocess-api.py` adds the fallback; this asserts the behaviour it
        // exists for, on two enums that sit on hot response paths.
        assert_eq!(
            serde_json::from_str::<SessionState>(r#""hibernating""#).unwrap(),
            SessionState::Unknown("hibernating".to_string())
        );
        assert_eq!(
            serde_json::from_str::<Codec>(r#""vp9""#).unwrap(),
            Codec::Unknown("vp9".to_string())
        );
    }

    #[test]
    fn an_unmodelled_enum_value_round_trips_verbatim() {
        let decoded: SessionState = serde_json::from_str(r#""hibernating""#).unwrap();
        assert_eq!(serde_json::to_string(&decoded).unwrap(), r#""hibernating""#);
        assert_eq!(decoded.to_string(), "hibernating");
    }

    #[test]
    fn known_values_still_decode_to_their_named_variants() {
        // The fallback must not shadow the modelled variants.
        assert_eq!(
            serde_json::from_str::<SessionState>(r#""running""#).unwrap(),
            SessionState::Running
        );
        assert_eq!(
            serde_json::to_string(&SessionState::Running).unwrap(),
            r#""running""#
        );
    }

    #[test]
    fn parsing_a_caller_supplied_string_stays_strict() {
        // Only wire decoding is additive: `FromStr` is the parse-user-input path, where a typo
        // must still be an error rather than silently becoming an `Unknown`.
        assert!(SessionState::try_from("hibernating").is_err());
    }
}
