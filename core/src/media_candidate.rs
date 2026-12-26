//! Candidate-neutral media contract used by the NCR-04 conformance harness.
//!
//! This is a control-and-observation API. Native frames, PCM, and OS objects remain owned by the
//! candidate. Only a versioned opaque surface descriptor crosses the boundary.

use crate::player::{MediaSession, SignalingCoordinates, StreamDescription};
use crate::timing::{Duration, Instant};
use crate::wire::SdpSignature;
use serde::{Deserialize, Serialize};
use std::fmt;
use std::sync::Arc;
use uuid::Uuid;

pub const NATIVE_SURFACE_ABI_VERSION: u32 = 1;

/// The Linux GPUI shell's video surface (`NativeSurfaceKind::Wayland`): what its handle names.
pub mod wayland_target;
pub use wayland_target::{SurfaceBox, TargetGuard, WaylandSurfaceTarget};

/// The Android shell's video surface (`NativeSurfaceKind::AndroidSurface`): what its handle names.
#[cfg(any(target_os = "android", test))]
pub mod android_target;
#[cfg(any(target_os = "android", test))]
pub use android_target::{AndroidSurfaceTarget, HeldWindow, Lease, SurfaceWatcher};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[repr(u32)]
#[serde(rename_all = "snake_case")]
pub enum NativeSurfaceKind {
    Headless = 0,
    MetalLayer = 1,
    Wayland = 2,
    AndroidSurface = 3,
    Win32 = 4,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(C)]
pub struct NativeSurface {
    pub abi_version: u32,
    pub kind: NativeSurfaceKind,
    pub handle: u64,
    pub generation: u64,
    pub width_px: u32,
    pub height_px: u32,
}

impl NativeSurface {
    /// A shell-owned `CAMetalLayer`, by its address, at `width_px` x `height_px` (macOS, iOS,
    /// tvOS).
    pub fn metal_layer(layer: u64, width_px: u32, height_px: u32) -> Self {
        Self {
            abi_version: NATIVE_SURFACE_ABI_VERSION,
            kind: NativeSurfaceKind::MetalLayer,
            handle: layer,
            generation: 0,
            width_px,
            height_px,
        }
    }

    /// The Linux GPUI shell's video subsurface, by its [`WaylandSurfaceTarget::handle`], at
    /// `width_px` x `height_px`. The engine resolves the handle among the targets made in this
    /// process; one that resolves to nothing (the GTK shell's `GdkSurface*`) keeps that shell's
    /// `gtk4paintablesink` tail.
    pub fn wayland(target: u64, width_px: u32, height_px: u32) -> Self {
        Self {
            abi_version: NATIVE_SURFACE_ABI_VERSION,
            kind: NativeSurfaceKind::Wayland,
            handle: target,
            generation: 0,
            width_px,
            height_px,
        }
    }

    pub fn headless(width_px: u32, height_px: u32) -> Self {
        Self {
            abi_version: NATIVE_SURFACE_ABI_VERSION,
            kind: NativeSurfaceKind::Headless,
            handle: 0,
            generation: 0,
            width_px,
            height_px,
        }
    }

    pub fn validate(self) -> Result<(), CandidateFailure> {
        if self.abi_version != NATIVE_SURFACE_ABI_VERSION {
            return Err(CandidateFailure::Contract(format!(
                "surface ABI {} is incompatible with {}",
                self.abi_version, NATIVE_SURFACE_ABI_VERSION
            )));
        }
        if self.width_px == 0 || self.height_px == 0 {
            return Err(CandidateFailure::Contract(
                "surface dimensions must be non-zero".into(),
            ));
        }
        if self.kind != NativeSurfaceKind::Headless && self.handle == 0 {
            return Err(CandidateFailure::Contract(
                "native surface handle must be non-zero".into(),
            ));
        }
        Ok(())
    }
}

pub trait MeasurementClock: Send + Sync {
    fn now_ns(&self) -> u64;
}

#[derive(Debug)]
pub struct SystemMeasurementClock {
    origin: Instant,
}

impl SystemMeasurementClock {
    pub fn new() -> Self {
        Self {
            origin: Instant::now(),
        }
    }
}

impl Default for SystemMeasurementClock {
    fn default() -> Self {
        Self::new()
    }
}

impl MeasurementClock for SystemMeasurementClock {
    fn now_ns(&self) -> u64 {
        self.origin.elapsed().as_nanos().min(u128::from(u64::MAX)) as u64
    }
}

/// How much of a server's transport the player has agreed to.
///
/// Set per server by the shell from its stored `ServerEntry`, carried through policy, and executed
/// by the engine. Both fields are the *absence* of a default: a policy nobody configured trusts
/// only the public roots and refuses unencrypted schemes, which is the correct behaviour for a
/// server that was never reviewed.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TrustPolicy {
    /// What the player pinned for this server, if anything.
    pub pin: ServerPin,
    /// Whether this server carries the player's persisted "LAN only, unencrypted" acknowledgement
    /// (SH-01). Gates `ws://`, and nothing else — it is never a TLS decision.
    pub allow_insecure_http: bool,
}

