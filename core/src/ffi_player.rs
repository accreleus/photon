//! The UniFFI boundary for the shared player policy (NCR-19, #77).
//!
//! This is the surface new shells drive. It is deliberately three calls wide — [`FfiPlayer::state`],
//! [`FfiPlayer::dispatch`], [`FfiPlayer::send_input`] — because the whole point of the policy is
//! that a shell renders state and names intents; it does not order protocol steps. Everything a
//! shell used to do by hand (an HTTP client, a launch/poll/reconnect orchestrator, close-code
//! rules) lives behind [`crate::player::Player`].
//!
//! Two things cross this boundary and nothing else: an immutable [`FfiPlayerState`] snapshot, and
//! a semantic [`FfiPlayerAction`]. Frames, PCM, native surfaces and OS event objects do not — the
//! surface is passed as an opaque handle in [`FfiPlayer::attach_metal_layer`] and never read here.
//!
//! Input is a separate method, not an action, for two reasons the policy separates them: it runs
//! at device rate, so a 1000 Hz mouse must not publish 1000 state snapshots a second; and it must
//! not queue behind control-plane I/O. `dispatch` holds the policy lock across blocking HTTP, so
//! [`FfiPlayer::send_input`] goes through an [`InputSink`] that shares the engine handle with the
//! `Player` but not its lock (P92-1).
//!
//! This is the only lifecycle surface. The legacy FSM and session-recovery objects [`crate::ffi`]
//! used to export — a second copy of what this policy decides — are deleted (#77).

use crate::capability::Capabilities;
use crate::control::{ApiError, CredentialTransport};
use crate::control::{HttpRequest, HttpResponse, HttpTransport};
use crate::input::InputEvent;
use crate::input_capture::{CaptureEvent, CaptureOutcome, CaptureState};
use crate::launch_outcome::LaunchOutcomeKind;
use crate::media_candidate::{
    FailureKind, NativeSurface, NativeSurfaceKind, ServerPin, TrustPolicy,
    NATIVE_SURFACE_ABI_VERSION,
};
use crate::player::{
    AccountAction, AuthenticationState, CaptureSink, HighlightsState, InputSink, LaunchStage,
    LibraryState, PasswordChange, PlaybackPhase, Player, PlayerAction, PlayerCodec, PresentSink,
    ProblemKind, ProfilesState, ServerSessionState, SessionEndReason, StreamTelemetry, TokenExpiry,
};
use crate::server_player::{build_player, platform_candidate, PlayerSetup};
use crate::tls_pin as quasar_tls_pin;
use std::sync::{Arc, Mutex, RwLock};
use uuid::Uuid;

// --- transport ---------------------------------------------------------------------------

/// One HTTP header, as a pair the bindings can carry.
#[derive(Debug, Clone, uniffi::Record)]
pub struct FfiHeader {
    pub name: String,
    pub value: String,
}

/// A fully-formed request the shell's HTTP client executes. The core builds every path, header and
/// body; the shell resolves the base URL and performs the I/O.
#[derive(Debug, Clone, uniffi::Record)]
pub struct FfiHttpRequest {
    /// `"GET"` / `"POST"` / `"PUT"` / `"DELETE"` / `"PATCH"`. Pass it through verbatim.
    pub method: String,
    /// A path beginning with `/v1/…`, relative to the server base URL the shell owns.
    pub path: String,
    pub headers: Vec<FfiHeader>,
    /// The request body as a JSON string, or `nil` for a bodyless request.
    pub body_json: Option<String>,
}

/// The response, verbatim. `headers` matters: `Retry-After` is the server's own backoff hint, and
/// a transport that drops it leaves the client with no server-directed backoff at all.
#[derive(Debug, Clone, uniffi::Record)]
pub struct FfiHttpResponse {
    pub status: u16,
    pub headers: Vec<FfiHeader>,
    pub body: Vec<u8>,
}

/// A transport-level failure — DNS, connect, TLS, timeout. An HTTP error *status* is a normal
/// response, not an error: the core maps statuses to typed failures itself.
#[derive(Debug, thiserror::Error, uniffi::Error)]
pub enum FfiTransportError {
    #[error("{message}")]
    Transport { message: String },
}

/// The shell's HTTP client, implemented on the foreign side.
///
/// Deliberately dumb: it performs one request and returns one response. No URL building, no header
/// policy, no retry, no JSON handling — those are all policy, and a shell that owns them is a
/// second implementation of the client.
#[uniffi::export(with_foreign)]
pub trait FfiHttpTransport: Send + Sync {
    fn execute(&self, request: FfiHttpRequest) -> Result<FfiHttpResponse, FfiTransportError>;

    /// The base URL this transport resolves every request path against, exactly as it holds it
    /// (ACC-131).
    ///
    /// The core compares it with [`FfiTrustPolicy::server_url`] and permits credentials only when
    /// both name the same `https://` origin, so a shell cannot declare `https://` while its
    /// transport talks plain HTTP. It must not change for the life of the transport: a shell
    /// that points at a different server builds a new transport and a new player.
    ///
    /// Appended after `execute` so the existing callback slot keeps its place.
    fn base_url(&self) -> String;
}

/// Adapts the foreign transport onto the core's [`HttpTransport`] seam.
struct ForeignTransport(Arc<dyn FfiHttpTransport>);

/// The foreign transport's own [`FfiHttpTransport::base_url`], read by `build_player` for the
/// credential decision.
impl crate::control::TransportBaseUrl for ForeignTransport {
    fn transport_base_url(&self) -> String {
        self.0.base_url()
    }
}

impl HttpTransport for ForeignTransport {
    fn execute(&self, request: HttpRequest) -> Result<HttpResponse, ApiError> {
        let ffi = FfiHttpRequest {
            method: request.method.as_str().to_string(),
            path: request.path,
            headers: request
                .headers
                .into_iter()
                .map(|(name, value)| FfiHeader { name, value })
                .collect(),
            body_json: request.body.map(|body| body.to_string()),
        };
        let response = self
            .0
            .execute(ffi)
            .map_err(|error| ApiError::Transport(error.to_string()))?;
        Ok(HttpResponse {
            status: response.status,
            headers: response
                .headers
                .into_iter()
                .map(|header| (header.name, header.value))
                .collect(),
            body: response.body,
        })
    }
}

// --- certificate offer -------------------------------------------------------------------

/// The control plane's leaf certificate, offered for the person to review and, if it matches what
/// the operator sees, pin (`GET /v1/tls/certificate.pem`, amendment 50).
///
/// An offer, never a pin: nothing here stores anything. The shell **must** show
/// [`Self::sha256_display`] and tell the person to compare it with the fingerprint the control
/// plane logged at startup (or a browser shows). Fetched over a connection that did not verify
/// the server, the offer proves nothing by itself; that comparison is the whole security of the
/// step (`control-api.md`, "The honest caveat").
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct FfiCertificateOffer {
    /// SHA-256 of the DER as upper-case, colon-separated hex (`AB:CD:…`): the form the server
    /// logs and `X-Quasar-Certificate-Fingerprint` carries, so the comparison is literal. Show
    /// this one.
    pub sha256_display: String,
    /// The same digest as lower-case hex with no separators: what `FfiServerPin::Leaf` stores.
    pub sha256_hex: String,
    /// The certificate's DER.
    pub der: Vec<u8>,
    /// The certificate's subject, rendered as text.
    pub subject: String,
    /// DNS names and IP addresses in the subject alternative names.
    pub subject_alt_names: Vec<String>,
    /// `notAfter`, seconds since the Unix epoch.
    pub not_after_unix_s: i64,
}

/// Why no certificate could be offered.
#[derive(Debug, thiserror::Error, uniffi::Error)]
pub enum FfiCertificateError {
    /// The server could not be reached at all: DNS, connect, timeout, or a TLS failure the
    /// throwaway transport did not tolerate.
    #[error("{message}")]
    Unreachable { message: String },
    /// The server answered with something that is not a leaf certificate this client will offer:
    /// an error status, a body that is not X.509, a fingerprint header that does not match the
    /// body, or a CA certificate (`basicConstraints CA=true`).
    #[error("{message}")]
    Rejected { message: String },
}

/// Fetch the control plane's certificate for the person to review (`GET
/// /v1/tls/certificate.pem`, public).
///
/// `transport` must be a **throwaway** transport built for this one request against the
/// server's `https://` address (its [`FfiHttpTransport::base_url`] must be `https://`, or the offer
/// is refused before any request: a plain-HTTP connection has no certificate to offer) — typically one that accepts whatever certificate the server
/// presents, since that certificate is exactly what is not trusted yet — and discarded
/// afterwards. Never pass the transport of an `FfiPlayer`: the request carries no token and no
/// version header, and a token-bearing transport must not be pointed at an unverified channel.
///
/// When the server sends `X-Quasar-Certificate-Fingerprint`, it must match the body. A CA
/// certificate is refused. Never pin the result automatically.
#[uniffi::export]
pub fn fetch_certificate_offer(
    transport: Arc<dyn FfiHttpTransport>,
) -> Result<FfiCertificateOffer, FfiCertificateError> {
    if !CredentialTransport::from_base_url(&transport.base_url()).permits_credentials() {
        return Err(FfiCertificateError::Rejected {
            message: "a certificate offer is fetched only from an https:// server address".into(),
        });
    }
    match crate::control::fetch_tls_certificate(&ForeignTransport(transport)) {
        Ok(offer) => Ok(FfiCertificateOffer {
            sha256_display: offer.sha256_display,
            sha256_hex: offer.sha256_hex,
            der: offer.der,
            subject: offer.subject,
            subject_alt_names: offer.subject_alt_names,
            not_after_unix_s: offer.not_after_unix,
        }),
        Err(ApiError::Transport(message)) => Err(FfiCertificateError::Unreachable { message }),
        Err(other) => Err(FfiCertificateError::Rejected {
            message: other.to_string(),
        }),
    }
}

// --- state mirrors ------------------------------------------------------------------------

