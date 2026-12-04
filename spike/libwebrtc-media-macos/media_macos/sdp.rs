//! H.264 profile reconciliation for the LiveKit VideoToolbox decode path (P9-05).
//!
//! ## Why this exists (the proven P9-03/P9-05 finding)
//!
//! The server, launched with the explicit override `POST /v1/sessions {stream:{h264_profile:
//! "high"}}`, emits genuine H.264 **High** (`profile-level-id` starting `64002a`). But the
//! LiveKit prebuilt libwebrtc's VideoToolbox (ObjC) decoder *factory* only **advertises**
//! Constrained-High (`640c1f`) and constrained-baseline (`42…`) in SDP negotiation — it does
//! **not** advertise full High (`6400…`) or full Main (`4d40…`). So when WebRTC negotiates the
//! offered profile:
//!   - a full-High / full-Main offer either fails to match VideoToolbox, or routes to the
//!     software OpenH264 fallback (constrained-baseline only → **0 decoded frames**).
//!
//! The VideoToolbox *decoder itself* decodes the real High/Main bitstream perfectly — it reads
//! the in-band SPS and does not care about the SDP's `profile-level-id`. The only problem is
//! WebRTC's *SDP-level routing*. So we rewrite the offered `profile-level-id` to a
//! VideoToolbox-advertised value **before** `set_remote_description`, which routes the m-line to
//! VideoToolbox; the actual (unchanged) High bitstream then decodes in hardware.
//!
//! This is a deliberate, narrowly-scoped SDP rewrite, **not** a transcode: the RTP payload —
//! the H.264 NAL units — is untouched. It is the same trick the spike proved on both rigs.
//!
//! ## Upstream-fix path (so this munge is temporary)
//!
//! The clean fix is to make the decoder factory advertise the profiles VideoToolbox can
//! actually decode, or to inject our own `VideoDecoderFactory`. P9-03 (GATE-RESULT Axis 3)
//! found libwebrtc 0.3.37 exposes **no** `VideoDecoderFactory` injection point. The upstream
//! fixes, in preference order, are:
//!   1. Patch the LiveKit ObjC `RTCDefaultVideoDecoderFactory` to advertise High/Main
//!      (`livekit/rust-sdks` → `webrtc-sys`), or
//!   2. Land a real decoder-factory injection in the binding (P9-03 Axis-3 follow-up), then
//!      register a factory that claims High/Main and forwards to VideoToolbox.
//!
//! Either removes the need for this SDP rewrite. Until then, [`reconcile_h264_profile`] is the
//! supported path and is exercised by the live playback binary.

/// The H.264 `profile-level-id` the LiveKit VideoToolbox factory advertises and that we route
/// High/Main offers onto: **Constrained-High, level 4.2** (`640c2a`).
///
/// Byte layout: `64` = High profile_idc, `0c` = constraint flags with the
/// constrained-high bits set, `2a` = level 4.2 (matches the `…002a` level in the server's
/// `64002a` High offer, so we preserve the negotiated level).
pub const VIDEOTOOLBOX_CONSTRAINED_HIGH_42: &str = "640c2a";

/// Rewrite every H.264 `profile-level-id` in `offer_sdp` that the VideoToolbox factory would
/// reject (full High `6400…`, full Main `4d40…`) to a VideoToolbox-advertised profile so the
/// m-line routes to the hardware decoder. The H.264 bitstream itself is never touched — only
/// the SDP fmtp attribute is. Returns the (possibly) rewritten SDP and a log of the rewrites
/// applied (`(from, to)` pairs) for diagnostics.
///
/// Profiles VideoToolbox already advertises (constrained-baseline `42…`, constrained-high
/// `640c…`) are left untouched.
pub fn reconcile_h264_profile(offer_sdp: &str) -> (String, Vec<(String, String)>) {
    let mut out = offer_sdp.to_string();
    let mut rewrites = Vec::new();

    for from in distinct_profile_level_ids(offer_sdp) {
        let lower = from.to_ascii_lowercase();
        let needs_route = is_full_high(&lower) || is_full_main(&lower);
        if !needs_route {
            continue;
        }
        // Preserve the offered level byte (last two hex chars) when routing, so we don't
        // accidentally claim a higher/lower level than the stream actually uses.
        let to = route_target_for(&lower);
        if to == lower {
            continue;
        }
        let before = out.clone();
        out = out.replace(
            &format!("profile-level-id={from}"),
            &format!("profile-level-id={to}"),
        );
        if out != before {
            rewrites.push((from, to));
        }
    }

    (out, rewrites)
}