/// What a player pinned when they reviewed a server's certificate (#113).
///
/// Two kinds, because self-hosting produces two arrangements and they need different evaluations:
///
/// * A **leaf** pin is byte-identity to one certificate. It is the stronger statement — there is
///   nothing for an attacker to substitute without that certificate's private key — and it is what
///   a single self-signed certificate deserves. It cannot survive certificate rotation, which is
///   correct: rotating means re-reviewing.
/// * A **CA** pin is a private authority the player trusts to vouch for this server. Evaluation is
///   ordinary chain building with that CA as the only root, hostname verification included, so a
///   server can rotate its leaf without the player re-reviewing anything.
///
/// Carrying only the leaf's SHA-256, as this did before, made the CA arrangement unrepresentable:
/// hashing a CA certificate and comparing it to the presented *leaf* can only ever fail. The Swift
/// evaluator has had the CA path since SH-06, so a player who pinned a CA got a working control
/// plane and a signaling socket that refused to connect — the exact split between the two halves of
/// one connection that #102 set out to close.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum ServerPin {
    /// Nothing pinned: only the public roots are trusted. What every unreviewed server gets.
    #[default]
    None,
    /// The SHA-256 of the DER of the exact certificate the player reviewed.
    Leaf { sha256: [u8; 32] },
    /// The DER of a private CA certificate the player trusts to issue for this server.
    ///
    /// The DER itself rather than its digest, because a chain builder needs the key and the name
    /// constraints, not a fingerprint.
    Ca { der: Vec<u8> },
}

impl ServerPin {
    /// The pinned leaf's digest, when the pin is a leaf. `None` for a CA pin or no pin.
    pub fn leaf_sha256(&self) -> Option<[u8; 32]> {
        match self {
            ServerPin::Leaf { sha256 } => Some(*sha256),
            _ => None,
        }
    }

    /// A short label for diagnostics and logs. Never the pinned material itself.
    pub fn kind(&self) -> &'static str {
        match self {
            ServerPin::None => "none",
            ServerPin::Leaf { .. } => "leaf",
            ServerPin::Ca { .. } => "ca",
        }
    }

    pub fn is_pinned(&self) -> bool {
        !matches!(self, ServerPin::None)
    }
}

impl TrustPolicy {
    /// A policy that trusts only the public roots. What every unreviewed server gets.
    pub fn system_roots_only() -> Self {
        Self::default()
    }

    /// Whether an unencrypted signaling URL may be opened at all.
    ///
    /// The shell gates this too (`TransportSecurity.assertConnectionAllowed`), and it is checked
    /// again here on purpose: the engine must not depend on a caller having remembered to ask.
    pub fn permits_scheme(&self, scheme: &str) -> Result<(), String> {
        match scheme {
            "wss" | "https" => Ok(()),
            "ws" | "http" => {
                if self.allow_insecure_http {
                    Ok(())
                } else {
                    Err(format!(
                        "{scheme}:// signaling is unencrypted and this server has no persisted \
                         LAN acknowledgement; acknowledge it for this server or use wss://"
                    ))
                }
            }
            other => Err(format!("unsupported signaling scheme {other}://")),
        }
    }
}

/// Recovery limits the **policy** layer owns and the candidate merely executes.
///
/// The split (NCR-20 review item 8): a candidate knows how to restart ICE on one peer connection
/// and how to tell whether the restart worked. It does not know whether this session is worth
/// another attempt, whether the token should be re-minted, or whether the user should be shown a
/// reconnect screen — `player` owns all of that and drives it with
/// [`CandidateCommand::Reattach`]. So the candidate keeps only a small, bounded, mechanical
/// retry, and even its bounds are set from here rather than hard-coded next to the pipeline.
///
/// A candidate reports each attempt as [`CandidateEvent::RecoveryAttempt`] and gives up with
/// [`CandidateEvent::RecoveryExhausted`]; what happens next is the policy layer's call.
// Not `Copy`: a CA pin owns its DER (#113). Cloning a config is rare — it happens once per
// candidate configure — so the copy that buys is not worth an `Arc` around the pin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CandidateConfig {
    /// ICE restarts one peer connection may attempt before reporting exhaustion.
    pub ice_restart_attempts: u32,
    /// How long one attempt has to produce a new nominated candidate pair.
    pub ice_restart_timeout: Duration,
    /// Delay added per attempt after the first, so a host that is itself restarting is not
    /// hammered. Attempt *n* waits `backoff * (n - 1)`.
    ///
    /// CONNECT-SPEC step 8 spells out the ladder in full: "restart_ice ≤3 attempts, delays
    /// 0/5/10 s". With `ice_restart_attempts: 3` that means a 5 s backoff — attempt 1 waits
    /// `0 * backoff = 0`, attempt 2 waits `1 * backoff = 5 s`, attempt 3 waits
    /// `2 * backoff = 10 s`.
    pub ice_restart_backoff: Duration,
    /// How long to wait for the first decoded video frame before asking the host to renegotiate.
    pub first_frame_timeout: Duration,
    /// How much of the server's transport the player has agreed to (#102).
    ///
    /// The engine opens the signaling socket itself, so this is the only way the per-server
    /// decision the shell made — the pinned certificate, the LAN acknowledgement — reaches the
    /// code that acts on it. Carried on the config rather than on `SignalingCoordinates` because
    /// it is a property of the *server*, not of one minted session: a reattach to the same server
    /// must not be able to arrive with different trust.
    pub trust: TrustPolicy,
    /// [`crate::player::LaunchPolicy::server_driven_wait`], the gate of ADR-0007, for the engine's
    /// part of it. No engine reads it yet.
    pub server_driven_wait: bool,
}

impl Default for CandidateConfig {
    fn default() -> Self {
        Self {
            ice_restart_attempts: 3,
            ice_restart_timeout: Duration::from_secs(8),
            // CONNECT-SPEC step 8: "restart_ice ≤3 attempts, delays 0/5/10 s".
            ice_restart_backoff: Duration::from_secs(5),
            first_frame_timeout: Duration::from_secs(12),
            // The strict default. A candidate nobody configured trusts the public roots and
            // refuses unencrypted signaling.
            trust: TrustPolicy::default(),
            server_driven_wait: false,
        }
    }
}

