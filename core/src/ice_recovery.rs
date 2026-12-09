//! Sans-IO bounded ICE recovery ladder shared across media engines.
//!
//! Policy owns the limits ([`CandidateConfig`]) and decides what happens once in-place ICE
//! recovery runs out (`RecoveryExhausted` -> fresh signaling token and rebuilt peer connections).
//! This module owns the mechanical per-peer ladder between ICE state reports, signaling socket
//! outages, takeover rate-limit holds, and ticks, with no I/O and no platform types so both native
//! tests and the browser candidate (`shells/photon-web`) run the same state machine.

use crate::media_candidate::{CandidateConfig, CandidateEvent, PeerConnection};
use crate::timing::{Duration, Instant};

/// How long a peer must stay up after a recovery before its spent attempts are forgiven
/// (#36 follow-up). Matches the GStreamer engine's `RECOVERY_BUDGET_RESTORED_AFTER`.
pub const RECOVERY_BUDGET_RESTORED_AFTER: Duration = Duration::from_secs(30);

/// One side effect the caller performs for the ladder.
#[derive(Debug, Clone, PartialEq)]
pub enum IceRecoveryAction {
    /// Ask the host for a fresh offer on this peer connection (`restart_ice`).
    SendRestartIce(PeerConnection),
    /// Emit a candidate lifecycle event to policy.
    Event(CandidateEvent),
}

#[derive(Debug, Default, Clone)]
struct PeerRecovery {
    /// An in-place restart attempt is currently running and timed by `deadline`.
    active: bool,
    /// Attempts spent in the current outage (or owed until stable for `budget_restored_after`).
    attempts: u32,
    /// When the in-flight attempt must have produced a connected pair.
    deadline: Option<Instant>,
    /// When the peer last recovered with attempts still owed.
    restored_at: Option<Instant>,
    /// ICE dropped (or an active attempt lost its socket) while signaling was unavailable.
    deferred: bool,
    /// Until when this peer sends no `restart_ice` of its own accord (`HoldIceRestarts`).
    held_until: Option<Instant>,
    /// `RecoveryExhausted` has already been emitted for this peer connection's outage.
    exhausted: bool,
}

impl PeerRecovery {
    fn reset(&mut self) {
        *self = Self::default();
    }

    fn restore_budget_if_stable(&mut self, now: Instant, window: Duration) {
        if let Some(at) = self.restored_at {
            if now.saturating_duration_since(at) >= window {
                self.restored_at = None;
                self.attempts = 0;
            }
        }
    }

    fn is_held(&self, now: Instant) -> bool {
        self.held_until.is_some_and(|until| now < until)
    }
}

fn slot(peer: PeerConnection) -> usize {
    match peer {
        PeerConnection::Video => 0,
        PeerConnection::Audio => 1,
    }
}

const PEERS: [PeerConnection; 2] = [PeerConnection::Video, PeerConnection::Audio];

/// Bounded per-peer ICE recovery state machine.
#[derive(Debug, Clone)]
pub struct IceRecoveryLadder {
    config: CandidateConfig,
    budget_restored_after: Duration,
    signaling_available: bool,
    peers: [PeerRecovery; 2],
}

impl Default for IceRecoveryLadder {
    fn default() -> Self {
        Self::new(CandidateConfig::default())
    }
}

impl IceRecoveryLadder {
    pub fn new(config: CandidateConfig) -> Self {
        Self {
            config,
            budget_restored_after: RECOVERY_BUDGET_RESTORED_AFTER,
            signaling_available: false,
            peers: [PeerRecovery::default(), PeerRecovery::default()],
        }
    }

    pub fn set_config(&mut self, config: CandidateConfig) {
        self.config = config;
    }

    /// Override the stability window (tests only or custom configs).
    pub fn with_budget_restored_after(mut self, window: Duration) -> Self {
        self.budget_restored_after = window;
        self
    }

    /// Clear all state for a new attach or after stop.
    pub fn reset(&mut self) {
        self.signaling_available = false;
        for peer in &mut self.peers {
            peer.reset();
        }
    }

    /// Whether `peer` currently has a recovery attempt in flight, deferred, or exhausted.
    pub fn is_recovering(&self, peer: PeerConnection) -> bool {
        let p = &self.peers[slot(peer)];
        p.active || p.deferred || p.exhausted
    }

