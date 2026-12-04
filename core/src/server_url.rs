//! The connect flow's server-address policy (P06-010, amendment 50).
//!
//! The control plane refuses sign-in, registration and password change over plain HTTP, with no
//! loopback exception. So an address typed without a scheme must be tried over **https first**;
//! plain HTTP is a fallback a shell may take only for a server that carries the person's persisted
//! "LAN only, unencrypted" acknowledgement, and even then it is for reaching `/health` and the
//! like, never for credentials (the server will answer those with
//! [`crate::control::ApiError::HttpsRequired`]).
//!
//! **Scheme-less input never yields `http://`.** A failed https attempt (a certificate the system
//! does not trust is normal on a self-signed install, and an active attacker can force one) is not
//! consent to send a password in clear. `http://` exists only when the person types it, and even
//! then [`crate::control::CredentialTransport`] makes the client refuse to send credentials over
//! it, LAN acknowledgement or not (ACC-128): a LAN install signs in over `https://` with its
//! self-signed certificate pinned.
//!
//! This is pure string policy: it opens no connection.

use url::Url;

/// Why an address was rejected.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ServerUrlError {
    /// Empty, unparseable, or without a host.
    #[error("enter a server address, including its host")]
    Invalid,
    /// A scheme other than `http` or `https`.
    #[error("only http:// and https:// server addresses are supported")]
    UnsupportedScheme,
    /// Credentials, a path, a query or a fragment: a base address names a host and port only.
    #[error("a server address is a host and optional port, without a path, credentials, query or fragment")]
    NotABaseAddress,
    /// An explicit `http://` address for a server with no unencrypted-connection acknowledgement.
    #[error("this address is unencrypted (http://); acknowledge the LAN-only warning for this server or use https://")]
    InsecureNotAcknowledged,
}

/// The base URLs to try for `input`, in order, each without a trailing slash.
///
/// * `https://host[:port]` yields exactly that.
/// * `http://host[:port]` yields exactly that, but only when `allow_insecure_http` is set;
///   otherwise [`ServerUrlError::InsecureNotAcknowledged`]. An explicit scheme is never upgraded
///   or downgraded: the person chose it.
/// * `host[:port]` (no scheme) yields `https://host[:port]` and nothing else, whatever
///   `allow_insecure_http` says. There is no http fallback.
pub fn connect_candidates(
    input: &str,
    allow_insecure_http: bool,
) -> Result<Vec<String>, ServerUrlError> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err(ServerUrlError::Invalid);
    }
    match explicit_scheme(trimmed) {
        Some(scheme) if scheme.eq_ignore_ascii_case("https") => Ok(vec![base(trimmed)?]),
        Some(scheme) if scheme.eq_ignore_ascii_case("http") => {
            let url = base(trimmed)?;
            if allow_insecure_http {
                Ok(vec![url])
            } else {
                Err(ServerUrlError::InsecureNotAcknowledged)
            }
        }
        Some(_) => Err(ServerUrlError::UnsupportedScheme),
        None => Ok(vec![base(&format!("https://{trimmed}"))?]),
    }
}

/// The scheme of `input` when it has a `scheme://` prefix. A bare `host:port` is not a scheme.
fn explicit_scheme(input: &str) -> Option<&str> {
    let (scheme, _) = input.split_once("://")?;
    let valid = !scheme.is_empty()
        && scheme
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c));
    valid.then_some(scheme)
}

fn base(candidate: &str) -> Result<String, ServerUrlError> {
    let url = Url::parse(candidate).map_err(|_| ServerUrlError::Invalid)?;
    if url.host_str().is_none_or(str::is_empty) {
        return Err(ServerUrlError::Invalid);
    }
    let bare_path = url.path().is_empty() || url.path() == "/";
    if !url.username().is_empty()
        || url.password().is_some()
        || !bare_path
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(ServerUrlError::NotABaseAddress);
    }
    Ok(url.as_str().trim_end_matches('/').to_string())
}

/// Body of the LAN-only acknowledgement a person accepts before Photon talks to an `http://`
/// server (ADR-0003, ACC-131). It names what that link exposes since ACC-128: the session token,
/// not the password. Wording from the Apple shells' `TransportSecurity.lanAcknowledgementMessage`;
/// its last sentence says "for this server" rather than "remembered", because whether the choice
/// is stored is a shell's persistence, not this policy.
pub const LAN_ACKNOWLEDGEMENT_MESSAGE: &str = "This server address uses plain HTTP, so nothing \
sent to or from it is encrypted. Your session token, which keeps you signed in, is visible to \
anyone else on that network, and they could use it to act as you on this server until you sign \
out. Photon never sends your password over HTTP; signing in needs the server's HTTPS address.\n\n\
Only continue if this server is on a network you trust, such as your own home network. This \
choice applies to this server only.";

