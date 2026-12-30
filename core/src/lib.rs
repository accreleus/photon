//! Shared Rust core for the Quasar native client.
//!
//! [`player`] is the one public state/action interface for new Photon shells. It owns shared
//! authentication, library, launch, session, recovery, compatibility, input, health, and teardown
//! policy over injected control-plane and media-engine adapters. Decoded frames, PCM, surfaces,
//! and OS event objects remain outside this crate's player interface.
//!
//! ## Public modules
//! - [`api`] — OpenAPI models generated from the pinned `protocol/openapi.yaml` (Track A3);
//!   the wire request/response types the [`control`] client is built on.
//! - [`diagnostics`] — the redacted diagnostic bundle a shell can inspect and then export.
//! - [`control`] — the control-plane HTTP client over an injectable [`control::HttpTransport`]
//!   (auth, library, launch, session lifecycle, device-capability report).
//! - [`signaling`] — the transport-agnostic `signaling.md` answerer state driver.
//! - [`input`] — the generic [`input::InputEvent`] model + `input.md` wire serialization.
//! - [`player`] — the architecture-reset shared policy and deterministic state/action facade.
//! - [`media`] — the media-error type the GStreamer engines share.
//! - [`media_candidate`] — the candidate-neutral lifecycle, surface, clock, and measurement
//!   contract used by the architecture-reset bake-off.
//! - [`playout`] — the engine-neutral adaptive receiver playout (jitter-buffer) policy.
//! - [`delay_budget`] — the same question for audio: how much delay each stage of the audio path
//!   holds relative to the video playout target, answered as the depths the engine programs.
//! - [`ffi_media`] — the media runtime setup and the audio-device lists a shell calls (plain Rust
//!   functions; the name is historical).
//! - [`logging`] — diagnostic lines on stderr that cannot panic ([`log_line!`]).

// Log through `log_line!`: `eprintln!` panics when stderr cannot be written.
#![warn(clippy::print_stderr, clippy::print_stdout)]

// TEST-ONLY: `test-hold-rebuild` holds the GStreamer engine's own peer-connection rebuild for lab
// tests and must never ship. Refused here, where Cargo resolves the feature, so no consumer (the
// player shell, the harness, the Apple static library) can turn it on in a build without debug
// assertions. The shell keeps its own guard too.
#[cfg(all(feature = "test-hold-rebuild", not(debug_assertions)))]
compile_error!("the `test-hold-rebuild` feature is for debug builds only (debug_assertions on)");

/// The add-server trust flow: address, review, pin, LAN acknowledgement, what is stored (#332).
pub mod add_server;
/// The video codecs this client offered to decode for a session, and the check against them.
pub mod advertised_codecs;
pub mod api;
/// The art-derived accent (Photon design language §3.1): one hue per image, for the beam and the
/// canvas glow. Pure arithmetic over decoded pixels.
pub mod art_accent;
/// Bench mode: the `quasar-benchapp` marker read from decoded frames, for glass-to-glass and
/// input-to-photon.
pub mod bench;
/// What a browser's page is told when a session attaches (`/play`).
pub mod browser_page;
pub mod capability;
/// ACC-45 — the ping/pong clock-offset window and the `trace/clock` post policy.
pub mod clock_offset;
pub mod control;
/// ADR-0007 C3 to C5: what a control answer means to a launch, per route, as the launch-wait
/// machine's own events. Not wired into [`player`] yet.
pub mod control_answer;
/// #217 — the shared-policy owner of the audio path's delay decision, sibling to [`playout`].
pub mod delay_budget;
/// NCR-15 — the redacted, inspectable diagnostic bundle.
pub mod diagnostics;
pub mod health;
pub mod ice_recovery;
pub mod input;
pub mod input_capture;
pub mod keymap;
pub mod launch_outcome;
/// ADR-0007: the launch-wait machine, a sans-IO `step` from the Press to the first frame. Not
/// wired into [`player`] yet.
pub mod launch_wait;
pub mod logging;
pub mod media;
pub mod media_candidate;
/// The fake media engine (feature `fake-engine`): loader events and frame metrics with no network
/// and no decoder, for the harness and for a shell's offline stack.
#[cfg(feature = "fake-engine")]
pub mod media_fake;
pub mod media_silence;
pub mod player;
/// What each served ICE server is really used as, and whether this client uses it (#292).
pub mod relay;
pub mod session_view;
/// What each action is: its role, tone, target and words, from `design/semantics.json` (#13).
pub mod ui;
// #101 — the windowed reduction of the engine's metric stream that the latency HUD renders.
/// The library's artwork (`artwork`): tile and hero crops, served widths, and a cache that fetches,
/// keeps and decodes images off the caller's thread.
#[cfg(feature = "artwork")]
pub mod artwork;
/// The control-plane HTTP transport (`http-client`): core's trust policy, redirect rule and
/// plain-HTTP gate over a blocking `reqwest` client, so no shell has to write one.
#[cfg(feature = "http-client")]
pub mod control_http;
pub mod playout;
/// PyroWave bitstream v1: headers, block layout and a frame's GPU upload; the macOS Metal
/// decoder under `gstreamer-macos` (`docs/spec/photon-pyrowave-webtransport.md`).
pub mod pyrowave;
pub mod server_player;
pub mod server_url;
pub mod signaling;
/// What a shell keeps between runs (servers, tokens, pins, the device key), and when: the rules,
/// over a shell's vault and list-store adapters.
pub mod storage;
pub mod stream_health;
/// Mutex and RwLock that never block a browser page's thread (#23).
pub mod sync;
#[cfg(test)]
mod test_rng;
/// `std::thread` with threads a browser can start (#23).
pub mod thread;
/// `std::time` with a clock that also works in a browser (#23).
pub mod timing;
/// Per-server transport trust for the signaling socket (#102).
pub mod tls_pin;
/// ST-01 — the client's discrete trace events (`POST /v1/sessions/{id}/trace/events`).
pub mod trace_events;
/// The WebTransport media client (OF2-P): wire format, PyroWave and access-unit reassembly,
/// feedback; the connection under the `webtransport` feature.
pub mod webtransport;
pub mod wire;

