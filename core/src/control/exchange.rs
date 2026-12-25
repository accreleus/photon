//! What one control request came back with, before anyone says what it means (ADR-0007 C1, C2,
//! C4).
//!
//! [`HttpTransport::execute`](super::HttpTransport::execute) folds "the server answered and the
//! body was lost" and "nobody answered" into one error, which is how a truncated answer came to
//! count as silence. An [`Exchange`] keeps them apart: a status line is contact, whatever its
//! number and whether or not the body could be read, and a request with none is silence that says
//! why and whether the request can have reached the server.
//!
//! [`crate::control_answer`] says what an exchange means on each route.

use super::{ApiError, HttpResponse};
use crate::launch_wait::SilenceCause;

/// What one request came back with.
#[derive(Debug, Clone, PartialEq)]
pub enum Exchange {
    /// A status line arrived (C1).
    Answered(Answered),
    /// None did (C2).
    Unanswered(Unanswered),
}

/// A request the server answered.
#[derive(Clone, PartialEq)]
pub struct Answered {
    /// The status and the headers. The body is empty when it was lost.
    pub response: HttpResponse,
    /// Why the body could not be read, when it could not: the connection failed inside it, or it
    /// was larger than this client accepts.
    pub body_lost: Option<String>,
}

/// Prints no body: a mint's carries a token.
impl std::fmt::Debug for Answered {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Answered")
            .field("status", &self.response.status)
            .field(
                "body",
                &format_args!("<{} bytes>", self.response.body.len()),
            )
            .field("body_lost", &self.body_lost)
            .finish()
    }
}

/// A request that got no status line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unanswered {
    /// Whether the request can have reached the server.
    pub sent: Sent,
    /// A certificate or pin failure is always [`SilenceCause::Certificate`], never folded into
    /// "unreachable": two in a row are the trust problem (C6).
    pub cause: SilenceCause,
    /// The transport's own words, for a log and for Details.
    pub message: String,
}

/// Whether a request that got no answer can have reached the server. It decides whether a launch
/// may simply be sent again (C3), so anything that is not certain is [`Sent::Maybe`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sent {
    /// Certainly not: it failed before a byte of the request was written.
    No,
    /// It was written, or nothing says it was not.
    Maybe,
}

impl Exchange {
    /// An answer whose body was read.
    pub fn read(response: HttpResponse) -> Exchange {
        Exchange::Answered(Answered {
            response,
            body_lost: None,
        })
    }

    /// An answer whose body was lost after the status line. What arrived of it is dropped: half a
    /// record is no record.
    pub fn body_lost(
        status: u16,
        headers: Vec<(String, String)>,
        why: impl Into<String>,
    ) -> Exchange {
        Exchange::Answered(Answered {
            response: HttpResponse {
                status,
                headers,
                body: Vec::new(),
            },
            body_lost: Some(why.into()),
        })
    }

    /// A request with no status line.
    pub fn silent(sent: Sent, cause: SilenceCause, message: impl Into<String>) -> Exchange {
        Exchange::Unanswered(Unanswered {
            sent,
            cause,
            message: message.into(),
        })
    }

    /// What [`HttpTransport::execute`](super::HttpTransport::execute) alone can say, for a test
    /// double. Its errors name no status, so each is silence, and none says that the request was
    /// not sent. A transport that talks to a network knows more and must say it.
    pub fn from_executed(outcome: Result<HttpResponse, ApiError>) -> Exchange {
        match outcome {
            Ok(response) => Exchange::read(response),
            Err(error) => {
                Exchange::silent(Sent::Maybe, SilenceCause::Unreachable, error.to_string())
            }
        }
    }
}

/// How one synchronous `XMLHttpRequest` ended, in what a browser lets a page see. The browser's
/// transport (`shells/photon-web`) fills it in and [`XhrOutcome::exchange`] reads it, here rather
/// than there so the reading is tested without a browser.
#[derive(Debug, Clone, PartialEq)]
pub enum XhrOutcome {
    /// It failed before `send()`: the request could not be built.
    Refused(String),
    /// `send()` threw, with this exception name. The browser throws `NetworkError` for DNS, a
    /// refused connection, a certificate, a reset, and also when the connection failed inside the
    /// body: the status it had already read is gone with it.
    Threw {
        name: Option<String>,
        message: String,
    },
    /// `send()` returned.
    Returned {
        status: u16,
        headers: Vec<(String, String)>,
        /// The body, or why the page could not have it.
        body: Result<Vec<u8>, String>,
    },
}