/// Shown where a person would sign in to a server whose address is plain HTTP (ACC-131): the core
/// refuses the credential routes there whatever the LAN acknowledgement says (ACC-128).
pub const HTTPS_REQUIRED_FOR_SIGN_IN_MESSAGE: &str = "This server's address uses plain HTTP. \
Photon sends your password only over HTTPS. Switch to the server's HTTPS address, then check its \
certificate fingerprint before trusting it.";

/// The notice a sign-in screen shows above its fields for the server at `base_url`
/// ([`HTTPS_REQUIRED_FOR_SIGN_IN_MESSAGE`]), or `None` when credentials may go there. Decided by
/// [`crate::control::CredentialTransport::from_base_url`], the same rule the client applies when
/// it refuses to send the password, so the screen and the refusal cannot disagree (#332).
pub fn https_required_notice(base_url: &str) -> Option<&'static str> {
    (!crate::control::CredentialTransport::from_base_url(base_url).permits_credentials())
        .then_some(HTTPS_REQUIRED_FOR_SIGN_IN_MESSAGE)
}

/// The most redirects [`is_allowed_redirect`]'s callers follow in one request chain.
pub const MAX_REDIRECTS: usize = 5;

/// Whether an HTTP client may follow a redirect from the request it originally sent (`original`)
/// to `destination`.
///
/// Same origin, `https` only: the destination must be `https://`, with the same host (ASCII
/// case-insensitive) and the same effective port as the original, and the original must itself
/// have been `https://`. Anything else — a downgrade to `http://`, another host, another port,
/// an unparseable URL, or any redirect off a plain-HTTP original — is refused.
///
/// This exists because a `307`/`308` replays the request **body**: an HTTP client that follows
/// redirects by default would resend a sign-in's JSON (the password) to wherever the response
/// pointed, after amendment 50's local guard had already approved the original address. The
/// Apple shells' `TransportSecurity.isAllowedRedirect` makes the same decision (ACC-131).
pub fn is_allowed_redirect(original: &str, destination: &str) -> bool {
    let (Ok(original), Ok(destination)) = (Url::parse(original), Url::parse(destination)) else {
        return false;
    };
    original.scheme() == "https"
        && destination.scheme() == "https"
        && original
            .host_str()
            .zip(destination.host_str())
            .is_some_and(|(a, b)| !a.is_empty() && a.eq_ignore_ascii_case(b))
        && original.port_or_known_default() == destination.port_or_known_default()
}

/// Whether `a` and `b` parse as URLs with the same tuple origin (scheme, host, port, with the
/// scheme's default port filled in). An opaque origin or an unparseable string is never the same.
/// The comparison `CredentialTransport::bound` makes, and a shell makes of the runtime it was
/// given for an address.
pub fn same_origin(a: &str, b: &str) -> bool {
    match (Url::parse(a.trim()), Url::parse(b.trim())) {
        (Ok(a), Ok(b)) => {
            let origin = a.origin();
            origin.is_tuple() && origin == b.origin()
        }
        _ => false,
    }
}