    /// Hold autonomous restarts on `peer` until `until` (`CandidateCommand::HoldIceRestarts`).
    pub fn hold(&mut self, peer: PeerConnection, until: Instant) {
        let p = &mut self.peers[slot(peer)];
        p.held_until = Some(until);
        p.active = false;
        p.deadline = None;
    }

    /// Release any restart hold on `peer` and re-arm its recovery budget when policy issues an
    /// explicit `RestartIce` (for example a delayed audio retry after exhaustion).
    pub fn on_policy_restart(&mut self, peer: PeerConnection) {
        let p = &mut self.peers[slot(peer)];
        p.held_until = None;
        p.active = false;
        p.deadline = None;
        p.deferred = false;
        p.exhausted = false;
        p.attempts = 0;
    }

    /// A `Reattach` command is replacing the signaling socket.
    ///
    /// When `rebuild` is true, the peer connections themselves are being recreated, so all prior
    /// attempt counts and exhaustion flags reset. Otherwise, any peer whose reattach asks for a
    /// fresh offer clears its in-flight attempt and exhaustion state so the reattach's own offer
    /// drives it.
    pub fn on_reattach_started(&mut self, rebuild: bool, offers: [bool; 2]) {
        self.signaling_available = false;
        if rebuild {
            for peer in &mut self.peers {
                peer.reset();
            }
            return;
        }
        for (index, peer) in self.peers.iter_mut().enumerate() {
            if offers[index] {
                peer.active = false;
                peer.deadline = None;
                peer.deferred = false;
                peer.exhausted = false;
                peer.attempts = 0;
            } else if peer.active {
                peer.deferred = true;
                peer.active = false;
                peer.deadline = None;
            }
        }
    }

    /// The signaling socket closed: no `restart_ice` can go out until a replacement opens.
    pub fn on_signaling_closed(&mut self) {
        self.signaling_available = false;
        for peer in &mut self.peers {
            if peer.active {
                peer.deferred = true;
                peer.active = false;
                peer.deadline = None;
            }
        }
    }

    /// The signaling socket opened: arm any peer whose drop was deferred while it was down.
    pub fn on_signaling_opened(&mut self, now: Instant) -> Vec<IceRecoveryAction> {
        self.signaling_available = true;
        let mut out = Vec::new();
        for peer in PEERS {
            let p = &mut self.peers[slot(peer)];
            if p.deferred && !p.exhausted {
                p.deferred = false;
                self.arm(peer, now, &mut out);
            }
        }
        out
    }

    /// First connection on `peer`.
    pub fn on_ice_connected(&mut self, peer: PeerConnection) -> Vec<IceRecoveryAction> {
        let p = &mut self.peers[slot(peer)];
        p.active = false;
        p.deadline = None;
        p.deferred = false;
        p.exhausted = false;
        vec![IceRecoveryAction::Event(CandidateEvent::PeerConnected {
            peer,
        })]
    }

    /// Transient ICE interruption (`iceConnectionState === "disconnected"`): run the bounded
    /// in-place `restart_ice` ladder.
    pub fn on_ice_disconnected(
        &mut self,
        peer: PeerConnection,
        now: Instant,
    ) -> Vec<IceRecoveryAction> {
        let p = &self.peers[slot(peer)];
        if p.exhausted || p.active {
            return Vec::new();
        }
        let mut out = Vec::new();
        self.arm(peer, now, &mut out);
        out
    }

    /// Terminal ICE failure (`iceConnectionState === "failed"`, issue #65): the host never
    /// restarts ICE (amendment 27), so `restart_ice` on this peer connection cannot repair it.
    /// Escalate immediately to `RecoveryExhausted` so policy rebuilds the peer connections.
    pub fn on_ice_failed(&mut self, peer: PeerConnection) -> Vec<IceRecoveryAction> {
        let p = &mut self.peers[slot(peer)];
        if p.exhausted {
            return Vec::new();
        }
        p.active = false;
        p.deadline = None;
        p.deferred = false;
        p.exhausted = true;
        vec![IceRecoveryAction::Event(
            CandidateEvent::RecoveryExhausted {
                peer,
                attempts: p.attempts,
            },
        )]
    }

