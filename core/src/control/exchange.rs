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

use super::{ApiError, HttpResponse, TransportError};
use crate::failure_cause::TransportCause;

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
    /// A certificate or pin failure is always [`TransportCause::Certificate`], never folded into
    /// "unreachable": two in a row are the trust problem (C6).
    pub cause: TransportCause,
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
    pub fn silent(
        sent: Sent,
        cause: impl Into<TransportCause>,
        message: impl Into<String>,
    ) -> Exchange {
        Exchange::Unanswered(Unanswered {
            sent,
            cause: cause.into(),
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
                Exchange::silent(Sent::Maybe, TransportCause::Unreachable, error.to_string())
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
    /// Why a request that `send()` threw on got no answer: the exception's name says at most that
    /// the time ran out.
    fn thrown(name: Option<&str>) -> TransportCause {
        match name {
            Some("TimeoutError") => TransportCause::Timeout,
            _ => TransportCause::Unreachable,
        }
    }

    /// What [`HttpTransport::execute`](super::HttpTransport::execute) returns for it: the answer,
    /// or one error for every other ending.
    pub fn response(self) -> Result<HttpResponse, TransportError> {
        match self {
            XhrOutcome::Refused(message) => Err(TransportError::no_answer(
                Sent::No,
                TransportCause::Unreachable,
                message,
            )),
            XhrOutcome::Threw { name, message } => Err(TransportError::no_answer(
                Sent::Maybe,
                XhrOutcome::thrown(name.as_deref()),
                message,
            )),
            XhrOutcome::Returned {
                status,
                headers,
                body,
            } => match body {
                Ok(body) => Ok(HttpResponse {
                    status,
                    headers,
                    body,
                }),
                Err(why) => Err(TransportError::body_lost(status, why)),
            },
        }
    }

    /// C4: status 0 is every send failure at once, so it is never "not sent". A lost launch is
    /// then looked for instead of being sent again blind. The browser never says that a
    /// certificate was the cause either: its own page has already been trusted.
    pub fn exchange(self) -> Exchange {
        match self {
            XhrOutcome::Refused(message) => {
                Exchange::silent(Sent::No, TransportCause::Unreachable, message)
            }
            XhrOutcome::Threw { name, message } => {
                Exchange::silent(Sent::Maybe, XhrOutcome::thrown(name.as_deref()), message)
            }
            XhrOutcome::Returned { status: 0, .. } => Exchange::silent(
                Sent::Maybe,
                TransportCause::Unreachable,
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
    use crate::failure_cause::RequestCause;
    use crate::launch_wait::SilenceCause;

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
                    assert_eq!(
                        (silent.sent, silent.cause.silence()),
                        (sent, cause),
                        "{outcome:?}"
                    );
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

    /// `execute` in a browser keeps the words it had and says why beside them: not sent, the time,
    /// or no answer, and the status of an answer whose body the page could not have.
    #[test]
    fn a_browsers_failure_carries_its_cause_and_its_words() {
        let no_answer = |sent, cause| RequestCause::NoAnswer { sent, cause };
        let threw = |name: Option<&str>| XhrOutcome::Threw {
            name: name.map(str::to_owned),
            message: "the words".into(),
        };
        for (outcome, cause) in [
            (
                XhrOutcome::Refused("the words".into()),
                no_answer(Sent::No, TransportCause::Unreachable),
            ),
            (
                threw(Some("TimeoutError")),
                no_answer(Sent::Maybe, TransportCause::Timeout),
            ),
            (
                threw(Some("NetworkError")),
                no_answer(Sent::Maybe, TransportCause::Unreachable),
            ),
            (
                threw(None),
                no_answer(Sent::Maybe, TransportCause::Unreachable),
            ),
            (
                returned(502, Err("the words".into())),
                RequestCause::BodyLost(502),
            ),
            // Status 0 is no status line.
            (
                returned(0, Err("the words".into())),
                no_answer(Sent::Maybe, TransportCause::Unreachable),
            ),
        ] {
            let error = outcome.clone().response().unwrap_err();
            assert_eq!(error.cause, cause, "{outcome:?}");
            assert_eq!(error.to_string(), "the words", "{outcome:?}");
            assert_eq!(
                ApiError::Transport(error).to_string(),
                "transport error: the words"
            );
        }
        assert_eq!(
            returned(404, Ok(b"x".to_vec())).response().unwrap().status,
            404
        );
    }

    /// A transport behind a reference or an `Arc` is the same transport: what it knows about a
    /// silence is not lost on the way (every player holds its transport in an `Arc`).
    #[test]
    fn a_shared_transport_keeps_what_the_transport_knows() {
        struct Pinned;
        impl HttpTransport for Pinned {
            fn execute(&self, _: HttpRequest) -> Result<HttpResponse, ApiError> {
                Err(ApiError::Transport(TransportError::words_only("execute")))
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
            ApiError::Transport(TransportError::words_only("m")),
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
