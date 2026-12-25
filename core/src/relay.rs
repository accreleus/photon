//! What each ICE server the control plane names will really be used as, and whether this client
//! uses it.
//!
//! The media stack has two ways to a TURN relay: UDP, and TCP. Neither carries TLS, whatever the
//! URL's scheme says: a `turns:` relay is reached over TCP with no TLS and no certificate check
//! (its default port, 5349, is all the scheme changes). The stream itself (video, audio, input)
//! stays encrypted end to end on every one of them. The network in between can read the relay
//! exchange, and also the addresses and the connection set-up: the ICE checks and the DTLS
//! handshake.
//!
//! So a relay's transport is named here from its URL and from what this client configured, never
//! from the media stack's statistics, which call every `turns:` relay `tls`. Where the relay in
//! use is not known, it is named by the least protected one it may be ([`RelaySummary::label`];
//! erratum on relay URLs, merged at 2936ae5c0, not yet pinned).
//!
//! [`classify`] reads one URL. [`IcePlan::new`] applies the policy ([`TcpRelays`]) to the served
//! list and yields exactly what the peer connections are given. Pure: it builds on every target.

use crate::player::IceServerConfig;

/// The transport between this client and a relay.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RelayTransport {
    Udp,
    /// TCP, without TLS.
    Tcp,
}

impl RelayTransport {
    fn parameter(self) -> &'static str {
        match self {
            RelayTransport::Udp => "udp",
            RelayTransport::Tcp => "tcp",
        }
    }
}

/// The schemes of RFC 7064 and RFC 7065.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IceScheme {
    Stun,
    Stuns,
    Turn,
    Turns,
}

impl IceScheme {
    fn parse(scheme: &str) -> Option<Self> {
        [Self::Stun, Self::Stuns, Self::Turn, Self::Turns]
            .into_iter()
            .find(|known| scheme.eq_ignore_ascii_case(known.name()))
    }

    pub fn name(self) -> &'static str {
        match self {
            IceScheme::Stun => "stun",
            IceScheme::Stuns => "stuns",
            IceScheme::Turn => "turn",
            IceScheme::Turns => "turns",
        }
    }

    pub fn is_relay(self) -> bool {
        matches!(self, IceScheme::Turn | IceScheme::Turns)
    }
}

/// One ICE server URL, read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IceUrl {
    pub scheme: IceScheme,
    /// The host as a URI writes it: an IPv6 address keeps its brackets.
    pub host: String,
    /// The port, when the URL names one.
    pub port: Option<u16>,
    /// The `transport` parameter, when the URL names one this client knows.
    pub parameter: Option<RelayTransport>,
}

/// Why a URL is not used at all. Never carries the URL: a served one may hold a credential.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum IceUrlError {
    #[error("not a stun: or turn: URL")]
    Scheme,
    #[error("no usable host")]
    Host,
    #[error("no usable port")]
    Port,
    #[error("an unknown or repeated transport parameter")]
    Transport,
}

