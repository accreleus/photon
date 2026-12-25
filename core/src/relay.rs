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
//! So a relay is named here `UDP` or `TCP, not TLS-protected`, never by its scheme. The media stack
//! says which of the two carries the session ([`IcePath::Relay`]); where it does not, the relay is
//! named by the least protected one it may be ([`RelaySummary::label`]; erratum on relay URLs,
//! merged at 2936ae5c0, not yet pinned).
//!
//! [`classify`] reads one URL. [`IcePlan::new`] applies the policy ([`TcpRelays`]) to the served
//! list and yields exactly what the peer connections are given; [`BrowserIce::new`] is the same
//! for a browser, which connects by its own rules. Pure: it builds on every target.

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
#[derive(Clone, PartialEq, Eq)]
pub struct IceUrl {
    pub scheme: IceScheme,
    /// The host as a URI writes it: an IPv6 address keeps its brackets.
    pub host: String,
    /// The port, when the URL names one.
    pub port: Option<u16>,
    /// The `transport` parameter, when the URL names one this client knows.
    pub parameter: Option<RelayTransport>,
}

/// Its class, not its host.
impl std::fmt::Debug for IceUrl {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("IceUrl")
            .field("scheme", &self.scheme)
            .field("port", &self.port)
            .field("parameter", &self.parameter)
            .finish_non_exhaustive()
    }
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

    /// The server named a relay over TCP itself: `transport=tcp`, or the `turns:` scheme. A bare
    /// `turn:` URL names none; a browser would use it over UDP alone.
    fn names_tcp(&self) -> bool {
        self.scheme == IceScheme::Turns
            || (self.scheme == IceScheme::Turn && self.parameter == Some(RelayTransport::Tcp))
    }

    /// The URL as RFC 7064 and RFC 7065 write it, with what was read here and nothing else. A
    /// `stun:` URL has no parameters.
    fn standard(&self) -> String {
        let query = self
            .parameter
            .filter(|_| self.scheme.is_relay())
            .map(|transport| format!("?transport={}", transport.parameter()))
            .unwrap_or_default();
        format!("{}:{}{query}", self.scheme.name(), self.authority())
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
        // change how the URI is read back. They leave a `%` alone, and the media stack decodes
        // what follows one, so that is encoded first.
        let whole = |field: &Option<String>| field.as_deref().unwrap_or("").replace('%', "%25");
        uri.set_username(&whole(&server.username)).ok()?;
        uri.set_password(Some(&whole(&server.credential))).ok()?;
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

/// What the server gave that is all of no use: malformed, relays without a login, or refused by the
/// media stack.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Unusable {
    /// Every relay it named, whatever became of a STUN server beside them.
    Relays,
    /// Every address it gave, none of which named a relay.
    Addresses,
}

/// The relays a session was configured with, for its connection details.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct RelaySummary {
    /// Relays configured over UDP.
    pub udp: usize,
    /// Relays configured over TCP.
    pub tcp: usize,
    /// Relays the server named as TCP were left out, and why.
    pub skipped: Option<TcpRelaysOff>,
    /// What the server gave and is of no use at all.
    pub unusable: Option<Unusable>,
}

impl RelaySummary {
    /// The relay in use, for a person. `over` is the transport the media stack says it is reached
    /// over; without it, the least protected one configured is named (erratum on relay URLs, merged
    /// at 2936ae5c0, not yet pinned). UDP is named only where a relay over UDP was configured. It
    /// claims nothing about what else the network can see.
    pub fn label(self, over: Option<RelayTransport>) -> &'static str {
        let udp = match over {
            Some(transport) => transport == RelayTransport::Udp,
            None => self.tcp == 0,
        };
        if udp && self.udp > 0 {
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
            unusable: self.unusable.and(added.unusable),
        }
    }
}