/// How close the bearer token is to expiring. There is no refresh endpoint server-side, so a shell
/// that ignores `Expiring` gets a hard failure mid-stream.
#[derive(Debug, Clone, uniffi::Enum)]
pub enum FfiTokenExpiry {
    Fresh,
    Expiring,
    Expired,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct FfiAccount {
    pub id: String,
    pub email: String,
    pub username: String,
}

#[derive(Debug, Clone, uniffi::Enum)]
pub enum FfiAuthenticationState {
    SignedOut,
    SigningIn,
    SignedIn {
        account: FfiAccount,
        expiry: FfiTokenExpiry,
    },
    Failed,
}

/// Presentation-only library classification (UI-P1's `AppKind`). Nothing in scheduling,
/// admission, or profile/codec resolution reads it.
#[derive(Debug, Clone, uniffi::Enum)]
pub enum FfiAppKind {
    Game,
    Desktop,
    Launcher,
    /// A `kind` this build does not recognize (POL-07), carried verbatim so a shell can still
    /// show the app rather than drop it.
    Unknown {
        value: String,
    },
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct FfiLibraryItem {
    pub id: String,
    pub name: String,
    pub description: String,
    pub cover_url: Option<String>,
    pub hero_url: Option<String>,
    /// The stream the library advertises for this app, for a tile that wants to say `1440p60`.
    /// Advertised, not resolved — the session's own stream is the truth.
    pub advertised_stream: Option<FfiStreamDescription>,
    /// Whether the caller has favourited this app. Toggle with [`FfiPlayer::dispatch`]'s
    /// `SetFavourite` action.
    pub favourite: bool,
    pub kind: FfiAppKind,
}

#[derive(Debug, Clone, uniffi::Enum)]
pub enum FfiLibraryState {
    Unloaded,
    Loading,
    Ready {
        items: Vec<FfiLibraryItem>,
        /// Wall-clock time (UNIX ms) the library finished loading — the caller-supplied clock
        /// from the `LoadLibrary { now_unix_ms }` action, carried through so a shell can render a
        /// "last refreshed" staleness badge.
        loaded_at_unix_ms: i64,
    },
    Failed,
}

/// WHY an app is on the server-ranked featured rail (`GET /v1/me/highlights`). A shell renders the
/// kicker this implies and never re-derives the reason.
#[derive(Debug, Clone, uniffi::Enum)]
pub enum FfiHighlightReason {
    Live,
    MostPlayed,
    Resume,
    RecentlyAdded,
    /// A reason this build does not recognize (POL-07); fall through to a neutral kicker.
    Unknown {
        value: String,
    },
}

/// One entry on the featured rail. `app_id` joins against `FfiLibraryState::Ready`'s items —
/// name, art and `kind` are deliberately not duplicated here.
#[derive(Debug, Clone, uniffi::Record)]
pub struct FfiHighlight {
    pub app_id: String,
    pub reason: FfiHighlightReason,
    /// The live session, when `reason` is `Live`; `None` otherwise.
    pub session_id: Option<String>,
    /// When the live session started, UNIX ms. `None` unless `reason` is `Live`.
    pub session_started_at_unix_ms: Option<i64>,
    /// Total play time in the server's requested window, seconds.
    pub play_seconds: i64,
    /// UNIX ms of the most recent completed session, or `None`.
    pub last_played_at_unix_ms: Option<i64>,
}

#[derive(Debug, Clone, uniffi::Enum)]
pub enum FfiHighlightsState {
    Unloaded,
    Loading,
    Ready {
        items: Vec<FfiHighlight>,
        loaded_at_unix_ms: i64,
    },
    Failed,
}

/// One rung of a launch profile's ordered chain — a single (codec, resolution, fps) combination
/// with its own eligibility verdict. Build a 3-axis (codec / frame rate / resolution) picker by
/// walking every profile's rungs, the way the web client's `launchOptionRules.ts` does; the
/// server groups rungs by profile, it does not pre-compute the three axes.
#[derive(Debug, Clone, uniffi::Record)]
pub struct FfiProfileRung {
    /// Preference order within the profile, 1 = tried first.
    pub position: u64,
    /// `None` for a codec this build does not recognize (POL-07).
    pub codec: Option<FfiCodec>,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub bitrate_kbps: u32,
    pub eligible: bool,
    /// `true` when the server flags this specific rung as risky rather than cleanly eligible.
    pub risky: bool,
    pub reasons: Vec<String>,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct FfiProfileOption {
    pub id: String,
    pub name: String,
    /// `false` when the server says this device cannot sustain the profile. Show it disabled with
    /// `reasons` rather than hiding it, so the user learns why.
    pub eligible: bool,
    pub reasons: Vec<String>,
    pub recommended: bool,
    /// This profile's ordered rung chain, each with its own per-combination eligibility.
    pub rungs: Vec<FfiProfileRung>,
}

#[derive(Debug, Clone, uniffi::Enum)]
pub enum FfiProfilesState {
    Unloaded,
    Loading,
    Ready { profiles: Vec<FfiProfileOption> },
    Failed,
}

/// The user-visible stream lifecycle.
#[derive(Debug, Clone, uniffi::Enum)]
pub enum FfiPlaybackPhase {
    Launching,
    Queued,
    Assigned,
    Starting,
    /// The engine is attached and bringing the signaling transport up.
    Connecting,
    /// Offer/answer is in flight.
    Signaling,
    /// Both peer connections are up; only a frame is missing.
    WaitingForFirstFrame,
    /// Media is flowing — the "running" state of the launch ladder.
    Playing,
    /// A transient ICE drop, recovering over the existing PeerConnection.
    Reconnecting,
    /// A full transport drop: a fresh signaling token is being minted.
    Reattaching,
    HostLost,
    Failover,
    Swapping,
    Stopping,
    Stopped,
    Failed,
    /// The server refused the launch. Terminal, and distinct from `Failed`: nothing broke.
    Rejected,
    TakenOver,
}

/// Which rung of the launch ladder stalled (NCR-11).
#[derive(Debug, Clone, Copy, uniffi::Enum)]
pub enum FfiLaunchStage {
    Admission,
    Signaling,
    Decode,
    Presentation,
    /// No usable media engine on this build or device.
    Engine,
}

/// A launch that did not complete, attributed to the stage that stalled — so a shell can name the
/// fault instead of rendering "it timed out".
#[derive(Debug, Clone, uniffi::Record)]
pub struct FfiLaunchFailure {
    pub stage: FfiLaunchStage,
    pub detail: String,
    /// The engine's typed verdict, when the failure came from one (#119).
    ///
    /// `stage` says which rung stalled; this says what went wrong there. A decode-stage failure
    /// is a stalled decoder on one build and an unplayable codec on another, and only the second
    /// names the codec and means "retrying cannot help" — a shell should not have to read that
    /// out of `detail`. `None` for the failures policy declares itself: a watchdog expiry, a
    /// missing engine.
    pub failure_kind: Option<FfiFailureKind>,
}

/// Why the engine failed, in the terms a shell renders.
#[derive(Debug, Clone, uniffi::Enum)]
pub enum FfiFailureKind {
    /// Something in the media pipeline gave up. Another attempt may well work.
    Pipeline,
    /// The transport failed — signaling, ICE, the socket.
    Transport,
    /// The negotiated codec cannot be decoded here. Terminal for this stream: the host chose the
    /// codec, and nothing the client does between attempts changes that.
    DecodeUnsupported { codec: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum FfiCodec {
    H264,
    H265,
    Av1,
}

/// One entry on the fixed rung table a running session's `stream_width`/`stream_height` may be
/// set to via the display PATCH (session-display-stream amendment). Empty on an app's advertised
/// (pre-launch) stream, which carries no rung table — only a running session's own stream does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct FfiStreamRung {
    pub width: u32,
    pub height: u32,
}

/// Who currently owns the live external (encoded) size, present only while it differs from the
/// launch size.
#[derive(Debug, Clone, uniffi::Enum)]
pub enum FfiExternalOwner {
    /// The host's ABR resolution ladder.
    Auto,
    /// A display PATCH pinned the size, suspending the ladder.
    Pinned,
    /// A value this build does not know (POL-07).
    Unknown { value: String },
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct FfiStreamDescription {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub bitrate_kbps: u32,
    pub codec: Option<FfiCodec>,
    pub microphone_granted: bool,
    /// The 3-axis launch-options / in-session resize picker's resolution universe. Empty on an
    /// advertised (pre-launch) stream.
    pub rungs: Vec<FfiStreamRung>,
    /// `false` when the assigned host's encoder cannot live-resize the stream at all. `None`
    /// means unknown — never assume `true`.
    pub external_resize_supported: Option<bool>,
    /// Current external (encoded) width, when known — present even when it equals the launch
    /// width. `None` means unknown, not "at launch size".
    pub external_width: Option<u32>,
    /// Pairs with `external_width`.
    pub external_height: Option<u32>,
    /// Who owns the live external size, present only while it differs from the launch size.
    pub external_owner: Option<FfiExternalOwner>,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct FfiSessionRecord {
    pub id: String,
    pub app_id: String,
    /// The server's own `state` string, carried verbatim so an additive server release renders as
    /// itself rather than as a decode failure.
    pub server_state: String,
    pub state_detail: Option<String>,
    pub stream: FfiStreamDescription,
    /// When this session started running, in UNIX ms -- `None` if it never reached `Running`
    /// (NCR-12 "Continue playing" card: elapsed/started time).
    pub started_at_unix_ms: Option<i64>,
    /// The host serving this session, when the server named one. There is no display name in the
    /// API today, only the id.
    pub host_id: Option<String>,
}

/// How much of this server's transport the player has agreed to (#102).
///
/// Built by the shell from the `ServerEntry` it is about to connect to. `server_url` is required
/// (no default on either side of the boundary), so a shell cannot build a player without saying
/// which address its transport resolves against. The other fields default to the strict answer,
/// so a shell that forgets one gets public-roots-only and no plaintext — the mistake is a refused
/// connection, never a silent downgrade.
#[derive(Debug, Clone, uniffi::Record)]
pub struct FfiTrustPolicy {
    /// The server's base URL exactly as the player stored it — the same string the shell's
    /// transport resolves every request path against.
    ///
    /// Decides whether sign-in, registration and password change may be sent at all
    /// (amendment 50, ACC-128): only an `https://` address may carry them. Anything else,
    /// including an `http://` address the player acknowledged as LAN-only, is refused locally
    /// with `HttpsRequired` before a request exists. Required, with no default: there is no
    /// "unspecified" that enforces nothing. `update_trust` recomputes it.
    ///
    /// Bound to the transport (ACC-131): it must name the same origin as the transport's own
    /// [`FfiHttpTransport::base_url`]. When the two disagree (a shell declaring `https://` over
    /// a transport that talks `http://`, or a different host or port) credentials are refused,
    /// exactly as for a plain-HTTP address, and the mismatch is logged.
    pub server_url: String,
    /// Lowercase-hex SHA-256 of the DER of the certificate the player pinned for this server, or
    /// `None` when they have not pinned one.
    ///
    /// Hex rather than bytes because that is what the shell already stores and displays
    /// (`PinnedCertificate.sha256Fingerprint`), so no second encoding of the same fact crosses
    /// the boundary. An unparseable value is treated as no pin and logged: a malformed pin must
    /// not silently become a *different* pin.
    /// What the player pinned for this server, if anything.
    ///
    /// One tagged value rather than two optional fields. The shell's `PinnedCertificate` carries
    /// `derData` *and* a `sha256Fingerprint` recomputed from it, with no flag saying which kind of
    /// certificate it is — so a pair of optional fields invites a caller to fill in both, and a
    /// precedence rule between them would silently reinterpret every leaf pin as a CA. webpki then
    /// rejects that leaf for having no `basicConstraints`, and the failure surfaces as a handshake
    /// error nowhere near the mistake. Making the choice explicit removes the rule and the failure
    /// mode with it.
    #[uniffi(default = None)]
    pub pin: Option<FfiServerPin>,
    /// Whether this server carries the player's persisted "LAN only, unencrypted" acknowledgement
    /// (SH-01). Gates `ws://` signaling, and nothing else: it never lets a password go out over
    /// plain HTTP (ACC-128).
    #[uniffi(default = false)]
    pub allows_insecure_http: bool,
}

/// Which kind of certificate the player reviewed, and the material to check it with.
#[derive(Debug, Clone, uniffi::Enum)]
pub enum FfiServerPin {
    /// The exact certificate the player reviewed, as lowercase-hex SHA-256 of its DER.
    ///
    /// Hex rather than bytes because that is what the shell already stores and displays
    /// (`PinnedCertificate.sha256Fingerprint`), so no second encoding of the same fact crosses the
    /// boundary. An unparseable value is treated as no pin and logged: a malformed pin must not
    /// silently become a *different* pin.
    Leaf { sha256_hex: String },
    /// A private CA the player trusts to issue for this server, as that certificate's DER.
    ///
    /// Bytes rather than hex, unlike the leaf: a chain builder needs the certificate itself — its
    /// key, its name constraints — not a digest of it. The shell holds exactly this in
    /// `PinnedCertificate.derData`.
    Ca { der: Vec<u8> },
}

impl FfiTrustPolicy {
    /// Whether this server's stored address may carry a password, given the base URL the
    /// transport reports it actually talks to. See [`Self::server_url`] and
    /// [`CredentialTransport::bound`].
    fn credential_transport(&self, transport_base_url: &str) -> CredentialTransport {
        CredentialTransport::bound(&self.server_url, transport_base_url)
    }

    fn into_policy(self) -> TrustPolicy {
        let pin = match self.pin {
            Some(FfiServerPin::Leaf { sha256_hex }) => {
                match quasar_tls_pin::parse_pin(&sha256_hex) {
                    Ok(sha256) => ServerPin::Leaf { sha256 },
                    Err(error) => {
                        // Fail closed and say so. Silently dropping to "no pin" would turn a typo
                        // into an unpinned connection that still looks configured from outside.
                        crate::log_line!("ffi_player: ignoring unusable certificate pin: {error}");
                        ServerPin::None
                    }
                }
            }
            Some(FfiServerPin::Ca { der }) if der.is_empty() => {
                crate::log_line!("ffi_player: ignoring an empty pinned CA certificate");
                ServerPin::None
            }
            Some(FfiServerPin::Ca { der }) => ServerPin::Ca { der },
            None => ServerPin::None,
        };

        TrustPolicy {
            pin,
            allow_insecure_http: self.allows_insecure_http,
        }
    }
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct FfiActiveSession {
    pub id: Option<String>,
    pub app_id: String,
    pub phase: FfiPlaybackPhase,
    pub server_state: Option<String>,
    pub state_detail: Option<String>,
    pub stream: Option<FfiStreamDescription>,
    pub reconnect_attempt: u8,
    /// Monotonic-clock deadline for the next scheduled reattach, when recovery is backing off
    /// (NCR-12): compare against the shell's own current monotonic time (the same clock
    /// `synchronize`'s `now_monotonic_ms` reads) to render a "retrying in Ns" countdown.
    pub next_attempt_at_ms: Option<u64>,
    pub microphone: bool,
    /// How the stream is behaving right now (#101).
    pub stream_health: FfiStreamHealth,
    /// Fresh presentation during signaling-only recovery; phase still reports recovery.
    pub background_media_active: bool,
    /// UID of the audio output device the engine reports rendering to; `None` is the system
    /// default. Engine-reported, so an unplug that forces a fallback shows up here without the
    /// shell having asked — which is why the picker reads this rather than its own last choice.
    pub audio_output: Option<String>,
    /// Whether the currently-selected microphone device is present and usable (NCR-14 mic
    /// removal handling). `true` at session start; `false` once the engine reports the device
    /// gone (`microphone` itself is forced `false` in lockstep -- see
    /// `Player::microphone_available`'s doc comment). The shell uses this, not `microphone`
    /// alone, to tell "unavailable" (disable the toggle) apart from "muted" (toggle stays live).
    pub microphone_available: bool,
}

#[derive(Debug, Clone, uniffi::Enum)]
pub enum FfiProblemKind {
    InvalidAction,
    Authentication,
    Compatibility,
    NoHost,
    QuotaExceeded,
    SessionInUse,
    Control,
    Media,
    HostLost,
    /// The client's own state did not survive an internal fault and can no longer be trusted
    /// (P92-11). Nothing the server or the network did caused it; ending the session is the fix.
    ///
    /// **Appended, not inserted.** UniFFI numbers enum variants by position, so slotting a new one
    /// into the middle silently renumbers every variant after it — a shell built against the old
    /// bindings would read `Media` where the core sent `HostLost`. New kinds go on the end.
    Internal,
    /// The server refused a sign-in, registration or password change because it arrived over
    /// plain HTTP (amendment 50). Not bad credentials: the message is the server's own and the
    /// fix is to reach the server over HTTPS. Appended after `Internal` to keep variant numbering.
    HttpsRequired,
    /// The server chose a transport this client cannot play (ACC-41). Appended, not inserted.
    UnsupportedTransport,
    /// Another client took this session over (`4410`, or `taken_over`). Terminal; a shell offers
    /// no retry, because reconnecting would take the session back from the other device (ACC-40).
    /// Appended, not inserted.
    TakenOver,
    /// The host refused to hand a stream over again so soon (`takeover_rate_limited`). The core
    /// is already waiting and will retry; the session's `next_attempt_at_ms` says when (ACC-40).
    /// Appended, not inserted.
    TakeoverRateLimited,
    /// The host could not use this device's answer on a replacement transport
    /// (`takeover_abandoned`), most likely a codec this device cannot decode. Not retried (ACC-40).
    /// Appended, not inserted.
    TakeoverAbandoned,
    /// Not an error: the server ended the session for a reason the user must be told
    /// (`entitlement_revoked` today). A shell shows an informational notice, not an error card,
    /// and `FfiPlayerState::session_end_reason` names the reason (ACC-129). Appended, not
    /// inserted.
    SessionEnded,
}

/// Why the server ended the session (P06-016). Neither is a failure: the shell returns to the
/// library, silently for `GameExited`, with a `SessionEnded` notice for `EntitlementRevoked`.
///
/// New reasons are appended, never inserted: UniFFI numbers variants by position.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum FfiSessionEndReason {
    /// `app_launch_state: game_exited`: the game quit. A normal end.
    GameExited,
    /// `stop_reason: entitlement_revoked`: the user lost access to the app mid-session.
    EntitlementRevoked,
}

/// Which launch refusal a problem reports (P06-016), so a shell can say "Steam is restarting"
/// rather than parse the message. Mirrors `LaunchOutcomeKind`.
///
/// New kinds are appended, never inserted: UniFFI numbers variants by position.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum FfiLaunchRefusalKind {
    /// `409 session_quota_exceeded`.
    SessionQuotaExceeded,
    /// `503 no_host_available`, no recognised reason.
    NoHostAvailable,
    /// `503 capacity_exhausted`: a matching host is online but full.
    CapacityExhausted,
    /// `503 capacity_exhausted`, `reason: steam_restarting`: the previous session is still
    /// releasing the home.
    SteamRestarting,
    /// `503 host_not_ready`: the only host that qualifies is failing its readiness check.
    HostNotReady,
    /// `503 no_host_available`, `reason: compat_tool_missing`.
    CompatToolMissing,
    /// `503 no_host_available`, `reason: home_host_unavailable`. Only an admin clears it.
    HomeHostUnavailable,
    /// `409 home_in_use`: another live session holds the home.
    HomeInUse,
    /// `409 home_in_use` naming a session that is still stopping. The core waits this one out,
    /// so a problem does not carry it today; it is here so the mapping is total.
    PreviousSessionClosing,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct FfiPlayerProblem {
    pub kind: FfiProblemKind,
    pub message: String,
    pub retryable: bool,
    /// The conflicting session on a `SessionInUse`, when the server named it — the handle a "go to
    /// your running session" affordance needs.
    pub session_id: Option<String>,
    /// The server's requested backoff in whole seconds, when it sent a `Retry-After`.
    pub retry_after_secs: Option<u64>,
    /// On a `Compatibility` problem, the server's advisory minimum client version, so a shell can
    /// render both versions structurally instead of parsing them back out of `message` (NCR-09
    /// story 8).
    pub min_client_version: Option<String>,
    /// On a `Compatibility` problem, the server's advisory latest client version.
    pub latest_client_version: Option<String>,
    /// Set when a launch stalled at a nameable stage, so a shell can say *what* did not come up
    /// rather than "the session timed out" (NCR-11).
    pub launch_failure: Option<FfiLaunchFailure>,
    /// On a launch refusal (`NoHost`, `SessionInUse`, `QuotaExceeded`), which one it was
    /// (ACC-129). Last, with a default, so existing Swift initialisers keep compiling.
    #[uniffi(default = None)]
    pub launch_refusal: Option<FfiLaunchRefusalKind>,
}

/// Which cadence series a present figure was measured from, so a HUD never renders a submit
/// interval as if it were an on-screen one.
#[derive(Debug, Clone, Copy, uniffi::Enum)]
pub enum FfiPresentSeries {
    /// Measured at `CAMetalDrawable.presentedTime` — when the frame reached the panel.
    Scanout,
    /// Measured around the GPU submit, because nothing has been scanned out yet.
    SubmitFallback,
}

/// Who measured the input round trip. An engine figure is the transport's own; a shell figure
/// also contains the shell's dispatch latency.
#[derive(Debug, Clone, Copy, uniffi::Enum)]
pub enum FfiRttSource {
    Engine,
    Shell,
}

/// A distribution reduced to what a HUD shows.
#[derive(Debug, Clone, Copy, uniffi::Record)]
pub struct FfiPercentiles {
    pub p50: f64,
    pub p95: f64,
    /// How many samples produced these figures.
    pub samples: u32,
}

/// How the running stream is behaving over the policy's measurement window, grouped by the
/// contributor each figure indicts (story 40).
///
/// Every field is optional and absence is meaningful: a sender that never negotiated
/// `abs-capture-time` has no glass-to-glass at all, and a jitter buffer that has not emitted a
/// packet has no held depth. A shell renders "—" for those rather than a zero, which would read as
/// a measured value.
#[derive(Debug, Clone, uniffi::Record)]
pub struct FfiStreamHealth {
    // server
    pub glass_to_glass_ms: Option<FfiPercentiles>,
    // network
    pub jitter_target_ms: Option<f64>,
    pub jitter_held_ms: Option<f64>,
    pub packets_lost: Option<i64>,
    pub nack_count: Option<u64>,
    // decode
    pub decode_ms: Option<FfiPercentiles>,
    pub first_frame_ms: Option<f64>,
    pub first_frame_source: Option<FfiPresentSeries>,
    // presentation
    pub present_interval_ms: Option<FfiPercentiles>,
    pub present_sigma_ms: Option<f64>,
    pub present_source: Option<FfiPresentSeries>,
    pub frame_age_p95_ms: Option<f64>,
    /// Presentation cadence in frames per second, the median over the window
    /// (`1000 / present_interval_ms.p50`). `None` whenever `present_interval_ms` is `None`.
    pub present_fps: Option<f64>,
    /// Live receive bitrate over the window, derived from RTP `bytes-received` deltas — distinct
    /// from `FfiStreamDescription::bitrate_kbps`, the encoder-configured launch target.
    pub bitrate_kbps: Option<FfiPercentiles>,
    pub stale_drops: u64,
    pub freeze_count: Option<u32>,
    /// Mean full-frame CPU copies per presented frame; `0` is the native zero-copy path.
    pub cpu_copies_per_frame: Option<f64>,
    // audio
    pub audio_queue_depth_p50_ms: Option<f64>,
    /// Audio dropouts: times the sink's rendered position fell behind the pipeline clock, counted
    /// once per break.
    ///
    /// **This changed meaning in #168.** It used to carry the decoded audio queue's `underrun`
    /// signal count, which fires whenever that queue momentarily empties -- routine on a live
    /// stream feeding a clocked sink, and no evidence that audio was lost. A healthy 45 s session
    /// read ~34 before and reads 0 after. A shell that stored or charted this field has values
    /// either side of #168 that are not comparable.
    pub audio_underruns: Option<u64>,
    /// Total audio the sink failed to render, in milliseconds. The severity behind the count: one
    /// long stall and many brief glitches look identical in [`Self::audio_underruns`] alone.
    pub audio_stalled_ms: Option<f64>,
    // input
    pub input_rtt_p50_ms: Option<f64>,
    pub input_rtt_source: Option<FfiRttSource>,
    // classification
    pub health: Option<crate::ffi::FfiClientHealth>,
    /// Why the class was assigned; empty when smooth.
    pub health_reason: Option<String>,
    /// `false` before anything has been measured, so a shell can say "waiting" instead of
    /// rendering a wall of dashes.
    pub measured: bool,
}

/// The complete immutable view a shell renders.
#[derive(Debug, Clone, uniffi::Record)]
pub struct FfiPlayerState {
    pub revision: u64,
    pub authentication: FfiAuthenticationState,
    pub library: FfiLibraryState,
    pub profiles: FfiProfilesState,
    pub highlights: FfiHighlightsState,
    pub resumable_sessions: Vec<FfiSessionRecord>,
    pub session: Option<FfiActiveSession>,
    /// Sticky until dismissed: it survives the heartbeat so the user actually sees it.
    pub problem: Option<FfiPlayerProblem>,
    pub compatibility_warning: Option<String>,
    pub round_trip_ms: Option<f64>,
    /// Why the server ended the current session, once it has; `None` while it runs and from the
    /// next launch on (ACC-129). A shell returns to the library when this first appears: silently
    /// for `GameExited`, with the `SessionEnded` notice for `EntitlementRevoked`.
    #[uniffi(default = None)]
    pub session_end_reason: Option<FfiSessionEndReason>,
    /// The account pages' and the HUD's synced resources (P06-097). Always present in a snapshot
    /// the core publishes; optional only so a shell's own fixtures need not build one.
    #[uniffi(default = None)]
    pub account: Option<crate::ffi_account::FfiAccountState>,
}

// --- action mirror -------------------------------------------------------------------------

/// Telemetry a shell measures and hands to the policy, which batches and posts it.
#[derive(Debug, Clone, Default, uniffi::Record)]
pub struct FfiStreamTelemetry {
    pub fps: Option<f64>,
    pub rtt_ms: Option<f64>,
    pub jitter_buffer_ms: Option<f64>,
    pub packets_lost: Option<i64>,
    pub frames_dropped: Option<i64>,
    pub bitrate_kbps: Option<i64>,
    pub present_interval_median_ms: Option<f64>,
    pub codec_mime_type: Option<String>,
}

/// Where input capture stands (P06-040). See [`crate::input_capture::CaptureState`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum FfiCaptureState {
    /// The local UI owns keyboard and mouse.
    Released,
    /// Keyboard and mouse go to the host; the pointer is not locked.
    Captured,
    /// Keyboard and mouse go to the host, and the shell holds the pointer hidden and locked.
    PointerLocked,
}

impl From<CaptureState> for FfiCaptureState {
    fn from(state: CaptureState) -> Self {
        match state {
            CaptureState::Released => FfiCaptureState::Released,
            CaptureState::Captured => FfiCaptureState::Captured,
            CaptureState::PointerLocked => FfiCaptureState::PointerLocked,
        }
    }
}

/// Something that happened to input capture, reported by a shell (P06-040). See
/// [`crate::input_capture::CaptureEvent`] for what each one does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum FfiCaptureEvent {
    /// A click on the video, the capture button, or auto-capture when playback starts.
    Engage {
        pointer_lock: bool,
        keyboard_lock: bool,
    },
    /// Escape, pressed while captured.
    Escape,
    /// The platform took the pointer lock away on its own.
    PointerLockLost,
    /// ⌃⌥⇧Z, or the capture button while captured.
    DeliberateRelease,
    /// ⌃⌥⇧Q, the controller guide chord, a three-finger tap, Play/Pause on tvOS.
    SummonHud,
    /// The window or app lost focus, or the play surface is going away.
    FocusLost,
}

impl From<FfiCaptureEvent> for CaptureEvent {
    fn from(event: FfiCaptureEvent) -> Self {
        match event {
            FfiCaptureEvent::Engage {
                pointer_lock,
                keyboard_lock,
            } => CaptureEvent::Engage {
                pointer_lock,
                keyboard_lock,
            },
            FfiCaptureEvent::Escape => CaptureEvent::Escape,
            FfiCaptureEvent::PointerLockLost => CaptureEvent::PointerLockLost,
            FfiCaptureEvent::DeliberateRelease => CaptureEvent::DeliberateRelease,
            FfiCaptureEvent::SummonHud => CaptureEvent::SummonHud,
            FfiCaptureEvent::FocusLost => CaptureEvent::FocusLost,
        }
    }
}

/// What the policy decided about one [`FfiCaptureEvent`]. The shell renders it: lock or free the
/// pointer to match `state`, swallow the triggering key when `consumed`, open the HUD when
/// `open_hud`. The held-input release (`release_held`) has already been sent when this returns.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct FfiCaptureOutcome {
    pub state: FfiCaptureState,
    pub consumed: bool,
    pub open_hud: bool,
    pub release_held: bool,
}

impl From<CaptureOutcome> for FfiCaptureOutcome {
    fn from(outcome: CaptureOutcome) -> Self {
        FfiCaptureOutcome {
            state: outcome.state.into(),
            consumed: outcome.consumed,
            open_hud: outcome.open_hud,
            release_held: outcome.release_held,
        }
    }
}

/// Everything a shell can ask the policy to do.
///
/// `Debug` prints the variant name only: two variants carry passwords and others carry an email
/// or a token, none of which belongs in a log.
#[derive(Clone, uniffi::Enum)]
pub enum FfiPlayerAction {
    SignIn {
        email: String,
        password: String,
    },
    /// Sign in with the token the shell kept in its credential store since the last run. The
    /// policy confirms it against the server before reporting `SignedIn`, so a revoked token lands
    /// on `Failed` rather than on a library that cannot load.
    RestoreSession {
        access_token: String,
        expires_at_unix_ms: Option<i64>,
    },
    SignOut,
    LoadLibrary {
        now_unix_ms: i64,
    },
    /// Fetch the server-ranked featured rail (`GET /v1/me/highlights`).
    LoadHighlights {
        now_unix_ms: i64,
    },
    /// Toggle whether `app_id` is favourited. Applied optimistically to `FfiLibraryState` before
    /// the request completes, and rolled back if it fails.
    SetFavourite {
        app_id: String,
        favourite: bool,
    },
    LoadProfiles,
    DiscoverSessions,
    ReattachTo {
        session_id: String,
    },
    Launch {
        app_id: String,
        profile_id: Option<String>,
        /// The mic m-line rides the first and only audio offer, so a session launched without one
        /// can never gain it later.
        microphone: bool,
    },
    LaunchWithCodec {
        app_id: String,
        profile_id: String,
        microphone: bool,
        codec: FfiCodec,
    },
    LaunchManual {
        app_id: String,
        profile_id: String,
        microphone: bool,
        codec: Option<FfiCodec>,
    },
    SwapApp {
        app_id: String,
    },
    SetMicrophone {
        enabled: bool,
        device_id: Option<String>,
    },
    /// Route the host's audio to a device from `listAudioOutputDevices()`, or to the system
    /// default when `deviceUid` is `None` (NCR-14 story 30).
    SetAudioOutput {
        device_uid: Option<String>,
    },
    /// The runtime heartbeat: "make progress". It carries both clocks because policy needs both —
    /// the monotonic one for backoff, the wall clock to compare against the token's expiry.
    Synchronize {
        now_monotonic_ms: u64,
        now_unix_ms: i64,
    },
    ReportHealth {
        observed_at_unix_ms: i64,
        inputs: crate::ffi::FfiHealthInputs,
        telemetry: FfiStreamTelemetry,
    },
    ObserveRoundTrip {
        round_trip_ms: f64,
    },
    /// The render surface lost focus: release everything the host still believes is held down.
    FocusLost,
    DismissProblem,
    /// Assemble the diagnostic bundle. Read it back with [`FfiPlayer::diagnostics`], or use
    /// [`FfiPlayer::build_diagnostics`], which does both in one call.
    BuildDiagnostics,
    Cancel,
    Stop,
    // --- account, preferences and display (P06-097). Appended, never inserted. ---------------
    /// `GET /v1/me` into `account.profile`.
    LoadAccountProfile,
    /// `POST /v1/me/password`. Never sent over a plain-HTTP server address: that is
    /// `account.password_change = Failed(HttpsRequired)` with nothing on the wire. On success the
    /// player is signed out, because the server revoked every token.
    ChangePassword {
        current_password: String,
        new_password: String,
    },
    LoadDevices,
    RenameDevice {
        device_id: String,
        name: String,
    },
    /// Revoke another device. The current one is refused; sign out instead.
    RevokeDevice {
        device_id: String,
    },
    LoadUiPreferences,
    /// Change only the fields the edit sets; of those, only the ones that differ from the
    /// confirmed value are sent. Build the edit from the one change the person made, not from the
    /// whole page, so a second edit cannot revert the first.
    UpdateUiPreferences {
        edit: crate::ffi_account::FfiUiPreferencesEdit,
    },
    LoadRegionInput,
    /// Change only the fields the edit sets; `Clear` unsets one, `nil` leaves it alone.
    UpdateRegionInput {
        edit: crate::ffi_account::FfiRegionInputEdit,
    },
    LoadProfilePreferences,
    /// `nil` leaves a field alone; `default_profile_id: Clear` removes the preference.
    UpdateProfilePreferences {
        default_profile_id: Option<crate::ffi_account::FfiTextUpdate>,
        steam_dialogs: Option<crate::ffi_account::FfiSteamDialogs>,
    },
    LoadPlayHistory,
    /// The first page of the session history, replacing what was loaded.
    LoadSessionHistory,
    /// The next page, when `account.session_history.value.has_more`.
    LoadMoreSessionHistory,
    /// End a session listed in the history (the player's own session ends as `Stop` would).
    EndSession {
        session_id: String,
    },
    /// The library heartbeat (`PUT /v1/me/steam-warm`): send it every 60 s while the library is
    /// on screen.
    KeepSteamWarm {
        now_unix_ms: i64,
    },
    /// Change the playing session's render size, interface scale or stream size. Sizes go in
    /// pairs: both or neither.
    UpdateSessionDisplay {
        render_width: Option<u32>,
        render_height: Option<u32>,
        ui_scale: Option<f64>,
        stream_width: Option<u32>,
        stream_height: Option<u32>,
    },
}

impl FfiPlayerAction {
    /// The variant's name, for logs.
    fn name(&self) -> &'static str {
        match self {
            Self::SignIn { .. } => "SignIn",
            Self::RestoreSession { .. } => "RestoreSession",
            Self::SignOut { .. } => "SignOut",
            Self::LoadLibrary { .. } => "LoadLibrary",
            Self::LoadHighlights { .. } => "LoadHighlights",
            Self::SetFavourite { .. } => "SetFavourite",
            Self::LoadProfiles { .. } => "LoadProfiles",
            Self::DiscoverSessions { .. } => "DiscoverSessions",
            Self::ReattachTo { .. } => "ReattachTo",
            Self::Launch { .. } => "Launch",
            Self::LaunchWithCodec { .. } => "LaunchWithCodec",
            Self::LaunchManual { .. } => "LaunchManual",
            Self::SwapApp { .. } => "SwapApp",
            Self::SetMicrophone { .. } => "SetMicrophone",
            Self::SetAudioOutput { .. } => "SetAudioOutput",
            Self::Synchronize { .. } => "Synchronize",
            Self::ReportHealth { .. } => "ReportHealth",
            Self::ObserveRoundTrip { .. } => "ObserveRoundTrip",
            Self::FocusLost { .. } => "FocusLost",
            Self::DismissProblem { .. } => "DismissProblem",
            Self::BuildDiagnostics { .. } => "BuildDiagnostics",
            Self::Cancel { .. } => "Cancel",
            Self::Stop { .. } => "Stop",
            Self::LoadAccountProfile { .. } => "LoadAccountProfile",
            Self::ChangePassword { .. } => "ChangePassword",
            Self::LoadDevices { .. } => "LoadDevices",
            Self::RenameDevice { .. } => "RenameDevice",
            Self::RevokeDevice { .. } => "RevokeDevice",
            Self::LoadUiPreferences { .. } => "LoadUiPreferences",
            Self::UpdateUiPreferences { .. } => "UpdateUiPreferences",
            Self::LoadRegionInput { .. } => "LoadRegionInput",
            Self::UpdateRegionInput { .. } => "UpdateRegionInput",
            Self::LoadProfilePreferences { .. } => "LoadProfilePreferences",
            Self::UpdateProfilePreferences { .. } => "UpdateProfilePreferences",
            Self::LoadPlayHistory { .. } => "LoadPlayHistory",
            Self::LoadSessionHistory { .. } => "LoadSessionHistory",
            Self::LoadMoreSessionHistory { .. } => "LoadMoreSessionHistory",
            Self::EndSession { .. } => "EndSession",
            Self::KeepSteamWarm { .. } => "KeepSteamWarm",
            Self::UpdateSessionDisplay { .. } => "UpdateSessionDisplay",
        }
    }
}

impl std::fmt::Debug for FfiPlayerAction {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} {{ .. }}", self.name())
    }
}

