//! The text of a line in the diagnostics log: sentences of this program, and values.
//!
//! The log goes into the diagnostics bundle, which a person may hand to somebody else. An error's
//! own text must not go with it, because it can name the server or what its certificate says. So a
//! line is not a `String`: it is put together from [`Part`]s, and a text that was made while the
//! program ran is not one of them.
//!
//! A sentence with a value in it is written so:
//!
//! ```
//! use quasar_client_core::log_text::LogText;
//! use quasar_client_core::failure_cause::RequestCause;
//!
//! let line = LogText::of(&[&"trace/clock POST failed: ", &RequestCause::Status(503)]);
//! assert_eq!(line.as_str(), "trace/clock POST failed: answered 503");
//! ```
//!
//! What an error says of itself does not compile, formatted into a text of its own or borrowed:
//!
//! ```compile_fail,E0277
//! use quasar_client_core::log_text::LogText;
//!
//! let error = std::io::Error::other("connect to nas.example failed");
//! LogText::of(&[&"trace/clock POST failed: ", &error.to_string()]);
//! ```
//!
//! ```compile_fail,E0597
//! use quasar_client_core::log_text::LogText;
//!
//! let error = std::io::Error::other("connect to nas.example failed").to_string();
//! LogText::from(error.as_str());
//! ```

use std::fmt::{self, Write};

use serde::{Deserialize, Deserializer, Serialize};

use crate::failure_cause::{EngineCause, RequestCause, ServerFailureCode, StreamCause};
use crate::media_candidate::PeerConnection;
use crate::player::{ProblemKind, SessionEndReason};
use crate::wire::SignalingErrorCode;

/// One line of the diagnostics log. See the module's own text for what it can hold.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(transparent)]
pub struct LogText(String);

impl LogText {
    /// The parts one after the other, with nothing between them.
    pub fn of(parts: &[&dyn Part]) -> LogText {
        let mut line = String::new();
        for part in parts {
            // Writing into a `String` does not fail.
            let _ = part.put(&mut line);
        }
        LogText(line)
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl From<&'static str> for LogText {
    fn from(sentence: &'static str) -> Self {
        LogText(sentence.to_owned())
    }
}

impl fmt::Display for LogText {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// A line that comes from a file could hold anything, so only its length is taken.
impl<'de> Deserialize<'de> for LogText {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let line = String::deserialize(deserializer)?;
        Ok(LogText::of(&[
            &"a line of ",
            &line.chars().count(),
            &" characters, read from a file",
        ]))
    }
}

/// What a line may hold. Implemented here and nowhere else.
pub trait Part: sealed::Sealed {
    #[doc(hidden)]
    fn put(&self, line: &mut String) -> fmt::Result;
}

mod sealed {
    pub trait Sealed {}
}

/// Values whose own words are fixed ones, and numbers.
macro_rules! parts {
    ($($value:ty),+ $(,)?) => {$(
        impl sealed::Sealed for $value {}
        impl Part for $value {
            fn put(&self, line: &mut String) -> fmt::Result {
                write!(line, "{self}")
            }
        }
    )+};
}

parts!(
    &'static str,
    u8,
    u16,
    u32,
    u64,
    usize,
    i32,
    EngineCause,
    RequestCause,
    ServerFailureCode,
    StreamCause,
);

impl sealed::Sealed for PeerConnection {}
impl Part for PeerConnection {
    fn put(&self, line: &mut String) -> fmt::Result {
        line.write_str(match self {
            PeerConnection::Video => "video",
            PeerConnection::Audio => "audio",
        })
    }
}

/// By its name in the code: neither enum has a variant that holds a text.
impl sealed::Sealed for ProblemKind {}
impl Part for ProblemKind {
    fn put(&self, line: &mut String) -> fmt::Result {
        write!(line, "{self:?}")
    }
}

impl sealed::Sealed for SessionEndReason {}
impl Part for SessionEndReason {
    fn put(&self, line: &mut String) -> fmt::Result {
        write!(line, "{self:?}")
    }
}

/// The host's own code when this build knows it. Any other is only that, with its length.
impl sealed::Sealed for SignalingErrorCode {}
impl Part for SignalingErrorCode {
    fn put(&self, line: &mut String) -> fmt::Result {
        match self {
            SignalingErrorCode::TakenOver
            | SignalingErrorCode::TakeoverAbandoned
            | SignalingErrorCode::TakeoverRateLimited => line.write_str(self.as_str()),
            SignalingErrorCode::Other(code) => {
                write!(line, "other, {} characters", code.chars().count())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_is_its_parts() {
        let line = LogText::of(&[
            &"signaling error on ",
            &PeerConnection::Audio,
            &" (code ",
            &SignalingErrorCode::TakeoverRateLimited,
            &"), attempts: ",
            &3_u32,
        ]);
        assert_eq!(
            line.to_string(),
            "signaling error on audio (code takeover_rate_limited), attempts: 3"
        );
    }

    /// A value from outside that this build does not know leaves its length, never its text.
    #[test]
    fn an_unknown_value_leaves_only_its_length() {
        let code = SignalingErrorCode::Other("nas.example".into());
        assert_eq!(LogText::of(&[&code]).as_str(), "other, 11 characters");
        let code = ServerFailureCode::read(Some("nas.example"));
        assert_eq!(
            LogText::of(&[&code]).as_str(),
            "other failure code (11 characters)"
        );
    }

    #[test]
    fn a_line_read_from_a_file_leaves_only_its_length() {
        let line: LogText = serde_json::from_str("\"nas.example\"").unwrap();
        assert_eq!(line.as_str(), "a line of 11 characters, read from a file");
        assert_eq!(
            serde_json::to_string(&LogText::from("fixed")).unwrap(),
            "\"fixed\""
        );
    }
}