#[derive(Clone)]
pub struct CandidateRuntime {
    pub surface: NativeSurface,
    pub clock: Arc<dyn MeasurementClock>,
    /// Policy-owned recovery limits. `Default` is the product's current behaviour, so a caller
    /// with no opinion keeps it.
    pub config: CandidateConfig,
}

impl fmt::Debug for CandidateRuntime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CandidateRuntime")
            .field("surface", &self.surface)
            .field("clock", &"shared monotonic clock")
            .field("config", &self.config)
            .finish()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CandidateKind {
    Gstreamer,
    Libwebrtc,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "evidence_class", rename_all = "snake_case")]
pub enum CandidateIdentity {
    Live {
        kind: CandidateKind,
        dependency_revision: String,
        presentation_path: String,
    },
    Synthetic {
        simulated_kind: CandidateKind,
        dependency_revision: String,
        presentation_path: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PeerConnection {
    Video,
    Audio,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TrackKind {
    Video,
    Audio,
    Microphone,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SdpRole {
    HostOffer,
    ClientAnswer,
}

/// What a replacement signaling socket asks the host for once it opens (`signaling.md`,
/// §Mid-session reconnection). The engine keeps its peer connections for [`Self::InPlace`] and
/// [`Self::RequestOffers`], which say only whether it sends `restart_ice` on the new socket;
/// [`Self::Rebuild`] replaces them.
///
/// The policy decides, because only the policy knows why the old socket went away.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReattachMode {
    /// Signaling dropped while the media path kept carrying media. Reopen the socket and send
    /// **nothing** on it: the contract says a client that keeps its peer connections "MUST NOT
    /// send `restart_ice` on that attach", because the host re-offers only when asked and media
    /// that never stopped needs no renegotiation.
    InPlace,
    /// The media path needs offers. On open, send `restart_ice` for each named peer connection
    /// that has not received an offer on the new socket.
    ///
    /// Both peers when the media path is down (ICE failed, the transport dropped, a refused
    /// token). Only the recovering peers when a media recovery was in flight as signaling
    /// dropped: the requests made while the socket was closed were never delivered, and the
    /// contract says such a client SHOULD send `restart_ice` again — for those peers, not for one
    /// whose media never stopped.
    RequestOffers {
        /// Ask for a video offer.
        video: bool,
        /// Ask for an audio offer.
        audio: bool,
    },
    /// "PeerConnection loss" (#49): the engine's in-place ICE ladder ran out
    /// ([`CandidateEvent::RecoveryExhausted`]), so the peer connections it has cannot be repaired.
    /// The engine drops them, builds new ones, and sends `restart_ice` for each on the new socket.
    /// The host then serves it as a new peer (amendment 27): it replaces each `pc`'s transport
    /// and sends one further offer, so ICE and DTLS start fresh. A `restart_ice` on the old peer
    /// connections cannot do that: the host re-offers with the same credentials.
    ///
    /// An engine whose peer connections cannot be rebuilt asks for offers for both, as
    /// [`Self::REQUEST_ALL`].
    Rebuild,
}

impl ReattachMode {
    /// Offers for both peer connections: the media path itself is gone.
    pub const REQUEST_ALL: ReattachMode = ReattachMode::RequestOffers {
        video: true,
        audio: true,
    };

    /// Whether the replacement socket asks for an offer for `peer`.
    pub fn requests(self, peer: PeerConnection) -> bool {
        match (self, peer) {
            (ReattachMode::InPlace, _) => false,
            (ReattachMode::Rebuild, _) => true,
            (ReattachMode::RequestOffers { video, .. }, PeerConnection::Video) => video,
            (ReattachMode::RequestOffers { audio, .. }, PeerConnection::Audio) => audio,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum CandidateCommand {
    Attach(MediaSession),
    SendInput(Vec<u8>),
    SetMicrophone {
        enabled: bool,
        device_id: Option<String>,
    },
    /// Choose which output device the host->client audio renders to (NCR-14 story 30).
    ///
    /// `device_uid` is a CoreAudio device UID — the stable, persistent identifier, not the
    /// numeric `AudioDeviceID`, which is reassigned across reboots and re-plugs. `None` means the
    /// system default, and is also what the candidate falls back to when a selected device is
    /// unplugged.
    SetAudioOutput {
        device_uid: Option<String>,
    },
    /// Hold the host's sound silent (`true`) or let it play (`false`), without stopping the audio
    /// branch: the decode, its queue and the sink keep running, so a release is heard at once. The
    /// web client's `holdAudio` / `releaseAudio`: a shell holds it while its launch loader or
    /// quick-switch screen covers the picture, so nothing the app plays under them (Steam's
    /// startup sound) is heard. An engine remembers it across an audio branch it rebuilds. Sent
    /// only to an attached engine; policy re-sends it after each attach.
    HoldStreamAudio(bool),
    RestartIce(PeerConnection),
    /// Send no `restart_ice` for `peer` of the engine's own accord for `duration_ms`: no
    /// first-frame nudge and no ICE-recovery attempt (ACC-40).
    ///
    /// Policy holds a peer after `takeover_rate_limited` (amendment 42). Each `restart_ice` the
    /// host answers with an offer, and the answer is a new peer's counted against the host's
    /// 6-in-60 s bound, so an engine that kept nudging would spend the window policy is waiting
    /// out. An explicit [`CandidateCommand::RestartIce`] for the peer ends the hold.
    HoldIceRestarts {
        peer: PeerConnection,
        duration_ms: u64,
    },
    /// Re-point the attached engine at replacement signaling coordinates. `mode` says whether
    /// the new socket asks the host for offers, and whether the peer connections are rebuilt.
    Reattach {
        signaling: SignalingCoordinates,
        mode: ReattachMode,
    },
    SourceSwapped {
        app_id: Uuid,
        stream: StreamDescription,
    },
    /// Turn display-synchronized presentation on or off.
    ///
    /// Pacing is driven from outside because only the shell owns a display link, and only the
    /// display link knows when the panel will actually scan out. An engine left free-running on a
    /// ProMotion panel hunts between refresh rates instead of locking to the stream.
    SetPresentPacing(bool),
    /// One native display refresh. Ticks are coalesced: the engine presents at most the newest
    /// decoded frame per tick, so a tick that arrives with nothing new is not an error.
    PresentTick,
    /// The presentation surface changed shape or identity (NCR-13): a fullscreen toggle, a
    /// `viewDidChangeBackingProperties` (display change / Space move), or any other rebind of the
    /// `CAMetalLayer`. `generation` is currently informational only (the engine logs it -- see
    /// `media_gstreamer/apple.rs`'s `WorkerStep::Reconfigure` handling) rather than compared
    /// against a stored "current" value to reject a stale one: the single-consumer, per-session
    /// channel this travels over cannot deliver these out of order, and a session teardown drops
    /// that channel outright rather than leaving stale messages for a *new* session to receive.
    /// If that ordering guarantee ever changes, this is the field a real staleness check should
    /// compare.
    ///
    /// Advisory like `SetPresentPacing`/`PresentTick`: it can legitimately land with no session
    /// attached (a fullscreen toggle while a stop is in flight), so a candidate drops it rather
    /// than reporting a failure the policy would surface as a visible problem.
    ReconfigureSurface {
        width_px: u32,
        height_px: u32,
        generation: u64,
    },
    /// The shell's real presentation surface arrived after an `Attach`/`Reattach` that already
    /// went out against the headless placeholder (`Player::attach_surface`'s "rebind" case): swap
    /// the live presentation sink onto it in place, the way `SetAudioOutput` already swaps a live
    /// audio sink, rather than tearing the pipeline down and reattaching.
    ///
    /// Unlike `ReconfigureSurface` (a resize/rescale of a surface the engine is already presenting
    /// into), this changes *which surface* — from no real surface at all to one. A candidate whose
    /// platform has no such swap to make (nothing was ever headless, or the platform does not
    /// implement a live rebind) reports it as a recoverable [`CandidateFailure`] rather than
    /// silently ignoring it, so the caller can log it rather than assume it worked.
    RebindSurface(NativeSurface),
    /// Bench mode ([`crate::bench`]): read the `quasar-benchapp` marker out of every decoded
    /// frame into this tap, from now on and across re-attaches; `None` stops. An engine that
    /// cannot read a frame back accepts it and feeds nothing (the tap then counts no frames,
    /// which the report shows).
    SetBenchTap(Option<crate::bench::BenchTap>),
    Stop,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MetricName {
    FirstFrameMs,
    DecodeMs,
    FrameAgeMs,
    QueueToPresentMs,
    /// Interval between successive frames **reaching the panel**, read at
    /// `CAMetalDrawable.presentedTime`. This is the presentation cadence the spec asks for.
    PresentIntervalMs,
    /// Interval between successive frames being **submitted** to the GPU. Kept distinct from
    /// `PresentIntervalMs` because a submit returns before the frame is scanned out, so the two
    /// diverge exactly when presentation is in trouble (MED-14).
    PresentSubmitIntervalMs,
    StaleFrameDrops,
    /// Cumulative freeze events the presentation path has observed this session. A gauge, not a
    /// delta: read the newest sample, never a sum.
    FreezeCount,
    AudioQueueDepthMs,
    /// Audio the sink should have rendered and did not, counted from the sink's own rendered
    /// position falling further behind the pipeline clock. A gauge.
    ///
    /// **Before #168 this name carried a different quantity.** It was wired to the decoded audio
    /// `queue`'s `underrun` signal, which fires whenever that queue momentarily empties — routine
    /// on a live stream feeding a clocked sink, and no evidence at all that any audio was lost.
    /// Numbers recorded under this name in evidence written before #168 are queue-empty counts,
    /// and are not comparable with the ones after it. The queue-empty count is still collected,
    /// under [`MetricName::AudioQueueUnderruns`].
    AudioUnderruns,
    /// Times the decoded audio queue ran empty. A gauge, and a **diagnostic**, not a dropout
    /// count: a queue feeding a clocked sink oscillates around empty by design, and on lab-host it
    /// does so roughly once a second while the sink renders continuously. Kept as its own series
    /// because that oscillation is a real observation about how tight the audio buffer is — it is
    /// just not an answer to "did the user hear a gap".
    AudioQueueUnderruns,
    /// Total audio the sink failed to render this session, in milliseconds. A gauge.
    ///
    /// Reported alongside [`MetricName::AudioUnderruns`] because a count alone cannot tell one
    /// permanent stall from many brief glitches: both are "audio broke", and only the duration
    /// says which. A session that lost 41 s of audio in one break and a session that lost 300 ms
    /// across 41 breaks are different defects.
    AudioStalledMs,
    /// Receive-buffer depth the playout controller is currently *aiming* for, milliseconds.
    JitterTargetMs,
    /// Receive-buffer depth actually *held*, milliseconds. Only emitted when the jitter buffer
    /// reports one — a buffer that has not yet emitted a packet has no held depth, and inventing
    /// zero would read as a collapsed buffer rather than as an unknown one.
    JitterHeldMs,
    /// Cumulative RTP packets the receiver has recorded as lost (`get-stats`). A gauge.
    PacketsLost,
    /// Cumulative NACKs the receiver has sent (`get-stats`). A gauge.
    NackCount,
    /// Cumulative RTP packets ULPFEC reconstructed for the receiver (`rtpulpfecdec.recovered`).
    /// A gauge.
    ///
    /// The other half of the loss-recovery contract, and the half `PacketsLost` cannot show: a
    /// run with visible loss and a healthy picture is a run where FEC did its job, and one where
    /// this stays at zero while loss climbs is a run where the redundancy was negotiated and
    /// never used. Read from the element rather than `get-stats`, because webrtcbin's stats do
    /// not carry it.
    ///
    /// **Video peer only.** Audio negotiates ULPFEC too, but a metric series has no peer
    /// dimension and the harness reduces one by `max`: two monotonic counters published under
    /// this name would report `max(video, audio)` -- neither peer's figure and not their sum. The
    /// stream whose loss this exists to explain is the video one; if audio recovery ever becomes
    /// a question it gets its own names.
    FecRecovered,
    /// Cumulative packets ULPFEC was asked to reconstruct and could not
    /// (`rtpulpfecdec.unrecovered`). A gauge.
    ///
    /// Reported beside [`MetricName::FecRecovered`] because the pair is the ratio that matters;
    /// recovered alone says nothing about whether the redundancy was sufficient. Video peer only,
    /// for the reason given there.
    FecUnrecovered,
    RecoveryMs,
    CpuPercent,
    GpuPercent,
    GlassToGlassMs,
    /// Round trip over the input DataChannel, measured by the engine itself against its own
    /// monotonic clock (`input.md` ping/pong). Distinct from [`MetricName::InputToPhotonMs`],
    /// which is an external probe's input-to-pixels figure and includes the whole render path.
    InputRttMs,
    InputToPhotonMs,
    FullFrameCpuCopies,
    /// Live receive bitrate (kbit/s), derived by differencing successive `bytes-received`
    /// readings from webrtcbin's `get-stats` inbound-RTP section over the wall-clock interval
    /// between polls. Distinct from [`crate::player::StreamDescription::bitrate_kbps`], which is
    /// the encoder-configured target at launch, not a measured rate (NEEDS CORE #3).
    ReceivedBitrateKbps,
    /// One frame left the decoder (value 1): a delta counter, one sample per decoded frame,
    /// whatever decoder produced it. Its rate over the newest second is the stream's own frame
    /// rate (`StreamHealth::decoded_fps`, the web client's `framesPerSecond`).
    FramesDecoded,
    /// One frame reached presentation (value 1): a delta counter, one sample per presented frame
    /// (rVFC / canvas draw on web, scanout on native when emitted directly). Paired with
    /// [`MetricName::FramesDecoded`] to compute `StreamHealth::presented_decoded_ratio`.
    FramesPresented,
    /// Client wall clock minus the host's, from the input channel's ping/pong (min-RTT estimate;
    /// see [`crate::clock_offset`]). A gauge: the newest value is the current estimate. Posted to
    /// `POST /v1/sessions/{id}/trace/clock`, never as a stats key.
    ClockOffsetMs,
    /// Half the round trip behind [`MetricName::ClockOffsetMs`]: how far the estimate can be off.
    /// Emitted with it, as a pair.
    ClockOffsetUncertaintyMs,
    /// The video peer was heard (value 1): the engine's own count of what that peer connection
    /// receives moved since its last reading. The count is the one the engine's stall watch
    /// already uses, the contract's "media" (`signaling.md`, amendment 110): RTP on the video
    /// peer or a reply on its input channel, and in a browser the host's RTCP sender reports
    /// too. A delta: one sample per reading that moved, none while nothing arrives.
    ///
    /// An engine reports it only once its count is one that keeps moving on a static screen:
    /// the GStreamer engine, whose count is RTP and pongs, not before the input channel has
    /// answered a ping. To policy the first sample means that silence from then on says
    /// something.
    ///
    /// It exists because a decoded frame cannot be the liveness signal: a static screen sends
    /// no RTP, so a healthy session can go minutes without one. Policy's `Playing` stall
    /// watchdog times this (`player::stall_watch`); nothing renders it.
    VideoPeerHeard,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MeasurementSource {
    CandidateInternal,
    PresentationAdapter,
    AudioAdapter,
    HostTelemetry,
    ExternalInstrument,
    SyntheticProbe,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MetricSample {
    pub name: MetricName,
    pub source: MeasurementSource,
    pub observed_at_ns: u64,
    pub value: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum CandidateEvent {
    /// The signaling WebSocket finished its upgrade handshake and is open.
    ///
    /// Emitted once, before anything else on the wire: `signaling.md` requires the client send
    /// nothing until the host's offer arrives, so this is purely an observation that the
    /// transport exists, not a cue to act. Exists for CONNECT-SPEC Step 0's tracer, whose
    /// transition log needs a "WS open" line distinct from "first offer received" — a gap
    /// between the two that stays silent is exactly the case the tracer exists to surface.
    SignalingOpened,
    SdpObserved {
        peer: PeerConnection,
        role: SdpRole,
        signature: SdpSignature,
    },
    TrickleIce {
        peer: PeerConnection,
    },
    PeerConnected {
        peer: PeerConnection,
    },
    TrackReady {
        track: TrackKind,
    },
    InputChannelReady {
        ordered: bool,
        reliable: bool,
    },
    FirstFrame,
    /// A buffer actually left the decoder for this negotiated RTP codec.
    DecodedCodec {
        mime_type: String,
        h264_profile: Option<String>,
    },
    MicrophoneChanged {
        enabled: bool,
        /// Why the request could not be honoured, when it could not. A microphone that will not
        /// open must never cost the user the session, so a failure is reported as
        /// `{ enabled: false, error: Some(..) }` rather than as a command error.
        #[serde(skip_serializing_if = "Option::is_none", default)]
        error: Option<String>,
    },
    /// The previously-selected microphone device disappeared from the system (unplugged, or the
    /// OS otherwise revoked it) while a session held it open. Unprompted -- the shell did not ask
    /// for this. The candidate stops driving that device's audio branch cleanly; policy forces
    /// the session's own `microphone` flag to `false` so nothing pretends it is still capturing.
    /// See [`crate::player::microphone_still_present`] for the pure removal/replug decision.
    MicrophoneDeviceRemoved,
    /// A microphone device is available again after `MicrophoneDeviceRemoved` -- replugging the
    /// same device, or any input device appearing where none was available. Re-arms the picker
    /// (a shell clears its "microphone unavailable" state); does not itself resume capture, which
    /// stays an explicit `SetMicrophone` like any other enable.
    MicrophoneDeviceAvailable,
    /// The audio output device changed, or failed to.
    ///
    /// Emitted for every accepted `SetAudioOutput`, and unprompted when a selected device is
    /// removed and the candidate falls back to the system default — the shell needs to learn
    /// about that without having asked.
    AudioOutputChanged {
        /// The device UID now rendering, or `None` for the system default.
        #[serde(skip_serializing_if = "Option::is_none", default)]
        device: Option<String>,
        /// Why the requested device could not be used. Like the microphone, an output device
        /// that will not open is a degraded session, never a dead one.
        #[serde(skip_serializing_if = "Option::is_none", default)]
        error: Option<String>,
    },
    /// One mechanical ICE-restart attempt was issued on `peer`. `attempt` is 1-based and
    /// bounded by [`CandidateConfig::ice_restart_attempts`].
    RecoveryAttempt {
        peer: PeerConnection,
        attempt: u32,
    },
    /// `peer` spent its whole restart budget without recovering. The candidate stops here; the
    /// policy layer decides whether to re-mint a token and `Reattach`, or to give up.
    RecoveryExhausted {
        peer: PeerConnection,
        attempts: u32,
    },
    Recovered {
        peer: PeerConnection,
    },
    /// A **transient** ICE drop with the PeerConnection still alive. Recoverable in place with
    /// [`CandidateCommand::RestartIce`] — no new signaling token, no new session (POL-25).
    Interrupted {
        peer: PeerConnection,
    },
    /// The transport is **gone**: both PeerConnections are down and the old signaling token is
    /// spent. Recovery needs a freshly minted token and a [`CandidateCommand::Reattach`].
    /// Distinguished from [`CandidateEvent::Interrupted`] because conflating them costs either a
    /// needless teardown or an unrecoverable hang.
    Disconnected,
    Reattached,
    /// The engine's answer to an `Attach` or a `Reattach`, before anything else it reports for
    /// it: whether it serves it on new peer connections.
    ///
    /// Policy cannot tell from the command it sent. A re-attach that asks for both offers
    /// keeps the peer connections in one engine and replaces them in another (the GStreamer
    /// engine builds a new run when the ICE server URLs changed, when its own engine has ended,
    /// and when it leaves WebTransport). On new peer connections, what the replaced ones still
    /// report (frames decoding during teardown, a peer heard) says nothing about the new ones:
    /// policy takes none of it as evidence until their `FirstFrame`. On kept ones it stays
    /// evidence. Until an attach has been answered, policy treats a re-attach that asked for
    /// both offers as the new-peer-connections case.
    AttachServed {
        new_peer_connections: bool,
    },
    /// The signaling socket closed. `code` is the raw WebSocket close code so policy - not each
    /// engine - owns the 4410/4409/4500/1006 semantics (POL-26).
    CloseObserved {
        code: u16,
    },
    /// The host sent a signaling `error` frame (`{"type":"error",…}`).
    ///
    /// Carried to policy with its `code` and `pc` (amendments 42 and 54) so policy, not each
    /// engine, decides what a takeover outcome means for the session, as it does for close codes
    /// (POL-26). The engine's own handling of the socket is the signaling driver's: it closes
    /// for no code, an unknown code and `taken_over`, and leaves the socket open for
    /// `takeover_abandoned` and `takeover_rate_limited`.
    SignalingError {
        /// The PeerConnection the error is about; `pc` absent on the wire means video.
        peer: PeerConnection,
        /// The frame's `code`, when it had one.
        #[serde(default)]
        code: Option<crate::wire::SignalingErrorCode>,
        /// The host's message. For a person, not part of any rule.
        message: String,
    },
    /// The candidate hit an error it cannot recover from on its own.
    Failed {
        message: String,
        /// What kind of failure, so policy can classify it without reading the prose.
        ///
        /// `#[serde(default)]` because this field arrived after the variant did: a recorded
        /// event from before it exists deserialises as [`FailureKind::Pipeline`], which is what
        /// every such event was.
        #[serde(default)]
        kind: FailureKind,
    },
    SwapContinuous,
    /// The session's WebTransport connection ended with a reason to fall back, and the engine is
    /// attaching its WebRTC signaling instead (`control-api.md` §Transport fallback, OF2-P).
    /// Policy reports it as the `transport.fallback` trace event.
    TransportFallback {
        /// The contract's vocabulary: `connect_timeout`, `connect_failed`, `auth_failed`,
        /// `unsupported_version`, `takeover_rate_limited`, `decoder_unsupported`,
        /// `decode_error`, `stream_lost`, `internal`.
        reason: String,
        /// What happened, for a person and the log.
        cause: String,
        /// The launch's signaling token is past its TTL (`control-api.md` §Transport fallback:
        /// mint one with `POST /v1/sessions/{id}/signaling-token`), so the engine has not
        /// attached WebRTC. Policy mints and sends `Reattach`; the engine keeps the session for it.
        #[serde(default)]
        needs_signaling: bool,
    },
    /// The relays this session's peer connections were given, and whether any were left out.
    RelaysConfigured {
        relays: crate::relay::RelaySummary,
    },
    /// The kind of path `peer`'s media takes, when it is first known and when it changes.
    IcePathObserved {
        peer: PeerConnection,
        path: crate::relay::IcePath,
    },
    DecoderObserved {
        factory: String,
        hardware: bool,
    },
    Stopped,
    Diagnostic {
        message: String,
    },
    /// One line from the engine's own bounded log ring (NCR-15).
    ///
    /// Distinct from [`CandidateEvent::Diagnostic`], which is a *policy-relevant* observation the
    /// engine wants the player to reason about. A `Log` is the engine's running commentary —
    /// pipeline warnings, element errors, state changes — carried across the seam so it can reach
    /// the diagnostic bundle as well as stderr. The line has the engine's kinds and codes; a
    /// library's own sentence stays on stderr ([`crate::log_text::LogText`]).
    ///
    /// The engine bounds its own ring, so a session that logs for an hour hands over the last
    /// [`crate::diagnostics::LOG_RING_CAPACITY`] lines rather than an hour of them.
    Log {
        level: crate::diagnostics::LogLevel,
        line: crate::log_text::LogText,
    },
}

/// Why a candidate failed, in the terms policy needs to answer "what do we tell the user, and is
/// trying again worth their time".
///
/// The distinction that motivated this: a stream whose codec this machine cannot decode is not a
/// transient pipeline error. It will fail identically on every retry, and the honest thing to say
/// is "this codec is unplayable here", not "media failed, try again". Prose in a `String` could
/// not carry that, so the kind is carried beside it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum FailureKind {
    /// Something in the media pipeline gave up. Retrying may well work.
    #[default]
    Pipeline,
    /// The transport failed — signaling, ICE, the socket.
    Transport,
    /// The negotiated codec cannot be decoded on this machine, in this build.
    ///
    /// Terminal for this stream by construction: the host chose the codec, and nothing the client
    /// can do about it changes between attempts.
    DecodeUnsupported {
        /// The codec as negotiated, e.g. `av1` — named so a shell can say which one.
        codec: String,
    },
    /// The video decoder this device has for the stream failed, as the engine saw for itself: it did
    /// not start, or gave an error; on Android also that none passed the test before the session, that
    /// it got no surface, or that the pictures are too large for it. Not the connection's doing. Trying
    /// again may work, since another program may have had the decoder. One that takes the video and
    /// says nothing is not found by every engine; the launch then ends at its decode stage's deadline,
    /// with no kind.
    DecoderFailed,
    /// The host's offer named no codec this client offered to decode, or could not be read back
    /// as written, so it was not answered.
    OfferRefused,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct CandidateOutput {
    pub events: Vec<CandidateEvent>,
    pub metrics: Vec<MetricSample>,
}

#[derive(Debug, thiserror::Error, Clone, PartialEq, Eq)]
pub enum CandidateFailure {
    #[error("candidate contract error: {0}")]
    Contract(String),
    #[error("candidate media error: {0}")]
    Media(String),
    /// This build cannot play media at all - there is no engine compiled in for this platform.
    ///
    /// Kept distinct from [`CandidateFailure::Media`] because the two want opposite responses. A
    /// `Media` failure is a bad night on the network, and recovery is the right answer; this one
    /// is a property of the binary, so every retry produces the identical failure. Policy ends the
    /// stream on it rather than spending the reattach budget discovering that five times over.
    #[error("this build has no media engine: {0}")]
    Unavailable(String),
}

impl CandidateFailure {
    /// Whether retrying this failure could ever produce a different result.
    pub fn is_recoverable(&self) -> bool {
        !matches!(self, CandidateFailure::Unavailable(_))
    }
}

pub trait MediaCandidate: Send {
    fn identity(&self) -> CandidateIdentity;
    fn configure(&mut self, runtime: CandidateRuntime) -> Result<(), CandidateFailure>;
    fn execute(&mut self, command: CandidateCommand) -> Result<(), CandidateFailure>;
    fn drain(&mut self) -> CandidateOutput;

    /// How far before a per-frame video sample's `observed_at_ns` the frames it describes may
    /// have been observed. Zero for an engine that stamps each frame's sample as the frame is
    /// decoded or presented (the default). An engine that reports frames in batches says how
    /// long a batch spans: the browser reads `getStats` about twice a second, so a decode time
    /// or a present interval stamped at the report can describe a frame half a second older.
    /// Policy takes a sample as a frame since video stopped only if it is this much newer than
    /// the stop.
    fn frame_sample_span_ns(&self) -> u64 {
        0
    }
}

/// The candidate a build with no media engine compiled in gets.
///
/// It exists so that such a build reports the truth immediately instead of looking like a stream
/// that never starts. Everything that is not an attach succeeds, because a shell legitimately
/// sends input, present ticks and teardown at any time and failing those would raise noise about
/// the wrong thing. The attach - the one command only a real engine can answer - fails with
/// [`CandidateFailure::Unavailable`], which policy treats as terminal.
///
/// It is behind no feature flag: every platform without an engine yet links it, and so does a
/// Rust consumer that builds the core with default features.
#[derive(Debug, Default)]
pub struct NoMediaEngine;

impl NoMediaEngine {
    /// The message that reaches the player. A constant so a test can assert on it without
    /// copying the prose.
    pub const REASON: &'static str =
        "this build of Photon has no media engine for this platform, so it cannot play a stream";
}

impl MediaCandidate for NoMediaEngine {
    fn identity(&self) -> CandidateIdentity {
        CandidateIdentity::Synthetic {
            simulated_kind: CandidateKind::Gstreamer,
            dependency_revision: "absent".into(),
            presentation_path: "none".into(),
        }
    }

    fn configure(&mut self, _runtime: CandidateRuntime) -> Result<(), CandidateFailure> {
        Ok(())
    }

    fn execute(&mut self, command: CandidateCommand) -> Result<(), CandidateFailure> {
        match command {
            CandidateCommand::Attach(_) | CandidateCommand::Reattach { .. } => {
                Err(CandidateFailure::Unavailable(NoMediaEngine::REASON.into()))
            }
            _ => Ok(()),
        }
    }

    fn drain(&mut self) -> CandidateOutput {
        CandidateOutput::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What the Apple shells hand the engine: the layer's address as a current-ABI `MetalLayer`
    /// surface, which validates (the engine refuses a surface that does not).
    #[test]
    fn a_metal_layer_surface_is_a_valid_current_abi_metal_layer() {
        let surface = NativeSurface::metal_layer(0x1000, 1600, 900);
        assert_eq!(surface.abi_version, NATIVE_SURFACE_ABI_VERSION);
        assert_eq!(surface.kind, NativeSurfaceKind::MetalLayer);
        assert_eq!(surface.handle, 0x1000);
        assert_eq!((surface.width_px, surface.height_px), (1600, 900));
        assert_eq!(surface.generation, 0);
        assert!(surface.validate().is_ok());
    }

    /// CONNECT-SPEC step 8's recovery ladder is explicit about the delays: "restart_ice ≤3
    /// attempts, delays 0/5/10 s". The default used to back off 750 ms per attempt (0/0.75/1.5 s)
    /// — far faster than the contract, and fast enough to hammer a host that is itself mid
    /// ICE-restart. `attempt * backoff` with `backoff = 5 s` is what reproduces 0/5/10.
    #[test]
    fn default_ice_restart_ladder_matches_connect_spec_step_8() {
        let config = CandidateConfig::default();
        assert_eq!(config.ice_restart_attempts, 3);
        let delays: Vec<Duration> = (0..config.ice_restart_attempts)
            .map(|attempt| config.ice_restart_backoff * attempt)
            .collect();
        assert_eq!(
            delays,
            vec![
                Duration::from_secs(0),
                Duration::from_secs(5),
                Duration::from_secs(10),
            ]
        );
    }

    #[test]
    fn native_surface_contract_rejects_stale_abi_and_null_native_handle() {
        let mut surface = NativeSurface::headless(1920, 1080);
        surface.abi_version += 1;
        assert!(surface.validate().is_err());

        surface = NativeSurface {
            abi_version: NATIVE_SURFACE_ABI_VERSION,
            kind: NativeSurfaceKind::MetalLayer,
            handle: 0,
            generation: 1,
            width_px: 1920,
            height_px: 1080,
        };
        assert!(surface.validate().is_err());
    }

    #[test]
    fn the_absent_engine_refuses_to_attach_and_says_retrying_cannot_help() {
        let mut engine = NoMediaEngine;
        assert!(engine
            .configure(CandidateRuntime {
                surface: NativeSurface::headless(1, 1),
                clock: Arc::new(SystemMeasurementClock::new()),
                config: CandidateConfig::default(),
            })
            .is_ok());

        let failure = engine
            .execute(CandidateCommand::Attach(MediaSession {
                session_id: Uuid::from_u128(1),
                signaling: SignalingCoordinates {
                    url: "wss://example.invalid/v1/signal".into(),
                    token: "one-shot".into(),
                    ice_servers: Vec::new(),
                },
                stream: StreamDescription {
                    width: 1920,
                    height: 1080,
                    fps: 60,
                    bitrate_kbps: 20_000,
                    codec: None,
                    microphone_granted: false,
                    rungs: Vec::new(),
                    external_resize_supported: None,
                    external_width: None,
                    external_height: None,
                    external_owner: None,
                    render_width: None,
                    render_height: None,
                    ui_scale: None,
                    playout0_ms: None,
                },
                reattach: false,
                webtransport: None,
                advertised_codecs: Default::default(),
                udp_relays_only: false,
            }))
            .expect_err("an absent engine must refuse to attach");
        assert!(matches!(failure, CandidateFailure::Unavailable(_)));
        assert!(!failure.is_recoverable());

        // Teardown and the hot paths still succeed: a shell sends those whether or not anything
        // ever attached, and failing them would report the wrong problem.
        assert!(engine.execute(CandidateCommand::Stop).is_ok());
        assert!(engine.drain().events.is_empty());
    }
}