/// Read one served ICE server URL: `scheme:host[:port][?transport=udp|tcp]` (RFC 7064, RFC 7065),
/// with the `scheme://host` spelling some servers send. Schemes and parameters match in any case,
/// and parameters other than `transport` are ignored.
///
/// Anything else is an error, not a guess: a URL is rebuilt from what was read here before the
/// media stack sees it, so the two cannot read it differently.
///
/// A `turn:` URL without a `transport` parameter names both transports to this client's media
/// stack ([`IceUrl::relays`]). A browser reads the same URL as UDP alone, so a server that means
/// to offer TCP to both has to say so.
pub fn classify(url: &str) -> Result<IceUrl, IceUrlError> {
    let (scheme, rest) = url.split_once(':').ok_or(IceUrlError::Scheme)?;
    let scheme = IceScheme::parse(scheme).ok_or(IceUrlError::Scheme)?;
    let rest = rest.strip_prefix("//").unwrap_or(rest);
    let (authority, query) = match rest.split_once('?') {
        Some((authority, query)) => (authority, Some(query)),
        None => (rest, None),
    };
    let (host, port) = match authority.strip_prefix('[') {
        Some(bracketed) => {
            let (address, after) = bracketed.split_once(']').ok_or(IceUrlError::Host)?;
            address
                .parse::<std::net::Ipv6Addr>()
                .map_err(|_| IceUrlError::Host)?;
            let port = match after {
                "" => None,
                after => Some(after.strip_prefix(':').ok_or(IceUrlError::Host)?),
            };
            (format!("[{address}]"), port)
        }
        None => {
            let (host, port) = match authority.split_once(':') {
                Some((host, port)) => (host, Some(port)),
                None => (authority, None),
            };
            let named = host
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_'));
            if host.is_empty() || !named {
                return Err(IceUrlError::Host);
            }
            (host.to_owned(), port)
        }
    };
    let port = port
        .map(|port| {
            Some(port)
                .filter(|port| port.bytes().all(|b| b.is_ascii_digit()))
                .and_then(|port| port.parse::<u16>().ok())
                .filter(|port| *port != 0)
                .ok_or(IceUrlError::Port)
        })
        .transpose()?;
    let mut parameter = None;
    for (name, value) in query
        .into_iter()
        .flat_map(|query| query.split('&'))
        .map(|pair| pair.split_once('=').unwrap_or((pair, "")))
    {
        if !name.eq_ignore_ascii_case("transport") {
            continue;
        }
        let named = [RelayTransport::Udp, RelayTransport::Tcp]
            .into_iter()
            .find(|known| value.eq_ignore_ascii_case(known.parameter()));
        if named.is_none() || parameter.is_some() {
            return Err(IceUrlError::Transport);
        }
        parameter = named;
    }
    Ok(IceUrl {
        scheme,
        host,
        port,
        parameter,
    })
}

impl IceUrl {
    /// The transports the media stack would reach this relay over, each one its own entry:
    /// both for a `turn:` URL that names none, TCP for every `turns:` URL. Empty for STUN.
    pub fn relays(&self) -> &'static [RelayTransport] {
        match (self.scheme, self.parameter) {
            (IceScheme::Stun | IceScheme::Stuns, _) => &[],
            (IceScheme::Turns, _) => &[RelayTransport::Tcp],
            (IceScheme::Turn, Some(RelayTransport::Udp)) => &[RelayTransport::Udp],
            (IceScheme::Turn, Some(RelayTransport::Tcp)) => &[RelayTransport::Tcp],
            (IceScheme::Turn, None) => &[RelayTransport::Udp, RelayTransport::Tcp],
        }
    }

    fn authority(&self) -> String {
        match self.port {
            Some(port) => format!("{}:{port}", self.host),
            None => self.host.clone(),
        }
    }

    /// The URI the media stack is given for one of [`Self::relays`], with the credentials
    /// escaped into it.
    fn relay_uri(&self, transport: RelayTransport, server: &IceServerConfig) -> Option<String> {
        let mut uri = url::Url::parse(&format!(
            "{}://{}?transport={}",
            self.scheme.name(),
            self.authority(),
            transport.parameter()
        ))
        .ok()?;
        // Percent-encoded by the setters, so a credential containing `@`, `:` or `/` cannot
        // change how the URI is read back.
        uri.set_username(server.username.as_deref().unwrap_or(""))
            .ok()?;
        uri.set_password(server.credential.as_deref()).ok()?;
        Some(uri.into())
    }
}

/// Why relays over TCP are not used.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TcpRelaysOff {
    /// This build's media runtime.
    Runtime,
    /// The person's "Use relays over TCP" setting.
    Setting,
}

/// This client uses relays over TCP with this libnice or a newer one.
const TCP_RELAYS_SINCE: [u32; 3] = [0, 1, 24];

/// Whether this client uses relays over TCP.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TcpRelays {
    /// The loaded libnice's version, `None` when it cannot be told (relays over TCP are
    /// then not used).
    pub libnice: Option<[u32; 3]>,
    /// The person's setting.
    pub allowed: bool,
}

impl TcpRelays {
    /// Why they are not used, or `None` when they are. The runtime comes first: turning the
    /// setting on would change nothing there.
    pub fn off(self) -> Option<TcpRelaysOff> {
        if self
            .libnice
            .is_none_or(|version| version < TCP_RELAYS_SINCE)
        {
            Some(TcpRelaysOff::Runtime)
        } else if !self.allowed {
            Some(TcpRelaysOff::Setting)
        } else {
            None
        }
    }
}

