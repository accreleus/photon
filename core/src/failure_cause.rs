//! Why a request to the server failed, as a value with no text in it.
//!
//! An error's text is written by the socket, the TLS stack, the browser or the server, and can
//! name any address or certificate. A screen may show it. What must not carry such a name takes
//! the cause from here instead: every type in this module is `Copy` and built from numbers and
//! its own variants, so there is nowhere to put a text.

use crate::control::exchange::Sent;
use crate::launch_wait::SilenceCause;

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
