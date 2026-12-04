import Foundation
import Security

/// Self-test executable for the macOS shell's transport-security, request-gate, and input-mapping
/// pure logic (SH-01, SH-02, SH-03, SH-04, SH-06, SH-09). No XCTest is available in this
/// environment (see `Package.swift`'s header comment) — this runs the same assertions an `XCTestCase` would via `precondition`,
/// which (unlike `assert`) still traps in a release build, so
/// `scripts/check/test-macos-transport-security.sh` gets a real pass/fail signal either way.
///
/// Deliberately Foundation-only: `TransportSecurity.swift`, `ControlTransport.swift`,
/// `ServerTrustEvaluator.swift`, and `ModifierKeyTracker.swift` have no `AppKit`/`QuasarCore`
/// dependency, so this compiles and runs standalone via `swiftc` without linking the Rust static
/// library (see that script).
@main
enum TransportSecurityTests {
    static func main() throws {
        try runServerURLTests()
        try runSignalingURLTests()
        try runRedirectTests()
        try runHTTPAcknowledgementTests()
        try runServerTrustPolicyTests()
        try runAnchoredPinEvaluationTests()
        try runExactLeafPinTests()
        try runDecideEntryPointSkipsAnchoredPathTests()
        try runPinnedCertificateKindPersistenceTests()
        try runDecideHonorsPinKindTests()
        try runCAPinAcceptsLongLivedIssuedLeafTests()
        try runPresentedCertificatesComputesCAPinViabilityTests()
        try runModifierKeyTrackerTests()
        try runTransportResolutionTests()
        print("==> TransportSecurityTests: all checks passed")
    }

    // --- SH-01: structural URL validation (pre-existing) ---------------------------------------

    private static func runServerURLTests() throws {
        try expectServer("https://quasar.example", allowed: true)
        try expectServer("http://10.0.0.8:8080", allowed: true)
        try expectServer("https://user:secret@quasar.example", allowed: false)
        try expectServer("https://quasar.example/path", allowed: false)
        try expectServer("https://quasar.example?token=secret", allowed: false)
        try expectServer("httpsx://quasar.example", allowed: false)
    }

    private static func runSignalingURLTests() throws {
        try expectSignaling("wss://quasar.example/v1/signal", allowed: true)
        try expectSignaling("ws://10.0.0.8/v1/signal", allowed: true)
        try expectSignaling(
            "wss://quasar.example/v1/signal?token=secret",
            allowed: false
        )
    }

    private static func runRedirectTests() throws {
        precondition(TransportSecurity.isAllowedRedirect(
            from: URL(string: "https://quasar.example/start"),
            to: URL(string: "https://quasar.example/next")
        ))
        precondition(!TransportSecurity.isAllowedRedirect(
            from: URL(string: "https://quasar.example/start"),
            to: URL(string: "http://quasar.example/next")
        ))
        precondition(!TransportSecurity.isAllowedRedirect(
            from: URL(string: "https://quasar.example/start"),
            to: URL(string: "https://attacker.example/next")
        ))
        // ACC-131: the same rule as the core's `is_allowed_redirect`: same origin, https only.
        precondition(TransportSecurity.isAllowedRedirect(
            from: URL(string: "https://QUASAR.example/start"),
            to: URL(string: "https://quasar.example:443/next")
        ))
        precondition(!TransportSecurity.isAllowedRedirect(
            from: URL(string: "https://quasar.example:8443/start"),
            to: URL(string: "https://quasar.example:9443/next")
        ))
        precondition(!TransportSecurity.isAllowedRedirect(
            from: URL(string: "http://10.0.0.8:8080/start"),
            to: URL(string: "http://10.0.0.8:8080/next")
        ))
        precondition(!TransportSecurity.isAllowedRedirect(
            from: URL(string: "http://10.0.0.8:8080/start"),
            to: URL(string: "https://10.0.0.8:8080/next")
        ))
        precondition(!TransportSecurity.isAllowedRedirect(from: nil, to: URL(string: "https://quasar.example/")))
    }

    // --- SH-01: per-server HTTP acknowledgement gate --------------------------------------------