/// `major.minor.patch` of a libnice version string, or `None` when it is written any other way.
/// A fourth component (a development build after `patch`) is accepted and dropped.
pub fn libnice_version(text: &str) -> Option<[u32; 3]> {
    let parts = text
        .split('.')
        .map(|part| {
            (!part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
                .then(|| part.parse::<u32>().ok())
                .flatten()
        })
        .collect::<Option<Vec<u32>>>()?;
    match parts[..] {
        [major, minor, patch] | [major, minor, patch, _] => Some([major, minor, patch]),
        _ => None,
    }
}

/// The relays a session was configured with, for its connection details.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct RelaySummary {
    /// Relays configured over UDP.
    pub udp: usize,
    /// Relays configured over TCP.
    pub tcp: usize,
    /// Served relays over TCP were left out, and why.
    pub skipped: Option<TcpRelaysOff>,
}

impl RelaySummary {
    /// The relay in use, for a person: by the least protected transport it may be reached over,
    /// since which of several configured relays carries the session is not known (erratum on relay
    /// URLs, merged at 2936ae5c0, not yet pinned). It claims nothing about what else the network
    /// can see.
    pub fn label(self) -> &'static str {
        if self.udp > 0 && self.tcp == 0 {
            "relay (UDP)"
        } else {
            "relay (TCP, not TLS-protected; media remains encrypted)"
        }
    }

    /// This and the relays `added` later.
    pub fn with(self, added: Self) -> Self {
        Self {
            udp: self.udp.max(added.udp),
            tcp: self.tcp.max(added.tcp),
            skipped: added.skipped.or(self.skipped),
        }
    }
}

/// The kind of path a peer connection's media takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IcePath {
    /// Between this device and the host, through no relay.
    Direct,
    /// Through one of the relays this client was given.
    Relay,
    /// Through a relay the host allocated; how the host reaches it is not known here.
    HostRelay,
}

/// How the current or last session reaches its host ([`crate::player::PlayerState::connection`]).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ConnectionDetails {
    /// The video's path, once known. `None` for a session over WebTransport.
    pub path: Option<IcePath>,
    pub relays: RelaySummary,
    /// The session ended because its connection could not be made, or was lost and not regained.
    pub failed: bool,
}

/// One relay the peer connections are given. Holds the credentials; its `Debug` does not.
#[derive(Clone, PartialEq, Eq)]
pub struct PlannedRelay {
    pub uri: String,
    pub transport: RelayTransport,
}

impl std::fmt::Debug for PlannedRelay {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PlannedRelay")
            .field("uri", &"[redacted]")
            .field("transport", &self.transport)
            .finish()
    }
}

/// What the peer connections are given for a served ICE server list.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct IcePlan {
    /// The first usable STUN server, `stun://host[:port]`: the media stack takes one.
    pub stun: Option<String>,
    pub relays: Vec<PlannedRelay>,
    pub summary: RelaySummary,
    /// One line per served URL for the diagnostic log: its class and what was decided, without
    /// its host, username or credential.
    pub log: Vec<String>,
}

impl IcePlan {
    pub fn new(servers: &[IceServerConfig], tcp: TcpRelays) -> Self {
        let mut plan = IcePlan::default();
        for (server_index, server) in servers.iter().enumerate() {
            for (url_index, raw) in server.urls.iter().enumerate() {
                let place = format!("ICE server {}.{}", server_index + 1, url_index + 1);
                let line = match classify(raw) {
                    Err(error) => format!("{place}: skipped: {error}"),
                    Ok(url) if !url.scheme.is_relay() => plan.add_stun(&url, &place),
                    Ok(url) => plan.add_relays(&url, server, tcp, &place),
                };
                plan.log.push(line);
            }
        }
        plan
    }