/// `true` for a *full* High profile (`6400…`) — High whose constraint byte is `00` (i.e. NOT
/// already constrained-high `640c…`). These are the ones VideoToolbox won't accept by SDP.
fn is_full_high(plid_lower: &str) -> bool {
    plid_lower.starts_with("6400")
}

/// `true` for a Main profile (`4d40…`). VideoToolbox's factory does not advertise Main either,
/// so Main offers must also be routed to a constrained profile it does advertise.
fn is_full_main(plid_lower: &str) -> bool {
    plid_lower.starts_with("4d")
}

/// Choose the VideoToolbox-advertised target profile-level-id for a given offered one,
/// preserving the offered level byte where possible.
fn route_target_for(plid_lower: &str) -> String {
    // Keep the last two hex chars (the level_idc) and force the profile_idc + constraint byte
    // to Constrained-High (`640c`). E.g. `64002a` -> `640c2a`, `4d402a` -> `640c2a`.
    let level = plid_lower.get(4..6).unwrap_or("2a");
    format!("640c{level}")
}

/// Collect each distinct `profile-level-id` value (6 hex chars) present in the SDP, in order of
/// first appearance.
pub fn distinct_profile_level_ids(sdp: &str) -> Vec<String> {
    const KEY: &str = "profile-level-id=";
    let mut seen: Vec<String> = Vec::new();
    for line in sdp.lines() {
        if let Some(idx) = line.find(KEY) {
            let rest = &line[idx + KEY.len()..];
            let hex: String = rest.chars().take(6).collect();
            if hex.len() == 6 && !seen.contains(&hex) {
                seen.push(hex);
            }
        }
    }
    seen
}

/// Human-readable summary of the H.264 profiles in an SDP (for logs / the verdict JSON), e.g.
/// `"64002a (high), 42e01f (constrained-baseline/baseline)"`.
pub fn describe_h264_profiles(sdp: &str) -> Option<String> {
    let ids = distinct_profile_level_ids(sdp);
    if ids.is_empty() {
        return None;
    }
    let described: Vec<String> = ids
        .iter()
        .map(|hex| {
            let name = match hex.get(0..2).map(|s| s.to_ascii_lowercase()).as_deref() {
                Some("42") => "constrained-baseline/baseline",
                Some("4d") => "main",
                Some("64") if hex.to_ascii_lowercase().starts_with("640c") => "constrained-high",
                Some("64") => "high",
                _ => "unknown",
            };
            format!("{hex} ({name})")
        })
        .collect();
    Some(described.join(", "))
}

#[cfg(test)]
mod tests {
    use super::*;

    const HIGH_OFFER: &str = "\
m=video 9 UDP/TLS/RTP/SAVPF 96\r
a=rtpmap:96 H264/90000\r
a=fmtp:96 level-asymmetry-allowed=1;packetization-mode=1;profile-level-id=64002a\r
";

    #[test]
    fn routes_full_high_to_constrained_high_preserving_level() {
        let (out, rewrites) = reconcile_h264_profile(HIGH_OFFER);
        assert!(out.contains("profile-level-id=640c2a"));
        assert!(!out.contains("profile-level-id=64002a"));
        assert_eq!(rewrites, vec![("64002a".to_string(), "640c2a".to_string())]);
    }

    #[test]
    fn routes_main_to_constrained_high() {
        let sdp = "a=fmtp:96 profile-level-id=4d401f\r\n";
        let (out, rewrites) = reconcile_h264_profile(sdp);
        assert!(out.contains("profile-level-id=640c1f"));
        assert_eq!(rewrites, vec![("4d401f".to_string(), "640c1f".to_string())]);
    }

    #[test]
    fn leaves_already_advertised_profiles_untouched() {
        // constrained-high and constrained-baseline are advertised; no rewrite.
        let sdp = "a=fmtp:96 profile-level-id=640c1f\r\na=fmtp:97 profile-level-id=42e01f\r\n";
        let (out, rewrites) = reconcile_h264_profile(sdp);
        assert_eq!(out, sdp);
        assert!(rewrites.is_empty());
    }

    #[test]
    fn distinct_ids_dedupe_in_order() {
        let sdp = "profile-level-id=64002a\nprofile-level-id=42e01f\nprofile-level-id=64002a";
        assert_eq!(
            distinct_profile_level_ids(sdp),
            vec!["64002a".to_string(), "42e01f".to_string()]
        );
    }

    #[test]
    fn describe_names_profiles() {
        let d = describe_h264_profiles(HIGH_OFFER).unwrap();
        assert!(d.contains("64002a (high)"));
    }
}
