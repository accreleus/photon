//! UniFFI boundary — the minimal, real surface the native shells (SwiftUI first) call.
//!
//! UniFFI (proc-macro mode, ~0.31) generates Swift/Kotlin bindings from the items annotated
//! here. We expose a deliberately small but *real* slice of the core so the shells get type-safe
//! access without re-implementing protocol logic:
//!
//! - the version constants ([`contract_version`] / [`client_version`]);
//! - the `input.md` serializer ([`input_event_to_wire_json`]) over an FFI-friendly mirror of
//!   [`crate::input::InputEvent`];
//! - the macOS keymap and health helpers the shell measures with;
//! - the device-probe record [`FfiPlayer::report_capabilities`] takes;
//! - the launch-error type as a UniFFI **Error** ([`FfiLaunchError`]).
//!
//! The FFI types are thin mirrors of the internal ones rather than the internal types directly:
//! the internal models carry serde attributes, generics, and float fields that do not all map
//! cleanly onto every UniFFI target, and keeping a dedicated boundary lets the internal types
//! evolve without churning the generated bindings. Each mirror has a `From`/`into` bridge so the
//! conversion is a single obvious hop.

// NCR-19 (#77): the lifecycle FSM and the session-recovery policy this module used to export are
// gone, along with `session.rs` behind them. Both were a second copy of what `player::Player`
// decides, reachable only because a shell was ordering the protocol steps itself. What is left
// here is the pure, stateless helpers a shell genuinely needs: version constants, input and keymap
// conversion, the health classifier, and the records that ride `FfiPlayer`.

use crate::input::InputEvent;

/// The contract version this build targets (`CONTRACT_VERSION`).
#[uniffi::export]
pub fn contract_version() -> String {
    crate::CONTRACT_VERSION.to_string()
}

/// The client semver (`CLIENT_VERSION`).
#[uniffi::export]
pub fn client_version() -> String {
    crate::CLIENT_VERSION.to_string()
}

/// Everything an About panel needs about this build, in one call instead of three (NCR-09): the
/// client semver, the protocol pin this build targets, and which media engine it was compiled
/// with. Kept as a dedicated record rather than three loose fields so a shell never has to make
/// three round trips (cheap here, but the point generalizes) or risk pairing mismatched values
/// from separate calls taken at different times.
#[derive(Debug, Clone, uniffi::Record)]
pub struct FfiClientBuildInfo {
    pub client_version: String,
    pub contract_version: String,
    /// Human-readable name of the media engine compiled into this build. ADR-0002 selected
    /// GStreamer `webrtcbin` provisionally for macOS; that qualifier is part of the string
    /// deliberately, so an About panel does not overstate a decision the ADR can still reopen.
    pub media_engine: String,
}

#[uniffi::export]
pub fn client_build_info() -> FfiClientBuildInfo {
    FfiClientBuildInfo {
        client_version: crate::CLIENT_BUILD_VERSION.to_string(),
        contract_version: crate::CONTRACT_VERSION.to_string(),
        media_engine: media_engine_name().to_string(),
    }
}

/// The media engine this build was compiled with, from the same Cargo features
/// `scripts/dev/dev-app.sh`/`scripts/release/package-macos.sh` select — `gstreamer-macos` is what both of
/// them actually build.
fn media_engine_name() -> &'static str {
    if cfg!(feature = "gstreamer-macos") {
        "GStreamer webrtcbin (provisional — ADR-0002)"
    } else {
        "none (no media feature compiled in)"
    }
}

/// FFI mirror of [`crate::capability::DisplayInfo`] — display geometry the shell measures.
#[derive(uniffi::Record)]
pub struct FfiDisplayInfo {
    /// Physical pixel width.
    pub width: u32,
    /// Physical pixel height.
    pub height: u32,
    /// Backing scale factor.
    pub device_pixel_ratio: f64,
    /// Refresh rate; `nil` when not measurable.
    #[uniffi(default = None)]
    pub refresh_hz: Option<f64>,
    /// HDR-capable display (forward-data); `nil` when unknown.
    #[uniffi(default = None)]
    pub hdr: Option<bool>,
    /// Variable-refresh-rate display (forward-data); `nil` when unknown.
    #[uniffi(default = None)]
    pub vrr: Option<bool>,
}

