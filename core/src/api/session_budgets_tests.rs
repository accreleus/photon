//! A server's budget can never make a session undecodable (#240). The rule is
//! `apply_lenient_budgets` in `scripts/codegen/postprocess-api.py`: a positive integer is the
//! bound, anything else is "no bound" for that field only.

use serde_json::{json, Value};

use super::{LaunchResponse, Session};

/// `POST /v1/sessions` from a control plane before 0.6.9 whose host has the Steam reveal cap off.
const REVEAL_CAP_OFF: &str =
    include_str!("../../../fixtures/session-lifecycle/launch-response-reveal-cap-off.json");

const FIELDS: [&str; 5] = [
    "start_timeout_s",
    "swap_ready_timeout_s",
    "app_boot_timeout_s",
    "reveal_cap_s",
    "assign_timeout_s",
];

fn full_budgets() -> Value {
    json!({
        "start_timeout_s": 90,
        "swap_ready_timeout_s": 120,
        "app_boot_timeout_s": 300,
        "reveal_cap_s": 180,
        "assign_timeout_s": 110,
    })
}

/// The budgets of a whole session served with `budgets`, as decoded and written back.
fn decoded(budgets: &Value) -> Value {
    let mut launch: Value = serde_json::from_str(REVEAL_CAP_OFF).expect("the fixture parses");
    launch["session"]["budgets"] = budgets.clone();
    let session: Session = serde_json::from_value(launch["session"].take())
        .unwrap_or_else(|error| panic!("{budgets}: {error}"));
    serde_json::to_value(session).expect("a session serializes")["budgets"].clone()
}

/// `field` served as `value` (or left out) reads as `expected`, and every other field as served.
fn assert_reads(field: &str, value: Option<Value>, expected: Option<u64>) {
    let mut budgets = full_budgets();
    match &value {
        Some(value) => budgets[field] = value.clone(),
        None => {
            budgets.as_object_mut().expect("an object").remove(field);
        }
    }
    let read = decoded(&budgets);
    for name in FIELDS {
        let expected = if name == field {
            expected
        } else {
            full_budgets()[name].as_u64()
        };
        // An unset bound is written as null or left out; both index as null.
        assert_eq!(
            read[name],
            json!(expected),
            "{name}, with {field} = {value:?}"
        );
    }
}

#[test]
fn every_budget_reads_a_positive_integer_and_nothing_else() {
    for field in FIELDS {
        assert_reads(field, Some(json!(45)), Some(45));
        assert_reads(field, Some(json!(u64::MAX)), Some(u64::MAX));
        assert_reads(field, None, None);
        for malformed in [
            json!(0),
            json!(-1),
            json!(1.5),
            json!("30"),
            json!(null),
            json!(true),
            json!([30]),
            json!({ "seconds": 30 }),
        ] {
            assert_reads(field, Some(malformed), None);
        }
    }
}

#[test]
fn a_launch_on_a_host_with_the_reveal_cap_off_decodes_whole() {
    let served: Value = serde_json::from_str(REVEAL_CAP_OFF).expect("the fixture parses");
    assert_eq!(served["session"]["budgets"]["reveal_cap_s"], json!(0));

    let launch: LaunchResponse = serde_json::from_str(REVEAL_CAP_OFF).expect("the launch decodes");
    let read = serde_json::to_value(&launch).expect("a launch serializes");
    // Only the budget that is no bound differs from what was served.
    for (key, value) in served["session"].as_object().expect("an object") {
        if key != "budgets" && key != "stream" {
            assert_eq!(&read["session"][key], value, "session.{key}");
        }
    }
    assert_eq!(
        read["session"]["budgets"],
        json!({
            "start_timeout_s": 90,
            "swap_ready_timeout_s": 120,
            "app_boot_timeout_s": null,
            "reveal_cap_s": null,
        })
    );
    assert_eq!(read["signaling"]["url"], served["signaling"]["url"]);
}

#[test]
fn a_session_without_budgets_still_has_none() {
    let mut launch: Value = serde_json::from_str(REVEAL_CAP_OFF).expect("the fixture parses");
    let session = launch["session"].as_object_mut().expect("an object");
    session.remove("budgets");
    let session: Session = serde_json::from_value(launch["session"].take()).expect("decodes");
    assert!(session.budgets.is_none());
}

/// Photon never sends budgets today. If it did, the wire form is the contract's, unchanged.
#[test]
fn well_formed_budgets_are_written_back_as_they_were_served() {
    assert_eq!(decoded(&full_budgets()), full_budgets());
    let mut off = full_budgets();
    off["app_boot_timeout_s"] = Value::Null;
    off["reveal_cap_s"] = Value::Null;
    off.as_object_mut()
        .expect("an object")
        .remove("assign_timeout_s");
    assert_eq!(decoded(&off), off);
}