    private static func runHTTPAcknowledgementTests() throws {
        let httpURL = URL(string: "http://10.0.0.8:8080/v1/me")!
        let httpsURL = URL(string: "https://quasar.example/v1/me")!
        let wsURL = URL(string: "ws://10.0.0.8:8080/v1/signal")!
        let wssURL = URL(string: "wss://quasar.example/v1/signal")!

        // HTTP refused without the persisted per-server acknowledgement.
        do {
            try TransportSecurity.assertConnectionAllowed(url: httpURL, allowsInsecureHTTP: false)
            preconditionFailure("expected httpRequiresAcknowledgement for un-acknowledged HTTP")
        } catch TransportSecurity.ValidationError.httpRequiresAcknowledgement {
            // expected
        }

        // HTTP allowed once acknowledged.
        try TransportSecurity.assertConnectionAllowed(url: httpURL, allowsInsecureHTTP: true)

        // HTTPS is never gated by the acknowledgement flag either way — the flag only concerns
        // plain HTTP/WS, so this must not throw regardless of its value.
        try TransportSecurity.assertConnectionAllowed(url: httpsURL, allowsInsecureHTTP: false)
        try TransportSecurity.assertConnectionAllowed(url: httpsURL, allowsInsecureHTTP: true)

        // PR #84 review (finding 5): a plain ws:// signaling URL is gated exactly like plain
        // HTTP — same server, same "unencrypted" concern.
        do {
            try TransportSecurity.assertConnectionAllowed(url: wsURL, allowsInsecureHTTP: false)
            preconditionFailure("expected httpRequiresAcknowledgement for un-acknowledged ws://")
        } catch TransportSecurity.ValidationError.httpRequiresAcknowledgement {
            // expected
        }
        try TransportSecurity.assertConnectionAllowed(url: wsURL, allowsInsecureHTTP: true)
        try TransportSecurity.assertConnectionAllowed(url: wssURL, allowsInsecureHTTP: false)
        try TransportSecurity.assertConnectionAllowed(url: wssURL, allowsInsecureHTTP: true)
    }

    // --- SH-06: certificate trust decision (pure) -------------------------------------------------

    private static func runServerTrustPolicyTests() throws {
        // System-trusted: always accepted, pin irrelevant either way.
        precondition(
            ServerTrustPolicy.decide(systemTrusted: true, pinnedTrusted: false) == .trust,
            "system-trusted chain must be accepted even if the anchored pin re-evaluation would fail"
        )
        precondition(
            ServerTrustPolicy.decide(systemTrusted: true, pinnedTrusted: true) == .trust
        )

        // System trust fails, anchored pin re-evaluation also fails (no pin, mismatched pin, or a
        // MITM chain that merely contains the pin — see runAnchoredPinEvaluationTests): rejected.
        // This is the "no blanket bypass" case.
        precondition(
            ServerTrustPolicy.decide(systemTrusted: false, pinnedTrusted: false) == .reject(caPinFailureReason: nil),
            "untrusted chain with no successful anchored pin evaluation must be rejected"
        )

        // System trust fails, anchored pin re-evaluation succeeds: accepted.
        precondition(
            ServerTrustPolicy.decide(systemTrusted: false, pinnedTrusted: true) == .trust,
            "a chain that anchors to the stored pin must be accepted"
        )

        // SHA-256 fingerprinting (used for display, not for the trust decision itself) is
        // deterministic and matches a hand-computed digest.
        let der = Data("not a real certificate, just fixture bytes".utf8)
        let fingerprint = ServerTrustEvaluator.sha256Hex(der)
        precondition(fingerprint == ServerTrustEvaluator.sha256Hex(der), "fingerprint must be deterministic")
        precondition(fingerprint.count == 64, "SHA-256 hex fingerprint must be 64 hex chars")
    }

    // --- SH-06 follow-up: anchored SecTrust evaluation against real certificates -------------------
    //
    // These exercise `ServerTrustEvaluator.evaluateAgainstPin` (and, below, the higher-level
    // `decide(for:host:pinForHost:)`) against genuine `SecCertificate`/`SecTrust` objects (not
    // fixtures) built from openssl-generated certificates that
    // `scripts/check/test-macos-transport-security.sh` passes in as file paths — a fingerprint string alone can't reproduce the MITM
    // scenario the anchor-based rewrite exists to fix, or prove hostname/CA-chain validation
    // survives the anchoring, both of which real `SecTrust` objects are needed for.
    //
    // Every `SecTrust` here uses `SecPolicyCreateSSL(true, host)` — the same hostname-checking
    // policy shape a real HTTPS challenge carries — never `SecPolicyCreateBasicX509()` (which
    // performs no hostname check at all and would leave hostname retention through anchoring
    // completely unproven).