/// FFI mirror of [`crate::capability::ControllerInfo`] — one connected controller entry in
/// `input.controllers[]` (`native-client.md`). The shell probes connected `GCController`s at
/// capability-report build time (`plan-2026-07-14-client-next.md` Track D step 3) and passes the
/// current point-in-time state through.
#[derive(uniffi::Record)]
pub struct FfiControllerInfo {
    /// Product category / type string, e.g. `"xbox_one"` / `"dualsense"`.
    pub kind: String,
    /// Dual-rumble actuator present.
    pub rumble: bool,
    /// DualSense-style haptics/adaptive-trigger support present.
    pub haptics: bool,
    /// Player/slot index; `-1` when unassigned.
    pub player: i32,
}

impl From<FfiControllerInfo> for crate::capability::ControllerInfo {
    fn from(c: FfiControllerInfo) -> Self {
        crate::capability::ControllerInfo {
            kind: c.kind,
            rumble: c.rumble,
            haptics: c.haptics,
            player: c.player,
        }
    }
}

/// The shell-measured inputs for the native capability report (`native-client.md`). The shell
/// runs the warm-RTT + downlink probe and reads OS/display info, then hands them here; the core
/// fills the static decode truths and produces the report. `rtt_ms`/`downlink_kbps` are `nil`
/// when the shell could not measure them — **never** a synthesized number (#146/#147); the core
/// additionally drops implausible values.
#[derive(uniffi::Record)]
pub struct FfiDeviceProbe {
    /// Implementation id, e.g. `"quasar-native-macos"`.
    pub client_name: String,
    /// OS name, e.g. `"macOS"`.
    pub os_name: String,
    /// OS version, e.g. `"15.5"`.
    pub os_version: String,
    /// CPU architecture, e.g. `"arm64"`.
    pub os_arch: String,
    /// Warm min-of-N round-trip time in ms; `nil` when unmeasured.
    #[uniffi(default = None)]
    pub rtt_ms: Option<i64>,
    /// Downstream bandwidth estimate in kbps; `nil` when unmeasured.
    #[uniffi(default = None)]
    pub downlink_kbps: Option<i64>,
    /// Display geometry; `nil` when not reported.
    #[uniffi(default = None)]
    pub display: Option<FfiDisplayInfo>,
    /// Connected controllers, probed point-in-time by the shell (Track D step 3). Empty when
    /// none are connected.
    pub controllers: Vec<FfiControllerInfo>,
    /// The shell has a fresh successful post for this same account, server and configuration.
    /// Re-register decode evidence locally without writing the device row again.
    #[uniffi(default = false)]
    pub already_posted: bool,
}

impl From<FfiDisplayInfo> for crate::capability::DisplayInfo {
    fn from(d: FfiDisplayInfo) -> Self {
        crate::capability::DisplayInfo {
            width: d.width,
            height: d.height,
            device_pixel_ratio: d.device_pixel_ratio,
            refresh_hz: d.refresh_hz,
            hdr: d.hdr,
            vrr: d.vrr,
        }
    }
}

/// Build the native capability report POST body (`POST /v1/me/devices`) from the shell's probe.
///
/// Returns the full JSON body (`{ "device_key", "capabilities": { … } }`) as a string the shell
/// POSTs with its own authenticated HTTP client. The core owns the report *shape* (and the
/// "unmeasured → don't synthesize" guard); the shell owns measurement + transport.
#[uniffi::export]
pub fn build_native_capability_report_json(device_key: String, probe: FfiDeviceProbe) -> String {
    let measured = crate::capability::Measurements::new(probe.rtt_ms, probe.downlink_kbps);
    let os = crate::capability::OsInfo {
        name: probe.os_name,
        version: probe.os_version,
        arch: probe.os_arch,
    };
    let controllers = probe.controllers.into_iter().map(Into::into).collect();
    let report = crate::capability::Capabilities::macos_videotoolbox(
        probe.client_name,
        os,
        probe.display.map(Into::into),
        measured,
        controllers,
    )
    .into_device_report(device_key);
    // DeviceUpsert is a closed set of primitives + an already-valid capabilities object, so this
    // never errors.
    serde_json::to_string(&report).unwrap_or_default()
}

