//! What the media build still exposes to a shell after the policy took the engine (NCR-19, #77).
//!
//! This module used to carry `MediaSession` — a second driver of the media pipeline, with its own
//! lifecycle FSM (`session.rs`), its own observer bridge, and its own callback interface, all of it
//! ordered step by step from Swift. That is exactly the "callers orchestrate protocol steps
//! themselves" pattern the architecture reset forbids, and the engine it drove is the same engine
//! [`crate::player::Player`] owns. It is deleted, along with the legacy FSM it reported through.
//!
//! What remains is genuinely platform-level and has no policy in it: publishing the bundled
//! GStreamer plugin path before anything else in the process starts, and a construction probe a
//! packaged build runs to prove its media dependencies actually load. Neither opens a session.
//!
//! The GStreamer-specific items here are gated (`feature = "gstreamer-macos"`), so the default
//! cross-platform build never sees GStreamer or Metal. The module itself is **not** gated: it also
//! carries [`list_audio_output_devices`], which every shell needs to exist whether or not this
//! build can play anything — see that function's own note on why an empty list beats a missing
//! symbol.

/// Typed result from the bundle-native media construction probe.
///
/// Exported unconditionally, like `list_audio_output_devices` below (see that function's own
/// note): a shell that links a default-features build of this crate (no native media engine,
/// e.g. today's iOS build) must still get the same FFI surface, or its Swift bindings would
/// declare a symbol the linked native library does not export -- which UniFFI's own checksum
/// contract-verification checks at module init, not lazily on first call. `ok: false` reports
/// "no media engine in this build" rather than the struct or the function being absent.
#[derive(Debug, Clone, uniffi::Record)]
pub struct FfiMediaRuntimeProbe {
    /// Whether every required bundled media branch was constructed successfully.
    pub ok: bool,
    /// Human-readable diagnostic detail for logs and support bundles.
    pub detail: String,
}

/// Publish the bundled GStreamer plugin path to the process environment (MED-13).
///
/// The shell must call this as the **first** statement of application startup: it calls `setenv`,
/// which races a concurrent `getenv`, so it has to happen before AppKit is started and before any
/// Photon thread exists. It cannot precede the threads dyld and the Objective-C runtime have
/// already started by then — see `configure_plugin_environment` for what that leaves open.
/// Idempotent, and a no-op in an unpackaged developer build -- and now, same reason as
/// `FfiMediaRuntimeProbe` above, in a build with no media engine linked at all.
#[uniffi::export]
pub fn prepare_media_runtime() {
    #[cfg(feature = "gstreamer-macos")]
    {
        crate::media_gstreamer::prepare_runtime_environment();
    }
}

/// One selectable audio output device, mirrored across the FFI as a UniFFI **Record**.
#[derive(Debug, Clone, uniffi::Record)]
pub struct FfiAudioDevice {
    /// Stable device id: the CoreAudio UID on Apple, the PipeWire `node.name` (or PulseAudio's
    /// sink/source name) on Linux. This — not the display name and not a numeric id — is what the shell
    /// persists and hands back through `PlayerAction::SetAudioOutput`: names collide, and numeric
    /// ids are reassigned across reboots and re-plugs.
    pub uid: String,
    /// Human-readable name for a device picker.
    pub name: String,
    /// Whether the system currently routes to this device by default.
    pub is_default: bool,
}

/// The audio output devices the system offers (NCR-14 story 30).
///
/// A free function, not a method: enumerating devices is a platform query with no session in it,
/// and the shell needs the list to build its picker before any session exists. Choosing one is a
/// different thing entirely and goes through policy, as `PlayerAction::SetAudioOutput`.
///
/// Exported unconditionally and `cfg`-ed inside, so the foreign interface is the same shape
/// whichever engine is linked: a build with no device-selection support reports that as an empty
/// list rather than as a missing symbol the shell fails to link against. Returns an empty list
/// rather than an error when the device provider is unavailable — a missing picker is a worse
/// failure mode than a short one.
#[uniffi::export]
pub fn list_audio_output_devices() -> Vec<FfiAudioDevice> {
    #[cfg(any(
        feature = "gstreamer-macos",
        all(target_os = "linux", feature = "gstreamer-linux")
    ))]
    {
        devices(crate::media_gstreamer::AudioDirection::Output, "output")
    }
    #[cfg(not(any(
        feature = "gstreamer-macos",
        all(target_os = "linux", feature = "gstreamer-linux")
    )))]
    Vec::new()
}

/// The audio **input** devices the system offers (NCR-14, microphone device picker) -- mirrors
/// `list_audio_output_devices` exactly (same record shape, same "empty list, never an error"
/// contract), just the other `AudioDirection`. Kept as a separate free function rather than a
/// `direction` parameter so both stay simple, uniffi-friendly, order-independent calls from the
/// shell's Settings -> Audio picker code.
#[uniffi::export]
pub fn list_audio_input_devices() -> Vec<FfiAudioDevice> {
    #[cfg(any(
        feature = "gstreamer-macos",
        all(target_os = "linux", feature = "gstreamer-linux")
    ))]
    {
        devices(crate::media_gstreamer::AudioDirection::Input, "input")
    }
    #[cfg(not(any(
        feature = "gstreamer-macos",
        all(target_os = "linux", feature = "gstreamer-linux")
    )))]
    Vec::new()
}