    private static func runAnchoredPinEvaluationTests() throws {
        let args = CommandLine.arguments
        guard args.count >= 5 else {
            print("==> skipping anchored SecTrust evaluation tests (no certificate fixture paths passed)")
            return
        }
        let victimCert = try loadCertificate(path: args[1])
        let attackerCert = try loadCertificate(path: args[2])
        let caCert = try loadCertificate(path: args[3])
        let issuedCert = try loadCertificate(path: args[4])
        let victimPin = pin(for: victimCert)
        let caPin = pin(for: caCert, kind: .ca)

        // The presented chain IS the pinned certificate (a leaf pin, self-signed), evaluated
        // against the hostname it was actually issued for: anchoring to it and re-evaluating
        // must succeed.
        let matchingTrust = try makeTrust(chain: [victimCert], host: "victim.quasar.test")
        precondition(
            ServerTrustEvaluator.evaluateAgainstPin(matchingTrust, pin: victimPin),
            "anchored evaluation must accept the exact chain the pin was taken from, for its own hostname"
        )

        // Same exact chain and pin, but evaluated for a DIFFERENT hostname the certificate was
        // never issued for: anchoring alone is not enough, hostname validation must still apply
        // on the pin path — an earlier revision of this test used SecPolicyCreateBasicX509 (no
        // hostname check at all), which would have let this case pass wrongly.
        let wrongHostnameTrust = try makeTrust(chain: [victimCert], host: "not-victim.quasar.test")
        precondition(
            !ServerTrustEvaluator.evaluateAgainstPin(wrongHostnameTrust, pin: victimPin),
            "anchored evaluation must still reject a hostname mismatch even though the exact pinned cert is presented"
        )

        // MITM case this fix exists for: an attacker's own, unrelated self-signed leaf, with the
        // victim's pinned certificate stapled on as an extra chain element it never issued. The
        // old fingerprint-membership check would wrongly accept this (the pin IS present in the
        // chain); anchored evaluation must reject it, because the attacker's leaf was never
        // signed by the pinned key and chain-building to that anchor fails.
        let mitmTrust = try makeTrust(chain: [attackerCert, victimCert], host: "attacker.quasar.test")
        precondition(
            !ServerTrustEvaluator.evaluateAgainstPin(mitmTrust, pin: victimPin),
            "anchored evaluation must reject a chain that merely CONTAINS the pinned certificate"
        )

        // Private-CA pin case: the pin is a CA certificate, not the leaf itself, and the
        // presented chain's leaf was genuinely issued (signed) by that CA — this must validate,
        // proving the anchoring supports a CA pin issuing an arbitrary leaf, not only a leaf
        // pinning itself.
        let caIssuedTrust = try makeTrust(chain: [issuedCert], host: "issued.quasar.test")
        precondition(
            ServerTrustEvaluator.evaluateAgainstPin(caIssuedTrust, pin: caPin),
            "anchored evaluation must accept a leaf actually issued by the pinned CA"
        )

        // The same CA-issued leaf is NOT accepted against an unrelated pin (the victim's
        // self-signed leaf, which never issued anything) — the CA-pin success above isn't just
        // "any pin passes."
        let caIssuedWrongPinTrust = try makeTrust(chain: [issuedCert], host: "issued.quasar.test")
        precondition(
            !ServerTrustEvaluator.evaluateAgainstPin(caIssuedWrongPinTrust, pin: victimPin),
            "anchored evaluation must reject a CA-issued leaf against a pin that never issued it"
        )
    }

    // --- SH-06 follow-up: the exact-leaf pin path ------------------------------------------------
    //
    // Apple rejects any server certificate whose lifetime exceeds 398 days as "not standards
    // compliant" before it will consider anchors at all, so anchored SSL evaluation cannot trust a
    // long-lived self-signed certificate no matter what the player pinned. That is not a corner
    // case: it is what `openssl req -x509 -days 3650` produces, and it is what both Quasar rigs
    // present. The exact-leaf path covers it — byte-identity to the certificate the player
    // reviewed, plus that certificate's own validity window.