/// FFI mirror of [`crate::input::InputEvent`]. A UniFFI **Enum** with associated fields. Field
/// types are FFI-friendly (`i32`/`f64`/`u32`/`bool`/`Vec`), matching the wire model.
#[derive(uniffi::Enum)]
pub enum FfiInputEvent {
    /// Relative mouse motion. `dx`/`dy` are `f64` so the client forwards sub-pixel motion
    /// from the OS unchanged; the host accumulates the fractional remainder (see
    /// `input::InputEvent::MouseMoveRelative`). The optional `seq`/`tc` fields are
    /// input-jitter instrumentation (additive amendment, 2026-06): `nil` when not used.
    MouseMoveRelative {
        /// Horizontal delta (device px).
        dx: f64,
        /// Vertical delta (device px).
        dy: f64,
        /// Optional per-session monotonic message counter (wraps allowed), for gap/reorder
        /// detection on the agent side. `nil` = not instrumented.
        #[uniffi(default = None)]
        seq: Option<u32>,
        /// Optional client monotonic timestamp in ms, for send/receive timing correlation.
        /// `nil` = not instrumented.
        #[uniffi(default = None)]
        tc: Option<f64>,
    },
    /// Absolute, normalized mouse motion (`0.0..1.0`).
    MouseMoveAbsolute {
        /// Normalized x.
        x: f64,
        /// Normalized y.
        y: f64,
    },
    /// Mouse button up/down (Linux input code).
    MouseButton {
        /// Linux input code.
        button: u32,
        /// Pressed?
        pressed: bool,
    },
    /// Scroll wheel, in high-resolution wheel units (**120 = one legacy tick**). `f64` so a
    /// trackpad's fractional deltas survive; convert an `NSEvent` delta with
    /// `scroll_units_from_macos` rather than sending it raw (NCR-19/POL-15).
    Scroll {
        /// Horizontal scroll, hi-res wheel units.
        dx: f64,
        /// Vertical scroll, hi-res wheel units.
        dy: f64,
    },
    /// Key up/down (Linux evdev code).
    Key {
        /// evdev keycode.
        code: u32,
        /// Pressed?
        pressed: bool,
    },
    /// Gamepad state (W3C Standard Gamepad order).
    Gamepad {
        /// Pad index.
        index: u32,
        /// Button values, each `0.0..1.0`. Digital buttons are `0.0`/`1.0`; buttons 6 and 7 are
        /// the analog triggers and must carry their real value (NCR-19/POL-14).
        buttons: Vec<f64>,
        /// Axis values (`-1.0..1.0`).
        axes: Vec<f64>,
    },
}

impl From<FfiInputEvent> for InputEvent {
    fn from(e: FfiInputEvent) -> Self {
        match e {
            FfiInputEvent::MouseMoveRelative { dx, dy, seq, tc } => {
                InputEvent::MouseMoveRelative { dx, dy, seq, tc }
            }
            FfiInputEvent::MouseMoveAbsolute { x, y } => InputEvent::MouseMoveAbsolute { x, y },
            FfiInputEvent::MouseButton { button, pressed } => {
                InputEvent::MouseButton { button, pressed }
            }
            FfiInputEvent::Scroll { dx, dy } => InputEvent::Scroll { dx, dy },
            FfiInputEvent::Key { code, pressed } => InputEvent::Key { code, pressed },
            FfiInputEvent::Gamepad {
                index,
                buttons,
                axes,
            } => InputEvent::Gamepad {
                index,
                buttons,
                axes,
            },
        }
    }
}

/// Serialize an input event to the `input.md` wire JSON string. The infallible serialization
/// (a closed enum of primitives never fails) is unwrapped to keep the binding signature clean.
#[uniffi::export]
pub fn input_event_to_wire_json(event: FfiInputEvent) -> String {
    let ev: InputEvent = event.into();
    // serde_json can only fail here on a custom Serialize impl returning an error or a
    // non-string map key — neither is possible for this enum, so this never errors in practice.
    ev.to_wire_json().unwrap_or_default()
}

/// The launch admission-control error, exposed across the FFI as a UniFFI **Error**.
#[derive(Debug, thiserror::Error, uniffi::Error)]
pub enum FfiLaunchError {
    /// `409 session_quota_exceeded`.
    #[error("session quota exceeded")]
    SessionQuotaExceeded,
    /// `503 no_host_available`.
    #[error("no host available")]
    NoHostAvailable,
    /// `503 capacity_exhausted`.
    #[error("capacity exhausted")]
    CapacityExhausted,
    /// `503 host_not_ready`.
    #[error("host not ready")]
    HostNotReady,
}

impl From<crate::control::LaunchError> for FfiLaunchError {
    fn from(e: crate::control::LaunchError) -> Self {
        use crate::control::LaunchError as L;
        match e {
            L::SessionQuotaExceeded => FfiLaunchError::SessionQuotaExceeded,
            L::NoHostAvailable => FfiLaunchError::NoHostAvailable,
            L::CapacityExhausted => FfiLaunchError::CapacityExhausted,
            L::HostNotReady => FfiLaunchError::HostNotReady,
        }
    }
}