    fn add_stun(&mut self, url: &IceUrl, place: &str) -> String {
        let used = self.stun.is_none();
        if used {
            // One scheme whatever the URL said: the media stack has no other for STUN.
            self.stun = Some(format!("stun://{}", url.authority()));
        }
        format!(
            "{place}: {} -> {}",
            url.scheme.name(),
            if used {
                "used"
            } else {
                "not used (one STUN server is enough)"
            }
        )
    }

    fn add_relays(
        &mut self,
        url: &IceUrl,
        server: &IceServerConfig,
        tcp: TcpRelays,
        place: &str,
    ) -> String {
        let decisions: Vec<&str> = url
            .relays()
            .iter()
            .map(|&transport| {
                let off = tcp.off().filter(|_| transport == RelayTransport::Tcp);
                if let Some(off) = off {
                    self.summary.skipped = Some(off);
                    return match off {
                        TcpRelaysOff::Runtime => "TCP relay skipped (media runtime)",
                        TcpRelaysOff::Setting => "TCP relay skipped (setting)",
                    };
                }
                let Some(uri) = url.relay_uri(transport, server) else {
                    return "skipped: it cannot be written as a relay URI";
                };
                if self.relays.iter().any(|known| known.uri == uri) {
                    return "already configured";
                }
                self.relays.push(PlannedRelay { uri, transport });
                match transport {
                    RelayTransport::Udp => {
                        self.summary.udp += 1;
                        "UDP relay used"
                    }
                    RelayTransport::Tcp => {
                        self.summary.tcp += 1;
                        "TCP relay used (not TLS-protected)"
                    }
                }
            })
            .collect();
        format!(
            "{place}: {} transport={} -> {}",
            url.scheme.name(),
            url.parameter.map_or("unset", RelayTransport::parameter),
            decisions.join(", ")
        )
    }
}

#[cfg(test)]
mod tests {
    use super::RelayTransport::{Tcp, Udp};
    use super::*;

    const NEW: Option<[u32; 3]> = Some([0, 1, 24]);
    const OLD: Option<[u32; 3]> = Some([0, 1, 23]);

    fn policy(libnice: Option<[u32; 3]>, allowed: bool) -> TcpRelays {
        TcpRelays { libnice, allowed }
    }

    fn server(urls: &[&str]) -> IceServerConfig {
        IceServerConfig {
            urls: urls.iter().map(|url| (*url).to_owned()).collect(),
            username: Some("relay-user".into()),
            credential: Some("s3cret/with@odd:chars".into()),
        }
    }

    #[test]
    fn every_scheme_and_transport_is_named_for_what_it_will_be() {
        use IceScheme::{Stun, Stuns, Turn, Turns};
        type Row = (
            &'static str,
            IceScheme,
            &'static str,
            Option<u16>,
            &'static [RelayTransport],
        );
        let table: &[Row] = &[
            ("stun:h.example", Stun, "h.example", None, &[]),
            ("stun:h.example:19302", Stun, "h.example", Some(19302), &[]),
            ("stuns:h.example", Stuns, "h.example", None, &[]),
            ("turn:h.example", Turn, "h.example", None, &[Udp, Tcp]),
            (
                "turn:h.example:3478",
                Turn,
                "h.example",
                Some(3478),
                &[Udp, Tcp],
            ),
            (
                "turn:h.example?transport=udp",
                Turn,
                "h.example",
                None,
                &[Udp],
            ),
            (
                "turn:h.example:80?transport=tcp",
                Turn,
                "h.example",
                Some(80),
                &[Tcp],
            ),
            ("turns:h.example", Turns, "h.example", None, &[Tcp]),
            (
                "turns:h.example:443?transport=tcp",
                Turns,
                "h.example",
                Some(443),
                &[Tcp],
            ),
            // `turns:` is TCP whatever it asks for.
            (
                "turns:h.example?transport=udp",
                Turns,
                "h.example",
                None,
                &[Tcp],
            ),
            // The spelling with slashes, and any case.
            (
                "turn://h.example:3478",
                Turn,
                "h.example",
                Some(3478),
                &[Udp, Tcp],
            ),
            (
                "TURN:H.example?Transport=UDP",
                Turn,
                "H.example",
                None,
                &[Udp],
            ),
            (
                "TuRnS:h.example?TRANSPORT=Tcp",
                Turns,
                "h.example",
                None,
                &[Tcp],
            ),
            // Other parameters do not count.
            (
                "turn:h.example?x=1&transport=tcp&y",
                Turn,
                "h.example",
                None,
                &[Tcp],
            ),
            (
                "turn:h.example?ttl=60",
                Turn,
                "h.example",
                None,
                &[Udp, Tcp],
            ),
            ("turn:h.example?", Turn, "h.example", None, &[Udp, Tcp]),
            // Addresses.
            (
                "turn:192.0.2.7:3478?transport=udp",
                Turn,
                "192.0.2.7",
                Some(3478),
                &[Udp],
            ),
            (
                "turn:[2001:db8::7]:3478",
                Turn,
                "[2001:db8::7]",
                Some(3478),
                &[Udp, Tcp],
            ),
            ("turns:[2001:db8::7]", Turns, "[2001:db8::7]", None, &[Tcp]),
        ];
        for (raw, scheme, host, port, relays) in table {
            let url = classify(raw).unwrap_or_else(|error| panic!("{raw}: {error}"));
            assert_eq!(
                (url.scheme, url.host.as_str(), url.port, url.relays()),
                (*scheme, *host, *port, *relays),
                "{raw}"
            );
        }
    }