/// The redacted diagnostic document, plus a manifest of what is in it (NCR-15).
///
/// `sections` is what makes the bundle *inspectable*: a shell shows the user the section names,
/// how many items each holds and how many secrets were scrubbed out of it, and only then offers
/// to export. Writing `json` anywhere is the shell's job and the user's decision — nothing in the
/// core opens a file.
#[derive(Debug, Clone, uniffi::Record)]
pub struct FfiDiagnosticBundle {
    pub json: String,
    pub sections: Vec<FfiDiagnosticSection>,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct FfiDiagnosticSection {
    pub name: String,
    /// Entries for a list section; fields carrying a value for a record section.
    pub item_count: u64,
    /// Secrets removed from this section's free text.
    pub redactions: u64,
}

impl From<&crate::diagnostics::DiagnosticBundle> for FfiDiagnosticBundle {
    fn from(bundle: &crate::diagnostics::DiagnosticBundle) -> Self {
        FfiDiagnosticBundle {
            json: bundle.json.clone(),
            sections: bundle
                .sections
                .iter()
                .map(|section| FfiDiagnosticSection {
                    name: section.name.clone(),
                    item_count: section.item_count,
                    redactions: section.redactions,
                })
                .collect(),
        }
    }
}

/// A malformed action from the foreign side — practically, an id that is not a UUID.
#[derive(Debug, thiserror::Error, uniffi::Error)]
pub enum FfiPlayerError {
    #[error("{message}")]
    InvalidAction { message: String },
    #[error("{message}")]
    Media { message: String },
}

// --- the object ------------------------------------------------------------------------------

/// The shared policy, as one object a native shell owns.
///
/// Thread-safety: every method takes `&self` and the policy lives behind a `Mutex`, so a binding
/// may call from the main actor while the engine runs on its own threads.
#[derive(uniffi::Object)]
pub struct FfiPlayer {
    inner: Mutex<Player>,
    /// The last snapshot the policy published, readable **without** the policy lock.
    ///
    /// `dispatch` holds `inner` across blocking HTTP, so a shell that read state through that
    /// lock would block its UI thread behind a heartbeat's session poll — a stall on the one
    /// thread that must stay responsive. Reads take this lock instead, which is only ever held
    /// for the length of a clone. Lock order is always `inner` → `published`; nothing takes them
    /// the other way round.
    published: RwLock<Published>,
    /// The shell's transport, kept so [`Self::update_trust`] can re-read its base URL and bind a
    /// new declared `server_url` to it (ACC-131). The control client holds its own clone.
    transport: Arc<dyn FfiHttpTransport>,
    /// The input path, taken once at construction. It shares the engine handle and the held-input
    /// set with the `Player` but **not** its lock, so a mouse sample never queues behind an
    /// in-flight control-plane call (P92-1).
    input: InputSink,
    /// The capture-state path, taken once at construction alongside `input`. The shell reports its
    /// pointer-lock-equivalent capture state here (`set_input_capture_active`); `input`'s
    /// `InputSink::send` reads it to drop keyboard/mouse events while capture is not active.
    capture: CaptureSink,
    /// The display-link path. Shares the engine handle with the `Player`, not its lock, for the
    /// same reason as `input`: vsync must not queue behind an HTTP call.
    present: PresentSink,
    cancel: crate::player::CancellationToken,
}

/// Everything a shell can read without waiting on the policy lock.
#[derive(Debug, Clone)]
struct Published {
    state: FfiPlayerState,
    token: Option<FfiSessionToken>,
}

/// The bearer token the shell persists between runs. See [`FfiPlayer::session_token`].
#[derive(Debug, Clone, uniffi::Record)]
pub struct FfiSessionToken {
    pub access_token: String,
    /// The server-declared expiry in UNIX ms, when it declared one.
    pub expires_at_unix_ms: Option<i64>,
}

#[uniffi::export]
impl FfiPlayer {
    /// Build a player over the shell's HTTP transport.
    ///
    /// `device_key` is this device's stable identifier. It binds the minted token to the device
    /// and names the capability probe that native profile lift resolves against — a client that
    /// omits it can only ever be floored to constrained baseline.
    #[uniffi::constructor]
    pub fn new(
        transport: Arc<dyn FfiHttpTransport>,
        device_key: Option<String>,
        trust: FfiTrustPolicy,
    ) -> Arc<Self> {
        // The shared assembly (`server_player::build_player`): credential binding, the trust
        // policy on the candidate, the placeholder surface, the jitter seed. The shell mounts its
        // `CAMetalLayer` after construction, so the surface-attach wait is on.
        // The transport's base URL is read by `build_player` from the transport itself (one
        // `base_url()` call, as before), not passed alongside it.
        let setup = PlayerSetup {
            server_url: trust.server_url.clone(),
            device_key,
            trust: trust.into_policy(),
            expect_shell_surface: true,
        };
        let player = build_player(
            ForeignTransport(transport.clone()),
            setup,
            platform_candidate(),
        );
        let cancel = player.cancellation();
        let input = player.input_sink();
        let capture = player.capture_sink();
        let present = player.present_sink();
        let published = Published {
            state: project_state(player.state()),
            token: None,
        };
        Arc::new(FfiPlayer {
            inner: Mutex::new(player),
            published: RwLock::new(published),
            transport,
            input,
            capture,
            present,
            cancel,
        })
    }