// --- health self-classification (P9-07) -------------------------------------------

/// FFI mirror of [`crate::health::ClientHealth`] (a UniFFI **Enum**). Serialized to the wire via
/// [`FfiHealthResult`]; the shell surfaces it and reports it with its metrics.
#[derive(Debug, Clone, Copy, uniffi::Enum)]
pub enum FfiClientHealth {
    /// See [`crate::health::ClientHealth::Smooth`].
    Smooth,
    /// See [`crate::health::ClientHealth::DecodeDegrading`].
    DecodeDegrading,
    /// See [`crate::health::ClientHealth::PresentationDegrading`].
    PresentationDegrading,
    /// See [`crate::health::ClientHealth::BackgroundedOrHidden`].
    BackgroundedOrHidden,
    /// See [`crate::health::ClientHealth::ClientUnsupported`].
    ClientUnsupported,
}

impl From<crate::health::ClientHealth> for FfiClientHealth {
    fn from(h: crate::health::ClientHealth) -> Self {
        use crate::health::ClientHealth as H;
        match h {
            H::Smooth => FfiClientHealth::Smooth,
            H::DecodeDegrading => FfiClientHealth::DecodeDegrading,
            H::PresentationDegrading => FfiClientHealth::PresentationDegrading,
            H::BackgroundedOrHidden => FfiClientHealth::BackgroundedOrHidden,
            H::ClientUnsupported => FfiClientHealth::ClientUnsupported,
        }
    }
}

/// FFI mirror of [`crate::health::HealthInputs`] — the telemetry snapshot the shell samples and
/// hands to [`classify_health`]. Thresholded metrics are `nil` when not measured this tick.
#[derive(Debug, Clone, Copy, uniffi::Record, Default)]
pub struct FfiHealthInputs {
    /// Mean per-frame decode time, ms; `nil` when unmeasured.
    #[uniffi(default = None)]
    pub decode_ms: Option<f64>,
    /// Present-interval standard deviation, ms; `nil` when unmeasured.
    #[uniffi(default = None)]
    pub present_sd_ms: Option<f64>,
    /// Present-interval p95, ms; `nil` when unmeasured.
    #[uniffi(default = None)]
    pub present_p95_ms: Option<f64>,
    /// Freeze events observed this window.
    #[uniffi(default = 0)]
    pub freeze_count: u32,
    /// Whether the render surface is backgrounded/hidden.
    #[uniffi(default = false)]
    pub is_hidden: bool,
    /// Per-profile frame budget, ms; `nil`/`<=0` ⇒ the absolute 25 ms ceiling.
    #[uniffi(default = None)]
    pub profile_frame_budget_ms: Option<f64>,
    /// Set when the decoder hard-failed on the stream.
    #[uniffi(default = false)]
    pub decode_failed: bool,
}

impl From<FfiHealthInputs> for crate::health::HealthInputs {
    fn from(i: FfiHealthInputs) -> Self {
        crate::health::HealthInputs {
            decode_ms: i.decode_ms,
            present_sd_ms: i.present_sd_ms,
            present_p95_ms: i.present_p95_ms,
            freeze_count: i.freeze_count,
            is_hidden: i.is_hidden,
            profile_frame_budget_ms: i.profile_frame_budget_ms,
            decode_failed: i.decode_failed,
        }
    }
}

/// FFI mirror of [`crate::health::HealthResult`] — the class plus a short reason (`""` for smooth).
#[derive(uniffi::Record)]
pub struct FfiHealthResult {
    /// The classified health.
    pub class: FfiClientHealth,
    /// A short reason for admin diagnostics (`""` when smooth).
    pub reason: String,
}

/// Classify one playback-telemetry snapshot into a [`FfiClientHealth`] (P9-07). Pure and
/// stateless — the shell calls it per sample and keeps any last-class memory itself. **Never**
/// use the result to drive server ABR (hard invariant; see [`crate::health`]).
#[uniffi::export]
pub fn classify_health(inputs: FfiHealthInputs) -> FfiHealthResult {
    let result = crate::health::classify(&inputs.into());
    FfiHealthResult {
        class: result.class.into(),
        reason: result.reason,
    }
}