    private static func runExactLeafPinTests() throws {
        let args = CommandLine.arguments
        guard args.count >= 7 else {
            print("==> skipping exact-leaf pin tests (no certificate fixture paths passed)")
            return
        }
        let victimCert = try loadCertificate(path: args[1])
        let attackerCert = try loadCertificate(path: args[2])
        let caCert = try loadCertificate(path: args[3])
        let issuedCert = try loadCertificate(path: args[4])
        let longLivedCert = try loadCertificate(path: args[5])
        let expiredCert = try loadCertificate(path: args[6])

        // The case this path exists for: a 3,650-day self-signed certificate. Anchored SSL
        // evaluation refuses it outright — assert that first, so the exact-leaf result below is
        // proof the new path is doing the work rather than the old one quietly succeeding.
        let longLivedPin = pin(for: longLivedCert)
        let longLivedTrust = try makeTrust(chain: [longLivedCert], host: "longlived.quasar.test")
        precondition(
            !ServerTrustEvaluator.evaluateAgainstPin(longLivedTrust, pin: longLivedPin),
            "anchored evaluation is expected to refuse a certificate past Apple's 398-day cap"
        )
        let freshLongLivedTrust = try makeTrust(chain: [longLivedCert], host: "longlived.quasar.test")
        precondition(
            ServerTrustEvaluator.matchesPinnedLeaf(freshLongLivedTrust, pin: longLivedPin),
            "an exact leaf match must be accepted regardless of how long the certificate runs for"
        )

        // ...and the whole decision agrees, which is what the URLSession delegate actually calls.
        let decisionTrust = try makeTrust(chain: [longLivedCert], host: "longlived.quasar.test")
        precondition(
            ServerTrustEvaluator.decide(
                for: decisionTrust,
                host: "longlived.quasar.test",
                pinForHost: { _ in longLivedPin }
            ) == .trust,
            "decide() must trust a byte-identical long-lived leaf"
        )

        // A different certificate is not the pinned one, however similar: the attacker's leaf
        // against the victim's pin is refused on this path as firmly as on the anchored one.
        let substitutedTrust = try makeTrust(chain: [attackerCert], host: "attacker.quasar.test")
        precondition(
            !ServerTrustEvaluator.matchesPinnedLeaf(substitutedTrust, pin: pin(for: victimCert)),
            "a substituted leaf must not match the pin"
        )

        // One byte different is a different certificate. This is the check that would fail if the
        // comparison were ever loosened to a prefix, a subject match, or a fingerprint the server
        // itself supplied.
        var tamperedDER = SecCertificateCopyData(longLivedCert) as Data
        let flipIndex = tamperedDER.count / 2
        tamperedDER[flipIndex] ^= 0x01
        let tamperedPin = PinnedCertificate(
            derData: tamperedDER,
            subject: "tampered",
            issuer: "tampered",
            notAfter: nil
        )
        let tamperedTrust = try makeTrust(chain: [longLivedCert], host: "longlived.quasar.test")
        precondition(
            !ServerTrustEvaluator.matchesPinnedLeaf(tamperedTrust, pin: tamperedPin),
            "a one-byte-different pin must not match the presented leaf"
        )

        // An expired pinned certificate is still expired. The exact-leaf path skips SecTrust's
        // policy evaluation, so it has to enforce the validity window itself or a dead certificate
        // would be trusted forever.
        let expiredPin = pin(for: expiredCert)
        let expiredTrust = try makeTrust(chain: [expiredCert], host: "expired.quasar.test")
        precondition(
            !ServerTrustEvaluator.matchesPinnedLeaf(expiredTrust, pin: expiredPin),
            "an expired pinned leaf must be refused even though it matches byte for byte"
        )
        // ...and it was refused for being expired, not for some unrelated reason: the same
        // certificate matches when the clock is inside its window.
        let duringValidity = Date(timeIntervalSince1970: 1_577_880_000) // 2020-01-01T12:00:00Z
        let expiredTrustAgain = try makeTrust(chain: [expiredCert], host: "expired.quasar.test")
        precondition(
            ServerTrustEvaluator.matchesPinnedLeaf(expiredTrustAgain, pin: expiredPin, now: duringValidity),
            "the same certificate must match while the clock is inside its validity window"
        )

        // A CA pin is untouched by any of this: it never byte-matches a leaf it issued, and still
        // validates that leaf through the anchored path.
        let caIssuedTrust = try makeTrust(chain: [issuedCert], host: "issued.quasar.test")
        let caPin = pin(for: caCert, kind: .ca)
        precondition(
            !ServerTrustEvaluator.matchesPinnedLeaf(caIssuedTrust, pin: caPin),
            "a CA pin must not exact-match the leaf it issued"
        )
        precondition(
            ServerTrustEvaluator.decide(
                for: caIssuedTrust,
                host: "issued.quasar.test",
                pinForHost: { _ in caPin }
            ) == .trust,
            "a CA pin must still validate a leaf it actually issued, through the anchored path"
        )
    }

    // --- SH-06 follow-up: decide(for:host:pinForHost:) — the anchored path is skipped once ------
    // --- system trust already succeeded -----------------------------------------------------------
    //
    // `ServerTrustEvaluator.urlSession(_:task:didReceive:completionHandler:)` itself cannot be
    // exercised from a plain test executable: Apple provides no public API to construct a
    // `URLAuthenticationChallenge`/`URLProtectionSpace` carrying a synthetic `serverTrust` outside
    // a real TLS handshake (`serverTrust` is populated by the URL Loading System, not by any
    // initializer). `decide(for:host:pinForHost:)` holds 100% of that method's actual decision
    // logic, factored out specifically so it has a testable entry point (PR #84 second review).