/// `address` with any `user:password@` removed, for a log line or a screen.
///
/// An address can arrive with credentials in it (typed, pasted, or from an environment
/// variable) before [`connect_candidates`] refuses it, and the refusal is exactly when it gets
/// logged. Works on strings that do not parse as URLs too: whatever sits between the scheme (or
/// the start) and the last `@` before the path is dropped. A `://` counts as the scheme only if
/// it comes before the first `/`, `?`, `#` or `@`; a URL further along (in a query, say) does not.
pub fn without_userinfo(address: &str) -> String {
    let first_delimiter = address.find(['/', '?', '#', '@']).unwrap_or(address.len());
    let authority_start = address
        .find("://")
        .filter(|&index| index < first_delimiter)
        .map_or(0, |index| index + 3);
    let rest = &address[authority_start..];
    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    match rest[..authority_end].rfind('@') {
        Some(at) => format!("{}{}", &address[..authority_start], &rest[at + 1..]),
        None => address.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The notice follows the credential rule: shown for plain HTTP, never for an `https://`
    /// base, and shown for anything the client would refuse a password over.
    #[test]
    fn the_https_notice_follows_the_credential_rule() {
        assert_eq!(
            https_required_notice("http://192.0.2.10:8080"),
            Some(HTTPS_REQUIRED_FOR_SIGN_IN_MESSAGE)
        );
        assert_eq!(https_required_notice("https://quasar.example:8443"), None);
        // Where the credential rule and a string-prefix test differ: an `https://` with no host
        // may not carry a password, and the scheme is case-insensitive.
        assert_eq!(
            https_required_notice("https://"),
            Some(HTTPS_REQUIRED_FOR_SIGN_IN_MESSAGE),
            "no host"
        );
        assert_eq!(
            https_required_notice("HTTPS://Quasar.Example"),
            None,
            "an upper-case scheme"
        );
        // Every base a transport can hold is normalised by `connect_candidates`; on those the old
        // string-prefix test and this rule agree.
        for input in [
            "quasar.example",
            "https://Quasar.Example:8443/",
            "http://192.0.2.10",
        ] {
            for base in connect_candidates(input, true).unwrap() {
                assert_eq!(
                    https_required_notice(&base).is_some(),
                    !base.starts_with("https://"),
                    "{base}"
                );
            }
        }
    }

    #[test]
    fn userinfo_is_removed_for_display_parseable_or_not() {
        for (address, shown) in [
            ("https://u:secret@nas.lan:8443", "https://nas.lan:8443"),
            ("https://secret@nas.lan/v1?x=@y", "https://nas.lan/v1?x=@y"),
            ("u:secret@nas.lan", "nas.lan"),
            ("ht!tp://u:p@ss@nas", "ht!tp://nas"),
            ("https://nas.lan:8443", "https://nas.lan:8443"),
            ("nas.lan/a@b", "nas.lan/a@b"),
            // A `://` after the first delimiter is not the scheme separator.
            ("u:p@nas/?r=http://x", "nas/?r=http://x"),
            ("u:p@nas#http://x", "nas#http://x"),
            ("nas.lan/?r=http://u:p@x", "nas.lan/?r=http://u:p@x"),
            ("", ""),
        ] {
            assert_eq!(without_userinfo(address), shown, "{address}");
        }
    }

    #[test]
    fn only_a_same_origin_https_redirect_is_allowed() {
        for (from, to) in [
            (
                "https://nas.lan:8443/v1/auth/login",
                "https://nas.lan:8443/v1/auth/login/",
            ),
            ("https://nas.lan:8443/v1/me", "https://NAS.lan:8443/v1/me"),
            (
                "https://quasar.example/v1/me",
                "https://quasar.example:443/v1/me",
            ),
        ] {
            assert!(
                is_allowed_redirect(from, to),
                "{from} -> {to} should be allowed"
            );
        }
        for (from, to) in [
            // Downgrade: the body would go out in clear.
            (
                "https://nas.lan:8443/v1/auth/login",
                "http://nas.lan:8443/v1/auth/login",
            ),
            // Another host or port.
            (
                "https://nas.lan:8443/v1/auth/login",
                "https://evil.example:8443/v1/auth/login",
            ),
            (
                "https://nas.lan:8443/v1/auth/login",
                "https://nas.lan:9443/v1/auth/login",
            ),
            (
                "https://nas.lan/v1/auth/login",
                "https://nas.lan.evil.example/v1/auth/login",
            ),
            // Off a plain-HTTP original, even to https.
            ("http://nas.lan:8080/v1/me", "http://nas.lan:8080/v1/me/"),
            ("http://nas.lan:8080/v1/me", "https://nas.lan:8080/v1/me"),
            // Unparseable either side.
            ("not a url", "https://nas.lan/"),
            ("https://nas.lan/", "/relative"),
        ] {
            assert!(
                !is_allowed_redirect(from, to),
                "{from} -> {to} must be refused"
            );
        }
    }

    #[test]
    fn a_host_without_a_scheme_tries_https_first() {
        assert_eq!(
            connect_candidates("qdev.examples.test", false).unwrap(),
            vec!["https://qdev.examples.test"]
        );
        assert_eq!(
            connect_candidates("  10.0.0.5:8443 ", false).unwrap(),
            vec!["https://10.0.0.5:8443"]
        );
    }

    #[test]
    fn a_scheme_less_input_never_yields_http_even_when_acknowledged() {
        for ack in [false, true] {
            for input in [
                "nas.lan:8080",
                "10.0.0.5",
                "qdev.examples.test",
                "localhost",
            ] {
                let candidates = connect_candidates(input, ack).unwrap();
                assert_eq!(candidates.len(), 1, "{input}");
                assert!(
                    candidates[0].starts_with("https://"),
                    "{input}: {candidates:?}"
                );
            }
        }
    }

    #[test]
    fn an_explicit_scheme_is_kept_and_never_rewritten() {
        assert_eq!(
            connect_candidates("https://qdev.examples.test/", false).unwrap(),
            vec!["https://qdev.examples.test"]
        );
        assert_eq!(
            connect_candidates("HTTP://nas.lan", true).unwrap(),
            vec!["http://nas.lan"]
        );
        assert_eq!(
            connect_candidates("http://nas.lan", false),
            Err(ServerUrlError::InsecureNotAcknowledged)
        );
    }

    #[test]
    fn malformed_addresses_are_rejected() {
        assert_eq!(
            connect_candidates("   ", false),
            Err(ServerUrlError::Invalid)
        );
        assert_eq!(
            connect_candidates("ftp://host", false),
            Err(ServerUrlError::UnsupportedScheme)
        );
        for bad in [
            "https://host/v1",
            "https://u:p@host",
            "https://host?x=1",
            "host#f",
        ] {
            assert_eq!(
                connect_candidates(bad, true),
                Err(ServerUrlError::NotABaseAddress),
                "{bad}"
            );
        }
        assert_eq!(
            connect_candidates("https://", false),
            Err(ServerUrlError::Invalid)
        );
    }
}