    /// Replace this server's transport trust policy (#102).
    ///
    /// Call whenever the stored `ServerEntry` changes — a pin added after the player reviews a
    /// certificate, a pin **revoked**, or the LAN acknowledgement cleared. Without this the
    /// engine keeps the policy it was constructed with, so a revocation would leave the signaling
    /// socket permissive for the life of the runtime.
    ///
    /// Applies to the next attach. A live session keeps the policy it connected under; end the
    /// session as well if a revocation is meant to cut it off now.
    ///
    /// The credential decision (`server_url`, amendment 50) is recomputed too, and that part
    /// applies to the very next request rather than the next attach. It is bound to the
    /// transport's base URL again (ACC-131): a `server_url` naming a different origin refuses
    /// credentials.
    pub fn update_trust(&self, trust: FfiTrustPolicy) {
        // Read before taking the policy lock: it is a foreign call and needs nothing from the
        // policy.
        let credential_transport = trust.credential_transport(&self.transport.base_url());
        let mut player = self.lock_player();
        player.update_credential_transport(credential_transport);
        player.update_trust(trust.into_policy());
    }

    /// Bind the Swift-owned `CAMetalLayer` by raw pointer.
    ///
    /// `layer_ptr` is `Unmanaged.passUnretained(layer).toOpaque()` cast to a `UInt64`. The layer
    /// must outlive playback. The pointer is passed straight to the media engine and is never read
    /// by the policy. Call before the first launch.
    ///
    /// (The parameter is `layer_ptr`, not `ptr`: UniFFI uses `ptr` for the implicit object handle.)
    /// Takes the policy lock: a shell calls it off its UI thread, like `dispatch`.
    pub fn attach_metal_layer(&self, layer_ptr: u64, width_px: u32, height_px: u32) {
        let surface = NativeSurface {
            abi_version: NATIVE_SURFACE_ABI_VERSION,
            kind: NativeSurfaceKind::MetalLayer,
            handle: layer_ptr,
            generation: 0,
            width_px,
            height_px,
        };
        // Through the poison-aware helper like every other policy call: a surface bound to a
        // player that did not survive a panic is the case this check exists for.
        self.lock_player().attach_surface(surface);
    }

    /// Tell the engine its presentation surface changed shape or identity (NCR-13): call after a
    /// fullscreen toggle and from `viewDidChangeBackingProperties` (display change / Space move).
    ///
    /// Deliberately does **not** take the policy lock — goes straight through the present-sink
    /// path (`PresentSink::reconfigure_surface`), the same lock-free route `set_present_pacing`/
    /// `present_tick` use, so a shell rebinding its layer is never made to wait behind a
    /// control-plane call `dispatch` might currently be blocked on. Silently a no-op when no
    /// session is attached (a toggle mid-teardown is normal, not an error worth surfacing).
    pub fn reconfigure_surface(&self, width_px: u32, height_px: u32, generation: u64) {
        let _ = self
            .present
            .reconfigure_surface(width_px, height_px, generation);
    }

    /// The last published snapshot, without performing anything and without waiting on the policy
    /// lock — so a UI thread can render while a control-plane call is in flight.
    pub fn state(&self) -> FfiPlayerState {
        self.published
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .state
            .clone()
    }

    /// Build the diagnostic bundle and hand it back (NCR-15).
    ///
    /// One call rather than dispatch-then-read: the bundle is not part of [`FfiPlayerState`] — a
    /// snapshot is published on every dispatch and every input tick, and a JSON document riding
    /// along would be re-delivered forever — so a shell would otherwise have to dispatch
    /// [`FfiPlayerAction::BuildDiagnostics`] and then ask for the result. The action still exists,
    /// because *building* one is a policy decision and belongs in the vocabulary.
    ///
    /// Exporting is not here. The shell writes `json` wherever the user chose, when the user says
    /// so; the core neither opens a file nor sends the bundle anywhere.
    pub fn build_diagnostics(&self) -> FfiDiagnosticBundle {
        let mut player = self.lock_player();
        // Published, not discarded: `dispatch` advances the revision, and a snapshot left behind
        // would make the next `state()` read one revision stale.
        let state = player.dispatch(PlayerAction::BuildDiagnostics);
        self.publish(state, player.session_token());
        player
            .diagnostics()
            .map(FfiDiagnosticBundle::from)
            // `BuildDiagnostics` always leaves one behind, so this is unreachable rather than
            // merely unlikely — and an empty bundle beats a panic on the diagnostics path.
            .unwrap_or(FfiDiagnosticBundle {
                json: String::new(),
                sections: Vec::new(),
            })
    }

    /// Apply one action and return the new snapshot.
    pub fn dispatch(&self, action: FfiPlayerAction) -> Result<FfiPlayerState, FfiPlayerError> {
        let action = project_action(action)?;
        let mut player = self.lock_player();
        Ok(self.publish(player.dispatch(action), player.session_token()))
    }

    /// Post this device's capability report from the shell's measurements.
    ///
    /// A separate method rather than an action variant, because the report is built from a probe
    /// the shell measures (`crate::ffi::FfiDeviceProbe`) and the core fills the static decode
    /// truths — mirroring the assembled report into a second UniFFI record would duplicate that
    /// schema for no gain.
    ///
    /// Native profile lift needs `client_type: "native"` **and** a stored probe the server can
    /// find, so a client that never calls this is silently floored to constrained baseline.
    pub fn supported_launch_codecs(&self) -> Vec<FfiCodec> {
        self.lock_player()
            .supported_launch_codecs()
            .into_iter()
            .map(|codec| match codec {
                PlayerCodec::H264 => FfiCodec::H264,
                PlayerCodec::H265 => FfiCodec::H265,
                PlayerCodec::Av1 => FfiCodec::Av1,
            })
            .collect()
    }

    pub fn supported_launch_height(&self, codec: Option<FfiCodec>) -> u32 {
        self.lock_player()
            .supported_launch_height(codec.map(|codec| match codec {
                FfiCodec::H264 => PlayerCodec::H264,
                FfiCodec::H265 => PlayerCodec::H265,
                FfiCodec::Av1 => PlayerCodec::Av1,
            }))
    }

    pub fn report_capabilities(&self, probe: crate::ffi::FfiDeviceProbe) -> FfiPlayerState {
        let capabilities = Capabilities::macos_videotoolbox(
            probe.client_name,
            crate::capability::OsInfo {
                name: probe.os_name,
                version: probe.os_version,
                arch: probe.os_arch,
            },
            probe.display.map(Into::into),
            crate::capability::Measurements::new(probe.rtt_ms, probe.downlink_kbps),
            probe.controllers.into_iter().map(Into::into).collect(),
        );
        let mut player = self.lock_player();
        let action = if probe.already_posted {
            PlayerAction::UseCachedCapabilities(Box::new(capabilities))
        } else {
            PlayerAction::ReportCapabilities(Box::new(capabilities))
        };
        let state = player.dispatch(action);
        self.publish(state, player.session_token())
    }

    /// The input hot path.
    ///
    /// Returns nothing and publishes no snapshot: at device rate, a state delivery per sample
    /// would stall the UI. Input arriving outside playback is dropped silently — a mouse move
    /// before the stream is up is normal, not an error.
    pub fn send_input(&self, event: crate::ffi::FfiInputEvent) -> Result<(), FfiPlayerError> {
        let event: InputEvent = event.into();
        // Deliberately not through `self.inner`: `dispatch` holds that lock across blocking HTTP,
        // and input must not wait on a network round trip (P92-1).
        self.input
            .send(&event)
            .map_err(|failure| FfiPlayerError::Media { message: failure.0 })
    }

    /// Report the shell's current pointer-lock-equivalent capture state.
    ///
    /// Call on every capture engage/release (macOS `InputCapture.enterCapture`/`suspend`, and
    /// anywhere else a shell implements the same pointer-lock-equivalent gesture) — Escape,
    /// focus loss, window deactivation, session end/takeover, and re-capture. `send_input` drops
    /// keyboard/mouse events (gamepad is exempt — it follows its own frontmost/visible policy,
    /// not this) whenever this reports `false`, so a shell that forgets to call this on release
    /// keeps forwarding local input to a session the operator can no longer see. This is the
    /// authoritative gate: it does not go through `dispatch`, so a shell-side bug that skips its
    /// own `isCaptured` check on one path still cannot bypass it here.
    ///
    /// Deliberately not through `self.inner` for the same reason `send_input` is not: this must
    /// never wait on a network round trip either — a capture toggle can happen on the same frame
    /// as the mouse events it is meant to start or stop gating.
    pub fn set_input_capture_active(&self, active: bool) {
        self.capture.set_active(active);
    }

    /// Report one input-capture event and get back what to render (P06-040).
    ///
    /// The policy owns the capture lifecycle: engage, Escape, the deliberate release chord, focus
    /// loss and HUD summon all go through here, and the forwarding gate `send_input` applies
    /// follows the result at once. On any release, a key-up for every held key and button and a
    /// zeroed `gp` for each pad are on the wire before this returns. Shells that use this do not
    /// also call `set_input_capture_active`.
    ///
    /// Not through `self.inner`, for the same reason as `send_input`: it runs on a click or a
    /// keystroke, on the UI thread, and must never wait on a network round trip.
    pub fn input_capture(&self, event: FfiCaptureEvent) -> FfiCaptureOutcome {
        self.capture.handle(event.into()).into()
    }

    /// The current input-capture state, without reporting an event.
    pub fn input_capture_state(&self) -> FfiCaptureState {
        self.capture.state().into()
    }

    /// The bearer token to persist in the shell's credential store, or `nil` when signed out.
    ///
    /// Read it after a sign-in or restore succeeds. It is the one secret that crosses outward, and
    /// only because a Keychain is a platform facility policy cannot own; everything done with the
    /// token stays behind [`FfiPlayer::dispatch`].
    pub fn session_token(&self) -> Option<FfiSessionToken> {
        self.published
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .token
            .clone()
    }

    /// Turn display-synchronized presentation on or off.
    ///
    /// Separate from `dispatch` for the same reason input is: it belongs to the display link, not
    /// to the policy, and it must not queue behind control-plane I/O.
    pub fn set_present_pacing(&self, enabled: bool) -> Result<(), FfiPlayerError> {
        self.present
            .set_pacing(enabled)
            .map_err(|failure| FfiPlayerError::Media { message: failure.0 })
    }