    private static func runDecideEntryPointSkipsAnchoredPathTests() throws {
        let args = CommandLine.arguments
        guard args.count >= 5 else {
            print("==> skipping decide() entry-point tests (no certificate fixture paths passed)")
            return
        }
        let victimCert = try loadCertificate(path: args[1])
        let attackerCert = try loadCertificate(path: args[2])

        // Simulate "system trust already succeeds" by pre-seeding the trust's own anchor to the
        // victim cert — the SAME SecTrustSetAnchorCertificates + SecTrustSetAnchorCertificatesOnly
        // mechanism `evaluateAgainstPin` itself uses — BEFORE calling `decide`. This never touches
        // the real system/login Keychain trust store; it only configures this one in-process
        // `SecTrust` object, exactly mirroring what a real system-trusted CA chain would already
        // report as trusted when `decide` runs its own unconditional first evaluation.
        let trust = try makeTrust(chain: [victimCert], host: "victim.quasar.test")
        guard SecTrustSetAnchorCertificates(trust, [victimCert] as CFArray) == errSecSuccess,
              SecTrustSetAnchorCertificatesOnly(trust, true) == errSecSuccess
        else { preconditionFailure("failed to pre-seed system-trust simulation anchor") }
        precondition(
            SecTrustEvaluateWithError(trust, nil),
            "test setup: the pre-seeded trust must itself evaluate as trusted"
        )

        // A pin that does NOT match this chain (the unrelated attacker cert). If the anchored-pin
        // path ran at all, `evaluateAgainstPin` would overwrite this trust's custom anchors to
        // [attackerCert] — observably different from what this test pre-seeded.
        let wrongPin = pin(for: attackerCert)

        let decision = ServerTrustEvaluator.decide(for: trust, host: "victim.quasar.test", pinForHost: { _ in wrongPin })
        precondition(decision == .trust, "system-trust success must be accepted regardless of what a mismatched pin would decide")

        var anchorsAfterCF: CFArray?
        let anchorsStatus = SecTrustCopyCustomAnchorCertificates(trust, &anchorsAfterCF)
        let anchorsAfter: [SecCertificate] = anchorsStatus == errSecSuccess ? ((anchorsAfterCF as? [SecCertificate]) ?? []) : []
        let anchorFingerprintsAfter = anchorsAfter.map { ServerTrustEvaluator.sha256Hex(SecCertificateCopyData($0) as Data) }
        precondition(
            anchorFingerprintsAfter == [ServerTrustEvaluator.sha256Hex(SecCertificateCopyData(victimCert) as Data)],
            "decide() must never run the anchored-pin path once system trust already succeeded — " +
            "the trust's custom anchors must remain exactly what this test pre-seeded, not be overwritten to the (wrong) pin"
        )
    }

    /// PR #158 review: does Apple's 398-day cap on server-certificate lifetime (the reason the
    /// exact-leaf byte-identity path exists at all — see the doc comment above
    /// `ServerTrustPolicy`) also apply to a leaf validated through the anchored CA path? HT211025
    /// reads as scoping the cap to publicly-trusted CAs, which would suggest not — but empirically,
    /// against a real `SecTrust`, it does: `SecTrustEvaluateWithError` rejects a CA-issued leaf
    /// whose own lifetime exceeds 398 days with `errSecCertificateNotStandardsCompliant` (-67901,
    /// "Certificate exceeds maximum temporal validity period") regardless of which certificate is
    /// installed as the anchor. The cap is a property of the leaf being validated under
    /// `SecPolicyCreateSSL`, not of how the anchor was established. This test is the settlement —
    /// see `ServerTrustPolicy`'s doc comment for what that means for the CA pin.
    private static func runCAPinAcceptsLongLivedIssuedLeafTests() throws {
        let args = CommandLine.arguments
        guard args.count >= 8 else {
            print("==> skipping CA-pin long-lived-leaf tests (no certificate fixture paths passed)")
            return
        }
        let caCert = try loadCertificate(path: args[3])
        let longLivedIssuedCert = try loadCertificate(path: args[7])
        let caPin = pin(for: caCert, kind: .ca)

        let trust = try makeTrust(chain: [longLivedIssuedCert], host: "issued.quasar.test")
        precondition(
            !ServerTrustEvaluator.evaluateAgainstPin(trust, pin: caPin),
            "a CA-issued leaf whose own lifetime exceeds 398 days must be rejected even through " +
            "the anchored path — the 398-day cap is not scoped to publicly-trusted CAs in practice"
        )

        // The classifier this failure is expected to feed (`caPinFailureReason`) must actually
        // name it, not just observe that evaluation failed for some unspecified reason.
        let diagnosisTrust = try makeTrust(chain: [longLivedIssuedCert], host: "issued.quasar.test")
        precondition(
            ServerTrustEvaluator.caPinFailureReason(diagnosisTrust, pin: caPin) == .exceedsMaximumValidity,
            "the failure must be classified as exceeding the maximum validity period, not left unexplained"
        )

        // The classifier must not cry wolf on an ordinary CA-pin rejection that has nothing to do
        // with certificate lifetime (a MITM leaf the pinned CA never issued).
        let mitmTrust = try makeTrust(chain: [try loadCertificate(path: args[2])], host: "attacker.quasar.test")
        precondition(
            ServerTrustEvaluator.caPinFailureReason(mitmTrust, pin: caPin) == nil,
            "an ordinary (non-temporal) anchored-pin failure must not be misreported as a validity-period issue"
        )
    }

    private static func pin(for cert: SecCertificate, kind: PinnedCertificate.Kind = .leaf) -> PinnedCertificate {
        PinnedCertificate(
            derData: SecCertificateCopyData(cert) as Data, subject: "test", issuer: "test", notAfter: nil, kind: kind
        )
    }

    // --- issue #154: PinnedCertificate.Kind persistence + evaluator gating ----------------------

