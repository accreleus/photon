//! The server-held launch wait (amendment 106), as one small state machine.
//!
//! While the server reports a launching session `assigned` or `starting`, it is preparing the
//! host: the launch waits on the server, not on a client rung. The server ends the wait itself
//! (`running`, `stopping` or an end state), and it owns the session's lifecycle (ADR-0006): it
//! fails a session past `start_timeout_s` and ends an abandoned peer on its idle window. So the
//! client's guards below end a held launch **locally only**, never with a `DELETE`. They cover
//! the cases where the server's answer can no longer come, or never will:
//!
//! - **Lost contact.** [`MIN_UNANSWERED_READS`] session reads in a row got no usable answer, the
//!   first of them at least [`SILENCE_GUARD`] ago. No usable answer: no HTTP response at all
//!   (connect, TLS, pin, timeout), or a `403` refusal, which says nothing about the session's
//!   state. Silence is counted by what the requests got back, never by how far apart the
//!   heartbeats were, with one exception: a gap between heartbeats longer than [`RESUME_GAP`] is
//!   an app that was suspended, not a client blocked on its own requests, and it starts the count
//!   again. Any other HTTP response is contact, a `429` or a `5xx` included, and so is a response
//!   whose status arrived but whose body did not.
//! - **Refused credentials.** A `401` on a session read: the token is dead, so the client can
//!   never learn the session's state again. Ends the launch at once.
//! - **Ceiling.** The hold has lasted longer than the server's own budgets allow plus
//!   [`HOLD_MARGIN`], measured on the monotonic clock from when the hold began, whatever the
//!   heartbeats did in between.
//!
//! The player feeds it every session read's outcome and every heartbeat, and asks for a
//! [`HoldVerdict`] only after that heartbeat's read has been applied, so a server that recovered
//! in time is never judged on state from before its answer. The verdict is asked for in every
//! phase of a launch that has not yet played, whatever the phase; once the first frame is up the
//! hold no longer applies.

use crate::timing::Duration;

/// The server's start watchdog when a record does not carry `budgets.start_timeout_s` (an older
/// server's default).
pub(super) const FALLBACK_START_TIMEOUT: Duration = Duration::from_secs(90);

/// The longest start watchdog the client takes from a server. The value is the server's, and an
/// absurd one (`u64::MAX`) must not disable the ceiling: no host boot is worth a launch screen
/// longer than this.
pub(super) const MAX_START_TIMEOUT: Duration = Duration::from_secs(15 * 60);

/// Margin over the server's own start watchdog before the client gives up on a server-held wait.
///
/// A fresh build after a declined adoption first waits out the old runtime's exit (up to 90 s, in
/// `assigned`) and then runs the server's start watchdog (`starting`, `budgets.start_timeout_s`,
/// past which the server fails the session itself). This covers that 90 s `assigned` leg plus
/// 60 s of slack, so the ceiling only ever ends a server that is wedged, never one that is slow
/// and still within its own budgets.
pub(super) const HOLD_MARGIN: Duration = Duration::from_secs(150);

/// How long a run of unanswered session reads may last before the hold counts the connection to
/// the server as dead. Several heartbeats' worth and then some, short of the 60 s a user would
/// read as a hang.
pub(super) const SILENCE_GUARD: Duration = Duration::from_secs(45);

/// The fewest unanswered reads in a row that count as a dead connection: one is a blip, not
/// evidence, and an app resuming from the background gets more than one read to reconnect.
pub(super) const MIN_UNANSWERED_READS: u32 = 3;

/// A gap between two heartbeats longer than this is a suspend and resume, not a slow heartbeat.
///
/// An awake client's heartbeat can be late only by the requests it blocks on: a session read and
/// a signaling mint, [`crate::control_http::REQUEST_TIMEOUT`] (30 s) each. Past both, plus slack,
/// the process was not running. Silence from before a resume says nothing about the connection
/// after it, so the count starts again.
pub(super) const RESUME_GAP: Duration = Duration::from_secs(75);

