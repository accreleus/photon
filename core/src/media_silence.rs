//! Sans-IO media-silence watch for the video peer connection a client keeps (amendment 110).
//!
//! A peer connection can read `connected` while nothing arrives on it: the host's side of the
//! path failed (consent expiry, about 29 s into an outage) and the client's ICE never noticed,
//! so no ICE event ever starts recovery and the picture freezes under `playing`. This watch is
//! the client noticing it itself, from the media it receives (RTP on the video peer, or replies
//! on its input channel, since a static screen sends no RTP), and turning it into the signals
//! [`crate::ice_recovery::IceRecoveryLadder`] already understands.
//!
//! What it may do is amendment 110's (`signaling.md`, "Mid-session reconnection"):
//! - A media stall the client detects itself is transient loss: the `restart_ice` path on the
//!   kept peer connection ("Transient loss is unchanged").
//! - The host's ICE is taken as failed, and the peer connections rebuilt, once the video peer's
//!   ICE or connection state is `failed` **and** no media has arrived for a bound a little under
//!   the host's consent window ([`HOST_ICE_LOST_AFTER`], the native client's 25 s). Media
//!   received before then clears the `failed`.
//! - Silence alone, with the peer still `connected`: the second erratum (accreleus/photon#93,
//!   signed off by the owner 2026-12-12) lets a client take the host's ICE as failed once it has
//!   detected the stall itself and the `restart_ice` attempts it made for it are spent without
//!   media returning, even while every state reads `connected`. [`StallRecovery`] then lets the
//!   ladder's `RecoveryExhausted` through ([`REBUILD_ON_SILENCE_ALONE`]).

use crate::ice_recovery::{IceRecoveryAction, IceRecoveryLadder};
use crate::media_candidate::{CandidateEvent, PeerConnection};
use crate::timing::{Duration, Instant};

/// How long the video peer may receive no media at all, while watched, before the client takes
/// it as a media stall and asks for a `restart_ice`. A playing stream carries dozens of packets a
/// second and the input channel answers its pings every second, so six quiet seconds is never a
/// paused or static picture; it is short of the host's consent window by enough that a restart
/// can still reach a host whose ICE has not failed yet.
pub const MEDIA_STALL_AFTER: Duration = Duration::from_secs(6);

/// Amendment 110's bound: a video peer whose ICE or connection state is `failed` and that has
/// received no media for this long is taken as having lost the host's ICE, and is rebuilt. The
/// native engine's `HOST_ICE_LOST_AFTER` (25 s), a little under the host's measured 29 s.
pub const HOST_ICE_LOST_AFTER: Duration = Duration::from_secs(25);

/// Whether a cumulative media count moved since the reading `before` it. Only an increase is
/// media. A smaller count is a new counter (a rebuilt peer connection, or a report that went
/// away): a new baseline, not media.
///
/// One rule for the watch below and for the `MetricName::VideoPeerHeard` sample a candidate
/// reports to policy from the same count.
pub fn media_count_advanced(before: Option<u64>, count: u64) -> bool {
    match before {
        Some(before) => count > before,
        None => count > 0,
    }
}

/// What the watch reports.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SilenceSignal {
    /// No media for [`MEDIA_STALL_AFTER`] while watched.
    Stalled,
    /// Media again after [`SilenceSignal::Stalled`].
    Resumed,
    /// The peer reads `failed` and no media for [`HOST_ICE_LOST_AFTER`].
    HostIceLost,
}

/// The per-peer clock of media received.
#[derive(Debug, Clone)]
pub struct MediaSilenceWatch {
    stall_after: Duration,
    host_lost_after: Duration,
    /// The last cumulative media count seen.
    count: Option<u64>,
    /// When media last arrived; `None` until the peer has connected (nothing to watch yet).
    last_media: Option<Instant>,
    /// Since when the stream has been watched without a break (visible, not in an app swap).
    watched_since: Option<Instant>,
    stalled: bool,
    /// The peer's ICE or connection state reads `failed`.
    failed: bool,
    /// [`SilenceSignal::HostIceLost`] has been reported for this peer connection.
    host_lost: bool,
}

impl Default for MediaSilenceWatch {
    fn default() -> Self {
        Self::new(MEDIA_STALL_AFTER, HOST_ICE_LOST_AFTER)
    }
}

impl MediaSilenceWatch {
    pub fn new(stall_after: Duration, host_lost_after: Duration) -> Self {
        Self {
            stall_after,
            host_lost_after,
            count: None,
            last_media: None,
            watched_since: None,
            stalled: false,
            failed: false,
            host_lost: false,
        }
    }

    /// A new attach or a rebuilt peer connection: nothing is watched until it connects.
    pub fn reset(&mut self) {
        *self = Self::new(self.stall_after, self.host_lost_after);
    }