    /// `PinnedCertificate` round-trips through plain JSON (it is what `Keychain.SecurityPolicy`
    /// encodes into the token store), so `kind` has to survive that trip, and every record written
    /// before issue #154 — the only shape `SecurityPolicy` ever persisted until now — has to keep
    /// reading back as `.leaf`, not fail to decode or silently become something else.
    private static func runPinnedCertificateKindPersistenceTests() throws {
        let caPin = PinnedCertificate(
            derData: Data("fixture-der-bytes".utf8),
            subject: "CN=Fixture CA",
            issuer: "CN=Fixture CA",
            notAfter: Date(timeIntervalSince1970: 1_893_456_000),
            kind: .ca
        )
        let encoded = try JSONEncoder().encode(caPin)
        let decoded = try JSONDecoder().decode(PinnedCertificate.self, from: encoded)
        precondition(decoded == caPin, "a CA pin must round-trip through JSON unchanged")
        precondition(decoded.kind == .ca, "the CA kind specifically must survive the round trip")

        // A record shaped exactly like everything persisted before issue #154 — no "kind" key at
        // all — must decode as `.leaf`, matching what every one of those records always meant.
        let legacyJSON = """
        {
            "derData": "\(Data("legacy-fixture".utf8).base64EncodedString())",
            "sha256Fingerprint": "\(ServerTrustEvaluator.sha256Hex(Data("legacy-fixture".utf8)))",
            "subject": "CN=Legacy",
            "issuer": "CN=Legacy"
        }
        """
        let legacyDecoded = try JSONDecoder().decode(PinnedCertificate.self, from: Data(legacyJSON.utf8))
        precondition(legacyDecoded.kind == .leaf, "a pre-issue-#154 record with no kind key must default to .leaf")
    }

    /// `decide()` restricts each pin to the evaluation path its `kind` actually asked for (see the
    /// doc comment above `ServerTrustPolicy`): a `.leaf` pin must never validate via the anchored
    /// (CA) path even when the pinned certificate genuinely could act as one. Uses the same
    /// CA/issued-leaf fixture pair `runAnchoredPinEvaluationTests` does, but pins the CA certificate
    /// with kind `.leaf` — the "wrong" kind for what it structurally is — to prove the gate is
    /// enforced by the player's stated choice, not by inspecting the certificate itself.
    private static func runDecideHonorsPinKindTests() throws {
        let args = CommandLine.arguments
        guard args.count >= 5 else {
            print("==> skipping decide()-honors-pin-kind tests (no certificate fixture paths passed)")
            return
        }
        let caCert = try loadCertificate(path: args[3])
        let issuedCert = try loadCertificate(path: args[4])

        let caPinAsLeaf = pin(for: caCert, kind: .leaf)
        let caIssuedTrust = try makeTrust(chain: [issuedCert], host: "issued.quasar.test")
        precondition(
            ServerTrustEvaluator.decide(for: caIssuedTrust, host: "issued.quasar.test", pinForHost: { _ in caPinAsLeaf })
                == .reject(caPinFailureReason: nil),
            "a pin recorded as .leaf must not validate a leaf it issued, even though the anchored path would accept it"
        )

        let caPinAsCA = pin(for: caCert, kind: .ca)
        let caIssuedTrustAgain = try makeTrust(chain: [issuedCert], host: "issued.quasar.test")
        precondition(
            ServerTrustEvaluator.decide(for: caIssuedTrustAgain, host: "issued.quasar.test", pinForHost: { _ in caPinAsCA })
                == .trust,
            "the same certificate pinned as .ca must validate the leaf it issued"
        )
    }

    /// PR #158 re-review, Critical: `presentedCertificates(from:)` must dry-run each non-leaf
    /// entry's CA viability against the actual presented chain at fetch time
    /// (`ServerCertificateFetcher.fetchChain`'s only caller), not leave the trust sheet to offer
    /// a CA button optimistically and the player to discover it does not work on the next real
    /// connection. Reuses the same CA/issued-leaf fixtures the other CA-pin tests do: a
    /// short-lived issued leaf must come back `.viable`, and the long-lived (>398 day) one from
    /// `runCAPinAcceptsLongLivedIssuedLeafTests` must come back `.notViable(.exceedsMaximumValidity)`.
    private static func runPresentedCertificatesComputesCAPinViabilityTests() throws {
        let args = CommandLine.arguments
        guard args.count >= 8 else {
            print("==> skipping presentedCertificates CA-viability tests (no certificate fixture paths passed)")
            return
        }
        let caCert = try loadCertificate(path: args[3])
        let issuedCert = try loadCertificate(path: args[4])
        let longLivedIssuedCert = try loadCertificate(path: args[7])

        let viableTrust = try makeTrust(chain: [issuedCert, caCert], host: "issued.quasar.test")
        let viableCertificates = ServerTrustEvaluator.presentedCertificates(from: viableTrust)
        precondition(viableCertificates.count == 2, "expected the leaf and the CA in the presented chain")
        precondition(
            viableCertificates[0].caPinViability == nil,
            "the leaf (index 0) must never be offered a CA-pin viability at all"
        )
        precondition(
            viableCertificates[1].caPinViability == .viable,
            "a short-lived issued leaf's CA must come back viable"
        )

        let notViableTrust = try makeTrust(chain: [longLivedIssuedCert, caCert], host: "issued.quasar.test")
        let notViableCertificates = ServerTrustEvaluator.presentedCertificates(from: notViableTrust)
        precondition(notViableCertificates.count == 2)
        precondition(
            notViableCertificates[1].caPinViability == .notViable(reason: .exceedsMaximumValidity),
            "a >398-day issued leaf's CA must come back not-viable, naming the real reason"
        )
        precondition(
            notViableCertificates[1].caPinViability?.unavailableExplanation != nil,
            "a not-viable entry must carry a player-facing explanation, not just the raw reason"
        )
        precondition(
            viableCertificates[1].caPinViability?.unavailableExplanation == nil,
            "a viable entry must not carry an explanation for a problem it doesn't have"
        )
    }

