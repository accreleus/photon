//! The shell's half of the lifecycle: where focus goes in each named state and which control
//! each card action is. The rules are core's (`session_view::lifecycle`, tested there).

use super::*;
use quasar_client_core::ui::ActionId;

#[test]
fn every_named_state_names_where_focus_goes() {
    assert_eq!(
        State::ContinuePlaying.focus(None),
        Some(elements::HOME_HERO_LAUNCH)
    );
    assert_eq!(State::Launching.focus(None), Some(elements::LOADER_CANCEL));
    assert_eq!(State::Rejoining.focus(None), Some(elements::SESSION_VIDEO));
    for kind in [
        CardKind::Failure,
        CardKind::TakenOver,
        CardKind::HostLost,
        CardKind::RejoinExpired,
    ] {
        let primary = kind.primary_control(true);
        assert_eq!(kind.state().focus(Some(primary)), Some(primary));
        assert_eq!(kind.controls(true)[0].0, primary);
    }
}

#[test]
fn a_takeover_offers_take_back_and_leave_and_a_lost_host_the_web_clients_way_out() {
    assert_eq!(
        CardKind::TakenOver.controls(false),
        vec![
            (
                elements::LOADER_FAILURE_TAKE_BACK,
                ActionId::SessionTakeBack
            ),
            (elements::LOADER_FAILURE_BACK, ActionId::SessionLeaveCard),
        ]
    );
    assert_eq!(
        CardKind::HostLost.controls(true),
        vec![
            (elements::LOADER_FAILURE_RETRY, ActionId::LaunchRetry),
            (elements::LOADER_FAILURE_BACK, ActionId::CardBackToLibrary),
        ]
    );
    assert_eq!(
        CardKind::RejoinExpired.controls(true)[0],
        (elements::LOADER_FAILURE_RETRY, ActionId::LaunchRetry)
    );
    assert_eq!(
        CardKind::HostLost.label(ActionId::LaunchRetry),
        "Launch again"
    );
    // U7's card is unchanged.
    assert_eq!(
        CardKind::Failure.controls(false),
        vec![(elements::LOADER_FAILURE_BACK, ActionId::CardBackToGame)]
    );
}