    /// ICE returned to `connected` / `completed` after an interruption.
    pub fn on_ice_recovered(
        &mut self,
        peer: PeerConnection,
        now: Instant,
    ) -> Vec<IceRecoveryAction> {
        let p = &mut self.peers[slot(peer)];
        p.active = false;
        p.deadline = None;
        p.deferred = false;
        p.exhausted = false;
        if p.attempts > 0 {
            p.restored_at = Some(now);
        }
        vec![IceRecoveryAction::Event(CandidateEvent::Recovered { peer })]
    }

    /// Advance timers: forgive spent attempts after sustained stability, retry timed-out attempts
    /// up to `ice_restart_attempts`, and report `RecoveryExhausted` once the budget is spent.
    pub fn tick(&mut self, now: Instant) -> Vec<IceRecoveryAction> {
        let mut out = Vec::new();
        for peer in PEERS {
            let idx = slot(peer);
            if !self.peers[idx].active {
                self.peers[idx].restore_budget_if_stable(now, self.budget_restored_after);
                continue;
            }
            if !self.signaling_available {
                continue;
            }
            let due = self.peers[idx]
                .deadline
                .is_some_and(|deadline| now >= deadline);
            if !due {
                continue;
            }
            if self.peers[idx].is_held(now) {
                self.peers[idx].active = false;
                self.peers[idx].deadline = None;
                continue;
            }
            if self.peers[idx].attempts >= self.config.ice_restart_attempts {
                let attempts = self.peers[idx].attempts;
                self.peers[idx].active = false;
                self.peers[idx].deadline = None;
                self.peers[idx].exhausted = true;
                out.push(IceRecoveryAction::Event(
                    CandidateEvent::RecoveryExhausted { peer, attempts },
                ));
            } else {
                self.arm(peer, now, &mut out);
            }
        }
        out
    }