    private static func loadCertificate(path: String) throws -> SecCertificate {
        guard let data = FileManager.default.contents(atPath: path),
              let cert = SecCertificateCreateWithData(nil, data as CFData)
        else { preconditionFailure("failed to load test certificate fixture at \(path)") }
        return cert
    }

    private static func makeTrust(chain: [SecCertificate], host: String) throws -> SecTrust {
        var trust: SecTrust?
        let policy = SecPolicyCreateSSL(true, host as CFString)
        let status = SecTrustCreateWithCertificates(chain as CFArray, policy, &trust)
        guard status == errSecSuccess, let trust else {
            preconditionFailure("SecTrustCreateWithCertificates failed: \(status)")
        }
        return trust
    }

    // --- SH-02 / SH-09: modifier make/break + release-on-focus-loss coverage --------------------

    private static func runModifierKeyTrackerTests() throws {
        var tracker = ModifierKeyTracker()
        let leftShift: UInt32 = 42 // KEY_LEFTSHIFT
        let rightShift: UInt32 = 54 // KEY_RIGHTSHIFT
        let leftCtrl: UInt32 = 29 // KEY_LEFTCTRL

        // First flagsChanged for a key, bit set: a press.
        precondition(tracker.update(code: leftShift, pressed: true) == true, "a live-set bit must be a press")
        precondition(tracker.held == [leftShift])

        // A second, distinct modifier pressed at the same time tracks independently (left/right
        // disambiguation via evdev code, already resolved by evdevFromMacosKeycode upstream).
        precondition(tracker.update(code: rightShift, pressed: true) == true)
        precondition(tracker.held == [leftShift, rightShift])

        // The matching flagsChanged for an already-held key, bit now clear: a release.
        precondition(
            tracker.update(code: leftShift, pressed: false) == false,
            "a live-clear bit for an already-held key must be a release"
        )
        precondition(tracker.held == [rightShift])

        // Held state survives across unrelated keys (rightShift still down; add Left Control).
        precondition(tracker.update(code: leftCtrl, pressed: true) == true)
        precondition(tracker.held == [rightShift, leftCtrl])

        // PR #84 review regression case: an UNMATCHED release — a flagsChanged whose bit is
        // clear for a key this tracker never saw pressed (e.g. held while Photon was not key,
        // released after focus returned). The old toggle-based design read this as a phantom
        // press (a "stuck modifier" on the host); deriving direction from the live bit must
        // instead report it as the release it actually is, never a press.
        var freshTracker = ModifierKeyTracker()
        precondition(
            freshTracker.update(code: leftShift, pressed: false) == false,
            "an unmatched modifier release (bit clear, never previously held) must produce a release, not a press"
        )
        precondition(freshTracker.held.isEmpty, "an unmatched release must not add the key to held state")

        // Duplicate-press suppression: a stray repeated live-set-bit event for an already-held
        // key is a no-op, not sent again. `InputCapture` now reads the device-DEPENDENT
        // NX_DEVICE*KEYMASK bit for the specific physical key (not the aggregate `.shift`/etc.
        // flag, which is the OR of both keys in a pair), so releasing one of two simultaneously-
        // held same-side keys (e.g. Left Shift while Right Shift is still down) correctly reports
        // that specific key's own release rather than hitting this suppression path — this test
        // now only covers the narrower "exact same event reported twice" case.
        precondition(
            tracker.update(code: rightShift, pressed: true) == nil,
            "a duplicate press for an already-held key must be suppressed"
        )
        precondition(tracker.held == [rightShift, leftCtrl], "suppressing a duplicate press must not change held state")

        // Focus-loss / teardown coverage: `reset()` (what `InputCapture.releaseHeldInputs` calls)
        // drops all held state, so a stale "held" entry can't suppress the next genuine press of
        // the same key as if it were a duplicate.
        tracker.reset()
        precondition(tracker.held.isEmpty, "reset() must clear all held modifiers")
        precondition(
            tracker.update(code: rightShift, pressed: true) == true,
            "a fresh press after reset() must not be suppressed as a duplicate"
        )
    }

