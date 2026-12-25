//! The typed lifecycle read off session records (amendment 108), against fixture payloads from a
//! server that implements it and one that does not.

use serde_json::{json, Value};
use uuid::Uuid;

use super::*;
use crate::player::{project_session, ServerSessionState};

const NEW_SERVER: &str =
    include_str!("../../../fixtures/session-lifecycle/new-server-booting.json");
const OLD_SERVER: &str =
    include_str!("../../../fixtures/session-lifecycle/old-server-running.json");

fn payload(text: &str) -> Value {
    serde_json::from_str(text).expect("a fixture parses")
}

/// The new-server fixture with `fields` replaced.
fn new_server(fields: Value) -> Value {
    let mut value = payload(NEW_SERVER);
    for (key, field) in fields.as_object().expect("an object") {
        value[key] = field.clone();
    }
    value
}

fn session(value: Value) -> api::Session {
    serde_json::from_value(value).expect("a session record decodes")
}

fn lifecycle(value: Value) -> SessionLifecycle {
    SessionLifecycle::from_wire(&session(value)).expect("a new server's record")
}

#[test]
fn a_new_servers_record_reads_every_field() {
    let read = lifecycle(payload(NEW_SERVER));
    assert_eq!(
        read,
        SessionLifecycle {
            revision: 7,
            generation: 1,
            last_swap: None,
            launch_phase: Some(LaunchPhase::Booting),
            ready_to_reveal: false,
            reveal_reason: None,
            needs_user: None,
            end_reason: None,
            failure_code: None,
            reconnectable: Reconnectable {
                signaling: true,
                transport: false,
            },
            budgets: Budgets {
                start_timeout_s: 90,
                swap_ready_timeout_s: 120,
                app_boot_timeout_s: Some(300),
                reveal_cap_s: Some(180),
            },
        }
    );
    assert!(read.app_booting());
}

#[test]
fn a_new_servers_record_is_projected_from_its_typed_fields() {
    // Ready, while its prose still says `app booting`: the detail is not read.
    let record = project_session(session(new_server(json!({
        "launch_phase": "ready",
        "ready_to_reveal": true,
        "reveal_reason": "needs_user",
        "needs_user": { "reason": "steam_guard" },
        "app_launch_state": "starting",
    }))));
    let lifecycle = record.launch.lifecycle.as_ref().expect("typed");
    assert!(
        !record.launch.app_booting,
        "booting is the phase, not the detail"
    );
    assert!(lifecycle.ready_to_reveal);
    assert_eq!(lifecycle.reveal_reason, Some(RevealReason::NeedsUser));
    assert_eq!(lifecycle.needs_user, Some(NeedsUser::SteamGuard));

    let booting = project_session(session(payload(NEW_SERVER)));
    assert!(booting.launch.app_booting);
}

#[test]
fn an_old_servers_record_has_no_lifecycle_and_keeps_the_legacy_reading() {
    let wire = session(payload(OLD_SERVER));
    assert_eq!(SessionLifecycle::from_wire(&wire), None);
    let record = project_session(wire);
    assert_eq!(record.launch.lifecycle, None);
    assert!(
        record.launch.app_booting,
        "an older server's `app booting` detail still reads as booting"
    );
    assert_eq!(record.end_reason, None);

    // Its end reasons are the two it could say.
    let mut revoked = payload(OLD_SERVER);
    revoked["state"] = json!("stopped");
    revoked["stop_reason"] = json!("entitlement_revoked");
    assert_eq!(
        project_session(session(revoked)).end_reason,
        Some(SessionEndReason::EntitlementRevoked)
    );
    let mut exited = payload(OLD_SERVER);
    exited["state"] = json!("stopped");
    exited["app_launch_state"] = json!("game_exited");
    assert_eq!(
        project_session(session(exited)).end_reason,
        Some(SessionEndReason::GameExited)
    );
}

