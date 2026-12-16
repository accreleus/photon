//! The typed outcome of a launch the server refused, and the retry rule that goes with it
//! (P06-016, `control-api.md` §Admission control, amendments 11, 40, 53, 56 and 59).
//!
//! This is pure policy: it maps a [`ControlFailure`] to *what happened* ([`LaunchOutcomeKind`])
//! and *what the client does next* ([`LaunchRetry`]). The player owns the clock and the watchdog;
//! this module only decides, so each status/code pair can be pinned by a plain unit test.
//!
//! Wire names are the protocol's, not the ticket's paraphrase: a refusal is identified by
//! `error.code` plus the optional `error.reason`, and `reason` is an open string, so a value this
//! build does not know is read as absent.

use crate::timing::Duration;

use crate::player::ControlFailure;

/// How long the client keeps relaunching while the user's previous session is still closing.
///
/// The protocol gives no number: a `409 home_in_use` naming a session that is already `stopping`
/// "keeps the existing 'still shutting down' message and carries no `reason`" (amendment 53), and
/// teardown time is the client's to bound. 45 s is the figure the 0.6 client spec fixes (C9).
pub const CLOSING_WAIT: Duration = Duration::from_secs(45);

/// How often a launch is retried while waiting out [`CLOSING_WAIT`].
pub const CLOSING_POLL: Duration = Duration::from_secs(2);

/// First backoff step when the server sent no `Retry-After`.
const BACKOFF_BASE: Duration = Duration::from_secs(2);
/// Ceiling on the backoff.
const BACKOFF_MAX: Duration = Duration::from_secs(30);

/// The launch refusals that arrive as `503` — the status says "not now", the code and `reason`
/// say why.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LaunchRefusal {
    /// `503 no_host_available` with no (or an unknown) `reason`: no online host/GPU can serve it.
    NoHostAvailable,
    /// `503 capacity_exhausted`: a matching GPU is online but full right now.
    CapacityExhausted,
    /// `503 capacity_exhausted`, `reason: steam_restarting` (amendment 59): the caller's parked
    /// session is stopping or its released runtime holds the home.
    SteamRestarting,
    /// `503 host_not_ready` (amendment 11, #260): the only reason no host qualified is a failing
    /// readiness check.
    HostNotReady,
    /// `503 no_host_available`, `reason: compat_tool_missing` (amendment 56): no online host has
    /// the compatibility tool the game's mapping names.
    CompatToolMissing,
    /// `503 no_host_available`, `reason: home_host_unavailable` (amendment 40): the host holding
    /// the caller's home is offline or no longer enrolled. Only an admin clears it.
    HomeHostUnavailable,
}

impl LaunchRefusal {
    /// Classify a `no_host_available` by its `reason`.
    pub fn from_no_host_reason(reason: Option<&str>) -> LaunchRefusal {
        match reason {
            Some("compat_tool_missing") => LaunchRefusal::CompatToolMissing,
            Some("home_host_unavailable") => LaunchRefusal::HomeHostUnavailable,
            _ => LaunchRefusal::NoHostAvailable,
        }
    }

    /// Classify a `capacity_exhausted` by its `reason`.
    pub fn from_capacity_reason(reason: Option<&str>) -> LaunchRefusal {
        match reason {
            Some("steam_restarting") => LaunchRefusal::SteamRestarting,
            _ => LaunchRefusal::CapacityExhausted,
        }
    }

    /// Whether the user pressing "try again" can ever land differently. Only
    /// `home_host_unavailable` cannot: it takes an admin. `compat_tool_missing` is "no automatic
    /// retry" (the ticket's "no retry"), but amendment 56 says it "clears without an admin once a
    /// host has installed it", so a manual retry may work.
    pub fn user_retryable(self) -> bool {
        !matches!(self, LaunchRefusal::HomeHostUnavailable)
    }
}

/// `error.reason` on a `409 home_in_use` (amendment 53).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HomeInUseReason {
    /// The holder mounts the Steam library as a shared home — the user has it open in the desktop.
    SteamLibraryOpenInDesktop,
    /// The refused launch shares the library and a Steam-family session holds it.
    SteamGameRunning,
}

impl HomeInUseReason {
    /// `None` for an absent or unrecognised reason.
    pub fn from_wire(reason: Option<&str>) -> Option<HomeInUseReason> {
        match reason {
            Some("steam_library_open_in_desktop") => {
                Some(HomeInUseReason::SteamLibraryOpenInDesktop)
            }
            Some("steam_game_running") => Some(HomeInUseReason::SteamGameRunning),
            _ => None,
        }
    }
}

