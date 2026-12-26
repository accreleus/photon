//! How a session reaches its host, in words: the HUD's connection details, and the sentence a
//! failure card adds when relays were left out.
//!
//! A relay is named by the transport in use where the media stack tells it, and otherwise from what
//! this client configured ([`crate::relay::RelaySummary::label`]).
//! No text here may suggest that only a relay's login is exposed on a leg without TLS: the
//! network in between also sees the addresses and the connection set-up (erratum on relay URLs,
//! merged at 2936ae5c0, not yet pinned).

use crate::player::{PlayerState, ProblemKind};
use crate::relay::{ConnectionDetails, IcePath, TcpRelaysOff, Unusable};

/// What the "Use relays over TCP" setting says under it.
pub const TCP_RELAYS_HINT: &str = "Some networks let the stream through only this way. The \
    stream itself is encrypted; network addresses and connection set-up are visible to the \
    network in between. Some versions of Photon cannot use these relays yet, and then this \
    changes nothing. Takes effect from the next session.";

/// The path in use: `direct`, or the relay by how it is reached. `None` until it is known.
pub fn path_text(connection: &ConnectionDetails) -> Option<&'static str> {
    Some(match connection.path? {
        IcePath::Direct => "direct",
        IcePath::Relay(over) => connection.relays.label(over),
        IcePath::HostRelay => "relay on the host's side",
    })
}

/// What the server named and this client does not use, and why: relays over TCP, or all of
/// what it gave where none of it is of use.
pub fn skipped_text(connection: &ConnectionDetails) -> Option<&'static str> {
    match connection.relays.unusable {
        Some(Unusable::Relays) => return Some("None of the relays the server gave could be used"),
        Some(Unusable::Addresses) => {
            return Some("None of the connection addresses the server gave could be used")
        }
        None => {}
    }
    Some(match connection.relays.skipped? {
        TcpRelaysOff::Runtime => "TCP relays are disabled on this build's media runtime",
        TcpRelaysOff::Setting => "TCP relays are disabled by your setting",
    })
}

/// The connection details, a line each: the path, then what was left out.
pub fn lines(connection: &ConnectionDetails) -> Vec<String> {
    path_text(connection)
        .map(|path| format!("Connection: {path}"))
        .into_iter()
        .chain(skipped_text(connection).map(str::to_owned))
        .collect()
}

/// The sentence a failure card adds: relays were left out, and the session ended for want of a
/// connection.
pub fn failure_note(state: &PlayerState) -> Option<String> {
    let lost = state.connection.failed
        && state
            .problem
            .as_ref()
            .is_some_and(|problem| problem.kind == ProblemKind::Media);
    lost.then(|| skipped_text(&state.connection))
        .flatten()
        .map(|skipped| format!("{skipped}, and some networks need one."))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::relay::{RelaySummary, RelayTransport};

    const TCP: &str = "relay (TCP, not TLS-protected; media remains encrypted)";

    fn details(path: Option<IcePath>, udp: usize, tcp: usize) -> ConnectionDetails {
        ConnectionDetails {
            path,
            relays: RelaySummary {
                udp,
                tcp,
                ..Default::default()
            },
            failed: false,
        }
    }

    #[test]
    fn the_path_is_named_by_what_is_in_use_or_was_configured() {
        for (path, udp, tcp, text) in [
            (None, 1, 1, None),
            (Some(IcePath::Direct), 1, 1, Some("direct")),
            (Some(IcePath::Relay(None)), 2, 0, Some("relay (UDP)")),
            (Some(IcePath::Relay(None)), 0, 1, Some(TCP)),
            // Either may be the one in use: the less protected name.
            (Some(IcePath::Relay(None)), 1, 1, Some(TCP)),
            (Some(IcePath::Relay(None)), 5, 1, Some(TCP)),
            // Unless the media stack says which.
            (
                Some(IcePath::Relay(Some(RelayTransport::Udp))),
                1,
                1,
                Some("relay (UDP)"),
            ),
            (
                Some(IcePath::Relay(Some(RelayTransport::Tcp))),
                1,
                1,
                Some(TCP),
            ),
            // A relay nobody configured is never given the better name.
            (Some(IcePath::Relay(None)), 0, 0, Some(TCP)),
            (
                Some(IcePath::HostRelay),
                1,
                0,
                Some("relay on the host's side"),
            ),
        ] {
            assert_eq!(
                path_text(&details(path, udp, tcp)),
                text,
                "{path:?} {udp} {tcp}"
            );
        }
    }

    #[test]
    fn left_out_relays_are_said_with_or_without_a_path() {
        let mut connection = details(Some(IcePath::Direct), 1, 0);
        assert_eq!(lines(&connection), ["Connection: direct"]);
        connection.relays.skipped = Some(TcpRelaysOff::Runtime);
        assert_eq!(
            lines(&connection),
            [
                "Connection: direct",
                "TCP relays are disabled on this build's media runtime"
            ]
        );
        connection.path = None;
        connection.relays.skipped = Some(TcpRelaysOff::Setting);
        assert_eq!(
            lines(&connection),
            ["TCP relays are disabled by your setting"]
        );
        for (unusable, said) in [
            (
                Unusable::Relays,
                "None of the relays the server gave could be used",
            ),
            (
                Unusable::Addresses,
                "None of the connection addresses the server gave could be used",
            ),
        ] {
            connection.relays = RelaySummary {
                unusable: Some(unusable),
                ..Default::default()
            };
            assert_eq!(lines(&connection), [said]);
        }
        assert!(lines(&ConnectionDetails::default()).is_empty());
    }

    /// The setting's explanation says what stays visible, not only what is protected, and that the
    /// setting may change nothing.
    #[test]
    fn the_settings_explanation_names_what_the_network_sees() {
        assert!(TCP_RELAYS_HINT.contains("The stream itself is encrypted"));
        assert!(TCP_RELAYS_HINT
            .contains("network addresses and connection set-up are visible to the network"));
        assert!(TCP_RELAYS_HINT.contains("Some versions of Photon cannot use these relays yet"));
        assert!(!TCP_RELAYS_HINT.contains("  "), "{TCP_RELAYS_HINT}");
    }
}
