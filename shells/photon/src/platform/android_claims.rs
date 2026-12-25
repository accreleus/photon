//! What a debug run on the fake engine may claim to decode, and to whom: a server on this machine
//! (`fake-quasar`, through the build script's port forward) and nobody else. The app keeps its
//! servers and its device key between runs, so such a run may open a real server too, which would
//! plan a stream from decoders this app does not have. Nothing here is Android's, so it is tested on
//! any host.

use std::cell::Cell;
use std::net::IpAddr;
use std::rc::Rc;

use quasar_client_core::media_candidate::TrustPolicy;

use crate::model::platform::RuntimeFactory;
use crate::runtime::Runtime;

/// Whether decoders may be claimed now. Clones follow the same server.
#[derive(Debug, Clone, Default)]
pub struct Claims {
    opted_in: bool,
    /// The server opened last is not on this machine.
    elsewhere: Rc<Cell<bool>>,
}

impl Claims {
    /// `opted_in`: this launch asked for the fake engine.
    pub fn new(opted_in: bool) -> Self {
        Claims {
            opted_in,
            ..Claims::default()
        }
    }

    /// With no server opened yet there is nobody to claim it to, and the model asks once then
    /// whether this build can play at all.
    pub fn may_claim(&self) -> bool {
        self.opted_in && !self.elsewhere.get()
    }

    /// `runtimes`, with these claims following the server each is opened for. That is before the
    /// runtime can report anything to it.
    pub fn following(&self, runtimes: Rc<dyn RuntimeFactory>) -> Rc<dyn RuntimeFactory> {
        Rc::new(Following {
            runtimes,
            claims: self.clone(),
        })
    }
}

struct Following {
    runtimes: Rc<dyn RuntimeFactory>,
    claims: Claims,
}

impl RuntimeFactory for Following {
    fn open(
        &self,
        server_url: &str,
        trust: TrustPolicy,
        device_key: Option<String>,
    ) -> Result<Rc<dyn Runtime>, String> {
        self.claims.elsewhere.set(!is_loopback(server_url));
        if self.claims.opted_in && !self.claims.may_claim() {
            crate::log_line!("photon: not a server on this machine: no decoder is claimed to it");
        }
        self.runtimes.open(server_url, trust, device_key)
    }

    fn media_engine(&self) -> bool {
        self.runtimes.media_engine()
    }
}

/// Whether the host of the server address `url` is this machine: `localhost`, or a loopback address
/// written as one. Anything unusual is not.
fn is_loopback(url: &str) -> bool {
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    let authority = rest.split(['/', '?', '#', '\\']).next().unwrap_or_default();
    let host = match authority.strip_prefix('[') {
        Some(rest) => rest.split_once(']').map_or("", |(host, _)| host),
        None => authority.split(':').next().unwrap_or_default(),
    };
    // `127.0.0.1:x@elsewhere` is elsewhere.
    !authority.contains('@')
        && (host.eq_ignore_ascii_case("localhost")
            || host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback()))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Opens nothing: what is claimed is settled before.
    struct NoRuntimes;

    impl RuntimeFactory for NoRuntimes {
        fn open(
            &self,
            _: &str,
            _: TrustPolicy,
            _: Option<String>,
        ) -> Result<Rc<dyn Runtime>, String> {
            Err("none".to_owned())
        }
        fn media_engine(&self) -> bool {
            true
        }
    }

    #[test]
    fn only_this_machine_is_loopback() {
        for url in [
            "https://127.0.0.1:47443",
            "https://127.0.0.1",
            "127.9.8.7:1/path",
            "http://LOCALHOST:8080/",
            "https://[::1]:47443",
        ] {
            assert!(is_loopback(url), "{url}");
        }
        for url in [
            "",
            "https://quasar.example:8443",
            "https://192.0.2.4:8443",
            "https://10.0.2.2:47443",
            "https://127.0.0.1.quasar.example",
            "https://localhost.quasar.example",
            "https://127.0.0.1:1@quasar.example",
            "https://quasar.example/127.0.0.1",
            "https://[2001:db8::1]:8443",
            "https://0.0.0.0:8443",
        ] {
            assert!(!is_loopback(url), "{url}");
        }
    }

    #[test]
    fn decoders_are_claimed_only_to_a_server_on_this_machine() {
        let claims = Claims::new(true);
        let runtimes = claims.following(Rc::new(NoRuntimes));
        let open = |url: &str| {
            assert!(runtimes.open(url, TrustPolicy::default(), None).is_err());
        };
        assert!(claims.may_claim(), "nobody to claim it to yet");
        open("https://127.0.0.1:47443");
        assert!(claims.may_claim());
        open("https://quasar.example:8443");
        assert!(!claims.may_claim(), "claimed to a real server");
        open("https://127.0.0.1:47443");
        assert!(claims.may_claim(), "back on this machine");
        assert!(runtimes.media_engine());
    }

    #[test]
    fn nothing_is_claimed_unasked() {
        let claims = Claims::new(false);
        assert!(!claims.may_claim());
        let _ = claims.following(Rc::new(NoRuntimes)).open(
            "https://127.0.0.1:47443",
            TrustPolicy::default(),
            None,
        );
        assert!(!claims.may_claim());
    }
}