impl XhrOutcome {
    /// C4: status 0 is every send failure at once, so it is never "not sent". A lost launch is
    /// then looked for instead of being sent again blind. The browser never says that a
    /// certificate was the cause either: its own page has already been trusted.
    pub fn exchange(self) -> Exchange {
        match self {
            XhrOutcome::Refused(message) => {
                Exchange::silent(Sent::No, SilenceCause::Unreachable, message)
            }
            XhrOutcome::Threw { name, message } => Exchange::silent(
                Sent::Maybe,
                match name.as_deref() {
                    Some("TimeoutError") => SilenceCause::Timeout,
                    _ => SilenceCause::Unreachable,
                },
                message,
            ),
            XhrOutcome::Returned { status: 0, .. } => Exchange::silent(
                Sent::Maybe,
                SilenceCause::Unreachable,
                "the server could not be reached",
            ),
            XhrOutcome::Returned {
                status,
                headers,
                body: Ok(body),
            } => Exchange::read(HttpResponse {
                status,
                headers,
                body,
            }),
            XhrOutcome::Returned {
                status,
                headers,
                body: Err(why),
            } => Exchange::body_lost(status, headers, why),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{HttpRequest, HttpTransport};
    use super::*;

    fn returned(status: u16, body: Result<Vec<u8>, String>) -> XhrOutcome {
        XhrOutcome::Returned {
            status,
            headers: vec![("date".into(), "Tue, 02 Jun 2026 12:00:00 GMT".into())],
            body,
        }
    }

    /// C4, the browser: status 0 stands for every send failure, so none of them says "not sent",
    /// and only what failed before `send()` does.
    #[test]
    fn a_browsers_send_failure_never_claims_the_request_was_not_sent() {
        let threw = |name: Option<&str>| XhrOutcome::Threw {
            name: name.map(str::to_owned),
            message: "m".into(),
        };
        for (outcome, sent, cause) in [
            (
                XhrOutcome::Refused("m".into()),
                Sent::No,
                SilenceCause::Unreachable,
            ),
            (
                threw(Some("NetworkError")),
                Sent::Maybe,
                SilenceCause::Unreachable,
            ),
            (
                threw(Some("TimeoutError")),
                Sent::Maybe,
                SilenceCause::Timeout,
            ),
            (threw(None), Sent::Maybe, SilenceCause::Unreachable),
            (
                returned(0, Ok(Vec::new())),
                Sent::Maybe,
                SilenceCause::Unreachable,
            ),
            (
                returned(0, Err("m".into())),
                Sent::Maybe,
                SilenceCause::Unreachable,
            ),
        ] {
            match outcome.clone().exchange() {
                Exchange::Unanswered(silent) => {
                    assert_eq!((silent.sent, silent.cause), (sent, cause), "{outcome:?}");
                }
                other => panic!("{outcome:?}: {other:?}"),
            }
        }
    }

    /// C1, the browser: a status is an answer, with its headers, whether or not the page could
    /// have the body.
    #[test]
    fn a_browsers_status_is_an_answer_with_or_without_its_body() {
        for (body, lost) in [(Ok(b"{}".to_vec()), false), (Err("too large".into()), true)] {
            match returned(503, body).exchange() {
                Exchange::Answered(answered) => {
                    assert_eq!(answered.response.status, 503);
                    assert!(answered.response.date_unix_ms().is_some());
                    assert_eq!(answered.body_lost.is_some(), lost);
                }
                other => panic!("{other:?}"),
            }
        }
    }

    /// A transport behind a reference or an `Arc` is the same transport: what it knows about a
    /// silence is not lost on the way (every player holds its transport in an `Arc`).
    #[test]
    fn a_shared_transport_keeps_what_the_transport_knows() {
        struct Pinned;
        impl HttpTransport for Pinned {
            fn execute(&self, _: HttpRequest) -> Result<HttpResponse, ApiError> {
                Err(ApiError::Transport("execute".into()))
            }
            fn exchange(&self, _: HttpRequest) -> Exchange {
                Exchange::silent(Sent::No, SilenceCause::Certificate, "exchange")
            }
        }
        let request = || HttpRequest {
            method: super::super::HttpMethod::Get,
            path: "/".into(),
            headers: Vec::new(),
            body: None,
        };
        let expected = Exchange::silent(Sent::No, SilenceCause::Certificate, "exchange");
        // Named, or the method resolves on the inner type without passing the wrapper.
        fn through<T: HttpTransport>(transport: T, request: HttpRequest) -> Exchange {
            transport.exchange(request)
        }
        assert_eq!(through(&Pinned, request()), expected);
        assert_eq!(through(std::sync::Arc::new(Pinned), request()), expected);
    }

    /// An error of `execute` does not say whether the request left, so a launch behind it is
    /// looked for and never simply sent again.
    #[test]
    fn what_execute_alone_can_tell_never_claims_the_request_was_not_sent() {
        for error in [
            ApiError::Transport("m".into()),
            ApiError::Decode("m".into()),
        ] {
            match Exchange::from_executed(Err(error)) {
                Exchange::Unanswered(silent) => assert_eq!(silent.sent, Sent::Maybe),
                other => panic!("{other:?}"),
            }
        }
        let answer = HttpResponse::new(404, b"x".to_vec());
        assert_eq!(
            Exchange::from_executed(Ok(answer.clone())),
            Exchange::read(answer)
        );
    }

    #[test]
    fn an_answer_is_printed_without_its_body() {
        let answer = Exchange::read(HttpResponse::new(201, b"secret-token".to_vec()));
        let printed = format!("{answer:?}");
        assert!(printed.contains("<12 bytes>"), "{printed}");
        assert!(!printed.contains("secret"), "{printed}");
    }
}