/// Translate a macOS virtual keycode (`NSEvent.keyCode`) to a Linux evdev keycode for the
/// `input.md` `k` message, or `nil` when the key has no sensible evdev target (the shell drops
/// it — never sends a fabricated code). See [`crate::keymap`]. The macOS shell's key handler is a
/// thin call: read `event.keyCode`, translate here, send [`FfiInputEvent::Key`] if non-nil.
#[uniffi::export]
pub fn evdev_from_macos_keycode(keycode: u16) -> Option<u32> {
    crate::keymap::evdev_from_macos_keycode(keycode)
}

/// Convert a macOS scroll delta (`NSEvent.scrollingDeltaX`/`Y`) to the `input.md` `ms` units.
/// See [`crate::keymap::scroll_units_from_macos`] for the derivation.
///
/// Pass `hasPreciseDeltas` from `NSEvent.hasPreciseScrollingDeltas`. A precise (trackpad) delta is
/// already in the wire's units and passes through; a classic wheel reports lines and is scaled to
/// pixels. Sending a raw non-precise delta scrolls 40x too slowly (NCR-19/POL-15).
#[uniffi::export]
pub fn scroll_units_from_macos(delta: f64, has_precise_deltas: bool) -> f64 {
    crate::keymap::scroll_units_from_macos(delta, has_precise_deltas)
}

/// Translate an `NSEvent.buttonNumber` to its Linux `BTN_*` input code, or `nil` for a button with
/// no evdev equivalent (which the shell drops — never a fabricated code). Covers the back/forward
/// side buttons (3 and 4) and, intentionally, 5 to 7 (`BTN_FORWARD`, `BTN_BACK`, `BTN_TASK`), as
/// well as the primary three; see [`crate::keymap::button_from_macos`].
#[uniffi::export]
pub fn button_from_macos(button_number: i64) -> Option<u32> {
    crate::keymap::button_from_macos(button_number)
}

// --- A4 control-plane payload mirrors (Track A3/A4) -------------------------------------
//
// The new `control::Client` endpoints (logout, /v1/me/profiles, /v1/sessions, /v1/me/password)
// return the OpenAPI-generated `crate::api` models, which carry `uuid::Uuid` / `chrono::DateTime`
// fields and derives that don't all map onto UniFFI. These are the thin shell-facing mirrors the
// SwiftUI shell renders — ids/timestamps flattened to `String` at the boundary, enum-ish contract
// fields kept as their stable wire strings. The live network calls are FFI-wired when the control
// transport lands (P9-05+); these payload types + `From` bridges are what the shell holds now.

/// FFI mirror of [`crate::control::PasswordChangeOutcome`] — the result of a change-password.
/// `needs_relogin` is the shell's cue to route the user back to the login screen (all tokens were
/// revoked server-side; `POST /v1/me/password`).
#[derive(uniffi::Record)]
pub struct FfiPasswordChangeResult {
    /// `true` when the caller must re-authenticate (always, on the contract's `204`).
    pub needs_relogin: bool,
}

impl From<crate::control::PasswordChangeOutcome> for FfiPasswordChangeResult {
    fn from(o: crate::control::PasswordChangeOutcome) -> Self {
        FfiPasswordChangeResult {
            needs_relogin: o.needs_relogin,
        }
    }
}

/// FFI mirror of a `GET /v1/sessions` item ([`crate::control::Session`]) — the shell's
/// "Continue playing" rail row (Track C1 upgrade hook). `state`/`state_detail` are the stable wire
/// strings; ids and timestamps are flattened to `String`.
#[derive(uniffi::Record)]
pub struct FfiSessionSummary {
    /// Session UUID (string).
    pub id: String,
    /// The app this session runs (UUID string).
    pub app_id: String,
    /// The assigned host (UUID string); `nil` until assigned.
    #[uniffi(default = None)]
    pub host_id: Option<String>,
    /// Lifecycle state wire value (`pending`/`assigned`/…/`failed`).
    pub state: String,
    /// Free-text detail (e.g. `pipeline live`, `swapping`); `nil` when absent.
    #[uniffi(default = None)]
    pub state_detail: Option<String>,
    /// The selected stream-profile id; `nil` for a legacy/tier/override launch.
    #[uniffi(default = None)]
    pub profile_id: Option<String>,
    /// RFC3339 creation timestamp.
    pub created_at: String,
    /// RFC3339 start timestamp; `nil` until running.
    #[uniffi(default = None)]
    pub started_at: Option<String>,
    /// RFC3339 end timestamp; `nil` until terminal.
    #[uniffi(default = None)]
    pub ended_at: Option<String>,
}