/// The kind of path a peer connection's media takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IcePath {
    /// Between this device and the host, through no relay.
    Direct,
    /// Through one of the relays this client was given, over this transport when the media stack
    /// tells.
    Relay(Option<RelayTransport>),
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
#[derive(Clone, Default, PartialEq, Eq)]
pub struct IcePlan {
    /// The first usable STUN server, `stun://host[:port]`: the media stack takes one.
    pub stun: Option<String>,
    pub relays: Vec<PlannedRelay>,
    pub summary: RelaySummary,
    /// One line per served URL for the diagnostic log: its class and what was decided, without
    /// its host, username or credential.
    pub log: Vec<String>,
}

/// What the session was given by kind and count: no address of any server.
impl std::fmt::Debug for IcePlan {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("IcePlan")
            .field("stun", &self.stun.is_some())
            .field("relays", &self.relays)
            .field("summary", &self.summary)
            .finish_non_exhaustive()
    }
}

/// A relay takes both, and neither a browser nor the media stack takes a relay without them.
fn has_login(server: &IceServerConfig) -> bool {
    [&server.username, &server.credential]
        .into_iter()
        .all(|field| field.as_deref().is_some_and(|text| !text.is_empty()))
}

const NO_LOGIN: &str = "a relay without a login";

impl Unusable {
    /// For the list `served`, of which something is `left` or not: a relay, a STUN server.
    fn of(served: &[IceServerConfig], relay_left: bool, stun_left: bool) -> Option<Self> {
        let mut urls = served.iter().flat_map(|server| &server.urls).peekable();
        let any = urls.peek().is_some();
        // By its scheme, for an address that cannot be read has no more to go by.
        let relays = urls.any(|url| {
            url.split_once(':')
                .and_then(|(scheme, _)| IceScheme::parse(scheme))
                .is_some_and(IceScheme::is_relay)
        });
        if relays {
            (!relay_left).then_some(Unusable::Relays)
        } else {
            (any && !stun_left).then_some(Unusable::Addresses)
        }
    }
}