    fn arm(&mut self, peer: PeerConnection, now: Instant, out: &mut Vec<IceRecoveryAction>) {
        let idx = slot(peer);
        if !self.signaling_available {
            self.peers[idx].deferred = true;
            return;
        }
        if self.peers[idx].is_held(now) {
            self.peers[idx].active = false;
            self.peers[idx].deadline = None;
            return;
        }
        self.peers[idx].restore_budget_if_stable(now, self.budget_restored_after);
        self.peers[idx].restored_at = None;
        if self.peers[idx].attempts >= self.config.ice_restart_attempts {
            let attempts = self.peers[idx].attempts;
            self.peers[idx].active = false;
            self.peers[idx].deadline = None;
            self.peers[idx].exhausted = true;
            out.push(IceRecoveryAction::Event(
                CandidateEvent::RecoveryExhausted { peer, attempts },
            ));
            return;
        }
        self.peers[idx].attempts += 1;
        let attempt = self.peers[idx].attempts;
        self.peers[idx].active = true;
        let backoff = self.config.ice_restart_backoff * attempt.saturating_sub(1).min(4);
        self.peers[idx].deadline = Some(now + backoff + self.config.ice_restart_timeout);
        out.push(IceRecoveryAction::SendRestartIce(peer));
        out.push(IceRecoveryAction::Event(CandidateEvent::RecoveryAttempt {
            peer,
            attempt,
        }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_config() -> CandidateConfig {
        CandidateConfig {
            ice_restart_attempts: 3,
            ice_restart_timeout: Duration::from_secs(8),
            ice_restart_backoff: Duration::from_secs(5),
            ..CandidateConfig::default()
        }
    }

    #[test]
    fn disconnected_runs_bounded_ladder_and_exhausts() {
        let start = Instant::now();
        let mut ladder = IceRecoveryLadder::new(test_config());
        assert!(ladder.on_signaling_opened(start).is_empty());

        // Attempt 1: 0s backoff + 8s timeout -> deadline at +8s.
        let actions = ladder.on_ice_disconnected(PeerConnection::Video, start);
        assert_eq!(
            actions,
            vec![
                IceRecoveryAction::SendRestartIce(PeerConnection::Video),
                IceRecoveryAction::Event(CandidateEvent::RecoveryAttempt {
                    peer: PeerConnection::Video,
                    attempt: 1,
                }),
            ]
        );
        // Duplicate disconnected while active is ignored.
        assert!(ladder
            .on_ice_disconnected(PeerConnection::Video, start + Duration::from_secs(1))
            .is_empty());
        // Before deadline: nothing.
        assert!(ladder.tick(start + Duration::from_secs(7)).is_empty());

        // Attempt 2 at +8s: 5s backoff + 8s timeout -> deadline at +21s.
        assert_eq!(
            ladder.tick(start + Duration::from_secs(8)),
            vec![
                IceRecoveryAction::SendRestartIce(PeerConnection::Video),
                IceRecoveryAction::Event(CandidateEvent::RecoveryAttempt {
                    peer: PeerConnection::Video,
                    attempt: 2,
                }),
            ]
        );
        assert!(ladder.tick(start + Duration::from_secs(20)).is_empty());

        // Attempt 3 at +21s: 10s backoff + 8s timeout -> deadline at +39s.
        assert_eq!(
            ladder.tick(start + Duration::from_secs(21)),
            vec![
                IceRecoveryAction::SendRestartIce(PeerConnection::Video),
                IceRecoveryAction::Event(CandidateEvent::RecoveryAttempt {
                    peer: PeerConnection::Video,
                    attempt: 3,
                }),
            ]
        );
        assert!(ladder.tick(start + Duration::from_secs(38)).is_empty());

        // Exhausted at +39s.
        assert_eq!(
            ladder.tick(start + Duration::from_secs(39)),
            vec![IceRecoveryAction::Event(
                CandidateEvent::RecoveryExhausted {
                    peer: PeerConnection::Video,
                    attempts: 3,
                }
            )]
        );
        // Further ticks and disconnected reports do not re-emit exhaustion.
        assert!(ladder.tick(start + Duration::from_secs(60)).is_empty());
        assert!(ladder
            .on_ice_disconnected(PeerConnection::Video, start + Duration::from_secs(61))
            .is_empty());
    }

    #[test]
    fn ice_failed_escalates_immediately_even_mid_ladder() {
        let start = Instant::now();
        let mut ladder = IceRecoveryLadder::new(test_config());
        ladder.on_signaling_opened(start);

        let first = ladder.on_ice_disconnected(PeerConnection::Video, start);
        assert_eq!(first.len(), 2);

        let failed = ladder.on_ice_failed(PeerConnection::Video);
        assert_eq!(
            failed,
            vec![IceRecoveryAction::Event(
                CandidateEvent::RecoveryExhausted {
                    peer: PeerConnection::Video,
                    attempts: 1,
                }
            )]
        );
        // Duplicate failed does not re-emit.
        assert!(ladder.on_ice_failed(PeerConnection::Video).is_empty());
        // Rebuild clears exhaustion so the new peer connection starts fresh.
        ladder.on_reattach_started(true, [true, true]);
        ladder.on_signaling_opened(start + Duration::from_secs(2));
        let fresh =
            ladder.on_ice_disconnected(PeerConnection::Video, start + Duration::from_secs(3));
        assert_eq!(
            fresh,
            vec![
                IceRecoveryAction::SendRestartIce(PeerConnection::Video),
                IceRecoveryAction::Event(CandidateEvent::RecoveryAttempt {
                    peer: PeerConnection::Video,
                    attempt: 1,
                }),
            ]
        );
    }

    #[test]
    fn flapping_peer_exhausts_until_stable_window_passes() {
        let start = Instant::now();
        let mut ladder = IceRecoveryLadder::new(test_config())
            .with_budget_restored_after(Duration::from_secs(30));
        ladder.on_signaling_opened(start);

        for expected in 1..=3 {
            let t = start + Duration::from_secs(u64::from(expected) * 2);
            let actions = ladder.on_ice_disconnected(PeerConnection::Video, t);
            assert!(
                actions.contains(&IceRecoveryAction::Event(CandidateEvent::RecoveryAttempt {
                    peer: PeerConnection::Video,
                    attempt: expected,
                }))
            );
            let rec = ladder.on_ice_recovered(PeerConnection::Video, t + Duration::from_secs(1));
            assert_eq!(
                rec,
                vec![IceRecoveryAction::Event(CandidateEvent::Recovered {
                    peer: PeerConnection::Video
                })]
            );
        }

        // Fourth drop within 30s of last recovery exhausts immediately.
        let exhausted =
            ladder.on_ice_disconnected(PeerConnection::Video, start + Duration::from_secs(12));
        assert_eq!(
            exhausted,
            vec![IceRecoveryAction::Event(
                CandidateEvent::RecoveryExhausted {
                    peer: PeerConnection::Video,
                    attempts: 3,
                }
            )]
        );

        // Recovering and staying stable >= 30s forgives the budget.
        let stable_start = start + Duration::from_secs(15);
        ladder.on_ice_recovered(PeerConnection::Video, stable_start);
        assert!(ladder
            .tick(stable_start + Duration::from_secs(30))
            .is_empty());
        let forgiven = ladder.on_ice_disconnected(
            PeerConnection::Video,
            stable_start + Duration::from_secs(31),
        );
        assert_eq!(
            forgiven,
            vec![
                IceRecoveryAction::SendRestartIce(PeerConnection::Video),
                IceRecoveryAction::Event(CandidateEvent::RecoveryAttempt {
                    peer: PeerConnection::Video,
                    attempt: 1,
                }),
            ]
        );
    }

    #[test]
    fn drop_while_signaling_closed_is_deferred_until_socket_opens() {
        let start = Instant::now();
        let mut ladder = IceRecoveryLadder::new(test_config());
        ladder.on_signaling_opened(start);
        ladder.on_signaling_closed();

        assert!(ladder
            .on_ice_disconnected(PeerConnection::Video, start + Duration::from_secs(1))
            .is_empty());
        assert!(ladder.is_recovering(PeerConnection::Video));

        let resumed = ladder.on_signaling_opened(start + Duration::from_secs(2));
        assert_eq!(
            resumed,
            vec![
                IceRecoveryAction::SendRestartIce(PeerConnection::Video),
                IceRecoveryAction::Event(CandidateEvent::RecoveryAttempt {
                    peer: PeerConnection::Video,
                    attempt: 1,
                }),
            ]
        );
    }

    #[test]
    fn policy_restart_and_audio_reattach_rearm_an_exhausted_audio_peer() {
        let start = Instant::now();
        let mut ladder = IceRecoveryLadder::new(test_config());
        ladder.on_signaling_opened(start);

        let exhausted = ladder.on_ice_failed(PeerConnection::Audio);
        assert_eq!(
            exhausted,
            vec![IceRecoveryAction::Event(
                CandidateEvent::RecoveryExhausted {
                    peer: PeerConnection::Audio,
                    attempts: 0,
                }
            )]
        );
        assert!(ladder.is_recovering(PeerConnection::Audio));

        // Explicit policy restart re-arms the exhausted audio peer.
        ladder.on_policy_restart(PeerConnection::Audio);
        assert!(!ladder.is_recovering(PeerConnection::Audio));
        let retry =
            ladder.on_ice_disconnected(PeerConnection::Audio, start + Duration::from_secs(1));
        assert_eq!(
            retry,
            vec![
                IceRecoveryAction::SendRestartIce(PeerConnection::Audio),
                IceRecoveryAction::Event(CandidateEvent::RecoveryAttempt {
                    peer: PeerConnection::Audio,
                    attempt: 1,
                }),
            ]
        );

        // Exhaust again, then reattach requesting an audio offer -> re-armed with clean budget.
        let _ = ladder.on_ice_failed(PeerConnection::Audio);
        ladder.on_reattach_started(false, [false, true]);
        assert!(!ladder.is_recovering(PeerConnection::Audio));
        ladder.on_signaling_opened(start + Duration::from_secs(2));
        let after_reattach =
            ladder.on_ice_disconnected(PeerConnection::Audio, start + Duration::from_secs(3));
        assert_eq!(
            after_reattach,
            vec![
                IceRecoveryAction::SendRestartIce(PeerConnection::Audio),
                IceRecoveryAction::Event(CandidateEvent::RecoveryAttempt {
                    peer: PeerConnection::Audio,
                    attempt: 1,
                }),
            ]
        );
    }
}