impl From<crate::api::Session> for FfiSessionSummary {
    fn from(s: crate::api::Session) -> Self {
        FfiSessionSummary {
            id: s.id.to_string(),
            app_id: s.app_id.to_string(),
            host_id: s.host_id.map(|u| u.to_string()),
            state: s.state.to_string(),
            state_detail: s.state_detail,
            profile_id: s.profile_id,
            created_at: s.created_at.to_rfc3339(),
            started_at: s.started_at.map(|t| t.to_rfc3339()),
            ended_at: s.ended_at.map(|t| t.to_rfc3339()),
        }
    }
}

/// FFI mirror of [`crate::control::ProfileReason`] — a stable reason code + human message behind
/// an eligibility verdict (`GET /v1/me/profiles`).
#[derive(uniffi::Record)]
pub struct FfiProfileReason {
    /// Stable reason code (e.g. `bandwidth_too_low`, `probe_missing`).
    pub code: String,
    /// Human-readable explanation.
    pub message: String,
}

impl From<crate::api::ProfileReason> for FfiProfileReason {
    fn from(r: crate::api::ProfileReason) -> Self {
        FfiProfileReason {
            code: r.code,
            message: r.message,
        }
    }
}

/// FFI projection of a launch-profile eligibility verdict
/// ([`crate::control::LaunchProfileEvaluation`]) — one row of the tier UI. Geometry is the
/// profile's advertised top-rung nominal value; the resolved session stream remains authoritative.
#[derive(uniffi::Record)]
pub struct FfiProfileEligibility {
    /// Launch-profile id (the `profile_id` a launch selects).
    pub id: String,
    /// Human-facing display name (e.g. `1080p · 60 FPS`).
    pub display_name: String,
    /// Stream width in pixels.
    pub width: u32,
    /// Stream height in pixels.
    pub height: u32,
    /// Stream frame rate.
    pub fps: u32,
    /// Eligibility verdict wire value (`eligible`/`risky`/`ineligible`).
    pub eligibility: String,
    /// The reason codes behind the verdict.
    pub reasons: Vec<FfiProfileReason>,
}

impl TryFrom<crate::api::LaunchProfileEvaluation> for FfiProfileEligibility {
    type Error = String;

    fn try_from(p: crate::api::LaunchProfileEvaluation) -> Result<Self, Self::Error> {
        let width = u32::try_from(p.nominal.width)
            .map_err(|_| format!("profile {} has invalid nominal width", p.id))?;
        let height = u32::try_from(p.nominal.height)
            .map_err(|_| format!("profile {} has invalid nominal height", p.id))?;
        let fps = u32::try_from(p.nominal.fps)
            .map_err(|_| format!("profile {} has invalid nominal fps", p.id))?;

        Ok(FfiProfileEligibility {
            id: p.id,
            display_name: p.display_name,
            width,
            height,
            fps,
            eligibility: p.eligibility.to_string(),
            reasons: p.reasons.into_iter().map(Into::into).collect(),
        })
    }
}

/// FFI mirror of [`crate::control::ProfilesResponse`] — the `GET /v1/me/profiles` recommendation
/// (AS10-02) that drives the launch-modal tier UI (Track C2).
#[derive(uniffi::Record)]
pub struct FfiProfilesRecommendation {
    /// The recommended profile id (highest fully-eligible profile, or the conservative default).
    pub recommended_id: String,
    /// Recommendation confidence wire value (`high`/`low`).
    pub confidence: String,
    /// Top-level advisory notes (e.g. `probe_missing`).
    pub notes: Vec<FfiProfileReason>,
    /// Per-profile eligibility verdicts.
    pub profiles: Vec<FfiProfileEligibility>,
}

impl TryFrom<crate::api::ProfilesResponse> for FfiProfilesRecommendation {
    type Error = String;

