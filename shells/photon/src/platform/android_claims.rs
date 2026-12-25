//! What a debug run on the fake engine may claim to decode, and to whom: a server on this machine
//! (`fake-quasar`, through the build script's port forward) and nobody else. The app keeps its
//! servers and its device key between runs, so such a run may open a real server too, which would
//! plan a stream from decoders this app does not have. Nothing here is Android's, so it is tested on
//! any host.

use std::cell::Cell;
use std::net::IpAddr;
use std::rc::Rc;

use quasar_client_core::media_candidate::TrustPolicy;
use quasar_client_core::server_url::same_origin;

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

    /// `runtimes`, with these claims following the server each runtime it opens speaks to. They
    /// follow before the model has the runtime, so what the model asks of the device as it installs
    /// one, and what it then reports, is for that server. An open that failed changes nothing: the
    /// server before it is still the open one.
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
        let runtime = self.runtimes.open(server_url, trust, device_key)?;
        self.claims.elsewhere.set(!is_loopback(runtime.base_url()));
        if self.claims.opted_in && !self.claims.may_claim() {
            crate::log_line!("photon: not a server on this machine: no decoder is claimed to it");
        }
        Ok(runtime)
    }

    fn media_engine(&self) -> bool {
        self.runtimes.media_engine()
    }
}

/// Whether the host of `base_url` (`Runtime::base_url`) is this machine: `localhost`, or a loopback
/// address. The host found here counts only if core's URL parser finds the same one.
fn is_loopback(base_url: &str) -> bool {
    let Some((scheme, rest)) = base_url.split_once("://") else {
        return false;
    };
    let authority = rest.split(['/', '?', '#', '\\']).next().unwrap_or_default();
    let host = match authority.strip_prefix('[') {
        Some(rest) => rest.split_once(']').map_or("", |(host, _)| host),
        None => authority.split(':').next().unwrap_or_default(),
    };
    let loopback = host.eq_ignore_ascii_case("localhost")
        || host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback());
    loopback
        && !authority.contains('@')
        && same_origin(base_url, &format!("{scheme}://{authority}"))
}

#[cfg(test)]
mod tests {
    use quasar_client_core::control_http::TransportFailure;
    use quasar_client_core::media_candidate::NativeSurface;
    use quasar_client_core::player::{InputSink, PlayerAction};
    use quasar_client_core::timing::Duration;

    use super::*;
    use crate::device::{Decoders, DeviceFacts};
    use crate::runtime::{Published, WorkerJob};

    /// Answers for a server, and nothing else.
    struct Speaks(&'static str);

    impl Runtime for Speaks {
        fn base_url(&self) -> &str {
            self.0
        }
        fn snapshot(&self) -> Published {
            unreachable!("not asked for")
        }
        fn starts_sent(&self) -> u64 {
            0
        }
        fn dispatch(&self, _: PlayerAction) {}
        fn with_player(&self, _: WorkerJob) {}
        fn report_capabilities(&self, _: DeviceFacts, _: Decoders) {}
        fn last_transport_failure(&self) -> Option<TransportFailure> {
            None
        }
        fn take_input_sink(&self) -> Option<InputSink> {
            None
        }
        fn attach_surface(&self, _: NativeSurface) {}
        fn reconfigure_surface(&self, _: u32, _: u32, _: u64) {}
        fn set_present_pacing(&self, _: bool) -> Result<(), String> {
            Ok(())
        }
        fn present_tick(&self) -> Result<(), String> {
            Ok(())
        }
        fn cancel_launch(&self) {}
        fn begin_shutdown(&self) {}
        fn is_finished(&self) -> bool {
            true
        }
        fn wait_finished(&self, _: Duration) -> bool {
            true
        }
    }

    const HERE: &str = "https://127.0.0.1:47443";
    const THERE: &str = "https://quasar.example:8443";

    /// Opens `here` and `there`, whatever was typed, and nothing else.
    struct Two;

    impl RuntimeFactory for Two {
        fn open(
            &self,
            server_url: &str,
            _: TrustPolicy,
            _: Option<String>,
        ) -> Result<Rc<dyn Runtime>, String> {
            match server_url {
                "here" => Ok(Rc::new(Speaks(HERE))),
                "there" => Ok(Rc::new(Speaks(THERE))),
                _ => Err("no such server".to_owned()),
            }
        }
        fn media_engine(&self) -> bool {
            true
        }
    }

    fn opens(runtimes: &Rc<dyn RuntimeFactory>, typed: &str) -> bool {
        runtimes.open(typed, TrustPolicy::default(), None).is_ok()
    }

    #[test]
    fn only_this_machine_is_loopback() {
        for url in [
            HERE,
            "https://127.0.0.1",
            "http://127.9.8.7:1/path",
            "http://LOCALHOST:8080/",
            "https://[::1]:47443",
        ] {
            assert!(is_loopback(url), "{url}");
        }
        for url in [
            "",
            "127.0.0.1:47443",
            THERE,
            "https://192.0.2.4:8443",
            "https://10.0.2.2:47443",
            "https://127.0.0.1.quasar.example",
            "https://localhost.quasar.example",
            "https://127.0.0.1:1@quasar.example",
            "https://quasar.example/127.0.0.1",
            "https://quasar.example/?x=://127.0.0.1",
            "quasar.example/?x=://127.0.0.1",
            "https://[2001:db8::1]:8443",
            "https://0.0.0.0:8443",
        ] {
            assert!(!is_loopback(url), "{url}");
        }
    }

    #[test]
    fn decoders_are_claimed_only_to_a_server_on_this_machine() {
        let claims = Claims::new(true);
        let runtimes = claims.following(Rc::new(Two));
        assert!(claims.may_claim(), "nobody to claim it to yet");
        assert!(opens(&runtimes, "here") && claims.may_claim());
        assert!(opens(&runtimes, "there") && !claims.may_claim());
        assert!(opens(&runtimes, "here") && claims.may_claim(), "back here");
        assert!(runtimes.media_engine());
    }

    /// What was typed says nothing: the server opened before goes on being the open one.
    #[test]
    fn a_failed_open_changes_nothing() {
        let claims = Claims::new(true);
        let runtimes = claims.following(Rc::new(Two));
        assert!(!opens(&runtimes, THERE) && claims.may_claim());
        assert!(opens(&runtimes, "there"));
        assert!(!opens(&runtimes, HERE));
        assert!(!claims.may_claim(), "claimed to the real server still open");
    }

    #[test]
    fn nothing_is_claimed_unasked() {
        let claims = Claims::new(false);
        assert!(!claims.may_claim());
        assert!(opens(&claims.following(Rc::new(Two)), "here"));
        assert!(!claims.may_claim());
    }
}