/// The server-held wait of one launch.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct ServerHold {
    /// The last record the server answered with reads `assigned` or `starting`.
    holding: bool,
    /// When the hold began, on the monotonic clock. Kept across `assigned` → `starting`, so the
    /// ceiling bounds the whole wait.
    started_ms: Option<u64>,
    /// The longest hold the server's own budgets allow, plus [`HOLD_MARGIN`]: from the latest
    /// record, clamped.
    ceiling_ms: u64,
    /// Session reads in a row that got no usable answer.
    unanswered_reads: u32,
    /// When the first of those reads failed, on the monotonic clock.
    unanswered_since_ms: Option<u64>,
    /// What the last of those reads failed with: a TLS or pin refusal, a timeout, a `403`.
    last_failure: Option<String>,
    /// A session read was refused for its credentials (`401`).
    unauthorized: bool,
    /// The previous heartbeat, on the monotonic clock.
    last_tick_ms: Option<u64>,
}

/// What the hold says about the launch on this heartbeat.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum HoldVerdict {
    /// The server is not holding the launch: the client's own rungs time it.
    NotHeld,
    /// The server holds the launch and no guard has tripped.
    Waiting,
    /// No usable answer from the server for `silent_ms`.
    LostContact { silent_ms: u64 },
    /// The server refused this client's credentials on a session read.
    Unauthorized,
    /// The server has held the launch for `held_ms`, past its own budgets.
    PastCeiling { held_ms: u64 },
}

/// What a record did to the hold.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum HoldChange {
    /// Held before and after, or not held before and after.
    Unchanged,
    /// The record started the hold.
    Started,
    /// The record ended the hold: the server moved on from preparing the host.
    Released,
}

impl ServerHold {
    /// Whether the server holds the launch.
    pub(super) fn is_holding(&self) -> bool {
        self.holding
    }

    /// What the last read that got no usable answer failed with, for the user.
    pub(super) fn last_failure(&self) -> Option<&str> {
        self.last_failure.as_deref()
    }

    /// A heartbeat at `now_ms`. A gap past [`RESUME_GAP`] since the last one is a resume: the
    /// silence counted before it is dropped and must accumulate again.
    pub(super) fn on_tick(&mut self, now_ms: u64) {
        let resumed = self
            .last_tick_ms
            .is_some_and(|last| now_ms.saturating_sub(last) > RESUME_GAP.as_millis() as u64);
        if resumed {
            self.end_silence();
        }
        self.last_tick_ms = Some(now_ms);
    }

    /// The server answered a session read with a record. `holds`: its state is `assigned` or
    /// `starting`. `start_timeout_ms`: the server's start watchdog, when the record carries it.
    pub(super) fn on_record(
        &mut self,
        holds: bool,
        start_timeout_ms: Option<u64>,
        now_ms: u64,
    ) -> HoldChange {
        self.on_answer();
        let change = match (self.holding, holds) {
            (false, true) => HoldChange::Started,
            (true, false) => HoldChange::Released,
            _ => HoldChange::Unchanged,
        };
        self.holding = holds;
        if holds {
            self.started_ms.get_or_insert(now_ms);
            // The latest record's budget, not the largest ever seen: one absurd value must not
            // stick for the rest of the launch.
            let start_timeout_ms = start_timeout_ms
                .unwrap_or(FALLBACK_START_TIMEOUT.as_millis() as u64)
                .min(MAX_START_TIMEOUT.as_millis() as u64);
            self.ceiling_ms = start_timeout_ms + HOLD_MARGIN.as_millis() as u64;
        }
        change
    }

    /// The server answered a request: an HTTP response, with or without its body. The silence
    /// run ends.
    pub(super) fn on_answer(&mut self) {
        self.end_silence();
    }

    /// A session read got no HTTP response (connect, TLS, pin, timeout), or a `403` that says
    /// nothing about the session's state. `failure` is what it failed with.
    pub(super) fn on_unanswered(&mut self, now_ms: u64, failure: impl Into<String>) {
        self.unanswered_reads = self.unanswered_reads.saturating_add(1);
        self.unanswered_since_ms.get_or_insert(now_ms);
        self.last_failure = Some(failure.into());
    }

    /// A session read was refused for its credentials (`401`).
    pub(super) fn on_unauthorized(&mut self) {
        self.end_silence();
        self.unauthorized = true;
    }

    fn end_silence(&mut self) {
        self.unanswered_reads = 0;
        self.unanswered_since_ms = None;
        self.last_failure = None;
    }