    /// Deliver one display refresh from the shell's display link. Publishes no snapshot: at panel
    /// rate, a state delivery per tick would stall the UI.
    pub fn present_tick(&self) -> Result<(), FfiPlayerError> {
        self.present
            .tick()
            .map_err(|failure| FfiPlayerError::Media { message: failure.0 })
    }

    /// Cancel a launch that is still in flight.
    ///
    /// Safe to call from any thread, including while [`FfiPlayer::dispatch`] is blocked on a
    /// launch request — which is the entire point. `dispatch(Cancel)` cannot reach a call that is
    /// already running, because it needs the same lock.
    pub fn cancel_in_flight_launch(&self) {
        self.cancel.cancel();
    }
}

impl FfiPlayer {
    /// Take the policy lock, re-validating the player if a panic poisoned it (P92-11).
    ///
    /// Recovering the inner value is the only alternative to deadlocking every future call, but
    /// doing it silently assumes the panic unwound between two consistent states — which is
    /// exactly what a panic mid-mutation is not. So a recovered player is asked whether it still
    /// holds its own invariants, and says so in a sticky problem if it does not.
    fn lock_player(&self) -> std::sync::MutexGuard<'_, Player> {
        match self.inner.lock() {
            Ok(guard) => guard,
            Err(poisoned) => {
                let mut guard = poisoned.into_inner();
                guard.recover_from_poison();
                guard
            }
        }
    }

    /// Publish one snapshot for the lock-free readers and hand it back to the caller.
    ///
    /// Called with the policy lock held, which is what makes the published pair consistent: the
    /// state and the token it was produced with are always written together.
    ///
    /// **Gated on `revision` (P92-4).** Projecting allocates an FFI record per library item, per
    /// resumable session, per profile; the policy only moves `revision` when something actually
    /// changed. A `Synchronize` heartbeat that found nothing to do, or an `ObserveRoundTrip` whose
    /// figure matched the last one, therefore costs a revision comparison and a clone of the
    /// existing projection instead of a rebuild of the whole state — several times a second, for
    /// the life of the session. The token is re-read regardless: it is two small fields, and it
    /// can change without the state's revision moving.
    fn publish(
        &self,
        state: crate::player::PlayerState,
        token: Option<crate::player::SessionToken>,
    ) -> FfiPlayerState {
        let token = token.map(|token| FfiSessionToken {
            access_token: token.access_token,
            expires_at_unix_ms: token.expires_at_unix_ms,
        });
        let mut published = self
            .published
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        published.token = token;
        if published.state.revision != state.revision {
            published.state = project_state(&state);
        }
        published.state.clone()
    }
}

// --- projections ---------------------------------------------------------------------------