/// What a refused launch was.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LaunchOutcomeKind {
    /// `409 session_quota_exceeded`.
    SessionQuotaExceeded,
    /// `503 no_host_available`, no recognised reason.
    NoHostAvailable,
    /// `503 capacity_exhausted`.
    CapacityExhausted,
    /// `503 capacity_exhausted`, `reason: steam_restarting`.
    SteamRestarting,
    /// `503 host_not_ready`.
    HostNotReady,
    /// `503 no_host_available`, `reason: compat_tool_missing`.
    CompatToolMissing,
    /// `503 no_host_available`, `reason: home_host_unavailable`.
    HomeHostUnavailable,
    /// `409 home_in_use` — another live session holds the home.
    HomeInUse,
    /// `409 home_in_use` naming a session that is still `stopping`: the previous session is
    /// closing and the home frees itself shortly.
    PreviousSessionClosing,
}

/// What the client does next.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LaunchRetry {
    /// Nothing the client or user can do from here (the remedy is outside the client).
    Never,
    /// The user may try again; the client does not retry on its own.
    ByUser,
    /// The client relaunches on its own after this delay, until the launch watchdog (or
    /// [`CLOSING_WAIT`]) stops it.
    After(Duration),
}

/// A launch refusal, typed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchOutcome {
    pub kind: LaunchOutcomeKind,
    pub retry: LaunchRetry,
    /// The text to show: the server's own `error.message` when it sent one, else the client's
    /// default wording for the failure.
    pub message: String,
    /// On [`LaunchOutcomeKind::HomeInUse`], the server's reason, when it named one.
    pub home_in_use_reason: Option<HomeInUseReason>,
}

/// The longest a server `Retry-After` can make the client wait before one retry. The hint is the
/// server's number; a misconfigured proxy must not park the client for hours (the admission grace
/// is capped separately in the player).
pub const RETRY_AFTER_MAX: Duration = Duration::from_secs(60);

/// The delay before retry number `attempt` (0-based) when the server named none: 2 s, 4 s, 8 s,
/// 16 s, then 30 s.
pub fn backoff_delay(attempt: u32) -> Duration {
    BACKOFF_BASE
        .saturating_mul(1u32.checked_shl(attempt).unwrap_or(u32::MAX))
        .min(BACKOFF_MAX)
}