// Shared presentation and observation adapters. Neutral on the outside — the latency instrument
// and the session-observation events are the same everywhere — with the Apple-only Metal present
// currency gated inside it.
#[cfg(any(
    all(
        any(target_os = "macos", target_os = "ios", target_os = "tvos"),
        feature = "gstreamer-macos"
    ),
    all(target_os = "linux", feature = "gstreamer-linux")
))]
pub(crate) mod media_shared;

/// What Android's engine does with an access unit and a decoder, with nothing of Android's or
/// GStreamer's in it (ADR-0008 §2). Tests only for now: the PR that brings the engine adds
/// `all(target_os = "android", feature = "gstreamer-android")` here, with that feature (an unknown
/// feature's name is a warning).
#[cfg(test)]
pub(crate) mod media_android;

// The measured GStreamer candidate behind the native-shell interface. This module owns WebRTC,
// decoded buffers, audio, and plugin policy; a shell sees only state and actions. One
// platform-neutral engine (`media_gstreamer`) plus one adapter per platform — `apple` for the
// macOS Metal path (NCR-05), `linux` for the GTK4/Wayland path (NCR-08).
#[cfg(any(
    all(
        any(target_os = "macos", target_os = "ios", target_os = "tvos"),
        feature = "gstreamer-macos"
    ),
    all(target_os = "linux", feature = "gstreamer-linux")
))]
pub mod media_gstreamer;

// What a media build still exposes to a shell, plus the one query that is not media-specific at
// all: the audio-output device list. Compiled everywhere, with the GStreamer-only items gated
// individually inside it.
//
// It used to be double-gated as a whole, which contradicted its own contract:
// `list_audio_output_devices` is written to exist on every platform and answer an empty list
// where there is no device provider, precisely "rather than as a missing symbol the shell fails
// to link against" — and yet on iOS the symbol was absent, because the module around it was
// compiled out. The shells now see one shape of this interface everywhere. The `MediaSession`
// object this module used to export — a second driver of the engine [`player`] owns — is deleted
// (#77). See [`ffi_media`].
pub mod ffi_media;

/// Contract revision this build targets — the `quasar-protocol` tag, or deterministic
/// `git-<short-sha>` label for an untagged commit, that the `protocol/` submodule is pinned to.
/// Sent to the server in the P9-01 login handshake
/// (`contract_version`). Kept in lock-step with `/protocol.pin` and the submodule's tag by
/// the CI `protocol-pin` drift check.
pub const CONTRACT_VERSION: &str = "git-597b704";