#[test]
fn each_end_reason_is_read_from_the_record() {
    let cases = [
        ("user_stopped", SessionEndReason::UserStopped),
        ("admin_stopped", SessionEndReason::AdminStopped),
        ("entitlement_revoked", SessionEndReason::EntitlementRevoked),
        ("host_draining", SessionEndReason::HostDraining),
        ("host_lost", SessionEndReason::HostLost),
        ("start_timed_out", SessionEndReason::StartTimedOut),
        ("session_lost", SessionEndReason::SessionLost),
        ("launch_failed", SessionEndReason::LaunchFailed),
        ("signaling_failed", SessionEndReason::SignalingFailed),
        (
            "stream_unsustainable",
            SessionEndReason::StreamUnsustainable,
        ),
        ("game_exited", SessionEndReason::GameExited),
        ("app_exited", SessionEndReason::AppExited),
        ("idle_timeout", SessionEndReason::IdleTimeout),
        ("client_disconnected", SessionEndReason::ClientDisconnected),
        ("agent_restarted", SessionEndReason::AgentRestarted),
        ("other", SessionEndReason::Other),
        // A value this build does not know reads as `other`.
        ("power_cut", SessionEndReason::Other),
    ];
    for (wire, expected) in cases {
        for state in ["stopping", "stopped", "failed"] {
            let record = project_session(session(new_server(json!({
                "state": state,
                "launch_phase": null,
                "ready_to_reveal": false,
                "end_reason": wire,
                // The deprecated field disagreeing changes nothing: `end_reason` is read.
                "stop_reason": "entitlement_revoked",
            }))));
            assert_eq!(record.end_reason, Some(expected), "{wire} on {state}");
            let typed = record.launch.lifecycle.expect("typed");
            assert_eq!(typed.end_reason, Some(expected));
            assert_eq!(typed.launch_phase, None);
        }
    }
    // A live session has none, however its older fields read.
    let live = project_session(session(new_server(
        json!({ "app_launch_state": "game_exited" }),
    )));
    assert_eq!(live.end_reason, None);
}

#[test]
fn a_failed_record_carries_its_failure_code() {
    let record = project_session(session(new_server(json!({
        "state": "failed",
        "launch_phase": null,
        "end_reason": "launch_failed",
        "failure_code": "answer_rejected",
    }))));
    let typed = record.launch.lifecycle.expect("typed");
    assert_eq!(typed.failure_code.as_deref(), Some("answer_rejected"));
    assert_eq!(record.state, ServerSessionState::Failed);
}

#[test]
fn a_null_phase_reveals_nothing_and_needs_nobody() {
    // The erratum: `ready_to_reveal` is false and `needs_user` null whenever the phase is null,
    // whatever else the record says.
    let read = lifecycle(new_server(json!({
        "state": "stopping",
        "launch_phase": null,
        "ready_to_reveal": true,
        "reveal_reason": "app_drawn",
        "needs_user": { "reason": "sign_in" },
        "end_reason": "user_stopped",
    })));
    assert!(!read.ready_to_reveal);
    assert_eq!(read.needs_user, None);
}

#[test]
fn unknown_enum_values_read_as_other() {
    let read = lifecycle(new_server(json!({
        "launch_phase": "warming",
        "reveal_reason": "moonrise",
        "needs_user": { "reason": "captcha" },
        "last_swap": {
            "swap_id": "00000000-0000-4000-8000-00000000d001",
            "target_app_id": "00000000-0000-4000-8000-00000000b002",
            "outcome": "evaporated",
            "generation": 1,
        },
    })));
    assert_eq!(read.launch_phase, Some(LaunchPhase::Other));
    assert_eq!(read.reveal_reason, Some(RevealReason::Other));
    assert_eq!(read.needs_user, Some(NeedsUser::Other));
    assert_eq!(
        read.last_swap.map(|swap| swap.outcome),
        Some(SwapOutcome::Other)
    );
}

#[test]
fn absent_budgets_and_reconnectable_fall_back_to_the_documented_defaults() {
    let mut value = payload(NEW_SERVER);
    let object = value.as_object_mut().expect("an object");
    object.remove("budgets");
    object.remove("reconnectable");
    let read = lifecycle(value);
    assert_eq!(read.budgets, Budgets::default());
    assert_eq!(read.budgets.start_timeout_s, 90);
    assert_eq!(read.budgets.swap_ready_timeout_s, 120);
    assert_eq!(read.reconnectable, Reconnectable::default());
}