/// One direction's devices from the engine's device provider (`osxaudiodeviceprovider` on Apple,
/// PipeWire's or PulseAudio's on Linux), or an empty list, logged, when there is none.
#[cfg(any(
    feature = "gstreamer-macos",
    all(target_os = "linux", feature = "gstreamer-linux")
))]
fn devices(direction: crate::media_gstreamer::AudioDirection, label: &str) -> Vec<FfiAudioDevice> {
    match crate::media_gstreamer::list_audio_devices(direction) {
        Ok(devices) => devices
            .into_iter()
            .map(|device| FfiAudioDevice {
                uid: device.uid,
                name: device.name,
                is_default: device.is_default,
            })
            .collect(),
        Err(error) => {
            crate::log_line!("ffi_media: audio {label} devices unavailable: {error:#}");
            Vec::new()
        }
    }
}

/// Run a bundle-native media construction probe without opening a Quasar session.
#[uniffi::export]
pub fn media_runtime_probe() -> FfiMediaRuntimeProbe {
    #[cfg(feature = "gstreamer-macos")]
    {
        match crate::media_gstreamer::platform::runtime_probe() {
            Ok(detail) => FfiMediaRuntimeProbe { ok: true, detail },
            Err(error) => FfiMediaRuntimeProbe {
                ok: false,
                detail: format!("{error:#}"),
            },
        }
    }
    #[cfg(not(feature = "gstreamer-macos"))]
    {
        FfiMediaRuntimeProbe {
            ok: false,
            detail: "no media engine in this build".to_string(),
        }
    }
}

#[cfg(test)]
mod audio_device_tests {
    use super::*;

    #[test]
    fn the_device_list_is_answerable_on_every_build() {
        // The contract this function documents is that it always exists and always answers, so a
        // shell can build a picker without knowing what engine it linked. Calling it at all is
        // most of the test; the module used to be compiled out entirely on platforms with no
        // engine, which made the symbol missing rather than the list empty.
        let devices = list_audio_output_devices();

        #[cfg(not(any(
            feature = "gstreamer-macos",
            all(target_os = "linux", feature = "gstreamer-linux")
        )))]
        assert!(
            devices.is_empty(),
            "a build with no device provider must report an empty list, not invent devices"
        );

        // With an engine, whatever the host offers is legitimate — including nothing, on a
        // headless CI machine. What must hold either way is that every entry is usable as a
        // picker row and as a `SetAudioOutput` argument.
        for device in &devices {
            assert!(
                !device.uid.is_empty(),
                "a device with no UID cannot be selected"
            );
            assert!(
                !device.name.is_empty(),
                "a device with no name cannot be shown"
            );
        }
    }

    /// The real device-enumeration coverage (mirrored Input/Output shape, at-most-one default)
    /// lives in `media_gstreamer`'s own tests, which run against whatever audio devices the
    /// build host actually has. This only proves the FFI wrapper doesn't panic and returns the
    /// same `Vec<FfiAudioDevice>` shape `list_audio_output_devices` does, on every build -- the
    /// no-engine branch always executes in a default-feature `cargo test`.
    #[test]
    fn list_audio_input_devices_never_panics_and_returns_a_vec() {
        let devices: Vec<FfiAudioDevice> = list_audio_input_devices();

        #[cfg(not(any(
            feature = "gstreamer-macos",
            all(target_os = "linux", feature = "gstreamer-linux")
        )))]
        assert!(
            devices.is_empty(),
            "a build with no device provider must report an empty list, not invent devices"
        );

        for device in &devices {
            assert!(
                !device.uid.is_empty(),
                "a device with no UID cannot be selected"
            );
            assert!(
                !device.name.is_empty(),
                "a device with no name cannot be shown"
            );
        }
    }
}

#[cfg(test)]
mod transport_security_tests {
    fn connect_url(endpoint: &str, token: &str) -> Result<String, String> {
        crate::signaling::authenticated_websocket_url(endpoint, token)
    }

    #[test]
    fn signaling_accepts_self_hosted_ws_and_wss() {
        assert!(connect_url("wss://example.test/v1/signal", "secret").is_ok());
        assert!(connect_url("ws://example.test/v1/signal", "secret").is_ok());
        assert!(connect_url("https://example.test/v1/signal", "secret").is_err());
    }

    #[test]
    fn signaling_rejects_embedded_tokens_and_percent_encodes_secret() {
        assert!(connect_url("wss://example.test/v1/signal?token=already-here", "secret",).is_err());
        let url = connect_url("wss://example.test/v1/signal?pc=video", "a secret&value").unwrap();
        assert!(url.contains("pc=video&token=a+secret%26value"));
        assert!(!url.contains("a secret&value"));
    }
}