    #[test]
    fn a_malformed_url_is_an_error() {
        use IceUrlError::{Host, Port, Scheme, Transport};
        for (raw, error) in [
            ("", Scheme),
            ("turn", Scheme),
            ("h.example:3478", Scheme),
            ("http://h.example", Scheme),
            (" turn:h.example", Scheme),
            ("turn:", Host),
            ("turn://", Host),
            ("turn:///h.example", Host),
            ("turn::3478", Host),
            ("turn:?transport=udp", Host),
            ("turn:h example", Host),
            ("turn:user:pass@h.example", Port),
            ("turn:user@h.example", Host),
            ("turn:h.example/path", Host),
            ("turn:h.example#x", Host),
            ("turn:h%2eexample", Host),
            ("turn:2001:db8::7", Port),
            ("turn:[2001:db8::7", Host),
            ("turn:[h.example]", Host),
            ("turn:[2001:db8::7]3478", Host),
            ("turn:h.example:", Port),
            ("turn:h.example:0", Port),
            ("turn:h.example:65536", Port),
            ("turn:h.example:+80", Port),
            ("turn:h.example:80/x", Port),
            ("turn:h.example?transport=", Transport),
            ("turn:h.example?transport", Transport),
            ("turn:h.example?transport=tls", Transport),
            ("turn:h.example?transport=udp ", Transport),
            ("turn:h.example?transport=udp&transport=tcp", Transport),
            ("turn:h.example?transport=udp&Transport=udp", Transport),
        ] {
            assert_eq!(classify(raw), Err(error), "{raw:?}");
        }
    }

    #[test]
    fn libnice_versions_parse_or_count_as_unknown() {
        for (text, version) in [
            ("0.1.24", Some([0, 1, 24])),
            ("0.1.23.1", Some([0, 1, 23])),
            ("1.0.0", Some([1, 0, 0])),
            ("", None),
            ("0.1", None),
            ("0.1.24-rc1", None),
            ("0.1.x", None),
            ("0..24", None),
            ("0.1.24.1.1", None),
            ("unknown", None),
        ] {
            assert_eq!(libnice_version(text), version, "{text:?}");
        }
    }

    #[test]
    fn the_policy_for_each_runtime_and_setting() {
        use TcpRelaysOff::{Runtime, Setting};
        for (libnice, allowed, off) in [
            (OLD, true, Some(Runtime)),
            (OLD, false, Some(Runtime)),
            (None, true, Some(Runtime)),
            (None, false, Some(Runtime)),
            (NEW, true, None),
            (NEW, false, Some(Setting)),
            (Some([0, 1, 25]), true, None),
            (Some([0, 2, 0]), true, None),
            (Some([1, 0, 0]), true, None),
        ] {
            assert_eq!(policy(libnice, allowed).off(), off, "{libnice:?} {allowed}");
        }
    }