    // --- SH-03/SH-04: the transport adapter's request gate ------------------------------------

    /// `ControlTransport.resolve` is everything the shell still decides about an outgoing
    /// control-plane request after the client moved into Rust: where a core-built path lands, and
    /// whether it may be sent in the clear. The `PlayerTransport` around it does nothing but I/O,
    /// so these are the checks that matter.
    private static func runTransportResolutionTests() throws {
        // A core-built path resolves against the server's base URL, and only against it.
        let resolved = try ControlTransport.resolve(
            baseURL: "https://quasar.example",
            path: "/v1/sessions",
            allowsInsecureHTTP: false
        )
        precondition(
            resolved.absoluteString == "https://quasar.example/v1/sessions",
            "expected the path to resolve against the base URL, got \(resolved)"
        )

        // A port and a base URL with a trailing slash both survive intact.
        let ported = try ControlTransport.resolve(
            baseURL: "https://quasar.example:8443/",
            path: "/v1/me",
            allowsInsecureHTTP: false
        )
        precondition(
            ported.absoluteString == "https://quasar.example:8443/v1/me",
            "expected the port to be preserved, got \(ported)"
        )

        // The SH-01 gate runs on every request, not only at add-server time.
        do {
            _ = try ControlTransport.resolve(
                baseURL: "http://10.0.0.8:8080",
                path: "/v1/apps",
                allowsInsecureHTTP: false
            )
            preconditionFailure("expected plain HTTP to be refused without the acknowledgement")
        } catch ControlTransport.Failure.insecureNotAcknowledged {
            // expected
        }

        // ...and lets it through once this specific server carries the acknowledgement.
        let acknowledged = try ControlTransport.resolve(
            baseURL: "http://10.0.0.8:8080",
            path: "/v1/apps",
            allowsInsecureHTTP: true
        )
        precondition(acknowledged.absoluteString == "http://10.0.0.8:8080/v1/apps")

        // A structurally invalid server URL is refused before any I/O is attempted.
        do {
            _ = try ControlTransport.resolve(
                baseURL: "https://user:secret@quasar.example",
                path: "/v1/me",
                allowsInsecureHTTP: false
            )
            preconditionFailure("expected embedded credentials to be refused")
        } catch ControlTransport.Failure.invalidURL {
            // expected
        }

        // A path that is not a path — an absolute URL for somewhere else — must never be sent.
        // Nothing in the core produces one, which is exactly why the check belongs here: the
        // transport is the last place that can tell.
        for hostile in ["https://attacker.example/v1/me", "//attacker.example/v1/me", "v1/me"] {
            do {
                _ = try ControlTransport.resolve(
                    baseURL: "https://quasar.example",
                    path: hostile,
                    allowsInsecureHTTP: false
                )
                preconditionFailure("expected \(hostile) to be refused as an off-origin request")
            } catch ControlTransport.Failure.invalidURL {
                // expected
            }
        }

        // Headers and body come from the core verbatim; the shell adds transport settings only.
        let request = ControlTransport.request(
            url: resolved,
            method: "POST",
            headers: [(name: "Authorization", value: "Bearer t"), (name: "X-Quasar-Client-Version", value: "9.9.9")],
            bodyJSON: "{\"app_id\":\"a\"}"
        )
        precondition(request.httpMethod == "POST")
        precondition(request.value(forHTTPHeaderField: "Authorization") == "Bearer t")
        precondition(request.value(forHTTPHeaderField: "X-Quasar-Client-Version") == "9.9.9")
        precondition(request.value(forHTTPHeaderField: "Content-Type") == "application/json")
        precondition(request.httpBody == Data("{\"app_id\":\"a\"}".utf8))

        // A bodyless request carries no body and no content type.
        let bodyless = ControlTransport.request(url: resolved, method: "GET", headers: [], bodyJSON: nil)
        precondition(bodyless.httpBody == nil)
        precondition(bodyless.value(forHTTPHeaderField: "Content-Type") == nil)

        // An untrusted certificate keeps its own identity: the add-server flow branches on it to
        // offer the pin-review sheet instead of dead-ending on "could not connect" (SH-06).
        precondition(
            ControlTransport.describe(URLError(.serverCertificateUntrusted)) == .certificate,
            "a certificate failure must not be flattened into a generic unreachable"
        )
        if case .unreachable = ControlTransport.describe(URLError(.timedOut)) {
            // expected
        } else {
            preconditionFailure("a timeout must report as unreachable")
        }
    }

    private static func expectServer(
        _ value: String,
        allowed: Bool
    ) throws {
        let succeeded = (try? TransportSecurity.serverURL(value)) != nil
        precondition(succeeded == allowed, "unexpected server URL verdict for \(value)")
    }

    private static func expectSignaling(
        _ value: String,
        allowed: Bool
    ) throws {
        let succeeded = (try? TransportSecurity.signalingURL(value)) != nil
        precondition(succeeded == allowed, "unexpected signaling URL verdict for \(value)")
    }
}