    fn try_from(r: crate::api::ProfilesResponse) -> Result<Self, Self::Error> {
        Ok(FfiProfilesRecommendation {
            recommended_id: r.recommended_id,
            confidence: r.confidence.to_string(),
            notes: r.notes.into_iter().map(Into::into).collect(),
            profiles: r
                .profiles
                .into_iter()
                .filter(crate::player::profile_is_offerable)
                .map(TryInto::try_into)
                .collect::<Result<_, _>>()?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ffi_version_accessors() {
        assert_eq!(contract_version(), crate::CONTRACT_VERSION);
        assert_eq!(client_version(), crate::CLIENT_VERSION);
    }

    #[test]
    fn ffi_input_serializes_like_internal() {
        let json = input_event_to_wire_json(FfiInputEvent::MouseButton {
            button: 272,
            pressed: true,
        });
        assert_eq!(json, r#"{"t":"mb","button":272,"pressed":true}"#);
    }

    #[test]
    fn ffi_capability_report_builds_full_post_body_and_applies_guard() {
        let probe = FfiDeviceProbe {
            already_posted: false,
            client_name: "quasar-native-macos".into(),
            os_name: "macOS".into(),
            os_version: "15.5".into(),
            os_arch: "arm64".into(),
            rtt_ms: Some(6),
            downlink_kbps: Some(42), // sub-100: a probe artifact → must normalise to null
            display: Some(FfiDisplayInfo {
                width: 3456,
                height: 2234,
                device_pixel_ratio: 2.0,
                refresh_hz: Some(120.0),
                hdr: Some(true),
                vrr: Some(true),
            }),
            controllers: Vec::new(),
        };
        let json = build_native_capability_report_json("dev-key-1".into(), probe);
        let v: serde_json::Value = serde_json::from_str(&json).unwrap();

        assert_eq!(v["device_key"], "dev-key-1");
        assert_eq!(v["capabilities"]["client_type"], "native");
        assert_eq!(v["capabilities"]["rtt_ms"], 6);
        // The guard routed through the FFI: an implausible downlink is null, not 42.
        assert!(v["capabilities"]["bandwidth_kbps"].is_null());
        // Native High decode advertised; display carried through.
        let profiles = v["capabilities"]["decode"]["h264"]["profiles"]
            .as_array()
            .unwrap();
        assert!(profiles.iter().any(|p| p == "high"));
        assert_eq!(v["capabilities"]["display"]["width"], 3456);
        // No controllers connected -> empty array, not omitted.
        assert_eq!(
            v["capabilities"]["input"]["controllers"]
                .as_array()
                .unwrap()
                .len(),
            0
        );
    }

    #[test]
    fn ffi_capability_report_carries_controllers_through() {
        let probe = FfiDeviceProbe {
            already_posted: false,
            client_name: "quasar-native-macos".into(),
            os_name: "macOS".into(),
            os_version: "15.5".into(),
            os_arch: "arm64".into(),
            rtt_ms: None,
            downlink_kbps: None,
            display: None,
            controllers: vec![FfiControllerInfo {
                kind: "dualsense".into(),
                rumble: true,
                haptics: true,
                player: 0,
            }],
        };
        let json = build_native_capability_report_json("dev-key-1".into(), probe);
        let v: serde_json::Value = serde_json::from_str(&json).unwrap();
        let controllers = v["capabilities"]["input"]["controllers"]
            .as_array()
            .unwrap();
        assert_eq!(controllers.len(), 1);
        assert_eq!(controllers[0]["type"], "dualsense");
        assert_eq!(controllers[0]["rumble"], true);
        assert_eq!(controllers[0]["haptics"], true);
        assert_eq!(controllers[0]["player"], 0);
    }

    #[test]
    fn ffi_classify_health_bridges_to_core() {
        // Hidden-first preempts even a failed decode (mirrors the core rule).
        let hidden = classify_health(FfiHealthInputs {
            is_hidden: true,
            decode_failed: true,
            ..Default::default()
        });
        assert!(matches!(
            hidden.class,
            FfiClientHealth::BackgroundedOrHidden
        ));

        // Nominal snapshot → smooth with empty reason.
        let smooth = classify_health(FfiHealthInputs {
            decode_ms: Some(1.5),
            profile_frame_budget_ms: Some(16.6),
            ..Default::default()
        });
        assert!(matches!(smooth.class, FfiClientHealth::Smooth));
        assert_eq!(smooth.reason, "");
    }

    #[test]
    fn ffi_evdev_keycode_bridges_to_core() {
        assert_eq!(evdev_from_macos_keycode(0x00), Some(30)); // A -> KEY_A
        assert_eq!(evdev_from_macos_keycode(0x24), Some(28)); // Return -> KEY_ENTER
        assert_eq!(evdev_from_macos_keycode(0x3F), None); // fn key -> dropped
    }

    // --- A4 control-plane payload mirror bridges --------------------------------------

    #[test]
    fn ffi_password_change_result_mirrors_outcome() {
        let ffi: FfiPasswordChangeResult = crate::control::PasswordChangeOutcome {
            needs_relogin: true,
        }
        .into();
        assert!(ffi.needs_relogin);
    }

    #[test]
    fn ffi_session_summary_flattens_uuid_and_timestamps() {
        let session: crate::api::Session = serde_json::from_value(serde_json::json!({
            "id": "33333333-3333-3333-3333-333333333333",
            "user_id": "11111111-1111-1111-1111-111111111111",
            "app_id": "22222222-2222-2222-2222-222222222222",
            "host_id": "44444444-4444-4444-4444-444444444444",
            "state": "running", "state_detail": "pipeline live", "error_message": null,
            "kind": "play", "launch_progress": null, "shared_home_app_id": null,
            "profile_id": "1080p60",
            "stream": { "width": 1920, "height": 1080, "fps": 60, "bitrate_kbps": 15000 },
            "created_at": "2026-06-01T00:00:00Z", "started_at": "2026-06-01T00:00:01Z",
            "ended_at": null
        }))
        .unwrap();

        let ffi: FfiSessionSummary = session.into();
        assert_eq!(ffi.id, "33333333-3333-3333-3333-333333333333");
        assert_eq!(ffi.app_id, "22222222-2222-2222-2222-222222222222");
        assert_eq!(
            ffi.host_id.as_deref(),
            Some("44444444-4444-4444-4444-444444444444")
        );
        assert_eq!(ffi.state, "running");
        assert_eq!(ffi.state_detail.as_deref(), Some("pipeline live"));
        assert_eq!(ffi.created_at, "2026-06-01T00:00:00+00:00");
        assert_eq!(ffi.started_at.as_deref(), Some("2026-06-01T00:00:01+00:00"));
        assert_eq!(ffi.ended_at, None);
    }

    #[test]
    fn ffi_profiles_recommendation_mirrors_tier_ui_fields() {
        let resp: crate::api::ProfilesResponse = serde_json::from_value(serde_json::json!({
            "recommended_id": "1080p60",
            "confidence": "high",
            "notes": [ { "code": "probe_missing", "message": "no probe" } ],
            "profiles": [ {
                "id": "1080p60", "display_name": "1080p · 60 FPS",
                "description": "Balanced 1080p launch profile",
                "nominal": { "width": 1920, "height": 1080, "fps": 60,
                             "bitrate_kbps": 12000 },
                "eligibility": "risky",
                "reasons": [ { "code": "bandwidth_too_low", "message": "..." } ],
                "rungs": [ {
                    "id": "1080p60-h264", "display_name": "1080p H.264",
                    "codec": "h264", "width": 1920, "height": 1080, "fps": 60,
                    "h264_profile": "high", "nominal_bitrate_kbps": 12000,
                    "min_offer_bandwidth_kbps": 14400,
                    "recommended_offer_bandwidth_kbps": 18000, "headroom_factor": 1.5,
                    "abr_floor_kbps": 4000, "max_startup_rtt_ms": 0,
                    "min_decode_height": 1080, "high_refresh_display": "none",
                    "hardware_encoder_required": false, "browser_client": "recommended",
                    "playout0_ms": 50, "visibility": "internal", "position": 1,
                    "eligibility": "eligible", "reasons": []
                } ]
            } ]
        }))
        .unwrap();

        let mut invalid = resp.clone();
        invalid.profiles[0].nominal.width = -1;
        assert!(FfiProfilesRecommendation::try_from(invalid).is_err());

        let ffi = FfiProfilesRecommendation::try_from(resp.clone()).unwrap();
        assert_eq!(ffi.recommended_id, "1080p60");
        assert_eq!(ffi.confidence, "high");
        assert_eq!(ffi.notes[0].code, "probe_missing");
        assert_eq!(ffi.profiles.len(), 1);
        let p = &ffi.profiles[0];
        assert_eq!(p.id, "1080p60");
        assert_eq!(p.display_name, "1080p · 60 FPS");
        assert_eq!((p.width, p.height, p.fps), (1920, 1080, 60));
        assert_eq!(p.eligibility, "risky");
        assert_eq!(p.reasons[0].code, "bandwidth_too_low");

        // ACC-35: a profile whose only rung is an unrecognized codec is not offered.
        let mut pyrowave = resp.clone();
        pyrowave.profiles[0].rungs[0].codec = crate::api::CatalogCodec::Unknown("pyrowave".into());
        let ffi = FfiProfilesRecommendation::try_from(pyrowave).unwrap();
        assert!(ffi.profiles.is_empty());
    }
}