/// #240: a budget that is no bound reads as if the record had not said it, field by field.
#[test]
fn a_budget_that_is_no_bound_falls_back_to_the_absent_default() {
    let served = lifecycle(payload(NEW_SERVER)).budgets;
    let none = Budgets::default();
    for bad in [json!(0), json!(-1), json!(1.5), json!("30"), json!(null)] {
        let read = |field: &str| {
            let mut value = payload(NEW_SERVER);
            value["budgets"][field] = bad.clone();
            lifecycle(value).budgets
        };
        assert_eq!(
            read("start_timeout_s"),
            Budgets {
                start_timeout_s: none.start_timeout_s,
                ..served
            }
        );
        assert_eq!(
            read("swap_ready_timeout_s"),
            Budgets {
                swap_ready_timeout_s: none.swap_ready_timeout_s,
                ..served
            }
        );
        assert_eq!(
            read("app_boot_timeout_s"),
            Budgets {
                app_boot_timeout_s: None,
                ..served
            }
        );
        assert_eq!(
            read("reveal_cap_s"),
            Budgets {
                reveal_cap_s: None,
                ..served
            }
        );
    }
    let mut value = payload(NEW_SERVER);
    value["budgets"] = json!({ "start_timeout_s": 0, "swap_ready_timeout_s": 0 });
    assert_eq!(lifecycle(value).budgets, none);
}

#[test]
fn a_record_is_applied_only_if_its_revision_is_not_lower() {
    assert!(accepts(None, 1), "nothing held yet");
    assert!(
        accepts(Some(7), 7),
        "an equal revision is the same envelope"
    );
    assert!(accepts(Some(7), 8));
    assert!(!accepts(Some(7), 6), "out of order: dropped");
}

const FIRST_SWAP: Uuid = Uuid::from_u128(0xd001);
const SECOND_SWAP: Uuid = Uuid::from_u128(0xd002);
const TARGET: Uuid = Uuid::from_u128(0xb002);

fn with_swap(swap_id: Uuid, target: Uuid, outcome: &str) -> SessionLifecycle {
    lifecycle(new_server(json!({
        "last_swap": {
            "swap_id": swap_id,
            "target_app_id": target,
            "outcome": outcome,
            "generation": 1,
        },
    })))
}

#[test]
fn a_swap_is_followed_by_its_own_id() {
    let fence = None;
    assert_eq!(
        lifecycle(payload(NEW_SERVER)).swap_signal(fence, TARGET),
        SwapSignal::NotYet
    );
    assert_eq!(
        with_swap(FIRST_SWAP, TARGET, "in_progress").swap_signal(fence, TARGET),
        SwapSignal::InProgress
    );
    assert_eq!(
        with_swap(FIRST_SWAP, TARGET, "completed").swap_signal(fence, TARGET),
        SwapSignal::Completed
    );
    assert_eq!(
        with_swap(FIRST_SWAP, TARGET, "rolled_back").swap_signal(fence, TARGET),
        SwapSignal::Refused(SwapRefusal::RolledBack { reason: None })
    );
    assert_eq!(
        with_swap(FIRST_SWAP, TARGET, "rejected").swap_signal(fence, TARGET),
        SwapSignal::Refused(SwapRefusal::Rejected)
    );
    assert_eq!(
        with_swap(FIRST_SWAP, TARGET, "other").swap_signal(fence, TARGET),
        SwapSignal::Refused(SwapRefusal::Other)
    );
    // A swap to another app is not this one: it is waited past, not taken as this one's end.
    assert_eq!(
        with_swap(FIRST_SWAP, Uuid::from_u128(0xb003), "in_progress").swap_signal(fence, TARGET),
        SwapSignal::NotYet
    );
}

#[test]
fn an_earlier_swaps_outcome_is_not_read_as_this_ones() {
    // The record held when the swap was asked for showed the first swap completed: that is the
    // fence, and only a later swap id answers the new request.
    let fence = Some(FIRST_SWAP);
    assert_eq!(
        with_swap(FIRST_SWAP, TARGET, "completed").swap_signal(fence, TARGET),
        SwapSignal::NotYet
    );
    assert_eq!(
        with_swap(SECOND_SWAP, TARGET, "completed").swap_signal(fence, TARGET),
        SwapSignal::Completed
    );
}

#[test]
fn the_latest_swaps_refusal_is_what_a_view_shows() {
    assert_eq!(
        with_swap(FIRST_SWAP, TARGET, "rolled_back").swap_refusal(),
        Some(SwapRefusal::RolledBack { reason: None })
    );
    assert_eq!(
        with_swap(FIRST_SWAP, TARGET, "rejected").swap_refusal(),
        Some(SwapRefusal::Rejected)
    );
    assert_eq!(
        with_swap(FIRST_SWAP, TARGET, "completed").swap_refusal(),
        None
    );
    assert_eq!(
        with_swap(FIRST_SWAP, TARGET, "in_progress").swap_refusal(),
        None
    );
}