/// Client semver as the wire carries it: `client_version` in the P9-01 login handshake, the
/// `X-Quasar-Client-Version` header and the capability report. `control-api.md` makes it a strict
/// `MAJOR.MINOR.PATCH`, with no pre-release or build suffix. A login carrying a malformed value is
/// refused with `426` by a server that sets a version floor.
///
/// It is the crate version without its label. Every release has a number of its own (`docs/versioning.md`), so a server and
/// its operator can tell builds apart by it: `QUASAR_MIN_CLIENT_VERSION` is compared with this value. It only moves up, so a
/// floor that an operator sets keeps meaning "this build or newer".
///
/// The browser build (`shells/photon-web`) presents the same value. The full build string, for
/// people, is [`CLIENT_BUILD_VERSION`].
pub const CLIENT_VERSION: &str = concat!(
    env!("CARGO_PKG_VERSION_MAJOR"),
    ".",
    env!("CARGO_PKG_VERSION_MINOR"),
    ".",
    env!("CARGO_PKG_VERSION_PATCH")
);

/// The crate version as built, label included (`2027.1.0-alpha`). For people
/// (diagnostics, error text), never for the wire: see [`CLIENT_VERSION`].
pub const CLIENT_BUILD_VERSION: &str = env!("CARGO_PKG_VERSION");

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_are_present() {
        assert!(!CONTRACT_VERSION.is_empty());
        assert!(!CLIENT_VERSION.is_empty());
    }

    fn release_core(version: &str) -> [u64; 3] {
        let core = version.split(['-', '+']).next().unwrap_or_default();
        let parts: Vec<u64> = core.split('.').map(|p| p.parse().unwrap()).collect();
        [parts[0], parts[1], parts[2]]
    }

    #[test]
    fn the_wire_version_is_strict_semver() {
        let parts: Vec<&str> = CLIENT_VERSION.split('.').collect();
        assert!(
            parts.len() == 3
                && parts.iter().all(|p| {
                    !p.is_empty()
                        && p.chars().all(|c| c.is_ascii_digit())
                        && (*p == "0" || !p.starts_with('0'))
                }),
            "{CLIENT_VERSION:?} is not MAJOR.MINOR.PATCH"
        );
    }

    /// The rule of `docs/versioning.md` for the form of a version.
    fn follows_the_scheme(version: &str) -> bool {
        let (number, label) = match version.split_once('-') {
            Some((number, label)) => (number, Some(label)),
            None => (version, None),
        };
        let parts: Vec<Option<u32>> = number
            .split('.')
            .map(|p| p.parse().ok().filter(|n: &u32| n.to_string() == p))
            .collect();
        matches!(parts[..], [Some(2027..), Some(1..=12), Some(_)])
            && matches!(label, None | Some("alpha") | Some("beta"))
    }

    #[test]
    fn the_build_version_is_year_month_patch_with_a_plain_label() {
        assert!(
            follows_the_scheme(CLIENT_BUILD_VERSION),
            "{CLIENT_BUILD_VERSION} is not a version as docs/versioning.md has it"
        );
        for good in [
            "2027.1.0-alpha",
            "2027.1.1-alpha",
            "2027.12.10-beta",
            "2028.2.0",
        ] {
            assert!(follows_the_scheme(good), "{good}");
        }
        for bad in [
            "0.6.0-alpha.3",
            "2027.01.0-alpha",
            "2027.0.0",
            "2027.13.0",
            "2027.1-alpha",
            "2027.1.0-alpha.1",
            "2027.1.0-",
            "2027.1.0+7",
            "v2027.1.0",
        ] {
            assert!(!follows_the_scheme(bad), "{bad}");
        }
    }

    #[test]
    fn the_wire_version_is_the_build_version_without_its_label() {
        assert_eq!(CLIENT_BUILD_VERSION.split('-').next(), Some(CLIENT_VERSION));
    }

    /// The Flatpak's metadata lists the releases, newest first, and the release workflow refuses a version that is not in
    /// it. This build has to stand first there, and above every other one.
    #[test]
    fn the_version_only_moves_up() {
        let releases: Vec<&str> =
            include_str!("../../packaging/flatpak/com.accreleus.Photon.metainfo.xml")
                .split("<release version=\"")
                .skip(1)
                .filter_map(|rest| rest.split('"').next())
                .collect();
        assert_eq!(releases.first(), Some(&CLIENT_BUILD_VERSION));
        assert!(
            releases.len() > 3,
            "the older releases are gone: {releases:?}"
        );
        for older in &releases[1..] {
            assert!(
                release_core(CLIENT_VERSION) > release_core(older),
                "{CLIENT_BUILD_VERSION} is not above {older}"
            );
        }
    }
}
