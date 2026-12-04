//! NCR-15 — the redaction scrubber and the bounded rings behind the diagnostic bundle.
//!
//! The player-level tests (a bundle built mid-session and after teardown, section counts against a
//! real session) live in `player_policy.rs`, where the fake control plane and engine already are.
//! What is here is the part that has to be right regardless of any session: what the scrubber does
//! to a line, and what a ring does when it fills.

use quasar_client_core::diagnostics::{redact, Ring, REDACTED};

/// Every shape a credential is known to arrive in, and what must be left of it.
///
/// Golden rather than property-based on purpose: these are the exact strings this client's own
/// logs, headers and URLs produce, and a regression here is a leak, not a rounding error.
#[test]
fn the_scrubber_removes_every_credential_shape_this_client_produces() {
    let cases: &[(&str, &str, usize)] = &[
        // The header, as the control client builds it. The scheme survives — knowing *which*
        // scheme was sent is diagnostic; the credential never is.
        (
            "Authorization: Bearer abcdef0123456789",
            "Authorization: Bearer [REDACTED]",
            1,
        ),
        (
            "authorization: bearer abcdef0123456789",
            "authorization: bearer [REDACTED]",
            1,
        ),
        ("Authorization: Basic dXNlcjpwdw==", "Authorization: Basic [REDACTED]", 1),
        // A signaling URL with the one-shot token in its query.
        (
            "connecting to wss://rig-01.example/v1/signal?token=9f3c1a2b&peer=video",
            "connecting to wss://rig-01.example/v1/signal?token=[REDACTED]&peer=video",
            1,
        ),
        // The dev-login header.
        (
            "X-Quasar-Dev-Key: 0123456789abcdef",
            "X-Quasar-Dev-Key: [REDACTED]",
            1,
        ),
        // A JSON body echoed into a log line.
        (
            r#"{"access_token":"secret-value","expires_at":1730000000}"#,
            r#"{"access_token":"[REDACTED]","expires_at":1730000000}"#,
            1,
        ),
        (
            r#"{"refresh_token": "rt-1", "device_key": "dk-1"}"#,
            r#"{"refresh_token": "[REDACTED]", "device_key": "[REDACTED]"}"#,
            2,
        ),
        // A JWT with no surrounding key at all — matched on shape.
        (
            "token rejected: eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NSJ9.dBjftJeZ4CVPmB92K27uhbUJU1p1r_wW1gFWFOEjXk",
            "token rejected: [REDACTED]",
            1,
        ),
        // A password in a connection string.
        (
            "signaling connect failed (password=hunter2)",
            "signaling connect failed (password=[REDACTED])",
            1,
        ),
        // Both shapes on one line, counted once each.
        (
            "GET /v1/sessions?token=abc with Authorization: Bearer xyz",
            "GET /v1/sessions?token=[REDACTED] with Authorization: Bearer [REDACTED]",
            2,
        ),
    ];

    for (input, expected, count) in cases {
        let redacted = redact(input);
        assert_eq!(&redacted.text, expected, "scrubbing {input:?}");
        assert_eq!(redacted.count, *count, "redaction count for {input:?}");
        assert!(
            !redacted.text.contains("hunter2")
                && !redacted.text.contains("abcdef0123456789")
                && !redacted.text.contains("9f3c1a2b"),
            "a credential survived: {}",
            redacted.text
        );
    }
}

/// The scrubber must not eat the diagnostics it exists to preserve.
///
/// The named-value rule matches the **whole** identifier, so `keyframe=` and `monotonic=` are
/// untouched even though one contains `key` and the other does not look like anything. A scrubber
/// that redacted everything would pass the test above and be useless.
#[test]
fn the_scrubber_leaves_ordinary_engine_output_alone() {
    let untouched = [
        "video pipeline: keyframe=17 monotonic=4211 fps=60",
        "decode_ms p50=3.1 p95=7.4 sigma=0.9",
        "vtdec_hw negotiated NV12 1920x1080",
        "wss://rig-01.example/v1/signal",
        // `sig=` is a deliberate gap, not an oversight. An SDP/RTP signature is a fingerprint of
        // what was negotiated — the single most useful thing in a bundle about a session that
        // would not start — and it is not a credential: it authenticates nothing and grants
        // nothing. Redacting it would cost the diagnosis and buy no privacy. Pinned as a golden so
        // that stays a decision rather than an accident of the name list.
        "sig=a1b2c3d4 codec=h264 profile=high",
        "answer sig=deadbeef accepted",
        "photon-gstreamer: audio warning: clock skew (Some(\"jitterbuffer\"))",
        "version 1.24.3 built against 1.24.0",
    ];
    for line in untouched {
        let redacted = redact(line);
        assert_eq!(redacted.text, line, "the scrubber damaged {line:?}");
        assert_eq!(redacted.count, 0);
    }
}

