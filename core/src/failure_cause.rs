//! Why a request to the server or a media engine failed, as a value with no text in it.
//!
//! An error's text is written by the socket, the TLS stack, the browser, the engine or the server,
//! and can name any address or certificate. A screen may show it. What must not carry such a name
//! takes the cause from here instead: every type in this module is `Copy` and built from numbers
//! and its own variants, so there is nowhere to put a text.

use std::fmt;

use crate::control::exchange::Sent;
use crate::launch_wait::SilenceCause;
use crate::media_candidate::{CandidateFailure, FailureKind};

/// Why a server's certificate was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CertificateReason {
    /// Past its last day, by this device's clock.
    Expired,
    /// Before its first day, by this device's clock.
    NotYetValid,
    /// Issued for another name than the address asked.
    WrongName,
    /// No authority this device knows issued it, and no certificate is pinned for this server.
    UnknownIssuer,
    /// Not the certificate that is pinned for this server.
    PinMismatch,
    /// Not issued by the authority that is pinned for this server.
    NotFromPinnedAuthority,
    /// Any other reason, or one that was not told.
    Other,
}

/// Why a request got no status line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransportCause {
    /// The server's certificate was refused.
    Certificate(CertificateReason),
    /// Nothing came within the time a request may take.
    Timeout,
    /// Everything else: name resolution, a refused or lost connection, a protocol error.
    Unreachable,
}

impl TransportCause {
    /// The three kinds the launch rules tell apart (ADR-0007 C2).
    pub fn silence(self) -> SilenceCause {
        match self {
            TransportCause::Certificate(_) => SilenceCause::Certificate,
            TransportCause::Timeout => SilenceCause::Timeout,
            TransportCause::Unreachable => SilenceCause::Unreachable,
        }
    }
}

/// For a transport that knows that a certificate was refused and not why.
impl From<SilenceCause> for TransportCause {
    fn from(cause: SilenceCause) -> Self {
        match cause {
            SilenceCause::Certificate => TransportCause::Certificate(CertificateReason::Other),
            SilenceCause::Timeout => TransportCause::Timeout,
            SilenceCause::Unreachable => TransportCause::Unreachable,
        }
    }
}

/// Why a request to the control plane failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RequestCause {
    /// Nothing says more than the failure itself: this client refused before any request, or the
    /// failure's own kind is all there is to say.
    #[default]
    Unspecified,
    /// Not sent: nobody is signed in.
    NotSignedIn,
    /// Not sent: it carries a password, and the server's address is plain HTTP.
    PlainHttp,
    /// No status line came back.
    NoAnswer { sent: Sent, cause: TransportCause },
    /// The server answered with this status, and the connection failed inside the body.
    BodyLost(u16),
    /// The server answered with something that could not be read, or was too large.
    Unreadable,
    /// The server answered with this status.
    Status(u16),
}

impl RequestCause {
    /// Status 0 is how a browser says that there was no status line, whatever the reason: no
    /// answer, as [`crate::control::exchange::XhrOutcome::exchange`] reads it.
    const STATUS_ZERO: RequestCause = RequestCause::NoAnswer {
        sent: Sent::Maybe,
        cause: TransportCause::Unreachable,
    };

    /// The server answered with `status`.
    pub fn answered(status: u16) -> RequestCause {
        match status {
            0 => RequestCause::STATUS_ZERO,
            status => RequestCause::Status(status),
        }
    }

    /// The server answered with `status`, and the body was lost.
    pub fn body_lost(status: u16) -> RequestCause {
        match status {
            0 => RequestCause::STATUS_ZERO,
            status => RequestCause::BodyLost(status),
        }
    }
}

/// Why a media engine refused what it was asked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EngineCause {
    /// It was asked for something it does not do, or not now.
    Contract,
    /// Its media pipeline or its connection failed.
    Media,
    /// There is none in this build, or a part of it is missing.
    Unavailable,
}

impl From<&CandidateFailure> for EngineCause {
    fn from(failure: &CandidateFailure) -> Self {
        match failure {
            CandidateFailure::Contract(_) => EngineCause::Contract,
            CandidateFailure::Media(_) => EngineCause::Media,
            CandidateFailure::Unavailable(_) => EngineCause::Unavailable,
        }
    }
}

/// How a running media engine ended its stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamCause {
    Pipeline,
    Transport,
    DecodeUnsupported,
    DecoderFailed,
    OfferRefused,
}

impl StreamCause {
    pub fn words(self) -> &'static str {
        match self {
            StreamCause::Pipeline => "pipeline",
            StreamCause::Transport => "transport",
            StreamCause::DecodeUnsupported => "decode_unsupported",
            StreamCause::DecoderFailed => "decoder_failed",
            StreamCause::OfferRefused => "offer_refused",
        }
    }
}