    /// The peer connected: start the media clock (once; a later reconnect keeps it).
    pub fn arm(&mut self, now: Instant) {
        if self.last_media.is_none() {
            self.last_media = Some(now);
            self.watched_since = Some(now);
        }
    }

    pub fn is_stalled(&self) -> bool {
        self.stalled
    }

    pub fn is_failed(&self) -> bool {
        self.failed
    }

    /// The peer's ICE or connection state reads `failed`.
    pub fn set_failed(&mut self) {
        self.failed = true;
    }

    /// The peer reads connected again: no longer `failed`.
    pub fn clear_failed(&mut self) {
        if !self.host_lost {
            self.failed = false;
        }
    }

    /// The kept peer connection is being renegotiated in place (a re-attach that asks for its
    /// offer): a stall noticed before it is not this attempt's, so the quiet clock starts over.
    pub fn restart_clock(&mut self, now: Instant) {
        if self.last_media.is_some() {
            self.last_media = Some(now);
            self.watched_since = Some(now);
            self.stalled = false;
        }
    }

    /// The page's cumulative media count (RTP packets on the video peer, the host's RTCP sender
    /// reports and input-channel replies).
    pub fn observe(&mut self, count: u64, now: Instant) -> Option<SilenceSignal> {
        let advanced = media_count_advanced(self.count, count);
        self.count = Some(count);
        if !advanced || self.last_media.is_none() {
            return None;
        }
        self.last_media = Some(now);
        // Amendment 110: "Media received before the rebuild is chosen clears the `failed`."
        if !self.host_lost {
            self.failed = false;
        }
        if self.stalled {
            self.stalled = false;
            return Some(SilenceSignal::Resumed);
        }
        None
    }

    /// Advance the clock. `watched`: the picture is on screen and no app swap is under way (a
    /// swap may pause the stream on purpose; a hidden page is not watched for stalls, though
    /// the amendment 110 bound runs regardless, as it does across a lost signaling socket).
    pub fn tick(&mut self, now: Instant, watched: bool) -> Option<SilenceSignal> {
        let last = self.last_media?;
        if self.host_lost {
            return None;
        }
        if self.failed && now.saturating_duration_since(last) >= self.host_lost_after {
            self.host_lost = true;
            return Some(SilenceSignal::HostIceLost);
        }
        if !watched {
            self.watched_since = None;
            return None;
        }
        let since = *self.watched_since.get_or_insert(now);
        let quiet_from = if since > last { since } else { last };
        if !self.stalled && now.saturating_duration_since(quiet_from) >= self.stall_after {
            self.stalled = true;
            return Some(SilenceSignal::Stalled);
        }
        None
    }
}

/// Whether a candidate's [`StallRecovery`] rebuilds once the restart budget is spent on silence
/// alone, the video peer still reading `connected`: amendment 110's second erratum
/// (accreleus/photon#93) allows it. Off, the exhaustion is held until the peer reads `failed`.
pub const REBUILD_ON_SILENCE_ALONE: bool = true;

/// The video peer's media-silence watch wired to the ICE ladder: what a media candidate calls
/// with its media counts, its peer-state reports and its ticks, and what it gets back is the
/// ladder's own actions, filtered by amendment 110.
#[derive(Debug, Clone)]
pub struct StallRecovery {
    watch: MediaSilenceWatch,
    /// The browser reported ICE `disconnected` on the video peer (its own path to the ladder).
    ice_interrupted: bool,
    /// The ladder's `RecoveryExhausted` for the video peer was held back (silence alone).
    held_exhaustion: Option<u32>,
    /// Rebuild once the restart budget is spent on silence alone, the peer still `connected`.
    /// Amendment 110's second erratum (accreleus/photon#93).
    rebuild_on_silence: bool,
}

impl Default for StallRecovery {
    fn default() -> Self {
        Self::new(REBUILD_ON_SILENCE_ALONE)
    }
}

impl StallRecovery {
    pub fn new(rebuild_on_silence: bool) -> Self {
        Self {
            watch: MediaSilenceWatch::default(),
            ice_interrupted: false,
            held_exhaustion: None,
            rebuild_on_silence,
        }
    }

    pub fn with_watch(mut self, watch: MediaSilenceWatch) -> Self {
        self.watch = watch;
        self
    }

    /// A new attach or a rebuild started: the old peer connection's clock goes with it.
    pub fn reset(&mut self) {
        self.watch.reset();
        self.ice_interrupted = false;
        self.held_exhaustion = None;
    }

    /// The video peer connected (first time, or again after an interruption): it no longer
    /// reads `failed`.
    pub fn connected(&mut self, now: Instant) {
        self.watch.arm(now);
        self.watch.clear_failed();
        self.ice_interrupted = false;
    }