/// Spread `delay` by up to plus or minus 20% so many clients refused together do not return
/// together. `seed` makes it deterministic; a server-named delay is never jittered.
pub fn jittered(delay: Duration, seed: u64) -> Duration {
    // splitmix64: a well-mixed value from any seed, with no state and no dependency.
    let mut z = seed.wrapping_add(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^= z >> 31;
    let unit = (z >> 11) as f64 / (1u64 << 53) as f64; // [0, 1)
    delay.mul_f64(0.8 + 0.4 * unit)
}

/// Map a control failure to its launch outcome, or `None` when it is not a launch refusal
/// (authentication, version skew, transport and server errors keep their own handling).
///
/// `attempt` is the number of automatic retries already made, which only affects the backoff.
/// `holder_closing` is whether a `home_in_use` holder was observed `stopping`: the 409 itself
/// cannot say, so the player reads the named session and passes the answer in.
///
/// `jitter_seed`, when set, spreads the *client-chosen* backoff by up to plus or minus 20%.
pub fn launch_outcome(
    failure: &ControlFailure,
    attempt: u32,
    holder_closing: bool,
    jitter_seed: Option<u64>,
) -> Option<LaunchOutcome> {
    let message = failure.to_string();
    let hint = failure
        .retry_after_secs()
        .map(|secs| Duration::from_secs(secs).min(RETRY_AFTER_MAX));
    let backoff = || {
        let base = backoff_delay(attempt);
        match jitter_seed {
            Some(seed) => jittered(base, seed ^ u64::from(attempt).wrapping_mul(0x9E37_79B9)),
            None => base,
        }
    };
    let outcome = |kind, retry| LaunchOutcome {
        kind,
        retry,
        message: message.clone(),
        home_in_use_reason: None,
    };
    let paced = || LaunchRetry::After(hint.unwrap_or_else(backoff).max(Duration::from_secs(1)));
    match failure {
        ControlFailure::QuotaExceeded => Some(outcome(
            LaunchOutcomeKind::SessionQuotaExceeded,
            LaunchRetry::ByUser,
        )),
        ControlFailure::NoHost { refusal, .. } => Some(match refusal {
            LaunchRefusal::NoHostAvailable => {
                outcome(LaunchOutcomeKind::NoHostAvailable, LaunchRetry::ByUser)
            }
            // The server's own pacing wins; without it, back off.
            LaunchRefusal::CapacityExhausted => {
                outcome(LaunchOutcomeKind::CapacityExhausted, paced())
            }
            LaunchRefusal::SteamRestarting => outcome(LaunchOutcomeKind::SteamRestarting, paced()),
            // No pacing hint is defined for it; a hint, if one ever arrives, is a floor.
            LaunchRefusal::HostNotReady => outcome(
                LaunchOutcomeKind::HostNotReady,
                LaunchRetry::After(backoff().max(hint.unwrap_or_default())),
            ),
            LaunchRefusal::CompatToolMissing => {
                outcome(LaunchOutcomeKind::CompatToolMissing, LaunchRetry::ByUser)
            }
            LaunchRefusal::HomeHostUnavailable => {
                outcome(LaunchOutcomeKind::HomeHostUnavailable, LaunchRetry::Never)
            }
        }),
        ControlFailure::SessionInUse { reason, .. } => {
            // A reason means the holder is a live Steam-family session, not a closing one.
            if holder_closing && reason.is_none() {
                Some(outcome(
                    LaunchOutcomeKind::PreviousSessionClosing,
                    LaunchRetry::After(CLOSING_POLL),
                ))
            } else {
                Some(LaunchOutcome {
                    kind: LaunchOutcomeKind::HomeInUse,
                    retry: LaunchRetry::Never,
                    message,
                    home_in_use_reason: *reason,
                })
            }
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    fn no_host(refusal: LaunchRefusal, retry_after_secs: Option<u64>) -> ControlFailure {
        ControlFailure::NoHost {
            retry_after_secs,
            refusal,
            message: Some("server words".into()),
        }
    }

    fn secs(n: u64) -> LaunchRetry {
        LaunchRetry::After(Duration::from_secs(n))
    }

    #[test]
    fn capacity_exhausted_waits_exactly_the_retry_after() {
        let o = launch_outcome(
            &no_host(LaunchRefusal::CapacityExhausted, Some(7)),
            3,
            false,
            None,
        )
        .unwrap();
        assert_eq!(o.kind, LaunchOutcomeKind::CapacityExhausted);
        assert_eq!(o.retry, secs(7));
        assert_eq!(o.message, "server words");
    }

    #[test]
    fn capacity_exhausted_without_a_hint_backs_off() {
        let delays: Vec<_> = (0..6)
            .map(|a| {
                launch_outcome(
                    &no_host(LaunchRefusal::CapacityExhausted, None),
                    a,
                    false,
                    None,
                )
                .unwrap()
                .retry
            })
            .collect();
        assert_eq!(
            delays,
            vec![secs(2), secs(4), secs(8), secs(16), secs(30), secs(30)]
        );
    }

    #[test]
    fn steam_restarting_keeps_its_automatic_retry() {
        let o = launch_outcome(
            &no_host(LaunchRefusal::SteamRestarting, Some(2)),
            0,
            false,
            None,
        )
        .unwrap();
        assert_eq!(o.kind, LaunchOutcomeKind::SteamRestarting);
        assert_eq!(o.retry, secs(2));
    }

    #[test]
    fn host_not_ready_backs_off_and_a_hint_is_only_a_floor() {
        let o =
            launch_outcome(&no_host(LaunchRefusal::HostNotReady, None), 2, false, None).unwrap();
        assert_eq!(o.kind, LaunchOutcomeKind::HostNotReady);
        assert_eq!(o.retry, secs(8));
        let o = launch_outcome(
            &no_host(LaunchRefusal::HostNotReady, Some(20)),
            0,
            false,
            None,
        )
        .unwrap();
        assert_eq!(o.retry, secs(20));
    }

    #[test]
    fn home_host_unavailable_never_retries() {
        // Even a Retry-After must not buy a retry: only an admin clears it.
        let refusal = LaunchRefusal::HomeHostUnavailable;
        let o = launch_outcome(&no_host(refusal, Some(5)), 0, false, None).unwrap();
        assert_eq!(o.kind, LaunchOutcomeKind::HomeHostUnavailable);
        assert_eq!(o.retry, LaunchRetry::Never);
        assert!(!refusal.user_retryable());
    }

    #[test]
    fn compat_tool_missing_is_never_automatic_but_the_user_may_retry() {
        // Amendment 56: it clears without an admin once a host installs the tool.
        let refusal = LaunchRefusal::CompatToolMissing;
        let o = launch_outcome(&no_host(refusal, Some(5)), 0, false, None).unwrap();
        assert_eq!(o.kind, LaunchOutcomeKind::CompatToolMissing);
        assert_eq!(o.retry, LaunchRetry::ByUser);
        assert!(refusal.user_retryable());
    }

    #[test]
    fn an_absurd_retry_after_is_clamped_for_scheduling() {
        let o = launch_outcome(
            &no_host(LaunchRefusal::CapacityExhausted, Some(1_788_000_000)),
            0,
            false,
            None,
        )
        .unwrap();
        assert_eq!(o.retry, LaunchRetry::After(RETRY_AFTER_MAX));
    }

    #[test]
    fn backoff_jitter_stays_within_twenty_percent_and_is_deterministic() {
        for attempt in 0..5 {
            let base = backoff_delay(attempt);
            let mut seen = std::collections::BTreeSet::new();
            for seed in 0..200u64 {
                let o = launch_outcome(
                    &no_host(LaunchRefusal::HostNotReady, None),
                    attempt,
                    false,
                    Some(seed),
                )
                .unwrap();
                let LaunchRetry::After(d) = o.retry else {
                    panic!("expected a delay")
                };
                assert!(d >= base.mul_f64(0.8) && d <= base.mul_f64(1.2), "{d:?}");
                seen.insert(d);
                let again = launch_outcome(
                    &no_host(LaunchRefusal::HostNotReady, None),
                    attempt,
                    false,
                    Some(seed),
                )
                .unwrap();
                assert_eq!(again.retry, LaunchRetry::After(d));
            }
            assert!(seen.len() > 100, "seeds must actually spread the delay");
        }
    }

    #[test]
    fn a_server_named_retry_after_is_never_jittered() {
        let o = launch_outcome(
            &no_host(LaunchRefusal::CapacityExhausted, Some(7)),
            0,
            false,
            Some(42),
        )
        .unwrap();
        assert_eq!(o.retry, secs(7));
    }

    #[test]
    fn plain_no_host_available_is_left_to_the_user() {
        let o = launch_outcome(
            &no_host(LaunchRefusal::NoHostAvailable, None),
            0,
            false,
            None,
        )
        .unwrap();
        assert_eq!(o.kind, LaunchOutcomeKind::NoHostAvailable);
        assert_eq!(o.retry, LaunchRetry::ByUser);
        assert!(LaunchRefusal::NoHostAvailable.user_retryable());
    }

    #[test]
    fn quota_exceeded_is_left_to_the_user() {
        let o = launch_outcome(&ControlFailure::QuotaExceeded, 0, false, None).unwrap();
        assert_eq!(o.kind, LaunchOutcomeKind::SessionQuotaExceeded);
        assert_eq!(o.retry, LaunchRetry::ByUser);
    }

    fn in_use(reason: Option<HomeInUseReason>) -> ControlFailure {
        ControlFailure::SessionInUse {
            session_id: Some(Uuid::from_u128(1)),
            message: "your home is in use".into(),
            reason,
        }
    }

    #[test]
    fn home_in_use_does_not_retry_and_keeps_its_reason() {
        for reason in [
            None,
            Some(HomeInUseReason::SteamLibraryOpenInDesktop),
            Some(HomeInUseReason::SteamGameRunning),
        ] {
            let o = launch_outcome(&in_use(reason), 0, false, None).unwrap();
            assert_eq!(o.kind, LaunchOutcomeKind::HomeInUse);
            assert_eq!(o.retry, LaunchRetry::Never);
            assert_eq!(o.home_in_use_reason, reason);
            assert_eq!(o.message, "your home is in use");
        }
    }

    #[test]
    fn a_closing_holder_is_waited_out_but_a_reasoned_one_is_not() {
        let o = launch_outcome(&in_use(None), 0, true, None).unwrap();
        assert_eq!(o.kind, LaunchOutcomeKind::PreviousSessionClosing);
        assert_eq!(o.retry, LaunchRetry::After(CLOSING_POLL));

        let o = launch_outcome(
            &in_use(Some(HomeInUseReason::SteamGameRunning)),
            0,
            true,
            None,
        )
        .unwrap();
        assert_eq!(o.kind, LaunchOutcomeKind::HomeInUse);
    }

    #[test]
    fn failures_that_are_not_launch_refusals_have_no_outcome() {
        assert_eq!(
            launch_outcome(&ControlFailure::Authentication, 0, false, None),
            None
        );
        assert_eq!(
            launch_outcome(&ControlFailure::other("boom", true), 0, false, None),
            None
        );
    }

    #[test]
    fn unknown_reasons_read_as_absent() {
        assert_eq!(
            LaunchRefusal::from_no_host_reason(Some("something_new")),
            LaunchRefusal::NoHostAvailable
        );
        assert_eq!(
            LaunchRefusal::from_capacity_reason(Some("something_new")),
            LaunchRefusal::CapacityExhausted
        );
        assert_eq!(HomeInUseReason::from_wire(Some("something_new")), None);
    }

    #[test]
    fn backoff_never_overflows() {
        assert_eq!(backoff_delay(u32::MAX), BACKOFF_MAX);
    }
}
