//! The device capability probe.
//!
//! Native profile lift needs `client_type: "native"` **and** a stored device probe the server can
//! find, so a client that never posts one is silently floored to constrained baseline. The report
//! *shape* is the core's (`capability::Capabilities`); everything measured here is platform
//! truth the core cannot know: which OS this is, what the display is, what controllers are
//! plugged in, and how far away the control plane is.
//!
//! Nothing is synthesized. A value that could not be measured is `None`, because a made-up
//! number in this report becomes a launch envelope the device cannot actually sustain.

use std::net::ToSocketAddrs;
use std::time::{Duration, Instant};

use quasar_client_core::capability::{
    Capabilities, ControllerInfo, DisplayInfo, Measurements, OsInfo,
};

/// How many connects the RTT probe makes. Min-of-N, so one scheduling hiccup does not become the
/// device's reported latency.
const RTT_SAMPLES: usize = 3;
const RTT_TIMEOUT: Duration = Duration::from_secs(2);

/// The client name this shell identifies itself as, distinct from the macOS shell and the
/// harness so an operator reading `/v1/me/devices` can tell them apart.
const CLIENT_NAME: &str = "photon-linux";

/// The tallest stream this client will claim it can decode. The engine reports which codecs
/// actually have a hardware decoder and clamps the height to what they support, so this is a
/// ceiling on the claim, not the claim itself.
const MAX_CLAIMED_HEIGHT: u32 = 2160;

/// Assemble the report.
///
/// `display` comes from GTK (main thread) and is passed in rather than read here, because this
/// runs on its own thread and GDK must not be touched from it.
///
/// The render path is the core's `RENDER_PATH_LINUX`; this shell does not override it. That
/// string names the decoder family as well as the presentation sink, so restating it here would
/// only be a less informative duplicate.
pub fn report(
    base_url: &str,
    display: Option<DisplayInfo>,
    controllers: Vec<ControllerInfo>,
) -> Capabilities {
    // Decode support is asked of the **engine**, not assumed from the platform. On Linux
    // "can this machine decode H.265?" is not a constant: it depends on the GPU, the driver, and
    // whether the container mounted the driver volume. The engine answers from the same
    // GStreamer registry its decoder selection reads, so the report and the pipeline cannot
    // disagree — and a codec with no hardware decoder is advertised as `false`, because this
    // client refuses software decode and advertising a codec it would then refuse to play is
    // worse than advertising none.
    let hardware =
        quasar_client_core::media_gstreamer::linux::hardware_decode_support(MAX_CLAIMED_HEIGHT);

    Capabilities::linux_gstreamer(
        CLIENT_NAME,
        os_info(),
        display,
        Measurements::new(measure_rtt_ms(base_url), None),
        controllers,
        hardware,
    )
}

/// `{ name, version, arch }` from `/etc/os-release`, falling back to something honest rather
/// than to a guess at a distribution.
fn os_info() -> OsInfo {
    let release = std::fs::read_to_string("/etc/os-release").unwrap_or_default();
    let mut name = None;
    let mut version = None;
    for line in release.lines() {
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let value = value.trim().trim_matches('"').to_owned();
        match key.trim() {
            "NAME" => name = Some(value),
            "VERSION_ID" => version = Some(value),
            _ => {}
        }
    }
    OsInfo {
        name: name.unwrap_or_else(|| "Linux".to_owned()),
        version: version.unwrap_or_default(),
        arch: std::env::consts::ARCH.to_owned(),
    }
}

/// Warm min-of-N TCP connect time to the control plane, in whole milliseconds.
///
/// A TCP connect, not an HTTP round trip: this must not need a token, must not depend on a trust
/// decision the player has not made yet, and must not put a request on a server that may be
/// about to reject it. `None` when the host cannot be reached at all — `Measurements::new` then
/// reports it as unmeasured rather than as a large number.
fn measure_rtt_ms(base_url: &str) -> Option<i64> {
    let parsed = url::Url::parse(base_url).ok()?;
    let host = parsed.host_str()?;
    let port = parsed.port().unwrap_or(match parsed.scheme() {
        "http" => 80,
        _ => 443,
    });
    let address = (host, port).to_socket_addrs().ok()?.next()?;

    let mut best: Option<u128> = None;
    for _ in 0..RTT_SAMPLES {
        let started = Instant::now();
        if std::net::TcpStream::connect_timeout(&address, RTT_TIMEOUT).is_ok() {
            let elapsed = started.elapsed().as_millis();
            best = Some(best.map_or(elapsed, |current| current.min(elapsed)));
        }
    }
    best.and_then(|millis| i64::try_from(millis).ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn os_info_always_produces_an_architecture() {
        let info = os_info();
        assert!(!info.arch.is_empty());
        assert!(!info.name.is_empty());
    }

    #[test]
    fn an_unreachable_host_measures_as_unmeasured_rather_than_as_a_large_number() {
        assert_eq!(measure_rtt_ms("https://photon-linux.invalid:8443"), None);
        assert_eq!(measure_rtt_ms("not a url"), None);
    }
}