    #[test]
    fn a_plan_uses_what_the_policy_allows() {
        let servers = [server(&[
            "stun:h.example:3478",
            "stun:other.example",
            "turn:h.example:3478",
            "turn:h.example:3479?transport=udp",
            "turn:h.example:3480?transport=tcp",
            "turns:h.example",
            "turn:h.example:nonsense",
        ])];
        let user = "relay-user:s3cret%2Fwith%40odd%3Achars";
        let udp = [
            format!("turn://{user}@h.example:3478?transport=udp"),
            format!("turn://{user}@h.example:3479?transport=udp"),
        ];
        let uris = |plan: &IcePlan| {
            plan.relays
                .iter()
                .map(|relay| relay.uri.clone())
                .collect::<Vec<_>>()
        };

        // A bare `turn:` URL is two entries, one per transport.
        let plan = IcePlan::new(&servers, policy(NEW, true));
        assert_eq!(plan.stun.as_deref(), Some("stun://h.example:3478"));
        assert_eq!(
            uris(&plan),
            [
                udp[0].clone(),
                format!("turn://{user}@h.example:3478?transport=tcp"),
                udp[1].clone(),
                format!("turn://{user}@h.example:3480?transport=tcp"),
                format!("turns://{user}@h.example?transport=tcp"),
            ]
        );
        assert_eq!(
            plan.summary,
            RelaySummary {
                udp: 2,
                tcp: 3,
                skipped: None
            }
        );

        // Without TCP, only the UDP entries are left, whichever reason it is.
        for (tcp, off) in [
            (policy(OLD, true), TcpRelaysOff::Runtime),
            (policy(None, true), TcpRelaysOff::Runtime),
            (policy(NEW, false), TcpRelaysOff::Setting),
        ] {
            let plan = IcePlan::new(&servers, tcp);
            assert_eq!(uris(&plan), udp, "{tcp:?}");
            assert_eq!(
                plan.summary,
                RelaySummary {
                    udp: 2,
                    tcp: 0,
                    skipped: Some(off)
                },
                "{tcp:?}"
            );
            assert_eq!(plan.stun.as_deref(), Some("stun://h.example:3478"));
        }

        // Nothing over TCP served: nothing was skipped.
        let udp_only = [server(&["turn:h.example?transport=udp"])];
        assert_eq!(
            IcePlan::new(&udp_only, policy(OLD, false)).summary.skipped,
            None
        );
        assert_eq!(IcePlan::new(&[], policy(OLD, true)), IcePlan::default());
        // The same relay named twice is configured once.
        let twice = [server(&["turn:h.example", "turn:h.example?transport=udp"])];
        assert_eq!(IcePlan::new(&twice, policy(NEW, true)).relays.len(), 2);
    }

    #[test]
    fn a_relay_without_credentials_and_an_ipv6_one_are_written_as_uris() {
        let bare = IceServerConfig {
            urls: vec!["turn:[2001:db8::7]:3478?transport=udp".into()],
            username: None,
            credential: None,
        };
        assert_eq!(
            IcePlan::new(&[bare], policy(NEW, true)).relays[0].uri,
            "turn://[2001:db8::7]:3478?transport=udp"
        );
    }

    #[test]
    fn the_log_names_each_class_and_decision_and_no_secret() {
        let servers = [
            server(&["stun:h.example", "turn:h.example", "turns:h.example"]),
            server(&[
                "turn:relay-user:s3cret@h.example",
                "turn:h.example?transport=udp",
            ]),
        ];
        let plan = IcePlan::new(&servers, policy(OLD, true));
        assert_eq!(
            plan.log,
            [
                "ICE server 1.1: stun -> used",
                "ICE server 1.2: turn transport=unset -> UDP relay used, TCP relay skipped (media runtime)",
                "ICE server 1.3: turns transport=unset -> TCP relay skipped (media runtime)",
                "ICE server 2.1: skipped: no usable port",
                "ICE server 2.2: turn transport=udp -> already configured",
            ]
        );
        let rendered = format!("{plan:?} {:?} {servers:?}", plan.log);
        for secret in ["relay-user", "s3cret"] {
            assert!(!rendered.contains(secret), "{secret} in {rendered}");
        }
    }
}