    /// Judge the hold at `now_ms`, after this heartbeat's read has been applied. `grace_ms` is a
    /// `Retry-After` the server granted on the admission rung, honoured by the timed guards.
    pub(super) fn judge(&self, now_ms: u64, grace_ms: u64) -> HoldVerdict {
        if !self.holding {
            return HoldVerdict::NotHeld;
        }
        if self.unauthorized {
            return HoldVerdict::Unauthorized;
        }
        let silent_ms = self
            .unanswered_since_ms
            .map_or(0, |since| now_ms.saturating_sub(since));
        let silence_guard_ms = (SILENCE_GUARD.as_millis() as u64).saturating_add(grace_ms);
        if self.unanswered_reads >= MIN_UNANSWERED_READS && silent_ms >= silence_guard_ms {
            return HoldVerdict::LostContact { silent_ms };
        }
        let held_ms = self
            .started_ms
            .map_or(0, |since| now_ms.saturating_sub(since));
        if held_ms >= self.ceiling_ms.saturating_add(grace_ms) {
            return HoldVerdict::PastCeiling { held_ms };
        }
        HoldVerdict::Waiting
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CEILING_MS: u64 = 90_000 + 150_000;

    fn held_at(now_ms: u64) -> ServerHold {
        let mut hold = ServerHold::default();
        assert_eq!(hold.on_record(true, None, now_ms), HoldChange::Started);
        hold
    }

    #[test]
    fn not_held_until_the_server_holds() {
        let mut hold = ServerHold::default();
        assert_eq!(hold.judge(1_000_000, 0), HoldVerdict::NotHeld);
        assert_eq!(hold.on_record(false, None, 0), HoldChange::Unchanged);
        assert_eq!(hold.judge(1_000_000, 0), HoldVerdict::NotHeld);
    }

    #[test]
    fn the_ceiling_counts_from_the_hold_start_across_states() {
        let mut hold = held_at(1_000);
        // `assigned` → `starting` with the server's own 120 s start watchdog.
        assert_eq!(
            hold.on_record(true, Some(120_000), 50_000),
            HoldChange::Unchanged
        );
        let ceiling = 120_000 + 150_000;
        assert_eq!(hold.judge(1_000 + ceiling - 1, 0), HoldVerdict::Waiting);
        assert_eq!(
            hold.judge(1_000 + ceiling, 0),
            HoldVerdict::PastCeiling { held_ms: ceiling }
        );
    }

    #[test]
    fn the_ceiling_ignores_heartbeat_spacing() {
        // Heartbeats a minute apart (a hung control plane blocking each one): nothing about the
        // spacing restarts the ceiling.
        let mut hold = held_at(0);
        let mut now = 0;
        while now < CEILING_MS {
            assert_eq!(hold.judge(now, 0), HoldVerdict::Waiting);
            now += 60_000;
            hold.on_answer();
        }
        assert!(matches!(
            hold.judge(now, 0),
            HoldVerdict::PastCeiling { .. }
        ));
    }

    #[test]
    fn silence_needs_enough_unanswered_reads_and_time() {
        let mut hold = held_at(0);
        hold.on_unanswered(1_000, "timeout");
        hold.on_unanswered(2_000, "timeout");
        // Two reads, however long ago, are not enough.
        assert_eq!(hold.judge(100_000, 0), HoldVerdict::Waiting);
        hold.on_unanswered(3_000, "timeout");
        assert_eq!(hold.judge(45_999, 0), HoldVerdict::Waiting);
        assert_eq!(
            hold.judge(46_000, 0),
            HoldVerdict::LostContact { silent_ms: 45_000 }
        );
    }

    #[test]
    fn slow_unanswered_reads_still_count_as_silence() {
        // Each read blocks to its timeout, so the heartbeats are 60 s apart: the silence is
        // measured by the reads' outcomes, not reset by the gaps.
        let mut hold = held_at(0);
        hold.on_unanswered(60_000, "timeout");
        hold.on_unanswered(120_000, "timeout");
        hold.on_unanswered(180_000, "timeout");
        assert_eq!(
            hold.judge(180_000, 0),
            HoldVerdict::LostContact { silent_ms: 120_000 }
        );
    }

    #[test]
    fn any_answer_ends_the_silence() {
        let mut hold = held_at(0);
        for at in [1_000, 2_000, 3_000] {
            hold.on_unanswered(at, "timeout");
        }
        hold.on_answer();
        hold.on_unanswered(50_000, "timeout");
        assert_eq!(hold.judge(60_000, 0), HoldVerdict::Waiting);
    }

    #[test]
    fn a_retry_after_grace_extends_both_guards() {
        let mut hold = held_at(0);
        for at in [1_000, 2_000, 3_000] {
            hold.on_unanswered(at, "timeout");
        }
        assert_eq!(hold.judge(50_000, 10_000), HoldVerdict::Waiting);
        hold.on_answer();
        assert_eq!(hold.judge(CEILING_MS, 10_000), HoldVerdict::Waiting);
        assert!(matches!(
            hold.judge(CEILING_MS + 10_000, 10_000),
            HoldVerdict::PastCeiling { .. }
        ));
    }

    #[test]
    fn a_running_record_releases_the_hold() {
        let mut hold = held_at(0);
        assert_eq!(hold.on_record(false, None, 10_000), HoldChange::Released);
        assert!(!hold.is_holding());
        assert_eq!(hold.judge(10_000_000, 0), HoldVerdict::NotHeld);
    }

    #[test]
    fn a_huge_start_timeout_is_clamped_and_does_not_stick() {
        let mut hold = ServerHold::default();
        hold.on_record(true, Some(u64::MAX), 0);
        let clamped = MAX_START_TIMEOUT.as_millis() as u64 + HOLD_MARGIN.as_millis() as u64;
        assert_eq!(hold.judge(clamped - 1, 0), HoldVerdict::Waiting);
        assert!(matches!(
            hold.judge(clamped, 0),
            HoldVerdict::PastCeiling { .. }
        ));
        // The next record's own budget replaces it.
        hold.on_record(true, Some(120_000), 1_000);
        assert!(matches!(
            hold.judge(120_000 + 150_000, 0),
            HoldVerdict::PastCeiling { .. }
        ));
    }

    #[test]
    fn a_resume_drops_the_silence_from_before_it() {
        let mut hold = held_at(0);
        hold.on_tick(1_000);
        hold.on_unanswered(1_000, "timeout");
        hold.on_tick(2_000);
        hold.on_unanswered(2_000, "timeout");
        // Suspended for two minutes; the first read after the resume fails too.
        hold.on_tick(122_000);
        hold.on_unanswered(122_000, "timeout");
        assert_eq!(hold.judge(122_000, 0), HoldVerdict::Waiting);
        // Silence accumulates again from the resume: three reads and 45 s of it.
        for at in [123_000, 124_000, 166_000] {
            hold.on_tick(at);
            hold.on_unanswered(at, "timeout");
            assert_eq!(hold.judge(at, 0), HoldVerdict::Waiting, "at {at}");
        }
        hold.on_tick(167_000);
        hold.on_unanswered(167_000, "timeout");
        assert_eq!(
            hold.judge(167_000, 0),
            HoldVerdict::LostContact { silent_ms: 45_000 }
        );
    }

    #[test]
    fn a_blocked_heartbeat_is_not_a_resume() {
        let mut hold = held_at(0);
        for at in [60_000, 120_000, 180_000] {
            hold.on_tick(at);
            hold.on_unanswered(at, "timeout");
        }
        assert!(matches!(
            hold.judge(180_000, 0),
            HoldVerdict::LostContact { .. }
        ));
    }

    #[test]
    fn the_last_failure_is_kept_for_the_user_until_an_answer() {
        let mut hold = held_at(0);
        hold.on_unanswered(1_000, "timeout");
        hold.on_unanswered(2_000, "server certificate rejected: pin mismatch");
        assert_eq!(
            hold.last_failure(),
            Some("server certificate rejected: pin mismatch")
        );
        hold.on_answer();
        assert_eq!(hold.last_failure(), None);
    }

    #[test]
    fn a_refused_token_ends_the_hold_at_once() {
        let mut hold = held_at(0);
        hold.on_unauthorized();
        assert_eq!(hold.judge(1_000, 0), HoldVerdict::Unauthorized);
    }
}