/// Scrubbing an already-scrubbed line changes nothing and counts nothing.
///
/// Both the engine ring and the recorder scrub, so every engine line goes through twice. A
/// non-idempotent scrubber would double the reported redaction count and make the manifest lie.
#[test]
fn scrubbing_twice_is_the_same_as_scrubbing_once() {
    for line in [
        "Authorization: Bearer abcdef0123456789",
        "wss://rig/v1/signal?token=9f3c1a2b",
        r#"{"access_token":"secret-value"}"#,
    ] {
        let once = redact(line);
        let twice = redact(&once.text);
        assert_eq!(twice.text, once.text);
        assert_eq!(twice.count, 0, "re-scrubbing {line:?} counted again");
    }
}

/// Text glued to a marker an earlier pass wrote must not escape.
///
/// The bypass this pins: `already_redacted` establishes that a value *starts* with the marker, but
/// `]` is a value terminator, so resuming the scan just past the marker lands on whatever followed
/// it. `realsecret` matches no rule of its own, so it was copied out verbatim — a scrubbed line
/// that still carried its secret, which is the worst failure this module has. Everything up to the
/// value's real terminator belongs to the same value and goes with it.
#[test]
fn a_secret_glued_to_an_existing_marker_does_not_survive() {
    let cases: &[(&str, &str, usize)] = &[
        ("token=[REDACTED]realsecret", "token=[REDACTED]", 1),
        ("Bearer [REDACTED]x", "Bearer [REDACTED]", 1),
        (
            "Authorization: Bearer [REDACTED]leftover",
            "Authorization: Bearer [REDACTED]",
            1,
        ),
        (
            r#"{"access_token":"[REDACTED]tail"}"#,
            r#"{"access_token":"[REDACTED]"}"#,
            1,
        ),
        // The marker followed by a real terminator is already clean: nothing to drop, nothing to
        // count. This is the ordinary double-scrub case and must stay free.
        (
            "wss://rig/v1/signal?token=[REDACTED]&peer=video",
            "wss://rig/v1/signal?token=[REDACTED]&peer=video",
            0,
        ),
    ];
    for (input, expected, count) in cases {
        let redacted = redact(input);
        assert_eq!(&redacted.text, expected, "scrubbing {input:?}");
        assert_eq!(redacted.count, *count, "redaction count for {input:?}");
        for leak in ["realsecret", "leftover", "tail"] {
            assert!(
                !redacted.text.contains(leak),
                "{leak:?} escaped: {}",
                redacted.text
            );
        }
    }
}

/// Multi-byte input survives intact.
///
/// A byte-at-a-time `push(byte as char)` turns every UTF-8 sequence into mojibake — silently, in
/// the one document that exists to be read. The scanner copies untouched input in slices, cutting
/// only on ASCII bytes it matched, which are always character boundaries.
#[test]
fn non_ascii_text_passes_through_the_scrubber_unharmed() {
    let lines = [
        "décodeur vidéo: matériel indisponible",
        "デコーダが見つかりません",
        "warning: — em dash, ünïcödé, gamepad attached",
    ];
    for line in lines {
        let redacted = redact(line);
        assert_eq!(redacted.text, line, "the scrubber corrupted {line:?}");
        assert_eq!(redacted.count, 0);
    }

    // And with a real secret alongside it, so the replacement path is exercised too.
    let mixed = redact("décodeur: token=abc123 — échec");
    assert_eq!(mixed.text, "décodeur: token=[REDACTED] — échec");
    assert_eq!(mixed.count, 1);
}

#[test]
fn a_ring_keeps_the_newest_entries_and_reports_the_ones_it_evicted() {
    let mut ring: Ring<u32> = Ring::new(4);
    assert!(ring.is_empty());
    for value in 0..4 {
        ring.push(value);
    }
    assert_eq!(ring.len(), 4);
    assert_eq!(
        ring.dropped(),
        0,
        "a ring that has not filled drops nothing"
    );

    for value in 4..1_000 {
        ring.push(value);
    }
    assert_eq!(ring.len(), 4, "the ring must not grow past its capacity");
    assert_eq!(ring.capacity(), 4);
    assert_eq!(
        ring.iter().copied().collect::<Vec<_>>(),
        vec![996, 997, 998, 999],
        "the newest entries are the ones worth keeping"
    );
    assert_eq!(
        ring.dropped(),
        996,
        "a truncated history must say how much it lost"
    );
}

/// A zero capacity would make `push` a silent no-op and the bundle permanently empty.
#[test]
fn a_ring_cannot_be_built_with_no_room_at_all() {
    let mut ring: Ring<u32> = Ring::new(0);
    ring.push(1);
    assert_eq!(ring.len(), 1);
    assert_eq!(ring.iter().copied().collect::<Vec<_>>(), vec![1]);
}

#[test]
fn the_replacement_marker_is_what_the_scrubber_actually_writes() {
    assert!(redact("token=abc").text.contains(REDACTED));
}