impl From<&FailureKind> for StreamCause {
    fn from(kind: &FailureKind) -> Self {
        match kind {
            FailureKind::Pipeline => StreamCause::Pipeline,
            FailureKind::Transport => StreamCause::Transport,
            FailureKind::DecodeUnsupported { .. } => StreamCause::DecodeUnsupported,
            FailureKind::DecoderFailed => StreamCause::DecoderFailed,
            FailureKind::OfferRefused => StreamCause::OfferRefused,
        }
    }
}

/// The machine-readable reason of a session the server failed (`failure_code`). An open string on
/// the wire: one this build does not know is only that, with its length.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServerFailureCode {
    NotGiven,
    AppExitedEarly,
    AppNeverPresented,
    AnswerRejected,
    Unknown { characters: usize },
}

impl ServerFailureCode {
    pub fn read(code: Option<&str>) -> Self {
        match code {
            None => ServerFailureCode::NotGiven,
            Some("app_exited_early") => ServerFailureCode::AppExitedEarly,
            Some("app_never_presented") => ServerFailureCode::AppNeverPresented,
            Some("answer_rejected") => ServerFailureCode::AnswerRejected,
            Some(other) => ServerFailureCode::Unknown {
                characters: other.chars().count(),
            },
        }
    }
}

/// Why the player raised a problem, where its kind does not say it all.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ProblemCause {
    /// The kind says it all.
    #[default]
    Unspecified,
    Request(RequestCause),
    /// The engine refused a command.
    Engine(EngineCause),
    /// The engine's stream ended.
    Stream(StreamCause),
    /// The device for the sound could not be used.
    SoundOutput,
    Microphone,
    /// The server failed the session.
    Server(ServerFailureCode),
}

// --- the words of a cause -------------------------------------------------------------
//
// Fixed ones, for a log line. A screen has sentences of its own.

impl fmt::Display for CertificateReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            CertificateReason::Expired => "expired",
            CertificateReason::NotYetValid => "not valid yet",
            CertificateReason::WrongName => "issued for another name",
            CertificateReason::UnknownIssuer => "unknown issuer",
            CertificateReason::PinMismatch => "not the pinned one",
            CertificateReason::NotFromPinnedAuthority => "not from the pinned authority",
            CertificateReason::Other => "another reason",
        })
    }
}

impl fmt::Display for TransportCause {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TransportCause::Certificate(reason) => write!(f, "certificate: {reason}"),
            TransportCause::Timeout => f.write_str("timeout"),
            TransportCause::Unreachable => f.write_str("unreachable"),
        }
    }
}

impl fmt::Display for RequestCause {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RequestCause::Unspecified => f.write_str("no cause given"),
            RequestCause::NotSignedIn => f.write_str("not sent (not signed in)"),
            RequestCause::PlainHttp => f.write_str("not sent (plain HTTP)"),
            RequestCause::NoAnswer { sent, cause } => match sent {
                Sent::No => write!(f, "not sent ({cause})"),
                Sent::Maybe => write!(f, "no answer ({cause})"),
            },
            RequestCause::BodyLost(status) => write!(f, "answered {status}, the body was lost"),
            RequestCause::Unreadable => f.write_str("an answer that could not be read"),
            RequestCause::Status(status) => write!(f, "answered {status}"),
        }
    }
}

impl fmt::Display for EngineCause {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            EngineCause::Contract => "contract error",
            EngineCause::Media => "media error",
            EngineCause::Unavailable => "no media engine, or a part of it is missing",
        })
    }
}

impl fmt::Display for StreamCause {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.words())
    }
}

impl fmt::Display for ServerFailureCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ServerFailureCode::NotGiven => f.write_str("no failure code"),
            ServerFailureCode::AppExitedEarly => f.write_str("app_exited_early"),
            ServerFailureCode::AppNeverPresented => f.write_str("app_never_presented"),
            ServerFailureCode::AnswerRejected => f.write_str("answer_rejected"),
            ServerFailureCode::Unknown { characters } => {
                write!(f, "other failure code ({characters} characters)")
            }
        }
    }
}

impl fmt::Display for ProblemCause {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ProblemCause::Unspecified => f.write_str("no cause given"),
            ProblemCause::Request(cause) => write!(f, "request: {cause}"),
            ProblemCause::Engine(cause) => write!(f, "engine refused: {cause}"),
            ProblemCause::Stream(cause) => write!(f, "engine ended: {cause}"),
            ProblemCause::SoundOutput => f.write_str("sound output"),
            ProblemCause::Microphone => f.write_str("microphone"),
            ProblemCause::Server(code) => write!(f, "server: {code}"),
        }
    }
}