    /// A `Reattach` started. A rebuild replaces the peer connections (a fresh watch); an in-place
    /// re-attach that asks for the video offer resets the ladder's attempts, so the quiet clock
    /// starts over with them and a held exhaustion goes.
    pub fn reattach_started(&mut self, rebuild: bool, video_offer: bool, now: Instant) {
        if rebuild {
            self.reset();
        } else if video_offer {
            self.watch.restart_clock(now);
            self.held_exhaustion = None;
        }
    }

    /// The video peer's ICE reads `failed`: the browser's own word that the host's ICE is gone
    /// (amendment 110), so the rebuild goes out at once, even when silence had already spent the
    /// restart budget and its exhaustion was held.
    pub fn ice_failed(&mut self, ladder: &mut IceRecoveryLadder) -> Vec<IceRecoveryAction> {
        self.watch.set_failed();
        let actions = ladder.on_ice_failed(PeerConnection::Video);
        if !actions.is_empty() {
            self.held_exhaustion = None;
            return actions;
        }
        match self.held_exhaustion.take() {
            Some(attempts) => vec![IceRecoveryAction::Event(
                CandidateEvent::RecoveryExhausted {
                    peer: PeerConnection::Video,
                    attempts,
                },
            )],
            None => Vec::new(),
        }
    }

    /// The video peer's ICE reads `disconnected`: the browser's own transient-loss report.
    pub fn ice_disconnected(&mut self) {
        self.ice_interrupted = true;
    }

    /// The video peer's aggregate connection state reads `failed` while its ICE does not: an
    /// early `failed` inside amendment 110's bound keeps the `restart_ice` path, and a rebuild
    /// follows only once no media has arrived for [`HOST_ICE_LOST_AFTER`].
    pub fn connection_failed(
        &mut self,
        ladder: &mut IceRecoveryLadder,
        now: Instant,
    ) -> Vec<IceRecoveryAction> {
        self.watch.set_failed();
        self.ice_interrupted = true;
        ladder.on_ice_disconnected(PeerConnection::Video, now)
    }

    /// The page's cumulative media count for the video peer.
    pub fn media(
        &mut self,
        ladder: &mut IceRecoveryLadder,
        count: u64,
        now: Instant,
    ) -> Vec<IceRecoveryAction> {
        match self.watch.observe(count, now) {
            Some(SilenceSignal::Resumed) => {
                self.held_exhaustion = None;
                if ladder.is_recovering(PeerConnection::Video) {
                    ladder.on_ice_recovered(PeerConnection::Video, now)
                } else {
                    Vec::new()
                }
            }
            _ => Vec::new(),
        }
    }

    /// Advance the watch, and filter the ladder's own tick (`ladder_actions`) by amendment 110.
    pub fn tick(
        &mut self,
        ladder: &mut IceRecoveryLadder,
        ladder_actions: Vec<IceRecoveryAction>,
        now: Instant,
        watched: bool,
    ) -> Vec<IceRecoveryAction> {
        let mut out = self.filter(ladder_actions);
        match self.watch.tick(now, watched) {
            Some(SilenceSignal::Stalled) => {
                out.extend(self.filter(ladder.on_ice_disconnected(PeerConnection::Video, now)));
            }
            Some(SilenceSignal::HostIceLost) => {
                let actions = ladder.on_ice_failed(PeerConnection::Video);
                if actions.is_empty() {
                    // The ladder already spent its budget, and the exhaustion was held back.
                    if let Some(attempts) = self.held_exhaustion.take() {
                        out.push(IceRecoveryAction::Event(
                            CandidateEvent::RecoveryExhausted {
                                peer: PeerConnection::Video,
                                attempts,
                            },
                        ));
                    }
                } else {
                    self.held_exhaustion = None;
                    out.extend(actions);
                }
            }
            _ => {}
        }
        out
    }

    /// Hold the video peer's `RecoveryExhausted` back while the only evidence is silence on a
    /// peer that still reads `connected` (amendment 110: no rebuild until it reads `failed`).
    /// Every ladder action list a candidate applies goes through here, whichever path armed it.
    pub fn filter(&mut self, actions: Vec<IceRecoveryAction>) -> Vec<IceRecoveryAction> {
        let mut out = Vec::with_capacity(actions.len());
        for action in actions {
            match action {
                IceRecoveryAction::Event(CandidateEvent::RecoveryExhausted {
                    peer: PeerConnection::Video,
                    attempts,
                }) if !self.rebuild_on_silence
                    && self.watch.is_stalled()
                    && !self.watch.is_failed()
                    && !self.ice_interrupted =>
                {
                    self.held_exhaustion = Some(attempts);
                    out.push(IceRecoveryAction::Event(CandidateEvent::Diagnostic {
                        message: "video stalled: restart_ice spent with the peer still \
                                  connected; kept per amendment 110 until it reads failed"
                            .into(),
                    }));
                }
                other => out.push(other),
            }
        }
        out
    }
}

#[cfg(test)]
#[path = "media_silence_tests.rs"]
mod tests;