#[cfg(test)]
thread_local! {
    /// Whole-state projections performed on this thread.
    ///
    /// Test-only, and thread-local rather than global because the test binary runs tests in
    /// parallel: a global counter would tally every other test's projections too and make the
    /// measurement meaningless. Each test runs on its own thread and `project_state` always runs
    /// on the caller's, so this counts exactly the work one test caused.
    static PROJECTIONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
fn projections() -> usize {
    PROJECTIONS.with(std::cell::Cell::get)
}

/// Project the policy's windowed stream summary for a shell.
fn project_stream_health(health: &crate::stream_health::StreamHealth) -> FfiStreamHealth {
    fn percentiles(value: Option<crate::stream_health::Percentiles>) -> Option<FfiPercentiles> {
        value.map(|p| FfiPercentiles {
            p50: p.p50,
            p95: p.p95,
            samples: p.samples,
        })
    }

    fn series(value: Option<crate::stream_health::PresentSeries>) -> Option<FfiPresentSeries> {
        value.map(|series| match series {
            crate::stream_health::PresentSeries::Scanout => FfiPresentSeries::Scanout,
            crate::stream_health::PresentSeries::SubmitFallback => FfiPresentSeries::SubmitFallback,
        })
    }

    FfiStreamHealth {
        glass_to_glass_ms: percentiles(health.glass_to_glass_ms),
        jitter_target_ms: health.jitter_target_ms,
        jitter_held_ms: health.jitter_held_ms,
        packets_lost: health.packets_lost,
        nack_count: health.nack_count,
        decode_ms: percentiles(health.decode_ms),
        first_frame_ms: health.first_frame_ms,
        first_frame_source: series(health.first_frame_source),
        present_interval_ms: percentiles(health.present_interval_ms),
        present_sigma_ms: health.present_sigma_ms,
        present_source: series(health.present_source),
        frame_age_p95_ms: health.frame_age_p95_ms,
        present_fps: health.present_fps,
        bitrate_kbps: percentiles(health.bitrate_kbps),
        stale_drops: health.stale_drops,
        freeze_count: health.freeze_count,
        cpu_copies_per_frame: health.cpu_copies_per_frame,
        audio_queue_depth_p50_ms: health.audio_queue_depth_p50_ms,
        audio_underruns: health.audio_underruns,
        audio_stalled_ms: health.audio_stalled_ms,
        input_rtt_p50_ms: health.input_rtt_p50_ms,
        input_rtt_source: health.input_rtt_source.map(|source| match source {
            crate::stream_health::RttSource::Engine => FfiRttSource::Engine,
            crate::stream_health::RttSource::Shell => FfiRttSource::Shell,
        }),
        health: health
            .health
            .as_ref()
            .map(|result| crate::ffi::FfiClientHealth::from(result.class)),
        health_reason: health
            .health
            .as_ref()
            .map(|result| result.reason.clone())
            .filter(|reason| !reason.is_empty()),
        measured: !health.is_empty(),
    }
}

fn project_state(state: &crate::player::PlayerState) -> FfiPlayerState {
    // The whole point of the revision gate is that this function is expensive: a record per
    // library item, per resumable session, per profile. Counted in tests so the gate is measured
    // rather than merely asserted about (P92-4).
    #[cfg(test)]
    PROJECTIONS.with(|count| count.set(count.get() + 1));
    FfiPlayerState {
        revision: state.revision,
        authentication: match &state.authentication {
            AuthenticationState::SignedOut => FfiAuthenticationState::SignedOut,
            AuthenticationState::SigningIn => FfiAuthenticationState::SigningIn,
            AuthenticationState::Failed => FfiAuthenticationState::Failed,
            AuthenticationState::SignedIn {
                account, expiry, ..
            } => FfiAuthenticationState::SignedIn {
                account: FfiAccount {
                    id: account.id.to_string(),
                    email: account.email.clone(),
                    username: account.username.clone(),
                },
                expiry: match expiry {
                    TokenExpiry::Fresh => FfiTokenExpiry::Fresh,
                    TokenExpiry::Expiring => FfiTokenExpiry::Expiring,
                    TokenExpiry::Expired => FfiTokenExpiry::Expired,
                },
            },
        },
        library: match &state.library {
            LibraryState::Unloaded => FfiLibraryState::Unloaded,
            LibraryState::Loading => FfiLibraryState::Loading,
            LibraryState::Failed => FfiLibraryState::Failed,
            LibraryState::Ready {
                items,
                loaded_at_unix_ms,
            } => FfiLibraryState::Ready {
                items: items
                    .iter()
                    .map(|item| FfiLibraryItem {
                        id: item.id.to_string(),
                        name: item.name.clone(),
                        description: item.description.clone(),
                        cover_url: item.cover_url.clone(),
                        hero_url: item.hero_url.clone(),
                        advertised_stream: item.advertised_stream.as_ref().map(project_stream),
                        favourite: item.favourite,
                        kind: project_app_kind(&item.kind),
                    })
                    .collect(),
                loaded_at_unix_ms: *loaded_at_unix_ms,
            },
        },
        highlights: match &state.highlights {
            HighlightsState::Unloaded => FfiHighlightsState::Unloaded,
            HighlightsState::Loading => FfiHighlightsState::Loading,
            HighlightsState::Failed => FfiHighlightsState::Failed,
            HighlightsState::Ready {
                items,
                loaded_at_unix_ms,
            } => FfiHighlightsState::Ready {
                items: items
                    .iter()
                    .map(|item| FfiHighlight {
                        app_id: item.app_id.to_string(),
                        reason: project_highlight_reason(&item.reason),
                        session_id: item.session_id.map(|id| id.to_string()),
                        session_started_at_unix_ms: item.session_started_at_unix_ms,
                        play_seconds: item.play_seconds,
                        last_played_at_unix_ms: item.last_played_at_unix_ms,
                    })
                    .collect(),
                loaded_at_unix_ms: *loaded_at_unix_ms,
            },
        },
        profiles: match &state.profiles {
            ProfilesState::Unloaded => FfiProfilesState::Unloaded,
            ProfilesState::Loading => FfiProfilesState::Loading,
            ProfilesState::Failed => FfiProfilesState::Failed,
            ProfilesState::Ready(profiles) => FfiProfilesState::Ready {
                profiles: profiles
                    .iter()
                    .map(|profile| FfiProfileOption {
                        id: profile.id.clone(),
                        name: profile.name.clone(),
                        eligible: profile.eligible,
                        reasons: profile.reasons.clone(),
                        recommended: profile.recommended,
                        rungs: profile.rungs.iter().map(project_profile_rung).collect(),
                    })
                    .collect(),
            },
        },
        resumable_sessions: state
            .resumable_sessions
            .iter()
            .map(project_session_record)
            .collect(),
        session: state.session.as_ref().map(|session| FfiActiveSession {
            id: session.id.map(|id| id.to_string()),
            app_id: session.app_id.to_string(),
            phase: project_phase(session.phase),
            server_state: session.server_state.as_ref().map(server_state_name),
            state_detail: session.state_detail.clone(),
            stream: session.stream.as_ref().map(project_stream),
            reconnect_attempt: session.reconnect_attempt,
            next_attempt_at_ms: session.next_attempt_at_ms,
            microphone: session.microphone,
            stream_health: project_stream_health(&session.stream_health),
            background_media_active: session.background_media_active,
            audio_output: session.audio_output.clone(),
            microphone_available: session.microphone_available,
        }),
        problem: state.problem.as_ref().map(project_problem),
        compatibility_warning: state.compatibility_warning.clone(),
        round_trip_ms: state.round_trip_ms,
        session_end_reason: state.session_end_reason.map(project_session_end_reason),
        account: Some(crate::ffi_account::project_account(&state.account)),
    }
}

/// The FFI form of a problem: the sticky one, and the failure an account resource carries.
pub(crate) fn project_problem(problem: &crate::player::PlayerProblem) -> FfiPlayerProblem {
    FfiPlayerProblem {
        kind: match problem.kind {
            ProblemKind::InvalidAction => FfiProblemKind::InvalidAction,
            ProblemKind::Internal => FfiProblemKind::Internal,
            ProblemKind::Authentication => FfiProblemKind::Authentication,
            ProblemKind::Compatibility => FfiProblemKind::Compatibility,
            ProblemKind::NoHost => FfiProblemKind::NoHost,
            ProblemKind::QuotaExceeded => FfiProblemKind::QuotaExceeded,
            ProblemKind::SessionInUse => FfiProblemKind::SessionInUse,
            ProblemKind::Control => FfiProblemKind::Control,
            ProblemKind::Media => FfiProblemKind::Media,
            ProblemKind::HostLost => FfiProblemKind::HostLost,
            ProblemKind::HttpsRequired => FfiProblemKind::HttpsRequired,
            ProblemKind::UnsupportedTransport => FfiProblemKind::UnsupportedTransport,
            ProblemKind::TakenOver => FfiProblemKind::TakenOver,
            ProblemKind::TakeoverRateLimited => FfiProblemKind::TakeoverRateLimited,
            ProblemKind::TakeoverAbandoned => FfiProblemKind::TakeoverAbandoned,
            ProblemKind::SessionEnded => FfiProblemKind::SessionEnded,
        },
        message: problem.message.clone(),
        retryable: problem.retryable,
        session_id: problem.session_id.map(|id| id.to_string()),
        retry_after_secs: problem.retry_after_secs,
        min_client_version: problem.min_client_version.clone(),
        latest_client_version: problem.latest_client_version.clone(),
        launch_failure: problem
            .launch_failure
            .as_ref()
            .map(|failure| FfiLaunchFailure {
                stage: match failure.stage {
                    LaunchStage::Admission => FfiLaunchStage::Admission,
                    LaunchStage::Signaling => FfiLaunchStage::Signaling,
                    LaunchStage::Decode => FfiLaunchStage::Decode,
                    LaunchStage::Presentation => FfiLaunchStage::Presentation,
                    LaunchStage::Engine => FfiLaunchStage::Engine,
                },
                detail: failure.detail.clone(),
                failure_kind: failure.failure_kind.as_ref().map(|kind| match kind {
                    FailureKind::Pipeline => FfiFailureKind::Pipeline,
                    FailureKind::Transport => FfiFailureKind::Transport,
                    FailureKind::DecodeUnsupported { codec } => FfiFailureKind::DecodeUnsupported {
                        codec: codec.clone(),
                    },
                }),
            }),
        launch_refusal: problem.launch_refusal.map(project_launch_refusal),
    }
}

/// The FFI form of a session record: a resumable session, or a row of the session history.
pub(crate) fn project_session_record(record: &crate::player::SessionRecord) -> FfiSessionRecord {
    FfiSessionRecord {
        id: record.id.to_string(),
        app_id: record.app_id.to_string(),
        server_state: server_state_name(&record.state),
        state_detail: record.state_detail.clone(),
        stream: project_stream(&record.stream),
        started_at_unix_ms: record.started_at_unix_ms,
        host_id: record.host_id.map(|id| id.to_string()),
    }
}

fn project_session_end_reason(reason: SessionEndReason) -> FfiSessionEndReason {
    match reason {
        SessionEndReason::GameExited => FfiSessionEndReason::GameExited,
        SessionEndReason::EntitlementRevoked => FfiSessionEndReason::EntitlementRevoked,
    }
}

fn project_launch_refusal(kind: LaunchOutcomeKind) -> FfiLaunchRefusalKind {
    match kind {
        LaunchOutcomeKind::SessionQuotaExceeded => FfiLaunchRefusalKind::SessionQuotaExceeded,
        LaunchOutcomeKind::NoHostAvailable => FfiLaunchRefusalKind::NoHostAvailable,
        LaunchOutcomeKind::CapacityExhausted => FfiLaunchRefusalKind::CapacityExhausted,
        LaunchOutcomeKind::SteamRestarting => FfiLaunchRefusalKind::SteamRestarting,
        LaunchOutcomeKind::HostNotReady => FfiLaunchRefusalKind::HostNotReady,
        LaunchOutcomeKind::CompatToolMissing => FfiLaunchRefusalKind::CompatToolMissing,
        LaunchOutcomeKind::HomeHostUnavailable => FfiLaunchRefusalKind::HomeHostUnavailable,
        LaunchOutcomeKind::HomeInUse => FfiLaunchRefusalKind::HomeInUse,
        LaunchOutcomeKind::PreviousSessionClosing => FfiLaunchRefusalKind::PreviousSessionClosing,
    }
}

fn project_profile_rung(rung: &crate::player::ProfileRung) -> FfiProfileRung {
    FfiProfileRung {
        position: rung.position,
        codec: rung.codec.as_ref().map(|codec| match codec {
            PlayerCodec::H264 => FfiCodec::H264,
            PlayerCodec::H265 => FfiCodec::H265,
            PlayerCodec::Av1 => FfiCodec::Av1,
        }),
        width: rung.width,
        height: rung.height,
        fps: rung.fps,
        bitrate_kbps: rung.bitrate_kbps,
        eligible: rung.eligible,
        risky: rung.risky,
        reasons: rung.reasons.clone(),
    }
}

fn project_app_kind(kind: &crate::player::LibraryItemKind) -> FfiAppKind {
    match kind {
        crate::player::LibraryItemKind::Game => FfiAppKind::Game,
        crate::player::LibraryItemKind::Desktop => FfiAppKind::Desktop,
        crate::player::LibraryItemKind::Launcher => FfiAppKind::Launcher,
        crate::player::LibraryItemKind::Unknown(value) => FfiAppKind::Unknown {
            value: value.clone(),
        },
    }
}

fn project_highlight_reason(reason: &crate::player::HighlightReason) -> FfiHighlightReason {
    match reason {
        crate::player::HighlightReason::Live => FfiHighlightReason::Live,
        crate::player::HighlightReason::MostPlayed => FfiHighlightReason::MostPlayed,
        crate::player::HighlightReason::Resume => FfiHighlightReason::Resume,
        crate::player::HighlightReason::RecentlyAdded => FfiHighlightReason::RecentlyAdded,
        crate::player::HighlightReason::Unknown(value) => FfiHighlightReason::Unknown {
            value: value.clone(),
        },
    }
}

fn project_stream(stream: &crate::player::StreamDescription) -> FfiStreamDescription {
    FfiStreamDescription {
        width: stream.width,
        height: stream.height,
        fps: stream.fps,
        bitrate_kbps: stream.bitrate_kbps,
        codec: stream.codec.as_ref().map(|codec| match codec {
            PlayerCodec::H264 => FfiCodec::H264,
            PlayerCodec::H265 => FfiCodec::H265,
            PlayerCodec::Av1 => FfiCodec::Av1,
        }),
        microphone_granted: stream.microphone_granted,
        rungs: stream
            .rungs
            .iter()
            .map(|&(width, height)| FfiStreamRung { width, height })
            .collect(),
        external_resize_supported: stream.external_resize_supported,
        external_width: stream.external_width,
        external_height: stream.external_height,
        external_owner: stream.external_owner.as_ref().map(|owner| match owner {
            crate::player::ExternalOwner::Auto => FfiExternalOwner::Auto,
            crate::player::ExternalOwner::Pinned => FfiExternalOwner::Pinned,
            crate::player::ExternalOwner::Unknown(value) => FfiExternalOwner::Unknown {
                value: value.clone(),
            },
        }),
    }
}

/// The server's own state string. An unmodelled value is passed through verbatim rather than
/// flattened, so a shell can log exactly what arrived.
fn server_state_name(state: &ServerSessionState) -> String {
    match state {
        ServerSessionState::Pending => "pending".to_string(),
        ServerSessionState::Assigned => "assigned".to_string(),
        ServerSessionState::Starting => "starting".to_string(),
        ServerSessionState::Running => "running".to_string(),
        ServerSessionState::Stopping => "stopping".to_string(),
        ServerSessionState::Stopped => "stopped".to_string(),
        ServerSessionState::Failed => "failed".to_string(),
        ServerSessionState::Unknown(other) => other.clone(),
    }
}

fn project_phase(phase: PlaybackPhase) -> FfiPlaybackPhase {
    match phase {
        PlaybackPhase::Launching => FfiPlaybackPhase::Launching,
        PlaybackPhase::Queued => FfiPlaybackPhase::Queued,
        PlaybackPhase::Assigned => FfiPlaybackPhase::Assigned,
        PlaybackPhase::Starting => FfiPlaybackPhase::Starting,
        PlaybackPhase::Connecting => FfiPlaybackPhase::Connecting,
        PlaybackPhase::Signaling => FfiPlaybackPhase::Signaling,
        PlaybackPhase::WaitingForFirstFrame => FfiPlaybackPhase::WaitingForFirstFrame,
        PlaybackPhase::Playing => FfiPlaybackPhase::Playing,
        PlaybackPhase::Reconnecting => FfiPlaybackPhase::Reconnecting,
        PlaybackPhase::Reattaching => FfiPlaybackPhase::Reattaching,
        PlaybackPhase::HostLost => FfiPlaybackPhase::HostLost,
        PlaybackPhase::Failover => FfiPlaybackPhase::Failover,
        PlaybackPhase::Swapping => FfiPlaybackPhase::Swapping,
        PlaybackPhase::Stopping => FfiPlaybackPhase::Stopping,
        PlaybackPhase::Stopped => FfiPlaybackPhase::Stopped,
        PlaybackPhase::Failed => FfiPlaybackPhase::Failed,
        PlaybackPhase::Rejected => FfiPlaybackPhase::Rejected,
        PlaybackPhase::TakenOver => FfiPlaybackPhase::TakenOver,
    }
}

fn parse_uuid(value: &str, field: &str) -> Result<Uuid, FfiPlayerError> {
    Uuid::parse_str(value).map_err(|_| FfiPlayerError::InvalidAction {
        message: format!("{field} is not a UUID: {value}"),
    })
}

fn project_action(action: FfiPlayerAction) -> Result<PlayerAction, FfiPlayerError> {
    Ok(match action {
        FfiPlayerAction::SignIn { email, password } => PlayerAction::SignIn { email, password },
        FfiPlayerAction::RestoreSession {
            access_token,
            expires_at_unix_ms,
        } => PlayerAction::RestoreSession {
            access_token,
            expires_at_unix_ms,
        },
        FfiPlayerAction::SignOut => PlayerAction::SignOut,
        FfiPlayerAction::LoadLibrary { now_unix_ms } => PlayerAction::LoadLibrary { now_unix_ms },
        FfiPlayerAction::LoadHighlights { now_unix_ms } => {
            PlayerAction::LoadHighlights { now_unix_ms }
        }
        FfiPlayerAction::SetFavourite { app_id, favourite } => PlayerAction::SetFavourite {
            app_id: parse_uuid(&app_id, "app_id")?,
            favourite,
        },
        FfiPlayerAction::LoadProfiles => PlayerAction::LoadProfiles,
        FfiPlayerAction::DiscoverSessions => PlayerAction::DiscoverSessions,
        FfiPlayerAction::ReattachTo { session_id } => {
            PlayerAction::ReattachTo(parse_uuid(&session_id, "session_id")?)
        }
        FfiPlayerAction::Launch {
            app_id,
            profile_id,
            microphone,
        } => PlayerAction::Launch {
            app_id: parse_uuid(&app_id, "app_id")?,
            profile_id,
            microphone,
        },
        FfiPlayerAction::LaunchWithCodec {
            app_id,
            profile_id,
            microphone,
            codec,
        } => PlayerAction::LaunchWithCodec {
            app_id: parse_uuid(&app_id, "app_id")?,
            profile_id,
            microphone,
            codec: match codec {
                FfiCodec::H264 => PlayerCodec::H264,
                FfiCodec::H265 => PlayerCodec::H265,
                FfiCodec::Av1 => PlayerCodec::Av1,
            },
        },
        FfiPlayerAction::LaunchManual {
            app_id,
            profile_id,
            microphone,
            codec,
        } => PlayerAction::LaunchManual {
            app_id: parse_uuid(&app_id, "app_id")?,
            profile_id,
            microphone,
            codec: codec.map(|value| match value {
                FfiCodec::H264 => PlayerCodec::H264,
                FfiCodec::H265 => PlayerCodec::H265,
                FfiCodec::Av1 => PlayerCodec::Av1,
            }),
        },
        FfiPlayerAction::SwapApp { app_id } => PlayerAction::SwapApp {
            app_id: parse_uuid(&app_id, "app_id")?,
        },
        FfiPlayerAction::SetAudioOutput { device_uid } => {
            PlayerAction::SetAudioOutput { device_uid }
        }
        FfiPlayerAction::SetMicrophone { enabled, device_id } => {
            PlayerAction::SetMicrophone { enabled, device_id }
        }
        FfiPlayerAction::Synchronize {
            now_monotonic_ms,
            now_unix_ms,
        } => PlayerAction::Synchronize {
            now_monotonic_ms,
            now_unix_ms,
        },
        FfiPlayerAction::ReportHealth {
            observed_at_unix_ms,
            inputs,
            telemetry,
        } => PlayerAction::ReportHealth {
            observed_at_unix_ms,
            inputs: inputs.into(),
            telemetry: StreamTelemetry {
                fps: telemetry.fps,
                rtt_ms: telemetry.rtt_ms,
                jitter_buffer_ms: telemetry.jitter_buffer_ms,
                packets_lost: telemetry.packets_lost,
                frames_dropped: telemetry.frames_dropped,
                bitrate_kbps: telemetry.bitrate_kbps,
                present_interval_median_ms: telemetry.present_interval_median_ms,
                codec_mime_type: telemetry.codec_mime_type,
                ..StreamTelemetry::default()
            },
        },
        FfiPlayerAction::ObserveRoundTrip { round_trip_ms } => {
            PlayerAction::ObserveRoundTrip { round_trip_ms }
        }
        FfiPlayerAction::FocusLost => PlayerAction::FocusLost,
        FfiPlayerAction::DismissProblem => PlayerAction::DismissProblem,
        FfiPlayerAction::BuildDiagnostics => PlayerAction::BuildDiagnostics,
        FfiPlayerAction::Cancel => PlayerAction::Cancel,
        FfiPlayerAction::Stop => PlayerAction::Stop,
        FfiPlayerAction::LoadAccountProfile => PlayerAction::Account(AccountAction::LoadProfile),
        FfiPlayerAction::ChangePassword {
            current_password,
            new_password,
        } => PlayerAction::Account(AccountAction::ChangePassword(PasswordChange::new(
            current_password,
            new_password,
        ))),
        FfiPlayerAction::LoadDevices => PlayerAction::Account(AccountAction::LoadDevices),
        FfiPlayerAction::RenameDevice { device_id, name } => {
            PlayerAction::Account(AccountAction::RenameDevice {
                device_id: parse_uuid(&device_id, "device_id")?,
                name,
            })
        }
        FfiPlayerAction::RevokeDevice { device_id } => {
            PlayerAction::Account(AccountAction::RevokeDevice {
                device_id: parse_uuid(&device_id, "device_id")?,
            })
        }
        FfiPlayerAction::LoadUiPreferences => {
            PlayerAction::Account(AccountAction::LoadUiPreferences)
        }
        FfiPlayerAction::UpdateUiPreferences { edit } => {
            PlayerAction::Account(AccountAction::UpdateUiPreferences(
                crate::ffi_account::ui_preferences_edit_from_ffi(edit),
            ))
        }
        FfiPlayerAction::LoadRegionInput => PlayerAction::Account(AccountAction::LoadRegionInput),
        FfiPlayerAction::UpdateRegionInput { edit } => PlayerAction::Account(
            AccountAction::UpdateRegionInput(crate::ffi_account::region_input_edit_from_ffi(edit)),
        ),
        FfiPlayerAction::LoadProfilePreferences => {
            PlayerAction::Account(AccountAction::LoadProfilePreferences)
        }
        FfiPlayerAction::UpdateProfilePreferences {
            default_profile_id,
            steam_dialogs,
        } => PlayerAction::Account(AccountAction::UpdateProfilePreferences(
            crate::ffi_account::profile_preferences_edit_from_ffi(
                default_profile_id,
                steam_dialogs,
            ),
        )),
        FfiPlayerAction::LoadPlayHistory => PlayerAction::Account(AccountAction::LoadPlayHistory),
        FfiPlayerAction::LoadSessionHistory => {
            PlayerAction::Account(AccountAction::LoadSessionHistory)
        }
        FfiPlayerAction::LoadMoreSessionHistory => {
            PlayerAction::Account(AccountAction::LoadMoreSessionHistory)
        }
        FfiPlayerAction::EndSession { session_id } => {
            PlayerAction::Account(AccountAction::EndSession {
                session_id: parse_uuid(&session_id, "session_id")?,
            })
        }
        FfiPlayerAction::KeepSteamWarm { now_unix_ms } => {
            PlayerAction::Account(AccountAction::KeepSteamWarm { now_unix_ms })
        }
        FfiPlayerAction::UpdateSessionDisplay {
            render_width,
            render_height,
            ui_scale,
            stream_width,
            stream_height,
        } => PlayerAction::Account(AccountAction::UpdateSessionDisplay(
            crate::ffi_account::display_update_from_ffi(
                render_width,
                render_height,
                ui_scale,
                stream_width,
                stream_height,
            ),
        )),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// The base URL every test transport reports unless a test says otherwise.
    const TEST_BASE: &str = "https://quasar.test:8443";

    /// The trust policy of an ordinary `https://` server with no pin.
    fn https_trust() -> FfiTrustPolicy {
        trust_for(TEST_BASE, false)
    }

    fn trust_for(server_url: &str, allows_insecure_http: bool) -> FfiTrustPolicy {
        FfiTrustPolicy {
            server_url: server_url.into(),
            pin: None,
            allows_insecure_http,
        }
    }

    fn sign_in(player: &FfiPlayer) -> FfiPlayerState {
        player
            .dispatch(FfiPlayerAction::SignIn {
                email: "player@example.com".into(),
                password: "hunter2".into(),
            })
            .expect("dispatch")
    }

    // --- amendment 50 at the boundary: fail closed, no plain-HTTP exception (ACC-128) --------

    #[test]
    fn sign_in_on_an_acknowledged_http_server_sends_nothing_and_is_https_required() {
        let transport =
            ScriptedTransport::with_base("http://192.168.1.20:8080", 200, LOGIN_RESPONSE);
        // The LAN acknowledgement is set: under the old exception this would have sent the
        // password. The owner dropped that exception.
        let player = FfiPlayer::new(
            transport.clone(),
            Some("device-1".into()),
            trust_for("http://192.168.1.20:8080", true),
        );
        let state = sign_in(&player);
        assert!(
            transport.paths.lock().expect("paths").is_empty(),
            "the password must never reach the transport"
        );
        assert!(matches!(
            state.problem.expect("a problem").kind,
            FfiProblemKind::HttpsRequired
        ));
        assert!(player.session_token().is_none());
    }

    #[test]
    fn a_malformed_server_url_fails_closed() {
        for server_url in ["", "nas.lan:8443", "https:nas.lan"] {
            let transport = ScriptedTransport::new(200, LOGIN_RESPONSE);
            let player = FfiPlayer::new(transport.clone(), None, trust_for(server_url, false));
            let state = sign_in(&player);
            assert!(transport.paths.lock().expect("paths").is_empty());
            assert!(matches!(
                state.problem.expect("a problem").kind,
                FfiProblemKind::HttpsRequired
            ));
        }
    }

    #[test]
    fn sign_in_on_an_https_server_reaches_the_transport() {
        let transport = ScriptedTransport::new(200, LOGIN_RESPONSE);
        let player = FfiPlayer::new(transport.clone(), None, https_trust());
        sign_in(&player);
        assert_eq!(
            transport.paths.lock().expect("paths").as_slice(),
            ["/v1/auth/login"]
        );
    }

    #[test]
    fn update_trust_recomputes_the_credential_decision() {
        let transport = ScriptedTransport::new(200, LOGIN_RESPONSE);
        let player = FfiPlayer::new(transport.clone(), None, https_trust());

        // https -> http: the next sign-in is refused before it is built.
        player.update_trust(trust_for("http://nas.lan", true));
        let state = sign_in(&player);
        assert!(transport.paths.lock().expect("paths").is_empty());
        assert!(matches!(
            state.problem.expect("a problem").kind,
            FfiProblemKind::HttpsRequired
        ));

        // http -> https: it goes out again.
        player.update_trust(https_trust());
        sign_in(&player);
        assert_eq!(
            transport.paths.lock().expect("paths").as_slice(),
            ["/v1/auth/login"]
        );
    }

    // --- the declared server URL is bound to the transport's base (ACC-131) -----------------

    /// Asserts that `player` refuses a sign-in locally: nothing reaches `transport`, and the
    /// problem is `HttpsRequired`.
    fn assert_refused_locally(player: &FfiPlayer, transport: &ScriptedTransport) {
        let state = sign_in(player);
        assert!(
            transport.paths.lock().expect("paths").is_empty(),
            "the password must never reach the transport"
        );
        assert!(matches!(
            state.problem.expect("a problem").kind,
            FfiProblemKind::HttpsRequired
        ));
        assert!(player.session_token().is_none());
    }

    #[test]
    fn declaring_https_over_an_http_transport_refuses_credentials() {
        // The shell says https; its transport actually talks plain HTTP to the same host.
        let transport =
            ScriptedTransport::with_base("http://quasar.test:8443", 200, LOGIN_RESPONSE);
        let player = FfiPlayer::new(transport.clone(), None, https_trust());
        assert_refused_locally(&player, &transport);
    }

    #[test]
    fn declaring_a_different_https_origin_refuses_credentials() {
        for transport_base in [
            "https://other.test:8443",
            "https://quasar.test:9443",
            "https://quasar.test",
            "",
            "not a url",
        ] {
            let transport = ScriptedTransport::with_base(transport_base, 200, LOGIN_RESPONSE);
            let player = FfiPlayer::new(transport.clone(), None, https_trust());
            assert_refused_locally(&player, &transport);
        }
    }

    #[test]
    fn the_same_https_origin_written_differently_still_signs_in() {
        // Case, a trailing slash and the scheme's default port are spelling, not a different
        // server.
        for (declared, transport_base) in [
            ("https://quasar.test:8443", "https://QUASAR.test:8443/"),
            ("https://quasar.test", "https://quasar.test:443"),
            (" https://quasar.test:8443 ", "https://quasar.test:8443"),
        ] {
            let transport = ScriptedTransport::with_base(transport_base, 200, LOGIN_RESPONSE);
            let player = FfiPlayer::new(transport.clone(), None, trust_for(declared, false));
            sign_in(&player);
            assert_eq!(
                transport.paths.lock().expect("paths").as_slice(),
                ["/v1/auth/login"],
                "{declared} over {transport_base}"
            );
        }
    }

    #[test]
    fn a_transport_base_that_only_repairs_into_https_refuses_credentials() {
        // `https:quasar.test:8443` parses (WHATWG repairs it) to the same origin, but it is not a
        // literal https:// address, so the same strictness as the declared URL applies to it.
        let transport = ScriptedTransport::with_base("https:quasar.test:8443", 200, LOGIN_RESPONSE);
        let player = FfiPlayer::new(transport.clone(), None, https_trust());
        assert_refused_locally(&player, &transport);
    }

    #[test]
    fn update_trust_binds_the_new_declaration_to_the_transport() {
        let transport = ScriptedTransport::new(200, LOGIN_RESPONSE);
        let player = FfiPlayer::new(transport.clone(), None, https_trust());

        // A new declaration naming another https server, over the same transport: refused.
        player.update_trust(trust_for("https://elsewhere.test:8443", false));
        assert_refused_locally(&player, &transport);

        // Back to the transport's own origin: permitted again.
        player.update_trust(https_trust());
        sign_in(&player);
        assert_eq!(
            transport.paths.lock().expect("paths").as_slice(),
            ["/v1/auth/login"]
        );
    }

    // --- the certificate offer ------------------------------------------------------------

    /// Serves one canned `GET /v1/tls/certificate.pem` and records what was asked.
    struct CertificateServer {
        base: String,
        status: u16,
        headers: Vec<FfiHeader>,
        body: Vec<u8>,
        seen: Mutex<Vec<FfiHttpRequest>>,
    }

    impl FfiHttpTransport for CertificateServer {
        fn execute(&self, request: FfiHttpRequest) -> Result<FfiHttpResponse, FfiTransportError> {
            self.seen.lock().expect("seen").push(request);
            Ok(FfiHttpResponse {
                status: self.status,
                headers: self.headers.clone(),
                body: self.body.clone(),
            })
        }

        fn base_url(&self) -> String {
            self.base.clone()
        }
    }

    fn certificate_server(
        is_ca: rcgen::IsCa,
        fingerprint_header: Option<String>,
    ) -> (Arc<CertificateServer>, Vec<u8>) {
        let mut params =
            rcgen::CertificateParams::new(vec!["nas.lan".into(), "192.168.1.20".into()]).unwrap();
        params
            .distinguished_name
            .push(rcgen::DnType::CommonName, "quasar-control");
        params.is_ca = is_ca;
        let key = rcgen::KeyPair::generate().unwrap();
        let cert = params.self_signed(&key).unwrap();
        let headers = fingerprint_header
            .map(|value| {
                vec![FfiHeader {
                    name: "X-Quasar-Certificate-Fingerprint".into(),
                    value,
                }]
            })
            .unwrap_or_default();
        (
            Arc::new(CertificateServer {
                base: TEST_BASE.into(),
                status: 200,
                headers,
                body: cert.pem().into_bytes(),
                seen: Mutex::new(Vec::new()),
            }),
            cert.der().to_vec(),
        )
    }

    #[test]
    fn the_certificate_offer_crosses_the_boundary_in_the_server_display_format() {
        let (server, der) = certificate_server(rcgen::IsCa::NoCa, None);
        let offer = fetch_certificate_offer(server.clone()).expect("offer");
        let digest = quasar_tls_pin::fingerprint(&der);
        assert_eq!(offer.der, der);
        assert_eq!(offer.sha256_hex, quasar_tls_pin::hex_lower(&digest));
        assert_eq!(
            offer.sha256_display,
            crate::control::fingerprint_display(&digest)
        );
        assert_eq!(offer.sha256_display, offer.sha256_display.to_uppercase());
        assert_eq!(offer.sha256_display.matches(':').count(), 31);
        assert!(offer.subject.contains("quasar-control"));
        assert!(offer
            .subject_alt_names
            .iter()
            .any(|n| n.contains("nas.lan")));
        assert!(offer.not_after_unix_s > 0);
        // The stored pin form round-trips into the policy's leaf pin.
        assert!(quasar_tls_pin::parse_pin(&offer.sha256_hex).is_ok());

        // Public route, no token, no version header.
        let seen = server.seen.lock().expect("seen");
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0].method, "GET");
        assert_eq!(seen[0].path, "/v1/tls/certificate.pem");
        assert!(seen[0].headers.is_empty());
    }

    #[test]
    fn a_matching_fingerprint_header_is_accepted_and_a_mismatch_is_rejected() {
        // A server whose header matches its own body, in the form the server sends.
        let (server, der) = certificate_server(rcgen::IsCa::NoCa, None);
        let shown = crate::control::fingerprint_display(&quasar_tls_pin::fingerprint(&der));
        let matching = Arc::new(CertificateServer {
            base: TEST_BASE.into(),
            status: 200,
            headers: vec![FfiHeader {
                name: "X-Quasar-Certificate-Fingerprint".into(),
                value: shown,
            }],
            body: server.body.clone(),
            seen: Mutex::new(Vec::new()),
        });
        assert!(fetch_certificate_offer(matching).is_ok());

        let (mismatched, _) = certificate_server(rcgen::IsCa::NoCa, Some("AB".repeat(32)));
        assert!(matches!(
            fetch_certificate_offer(mismatched),
            Err(FfiCertificateError::Rejected { message }) if message.contains("does not match")
        ));
    }

    #[test]
    fn a_certificate_offer_over_a_plain_http_transport_sends_nothing() {
        for base in ["http://nas.lan:8080", "", "https:nas.lan"] {
            let (server, _) = certificate_server(rcgen::IsCa::NoCa, None);
            let server = Arc::new(CertificateServer {
                base: base.into(),
                status: server.status,
                headers: server.headers.clone(),
                body: server.body.clone(),
                seen: Mutex::new(Vec::new()),
            });
            assert!(matches!(
                fetch_certificate_offer(server.clone()),
                Err(FfiCertificateError::Rejected { message }) if message.contains("https://")
            ));
            assert!(server.seen.lock().expect("seen").is_empty(), "{base}");
        }
    }

    #[test]
    fn a_ca_certificate_is_not_offered() {
        let (server, _) = certificate_server(
            rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained),
            None,
        );
        assert!(matches!(
            fetch_certificate_offer(server),
            Err(FfiCertificateError::Rejected { message }) if message.contains("CA certificate")
        ));
    }

    #[test]
    fn an_unreachable_server_is_reported_as_unreachable() {
        struct Down;
        impl FfiHttpTransport for Down {
            fn execute(
                &self,
                _request: FfiHttpRequest,
            ) -> Result<FfiHttpResponse, FfiTransportError> {
                Err(FfiTransportError::Transport {
                    message: "connection refused".into(),
                })
            }

            fn base_url(&self) -> String {
                TEST_BASE.into()
            }
        }
        assert!(matches!(
            fetch_certificate_offer(Arc::new(Down)),
            Err(FfiCertificateError::Unreachable { .. })
        ));
    }

    struct RecordingTransport {
        calls: AtomicUsize,
    }

    impl FfiHttpTransport for RecordingTransport {
        fn execute(&self, request: FfiHttpRequest) -> Result<FfiHttpResponse, FfiTransportError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            assert_eq!(request.path, "/v1/auth/login");
            // Every bearer request must carry the client version; login negotiates in the body.
            assert!(request.body_json.is_some());
            Ok(FfiHttpResponse {
                status: 401,
                headers: Vec::new(),
                body: br#"{"error":{"code":"invalid_credentials","message":"no"}}"#.to_vec(),
            })
        }

        fn base_url(&self) -> String {
            TEST_BASE.into()
        }
    }

    fn player() -> Arc<FfiPlayer> {
        FfiPlayer::new(
            Arc::new(RecordingTransport {
                calls: AtomicUsize::new(0),
            }),
            Some("device-1".into()),
            https_trust(),
        )
    }

    /// The revision gate, measured (P92-4).
    ///
    /// A shell's runtime sends `Synchronize` several times a second for the life of the process
    /// and `ObserveRoundTrip` on every measured ping. Before the gate, each of those rebuilt the
    /// entire FFI projection — a record per library item — whether or not anything had changed.
    /// Counting projections rather than asserting on `revision` is deliberate: `revision` is the
    /// mechanism, and the cost is the thing that actually mattered.
    #[test]
    fn a_dispatch_that_changes_nothing_does_not_rebuild_the_projection() {
        let player = player();
        // Establish a round trip, so repeating it below is genuinely a no-op rather than the
        // first measurement arriving.
        player
            .dispatch(FfiPlayerAction::ObserveRoundTrip {
                round_trip_ms: 11.0,
            })
            .expect("dispatch");
        let settled = projections();

        for tick in 0..200u64 {
            player
                .dispatch(FfiPlayerAction::ObserveRoundTrip {
                    round_trip_ms: 11.0,
                })
                .expect("dispatch");
            player
                .dispatch(FfiPlayerAction::Synchronize {
                    now_monotonic_ms: tick * 16,
                    now_unix_ms: 0,
                })
                .expect("dispatch");
            player
                .dispatch(FfiPlayerAction::FocusLost)
                .expect("dispatch");
            // Reading state must never project either: it serves the last published one.
            let _ = player.state();
        }
        assert_eq!(
            projections(),
            settled,
            "600 dispatches that changed nothing rebuilt the projection"
        );

        // And the gate is not simply stuck shut.
        player
            .dispatch(FfiPlayerAction::ObserveRoundTrip {
                round_trip_ms: 12.5,
            })
            .expect("dispatch");
        assert_eq!(
            projections(),
            settled + 1,
            "a real change must rebuild the projection exactly once"
        );
    }

    /// A panic inside the policy lock must not deadlock every later call, and must not be
    /// swallowed either (P92-11).
    ///
    /// `Mutex::lock` returns `Err` forever once a panic has unwound through it. Every call site
    /// here recovers the inner value — the alternative is a client that is permanently wedged —
    /// but recovering *silently* assumes the panic happened between two consistent states, which
    /// is exactly what a panic mid-mutation is not. So the recovered player is asked whether it
    /// still holds its own invariants.
    ///
    /// A panic in the transport, as here, unwinds through `dispatch` without having touched the
    /// player's own fields, so the recovered player is sound and no problem is raised: crying wolf
    /// on every panic would train a user to ignore the one that matters.
    #[test]
    fn a_panic_inside_the_policy_lock_does_not_wedge_the_player() {
        struct PanickingTransport;

        impl FfiHttpTransport for PanickingTransport {
            fn execute(
                &self,
                _request: FfiHttpRequest,
            ) -> Result<FfiHttpResponse, FfiTransportError> {
                panic!("the transport exploded");
            }

            fn base_url(&self) -> String {
                TEST_BASE.into()
            }
        }

        let player = FfiPlayer::new(
            Arc::new(PanickingTransport),
            Some("device-1".into()),
            https_trust(),
        );

        let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            player.dispatch(FfiPlayerAction::SignIn {
                email: "a@b.com".into(),
                password: "pw".into(),
            })
        }));
        assert!(panicked.is_err(), "the transport was supposed to panic");

        // The lock is now poisoned. Every one of these would block forever, or return an error the
        // shell has no way to act on, without the recovery path.
        let state = player
            .dispatch(FfiPlayerAction::DismissProblem)
            .expect("the player must still be usable after a poisoned lock");
        // The sign-in was mid-flight when the transport blew up, so the account state is left
        // where the panic found it. That is not an inconsistency — an in-flight sign-in looks the
        // same from inside the player, which is why `check_invariants` does not claim otherwise —
        // and the session, which is what teardown and quota depend on, is untouched.
        assert!(state.session.is_none());
        player.attach_metal_layer(0, 1, 1);
        let _ = player.state();

        // This panic never reached the player's own fields, so it is sound and says nothing.
        assert!(
            !matches!(
                state.problem.as_ref().map(|problem| &problem.kind),
                Some(FfiProblemKind::Internal)
            ),
            "a panic that left the player consistent must not raise an internal fault"
        );
    }

    #[test]
    fn a_fresh_player_reports_a_signed_out_snapshot() {
        let state = player().state();
        assert_eq!(state.revision, 0);
        assert!(matches!(
            state.authentication,
            FfiAuthenticationState::SignedOut
        ));
        assert!(state.session.is_none());
        assert!(state.problem.is_none());
    }

    #[test]
    fn a_failed_sign_in_surfaces_as_a_sticky_problem() {
        let player = player();
        let state = player
            .dispatch(FfiPlayerAction::SignIn {
                email: "a@b.com".into(),
                password: "wrong".into(),
            })
            .expect("dispatch");
        assert!(matches!(
            state.authentication,
            FfiAuthenticationState::Failed
        ));
        let problem = state.problem.expect("a problem");
        assert!(matches!(problem.kind, FfiProblemKind::Authentication));

        // The heartbeat must not erase it.
        let state = player
            .dispatch(FfiPlayerAction::Synchronize {
                now_monotonic_ms: 1_000,
                now_unix_ms: 0,
            })
            .expect("dispatch");
        assert!(state.problem.is_some());

        let state = player
            .dispatch(FfiPlayerAction::DismissProblem)
            .expect("dispatch");
        assert!(state.problem.is_none());
    }

    #[test]
    fn app_kind_projects_every_variant_including_unknown() {
        assert!(matches!(
            project_app_kind(&crate::player::LibraryItemKind::Game),
            FfiAppKind::Game
        ));
        assert!(matches!(
            project_app_kind(&crate::player::LibraryItemKind::Desktop),
            FfiAppKind::Desktop
        ));
        assert!(matches!(
            project_app_kind(&crate::player::LibraryItemKind::Launcher),
            FfiAppKind::Launcher
        ));
        match project_app_kind(&crate::player::LibraryItemKind::Unknown("mod".into())) {
            FfiAppKind::Unknown { value } => assert_eq!(value, "mod"),
            other => panic!("expected Unknown, got {other:?}"),
        }
    }

    /// ACC-129: every session end reason and every launch refusal crosses the boundary as itself.
    /// Compared by name, so two swapped match arms fail here rather than in a shell's copy.
    #[test]
    fn session_end_reasons_and_launch_refusals_project_variant_for_variant() {
        for reason in [
            SessionEndReason::GameExited,
            SessionEndReason::EntitlementRevoked,
        ] {
            assert_eq!(
                format!("{reason:?}"),
                format!("{:?}", project_session_end_reason(reason))
            );
        }
        for kind in [
            LaunchOutcomeKind::SessionQuotaExceeded,
            LaunchOutcomeKind::NoHostAvailable,
            LaunchOutcomeKind::CapacityExhausted,
            LaunchOutcomeKind::SteamRestarting,
            LaunchOutcomeKind::HostNotReady,
            LaunchOutcomeKind::CompatToolMissing,
            LaunchOutcomeKind::HomeHostUnavailable,
            LaunchOutcomeKind::HomeInUse,
            LaunchOutcomeKind::PreviousSessionClosing,
        ] {
            assert_eq!(
                format!("{kind:?}"),
                format!("{:?}", project_launch_refusal(kind))
            );
        }
    }

    /// ACC-129: the state and the problem carry the typed end reason and refusal, and an
    /// entitlement notice is its own kind rather than a `Control` error.
    #[test]
    fn the_snapshot_carries_the_session_end_reason_and_the_refusal_kind() {
        let mut problem = crate::player::PlayerProblem {
            kind: ProblemKind::SessionEnded,
            message: "Your access to this app was removed, so the session was stopped.".into(),
            retryable: false,
            session_id: None,
            retry_after_secs: None,
            min_client_version: None,
            latest_client_version: None,
            launch_failure: None,
            launch_refusal: None,
            server_failure: None,
            home_in_use_reason: None,
        };
        let state = crate::player::PlayerState {
            problem: Some(problem.clone()),
            session_end_reason: Some(SessionEndReason::EntitlementRevoked),
            ..crate::player::PlayerState::default()
        };
        let projected = project_state(&state);
        assert_eq!(
            projected.session_end_reason,
            Some(FfiSessionEndReason::EntitlementRevoked)
        );
        let notice = projected.problem.expect("the notice");
        assert!(matches!(notice.kind, FfiProblemKind::SessionEnded));
        assert_eq!(notice.launch_refusal, None);

        problem.kind = ProblemKind::NoHost;
        problem.launch_refusal = Some(LaunchOutcomeKind::SteamRestarting);
        let state = crate::player::PlayerState {
            problem: Some(problem),
            ..crate::player::PlayerState::default()
        };
        let projected = project_state(&state);
        assert_eq!(projected.session_end_reason, None);
        assert_eq!(
            projected.problem.and_then(|problem| problem.launch_refusal),
            Some(FfiLaunchRefusalKind::SteamRestarting)
        );
    }

    /// UniFFI numbers enum variants by position, so a shell built against older bindings reads
    /// whatever sits at an index. The new variants go on the end and stay there.
    #[test]
    fn new_ffi_variants_are_appended() {
        assert_eq!(FfiProblemKind::TakeoverAbandoned as u32, 14);
        assert_eq!(FfiProblemKind::SessionEnded as u32, 15);
        assert_eq!(FfiSessionEndReason::GameExited as u32, 0);
        assert_eq!(FfiSessionEndReason::EntitlementRevoked as u32, 1);
        assert_eq!(FfiLaunchRefusalKind::SessionQuotaExceeded as u32, 0);
        assert_eq!(FfiLaunchRefusalKind::PreviousSessionClosing as u32, 8);
    }

    #[test]
    fn highlight_reason_projects_every_variant_including_unknown() {
        assert!(matches!(
            project_highlight_reason(&crate::player::HighlightReason::Live),
            FfiHighlightReason::Live
        ));
        match project_highlight_reason(&crate::player::HighlightReason::Unknown("trending".into()))
        {
            FfiHighlightReason::Unknown { value } => assert_eq!(value, "trending"),
            other => panic!("expected Unknown, got {other:?}"),
        }
    }

    #[test]
    fn a_malformed_id_is_a_typed_error_rather_than_a_panic() {
        let error = player()
            .dispatch(FfiPlayerAction::Launch {
                app_id: "not-a-uuid".into(),
                profile_id: None,
                microphone: false,
            })
            .unwrap_err();
        assert!(matches!(error, FfiPlayerError::InvalidAction { .. }));
    }

    /// Answers every request with one canned response, and records what it was asked for.
    struct ScriptedTransport {
        base: String,
        status: u16,
        body: &'static str,
        paths: Mutex<Vec<String>>,
        authorizations: Mutex<Vec<String>>,
    }

    impl ScriptedTransport {
        fn new(status: u16, body: &'static str) -> Arc<ScriptedTransport> {
            Self::with_base(TEST_BASE, status, body)
        }

        /// A transport that reports `base` as the address it talks to.
        fn with_base(base: &str, status: u16, body: &'static str) -> Arc<ScriptedTransport> {
            Arc::new(ScriptedTransport {
                base: base.into(),
                status,
                body,
                paths: Mutex::new(Vec::new()),
                authorizations: Mutex::new(Vec::new()),
            })
        }
    }

    impl FfiHttpTransport for ScriptedTransport {
        fn execute(&self, request: FfiHttpRequest) -> Result<FfiHttpResponse, FfiTransportError> {
            self.paths.lock().expect("paths").push(request.path);
            for header in &request.headers {
                if header.name.eq_ignore_ascii_case("Authorization") {
                    self.authorizations
                        .lock()
                        .expect("authorizations")
                        .push(header.value.clone());
                }
            }
            Ok(FfiHttpResponse {
                status: self.status,
                headers: Vec::new(),
                body: self.body.as_bytes().to_vec(),
            })
        }

        fn base_url(&self) -> String {
            self.base.clone()
        }
    }

    const LOGIN_RESPONSE: &str = r#"{"access_token":"tok-abc","token_type":"Bearer","expires_at":"2030-06-02T12:00:00Z","user":{"id":"11111111-1111-4111-8111-111111111111","email":"player@example.com","username":"player","role":"user"}}"#;

    const ME_RESPONSE: &str = r#"{"user":{"id":"11111111-1111-4111-8111-111111111111","email":"player@example.com","username":"player","role":"user"}}"#;

    #[test]
    fn a_stored_token_signs_in_and_comes_back_out_for_the_keychain() {
        let transport = ScriptedTransport::new(200, ME_RESPONSE);
        let player = FfiPlayer::new(transport.clone(), Some("device-1".into()), https_trust());
        let state = player
            .dispatch(FfiPlayerAction::RestoreSession {
                access_token: "kept-in-the-keychain".into(),
                expires_at_unix_ms: Some(1_700_000_000_000),
            })
            .expect("dispatch");

        assert!(matches!(
            state.authentication,
            FfiAuthenticationState::SignedIn { .. }
        ));
        // The restore is confirmed against the server with the stored token, not taken on faith.
        assert_eq!(
            transport.paths.lock().expect("paths").as_slice(),
            ["/v1/me"]
        );
        assert_eq!(
            transport.authorizations.lock().expect("auth").as_slice(),
            ["Bearer kept-in-the-keychain"]
        );

        let token = player.session_token().expect("a token to persist");
        assert_eq!(token.access_token, "kept-in-the-keychain");
        assert_eq!(token.expires_at_unix_ms, Some(1_700_000_000_000));
    }

    #[test]
    fn a_revoked_stored_token_leaves_nothing_to_persist() {
        let transport = ScriptedTransport::new(
            401,
            r#"{"error":{"code":"unauthorized","message":"token revoked"}}"#,
        );
        let player = FfiPlayer::new(transport, Some("device-1".into()), https_trust());
        let state = player
            .dispatch(FfiPlayerAction::RestoreSession {
                access_token: "revoked".into(),
                expires_at_unix_ms: None,
            })
            .expect("dispatch");

        assert!(matches!(
            state.authentication,
            FfiAuthenticationState::Failed
        ));
        assert!(matches!(
            state.problem.expect("a problem").kind,
            FfiProblemKind::Authentication
        ));
        assert!(player.session_token().is_none());
    }

    /// A transport that never reaches the server.
    struct DownTransport;

    impl FfiHttpTransport for DownTransport {
        fn execute(&self, _request: FfiHttpRequest) -> Result<FfiHttpResponse, FfiTransportError> {
            Err(FfiTransportError::Transport {
                message: "connection refused".into(),
            })
        }

        fn base_url(&self) -> String {
            TEST_BASE.into()
        }
    }

    #[test]
    fn a_stored_token_that_could_not_be_checked_is_still_there_to_persist() {
        // Storage policy: only the server's refusal proves a token dead. A restore that never got
        // an answer must not hand the shell a `None` it would write back as a deletion.
        let player = FfiPlayer::new(
            Arc::new(DownTransport),
            Some("device-1".into()),
            https_trust(),
        );
        let state = player
            .dispatch(FfiPlayerAction::RestoreSession {
                access_token: "kept-in-the-keychain".into(),
                expires_at_unix_ms: Some(1_700_000_000_000),
            })
            .expect("dispatch");

        assert!(matches!(
            state.authentication,
            FfiAuthenticationState::Failed
        ));
        assert!(!matches!(
            state.problem.expect("a problem").kind,
            FfiProblemKind::Authentication
        ));
        let token = player.session_token().expect("the token is kept");
        assert_eq!(token.access_token, "kept-in-the-keychain");
        assert_eq!(token.expires_at_unix_ms, Some(1_700_000_000_000));
    }

    #[test]
    fn a_stored_token_met_by_a_server_error_is_still_there_to_persist() {
        let transport = ScriptedTransport::new(
            503,
            r#"{"error":{"code":"unavailable","message":"starting up"}}"#,
        );
        let player = FfiPlayer::new(transport, Some("device-1".into()), https_trust());
        let state = player
            .dispatch(FfiPlayerAction::RestoreSession {
                access_token: "kept".into(),
                expires_at_unix_ms: None,
            })
            .expect("dispatch");

        assert!(matches!(
            state.authentication,
            FfiAuthenticationState::Failed
        ));
        assert_eq!(
            player
                .session_token()
                .expect("the token is kept")
                .access_token,
            "kept"
        );
    }

    /// "Sign out" leaves no token held, whether or not the revoke reached the server: the
    /// restore above kept the token because the server could not be asked, and the revoke fails
    /// the same way. A shell that persists `session_token` must read `None` now.
    #[test]
    fn a_sign_out_whose_revoke_fails_still_forgets_the_token() {
        let player = FfiPlayer::new(
            Arc::new(DownTransport),
            Some("device-1".into()),
            https_trust(),
        );
        player
            .dispatch(FfiPlayerAction::RestoreSession {
                access_token: "kept-in-the-keychain".into(),
                expires_at_unix_ms: None,
            })
            .expect("dispatch");
        assert!(
            player.session_token().is_some(),
            "kept after the offline restore"
        );

        let state = player.dispatch(FfiPlayerAction::SignOut).expect("dispatch");
        assert!(matches!(
            state.authentication,
            FfiAuthenticationState::SignedOut
        ));
        assert!(
            player.session_token().is_none(),
            "a failed revoke must not leave the token held"
        );
    }

    /// The Swift shells' `logout()` after a restore the server could not answer: core makes one
    /// revoke attempt with the kept token, then forgets it.
    #[test]
    fn a_sign_out_after_an_unanswered_restore_revokes_once_with_the_kept_token() {
        let transport = ScriptedTransport::new(
            503,
            r#"{"error":{"code":"unavailable","message":"starting up"}}"#,
        );
        let player = FfiPlayer::new(transport.clone(), Some("device-1".into()), https_trust());
        player
            .dispatch(FfiPlayerAction::RestoreSession {
                access_token: "kept".into(),
                expires_at_unix_ms: None,
            })
            .expect("dispatch");
        player.dispatch(FfiPlayerAction::SignOut).expect("dispatch");

        let paths = transport.paths.lock().expect("paths").clone();
        assert_eq!(paths, ["/v1/me", "/v1/auth/logout"]);
        let authorizations = transport
            .authorizations
            .lock()
            .expect("authorizations")
            .clone();
        assert_eq!(authorizations, ["Bearer kept", "Bearer kept"]);
        assert!(player.session_token().is_none());
    }

    /// Parks inside the transport until released, modelling a real control-plane call in flight.
    struct ParkingTransport {
        entered: Arc<std::sync::Barrier>,
        release: Arc<std::sync::Barrier>,
    }

    impl FfiHttpTransport for ParkingTransport {
        fn execute(&self, _request: FfiHttpRequest) -> Result<FfiHttpResponse, FfiTransportError> {
            self.entered.wait();
            self.release.wait();
            Ok(FfiHttpResponse {
                status: 200,
                headers: Vec::new(),
                body: ME_RESPONSE.as_bytes().to_vec(),
            })
        }

        fn base_url(&self) -> String {
            TEST_BASE.into()
        }
    }

    #[test]
    fn reading_state_does_not_wait_for_an_in_flight_call() {
        // `dispatch` holds the policy lock across blocking HTTP. A shell renders from `state()` on
        // its UI thread, so that read must not queue behind a heartbeat's session poll.
        let entered = Arc::new(std::sync::Barrier::new(2));
        let release = Arc::new(std::sync::Barrier::new(2));
        let player = FfiPlayer::new(
            Arc::new(ParkingTransport {
                entered: entered.clone(),
                release: release.clone(),
            }),
            Some("device-1".into()),
            https_trust(),
        );

        let dispatching = {
            let player = player.clone();
            std::thread::spawn(move || {
                player
                    .dispatch(FfiPlayerAction::RestoreSession {
                        access_token: "kept".into(),
                        expires_at_unix_ms: None,
                    })
                    .expect("dispatch")
            })
        };

        // The policy lock is now held by the parked call.
        entered.wait();
        let snapshot = player.state();
        assert!(matches!(
            snapshot.authentication,
            FfiAuthenticationState::SigningIn | FfiAuthenticationState::SignedOut
        ));
        // The token read is on the same lock-free path.
        assert!(player.session_token().is_none());

        release.wait();
        let after = dispatching.join().expect("dispatch thread");
        assert!(matches!(
            after.authentication,
            FfiAuthenticationState::SignedIn { .. }
        ));
        // What the last dispatch published is what a later read sees.
        assert_eq!(player.state().revision, after.revision);
        assert_eq!(
            player.session_token().expect("a token").access_token,
            "kept"
        );
    }

    #[test]
    fn present_pacing_is_accepted_and_publishes_no_snapshot() {
        // The display link fires whether or not anything is attached; a tick must never fail or
        // churn the snapshot just because nothing is playing.
        let player = player();
        let before = player.state().revision;
        player.set_present_pacing(true).expect("pacing");
        player.present_tick().expect("tick");
        assert_eq!(player.state().revision, before);
    }

    #[test]
    fn input_outside_playback_is_accepted_and_dropped() {
        // The hot path must never fail or publish a snapshot just because nothing is playing.
        let player = player();
        let before = player.state().revision;
        player
            .send_input(crate::ffi::FfiInputEvent::MouseMoveRelative {
                dx: 1.0,
                dy: 1.0,
                seq: None,
                tc: None,
            })
            .expect("input send");
        assert_eq!(player.state().revision, before);
    }
}