/// libnice takes this many relays for a component and refuses the rest (`agent/agent.c:3317` in
/// 0.1.24), without a word to `webrtcbin`'s caller.
const MAX_RELAYS: usize = 8;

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
        // Relays left out by the policy have their own word ([`RelaySummary::skipped`]).
        let relay_left = !plan.relays.is_empty() || plan.summary.skipped.is_some();
        plan.summary.unusable = Unusable::of(servers, relay_left, plan.stun.is_some());
        plan
    }

    /// Keep the relays `accepted` takes: what the media stack refuses is not there to be used, and
    /// does not count in the summary.
    pub fn keep_relays(&mut self, accepted: impl FnMut(&PlannedRelay) -> bool) {
        let planned = self.relays.len();
        self.relays.retain(accepted);
        if planned > 0 && self.relays.is_empty() && self.summary.skipped.is_none() {
            self.summary.unusable = Some(Unusable::Relays);
        }
        let over = |transport| {
            self.relays
                .iter()
                .filter(|relay| relay.transport == transport)
                .count()
        };
        (self.summary.udp, self.summary.tcp) =
            (over(RelayTransport::Udp), over(RelayTransport::Tcp));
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
        if !has_login(server) {
            return format!("{place}: skipped: {NO_LOGIN}");
        }
        let decisions: Vec<&str> = url
            .relays()
            .iter()
            .map(|&transport| {
                let off = tcp.off().filter(|_| transport == RelayTransport::Tcp);
                if let Some(off) = off {
                    // The other half of a bare `turn:` URL is this client's own reading of it:
                    // its relay is in use over UDP, and nothing the server named was left out.
                    if url.names_tcp() {
                        self.summary.skipped = Some(off);
                    }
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
                if self.relays.len() == MAX_RELAYS {
                    return "not used (the media stack takes 8 relays)";
                }
                self.relays.push(PlannedRelay { uri, transport });
                match transport {
                    RelayTransport::Udp => {
                        self.summary.udp += 1;
                        "UDP relay"
                    }
                    RelayTransport::Tcp => {
                        self.summary.tcp += 1;
                        "TCP relay (not TLS-protected)"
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

/// What a browser's peer connections are given for a served ICE server list.
///
/// A browser refuses the whole list, and with it the connection, over one address it cannot read
/// or one relay without a login. So those are left out here, and the rest is written as the RFCs
/// have it. How a browser reaches a relay (`turn:` without a transport, `turns:`) is its own
/// business, and [`TcpRelays`] does not apply to it.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct BrowserIce {
    pub servers: Vec<IceServerConfig>,
    /// Counts nothing, since the browser does not say what it uses.
    pub summary: RelaySummary,
    /// One line per address left out: why, without the address.
    pub log: Vec<String>,
}

impl BrowserIce {
    pub fn new(served: &[IceServerConfig]) -> Self {
        let mut ice = BrowserIce::default();
        let (mut relay_left, mut stun_left) = (false, false);
        for (server_index, server) in served.iter().enumerate() {
            let mut urls = Vec::new();
            for (url_index, raw) in server.urls.iter().enumerate() {
                let left_out = match classify(raw) {
                    Ok(url) if url.scheme.is_relay() && !has_login(server) => NO_LOGIN.to_owned(),
                    Ok(url) => {
                        relay_left |= url.scheme.is_relay();
                        stun_left |= !url.scheme.is_relay();
                        urls.push(url.standard());
                        continue;
                    }
                    Err(error) => error.to_string(),
                };
                ice.log.push(format!(
                    "ICE server {}.{}: skipped: {left_out}",
                    server_index + 1,
                    url_index + 1
                ));
            }
            // An entry without an address is refused like a malformed one.
            if !urls.is_empty() {
                ice.servers.push(IceServerConfig {
                    urls,
                    ..server.clone()
                });
            }
        }
        ice.summary.unusable = Unusable::of(served, relay_left, stun_left);
        ice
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
                ..Default::default()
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
                    skipped: Some(off),
                    ..Default::default()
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

    /// Only a relay the server itself named as TCP is said to be left out. A bare `turn:` URL is in
    /// use over UDP, whatever the runtime or the setting.
    #[test]
    fn a_bare_turn_url_leaves_nothing_out() {
        for (url, named) in [
            ("turn:h.example", false),
            ("turn:h.example:3478?ttl=60", false),
            ("turn:h.example?transport=udp", false),
            ("turn:h.example?transport=tcp", true),
            ("turns:h.example", true),
            ("turns:h.example?transport=udp", true),
            ("stun:h.example?transport=tcp", false),
        ] {
            for (tcp, off) in [
                (policy(OLD, true), TcpRelaysOff::Runtime),
                (policy(NEW, false), TcpRelaysOff::Setting),
            ] {
                let summary = IcePlan::new(&[server(&[url])], tcp).summary;
                assert_eq!(summary.skipped, named.then_some(off), "{url} {tcp:?}");
                assert_eq!(summary.tcp, 0, "{url}");
            }
        }
    }

    /// The transport the media stack reports names the relay; without one, or where it does not
    /// fit what was configured, the least protected name does.
    #[test]
    fn a_relay_is_named_by_the_transport_in_use() {
        const TCP: &str = "relay (TCP, not TLS-protected; media remains encrypted)";
        const UDP: &str = "relay (UDP)";
        for (udp, tcp, over, label) in [
            (1, 1, Some(Udp), UDP),
            (1, 1, Some(Tcp), TCP),
            (1, 1, None, TCP),
            (2, 0, None, UDP),
            (2, 0, Some(Udp), UDP),
            (2, 0, Some(Tcp), TCP),
            (0, 1, None, TCP),
            (0, 1, Some(Udp), TCP),
            (0, 0, None, TCP),
        ] {
            let summary = RelaySummary {
                udp,
                tcp,
                ..Default::default()
            };
            assert_eq!(summary.label(over), label, "{udp} {tcp} {over:?}");
        }
    }

    /// Relays that are all of no use are said to be, malformed or without a login, and with a
    /// working STUN server beside them too. So is a list that names no relay and has nothing of use.
    /// One usable relay, an empty list, and relays the policy left out are not.
    #[test]
    fn a_list_with_no_relay_of_use_says_so() {
        use Unusable::{Addresses, Relays};
        let malformed = "turn:h.example:nonsense";
        for (urls, login, unusable) in [
            (vec![malformed, "http://h.example", ""], true, Some(Relays)),
            (
                vec!["turn:h.example", "turns:h.example"],
                false,
                Some(Relays),
            ),
            (vec![malformed, "turn:h.example"], false, Some(Relays)),
            (
                vec!["turn:h.example", "stun:h.example"],
                false,
                Some(Relays),
            ),
            (vec!["stun:h.example", malformed], true, Some(Relays)),
            (vec!["stun:h.example:nonsense"], true, Some(Addresses)),
            (vec!["http://h.example", ""], true, Some(Addresses)),
            (vec!["stun:h.example", "http://h.example"], true, None),
            (vec![malformed, "turn:h.example"], true, None),
            (vec![malformed, "turns:h.example"], true, None),
            (vec!["stun:h.example"], false, None),
            (vec![], true, None),
        ] {
            // One server each, so that a useless one beside a usable one is covered too.
            let servers: Vec<_> = urls
                .iter()
                .map(|&url| IceServerConfig {
                    username: login.then(|| "alice".into()),
                    ..server(&[url])
                })
                .collect();
            let plan = IcePlan::new(&servers, policy(OLD, true));
            assert_eq!(plan.summary.unusable, unusable, "{urls:?} {login}");
            assert_eq!(plan.log.len(), urls.len());
            let browser = BrowserIce::new(&servers);
            assert_eq!(browser.summary.unusable, unusable, "{urls:?} {login}");
        }
        // Servers are only ever added to a session: one list of use is enough.
        let bad = RelaySummary {
            unusable: Some(Relays),
            ..Default::default()
        };
        assert_eq!(bad.with(bad).unusable, Some(Relays));
        assert_eq!(bad.with(RelaySummary::default()).unusable, None);
        assert_eq!(RelaySummary::default().with(bad).unusable, None);
    }

    /// libnice takes eight relays, so no more are planned or counted.
    #[test]
    fn no_more_relays_are_planned_than_the_media_stack_takes() {
        let urls: Vec<String> = (0..6).map(|n| format!("turn:h{n}.example")).collect();
        let urls: Vec<&str> = urls.iter().map(String::as_str).collect();
        let plan = IcePlan::new(&[server(&urls)], policy(NEW, true));
        assert_eq!((plan.summary.udp, plan.summary.tcp), (4, 4));
        assert_eq!(plan.relays.len(), 8);
        assert!(
            plan.log[4].ends_with("not used (the media stack takes 8 relays)"),
            "{:?}",
            plan.log
        );
        let udp = IcePlan::new(&[server(&urls)], policy(OLD, true));
        assert_eq!((udp.summary.udp, udp.summary.tcp), (6, 0));
    }

    /// What the media stack refuses is not counted.
    #[test]
    fn a_refused_relay_does_not_count() {
        let servers = [server(&["turn:h.example", "turns:h.example"])];
        let mut plan = IcePlan::new(&servers, policy(NEW, true));
        assert_eq!((plan.summary.udp, plan.summary.tcp), (1, 2));
        plan.keep_relays(|relay| !relay.uri.starts_with("turns:"));
        assert_eq!((plan.summary.udp, plan.summary.tcp), (1, 1));
        plan.keep_relays(|relay| relay.transport == Tcp);
        assert_eq!((plan.summary.udp, plan.summary.tcp), (0, 1));
        assert_eq!(plan.relays.len(), 1);
        assert_eq!(plan.summary.unusable, None);
        plan.keep_relays(|_| false);
        assert_eq!(plan.summary.unusable, Some(Unusable::Relays));
        // Nothing planned, nothing refused: an empty list stays one.
        let mut none = IcePlan::default();
        none.keep_relays(|_| false);
        assert_eq!(none.summary.unusable, None);
    }

    /// A browser is given the addresses that can be read, in the RFCs' own spelling, and every
    /// relay as the server named it.
    #[test]
    fn a_browser_is_given_only_what_it_can_read() {
        let served = [
            server(&[
                "stun:h.example:3478?transport=udp",
                "turn:h.example:nonsense",
                "turn:h.example",
                "TURN://h.example:80?Transport=TCP&ttl=60",
                "turns:[2001:db8::7]:443",
                "turns:h.example?transport=udp",
            ]),
            server(&["http://h.example"]),
            IceServerConfig {
                urls: vec!["turn:h.example".into(), "stun:other.example".into()],
                username: Some("relay-user".into()),
                credential: Some(String::new()),
            },
            IceServerConfig {
                urls: Vec::new(),
                username: None,
                credential: None,
            },
        ];
        let ice = BrowserIce::new(&served);
        let urls: Vec<_> = ice.servers.iter().map(|server| &server.urls[..]).collect();
        assert_eq!(
            urls,
            [
                &[
                    "stun:h.example:3478",
                    "turn:h.example",
                    "turn:h.example:80?transport=tcp",
                    "turns:[2001:db8::7]:443",
                    "turns:h.example?transport=udp",
                ][..],
                &["stun:other.example"][..],
            ]
        );
        assert_eq!(ice.servers[0].username, served[0].username);
        assert_eq!(ice.servers[0].credential, served[0].credential);
        assert_eq!(
            ice.log,
            [
                "ICE server 1.2: skipped: no usable port",
                "ICE server 2.1: skipped: not a stun: or turn: URL",
                "ICE server 3.1: skipped: a relay without a login",
            ]
        );
        assert_eq!(ice.summary, RelaySummary::default());
    }

    /// A credential reaches the media stack whole: what it decodes from the URI is what was served.
    #[test]
    fn a_relay_uri_carries_an_ipv6_host_and_any_credential() {
        let relay = IceServerConfig {
            urls: vec!["turn:[2001:db8::7]:3478?transport=udp".into()],
            username: Some("50%41".into()),
            credential: Some("a%41%zz%/@:é".into()),
        };
        let uri = &IcePlan::new(std::slice::from_ref(&relay), policy(NEW, true)).relays[0].uri;
        let (login, rest) = uri
            .strip_prefix("turn://")
            .and_then(|uri| uri.split_once('@'))
            .unwrap();
        assert_eq!(rest, "[2001:db8::7]:3478?transport=udp");
        let (username, credential) = login.split_once(':').unwrap();
        let decoded = |text: &str| {
            let field = format!("x={text}");
            let (_, value) = url::form_urlencoded::parse(field.as_bytes())
                .next()
                .unwrap();
            value.into_owned()
        };
        assert_eq!(Some(decoded(username)), relay.username);
        assert_eq!(Some(decoded(credential)), relay.credential);
    }

    #[test]
    fn a_read_url_prints_without_its_host() {
        let printed = format!("{:?}", classify("turn:h.example:3478"));
        assert!(!printed.contains("h.example"), "{printed}");
        assert!(printed.contains("3478"), "{printed}");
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
                "ICE server 1.2: turn transport=unset -> UDP relay, TCP relay skipped (media runtime)",
                "ICE server 1.3: turns transport=unset -> TCP relay skipped (media runtime)",
                "ICE server 2.1: skipped: no usable port",
                "ICE server 2.2: turn transport=udp -> already configured",
            ]
        );
        let rendered = format!("{plan:?} {:?} {servers:?}", plan.log);
        for secret in ["relay-user", "s3cret", "h.example"] {
            assert!(!rendered.contains(secret), "{secret} in {rendered}");
        }
    }
}
