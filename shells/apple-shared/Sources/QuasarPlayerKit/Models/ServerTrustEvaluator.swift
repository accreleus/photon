import CryptoKit
import Foundation
import Security

/// A certificate the player has explicitly chosen to trust for one server (SH-06), persisted on
/// that server's `ServerEntry`. Storing the DER bytes (not just the fingerprint) lets `Trust`
/// re-derive the fingerprint at display time instead of trusting a second, possibly-stale copy.
public struct PinnedCertificate: Codable, Equatable {
    /// What the player meant this pin to be used as (issue #154). Recorded because
    /// `PinnedCertificate` otherwise records only *what* certificate was reviewed, not *how* it
    /// was meant to be used — and every stored certificate being treated as a CA would break the
    /// ordinary case (webpki rejects a leaf that carries no `basicConstraints`).
    public enum Kind: String, Codable {
        /// Pin the exact certificate presented as the server's leaf (`ServerTrustEvaluator`'s
        /// byte-identity path). Stops matching the moment the server rotates its certificate.
        case leaf
        /// Pin a certificate authority the player trusts to issue for this server
        /// (`ServerTrustEvaluator`'s anchored-chain-building path). Keeps matching across a
        /// certificate rotation, as long as the new certificate is issued by the same authority.
        case ca
    }

    /// DER-encoded certificate exactly as presented by the server (leaf or an intermediate/root
    /// CA — either is accepted; the player decides which to pin from the fetched chain).
    public let derData: Data
    /// SHA-256 fingerprint of `derData`, lowercase hex. Recomputed from `derData` at trust time
    /// and shown to the player before they confirm — never taken on faith from the network.
    public let sha256Fingerprint: String
    /// Display-only metadata captured when the pin was created.
    public let subject: String
    public let issuer: String
    public let notAfter: Date?
    /// Defaults to `.leaf` on decode when absent, so every pin persisted before issue #154 (when
    /// this was the only kind that ever existed) keeps behaving exactly as it always did.
    public let kind: Kind

    public init(derData: Data, subject: String, issuer: String, notAfter: Date?, kind: Kind = .leaf) {
        self.derData = derData
        self.sha256Fingerprint = ServerTrustEvaluator.sha256Hex(derData)
        self.subject = subject
        self.issuer = issuer
        self.notAfter = notAfter
        self.kind = kind
    }

    /// The fingerprint as the person compared it when pinning: upper-case, colon-separated hex,
    /// the server's own log format (ACC-131). Display only; the pin itself is `sha256Fingerprint`.
    public var sha256Display: String { ServerTrustEvaluator.sha256Display(derData) }

    private enum CodingKeys: String, CodingKey {
        case derData, sha256Fingerprint, subject, issuer, notAfter, kind
    }

    public init(from decoder: Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        derData = try container.decode(Data.self, forKey: .derData)
        // Recomputed from `derData`, never trusted from the stored string (PR #158 security
        // review): the persisted JSON is plain UserDefaults-adjacent storage a user-level process
        // can rewrite (same reasoning as PR #84's move of the security policy out of ServerEntry).
        // Trusting a stored fingerprint that disagreed with `derData` would let the control-plane
        // transport (which checks the fingerprint) and the engine's signaling socket (which checks
        // `derData` itself via the FFI pin) enforce two different certificates.
        sha256Fingerprint = ServerTrustEvaluator.sha256Hex(derData)
        subject = try container.decode(String.self, forKey: .subject)
        issuer = try container.decode(String.self, forKey: .issuer)
        notAfter = try container.decodeIfPresent(Date.self, forKey: .notAfter)
        kind = try container.decodeIfPresent(Kind.self, forKey: .kind) ?? .leaf
    }

    public func encode(to encoder: Encoder) throws {
        var container = encoder.container(keyedBy: CodingKeys.self)
        try container.encode(derData, forKey: .derData)
        try container.encode(sha256Fingerprint, forKey: .sha256Fingerprint)
        try container.encode(subject, forKey: .subject)
        try container.encode(issuer, forKey: .issuer)
        try container.encodeIfPresent(notAfter, forKey: .notAfter)
        try container.encode(kind, forKey: .kind)
    }
}

/// A certificate presented during a chain fetch, before the player has decided whether to pin it.
public struct PresentedCertificate: Equatable, Identifiable {
    public var id: String { sha256Fingerprint }
    public let derData: Data
    public let sha256Fingerprint: String
    public let subject: String
    public let issuer: String
    public let notAfter: Date?
    /// Whether the system already trusts this certificate on its own (a public root/intermediate),
    /// computed once here rather than per-render in a trust sheet's body view -- SecTrustEvaluateWithError
    /// can block on an AIA/OCSP fetch, and a SwiftUI body can re-evaluate on every frame (PR #158
    /// re-review).
    public let isAlreadySystemTrusted: Bool
    /// Whether pinning THIS certificate as this server's certificate authority
    /// (`PinnedCertificate.Kind.ca`) would actually validate the chain the server just presented --
    /// dry-run once here, off the main thread, during the fetch itself (PR #158 re-review,
    /// Critical), rather than left for the trust sheet to offer optimistically and the player to
    /// discover broken on the next real connection. `nil` for the leaf (index 0 of the chain),
    /// which is never offered as a CA candidate in the first place.
    public let caPinViability: CAPinViability?

    public enum CAPinViability: Equatable {
        case viable
        case notViable(reason: ServerTrustEvaluator.CAPinFailureReason?)

        /// Player-facing explanation for a `.notViable` case, shared by both shells' trust sheets
        /// so the copy never forks between them (PR #158 re-review: "share strings via the kit").
        /// `nil` for `.viable` -- nothing to explain.
        public var unavailableExplanation: String? {
            guard case let .notViable(reason) = self else { return nil }
            switch reason {
            case .exceedsMaximumValidity:
                return "The certificate this server presented is valid for longer than Apple " +
                    "allows for a pinned authority (398 days). Trust it directly above instead."
            case nil:
                return "This certificate cannot be pinned as this server's authority. Trust the " +
                    "certificate above instead."
            }
        }
    }

    /// The fingerprint as a person compares it: upper-case, colon-separated hex (ACC-131).
    public var sha256Display: String { ServerTrustEvaluator.sha256Display(derData) }

    public func asPin(kind: PinnedCertificate.Kind = .leaf) -> PinnedCertificate {
        PinnedCertificate(derData: derData, subject: subject, issuer: issuer, notAfter: notAfter, kind: kind)
    }
}

public enum ServerTrustDecision: Equatable {
    case trust
    /// PR #158 re-review: carries the CA-pin failure reason (when there is one) so a caller does
    /// not need to re-evaluate the same trust a second time just to learn *why* -- see
    /// `ServerTrustEvaluator.decide` and `evaluateCAPin`.
    case reject(caPinFailureReason: ServerTrustEvaluator.CAPinFailureReason? = nil)
}

/// Pure per-server trust decision (SH-06), factored out of the `SecTrust`-handling delegate so it
/// is unit-testable without a real TLS handshake and so it can become the shared decision Rust's
/// `HttpTransport` calls into once control-plane orchestration moves to `player.rs` (see SH-03).
///
/// The rule is exactly three paths to `.trust`, and nothing else:
///   1. The system already trusts the presented chain (a real CA-issued cert, or one already in
///      the login keychain/System Trust Settings) — the common case.
///   2. System trust failed, and the presented **leaf** is byte-identical to the certificate the
///      player pinned, and the wall clock is inside that certificate's own validity window
///      (`ServerTrustEvaluator.matchesPinnedLeaf`). Apple caps server-certificate lifetime at 398
///      days and rejects anything longer as "not standards compliant"
///      (`errSecCertificateNotStandardsCompliant`, -67901, "exceeds maximum temporal validity
///      period") under `SecPolicyCreateSSL` — and PR #158 confirmed empirically
///      (`runCAPinAcceptsLongLivedIssuedLeafTests` in `TransportSecurityTests.swift`) that this is
///      a property of the certificate itself under that policy, not of how its anchor was
///      established: HT211025 reads as scoping the cap to publicly-trusted CAs, but a
///      caller-installed anchor gets no exemption in practice. So a self-signed certificate minted
///      for a decade — what self-hosting tools generate, and what both Quasar rigs present — can
///      never satisfy an SSL-policy evaluation through path 3 either, no matter what is pinned as
///      its CA; path 2 is the only way such a certificate can ever be trusted at all.
///      Byte-identity to the exact certificate the player reviewed and chose is a stronger
///      statement than a name match: it is the same key, the same subject, the same everything,
///      and there is nothing for an attacker to substitute without that certificate's private key.
///      It deliberately skips hostname validation, because a pin is stored per server entry and
///      already answers "is this the machine I set up".
///   3. System trust failed and the leaf is not the pin, but re-evaluating the presented chain
///      with ONLY the pinned certificate installed as the trust anchor succeeds
///      (`ServerTrustEvaluator.evaluateAgainstPin`) — the private-CA case, where the pin issued
///      the presented leaf rather than being it. This is full chain-building, validity, and
///      hostname validation constrained to one caller-supplied root — NOT a "does the pin's
///      fingerprint appear anywhere in the presented chain" membership check. Membership alone is
///      a full bypass: an attacker can staple the victim's pinned certificate onto their own
///      (otherwise self-signed, unrelated) chain as an extra element that is never actually the
///      issuer of anything, and a membership check would accept it.
///
///      Because the 398-day cap is enforced here too (see path 2's note), a CA pin is a real win
///      only for an authority that reissues short-lived leaves — it gives that operator a rotation
///      that never needs re-review. An authority whose own issued leaves are long-lived gets
///      nothing over pinning the leaf directly: every leaf it issues still has to satisfy the same
///      398-day policy path 3 checks, and `ServerTrustEvaluator.caPinFailureReason` exists to name
///      that specific rejection (`.exceedsMaximumValidity`) rather than leave it looking like an
///      untrusted-issuer failure indistinguishable from every other kind of CA-pin rejection.
///
/// Which path a pin can even reach is decided by `PinnedCertificate.kind` (issue #154), not tried
/// unconditionally: a `.leaf` pin only ever attempts path 2, a `.ca` pin only ever attempts path 3.
/// This is not just an optimization — before `kind` existed, both paths ran for every pin, and a
/// `.leaf` pin that happened to carry `basicConstraints: CA=true` could validate an unrelated leaf
/// it issued via path 3, something the player never chose. Restricting each pin to the path its
/// `kind` actually asked for removes that. It costs nothing real: a pin that IS a CA reaches path 2
/// only if the server presents that CA certificate as its own leaf, which requires the CA's private
/// key — anyone holding that can mint a leaf and take path 3 regardless, so a CA-kind pin losing
/// access to path 2 gives up nothing an attacker could not already do through path 3.
///
/// Every other combination — no pin, an expired or substituted leaf, anchored re-evaluation
/// failure, system trust failure — is `.reject`. There is no per-challenge `.useCredential`
/// fallback and no "trust once" escape hatch.
public enum ServerTrustPolicy {
    /// - Parameter pinnedTrusted: the result of `ServerTrustEvaluator.evaluateAgainstPin` for
    ///   this challenge's `SecTrust`, or `false` when there is no stored pin for this host. This
    ///   function stays pure/side-effect-free by taking that already-computed result rather than
    ///   a `SecTrust` itself.
    public static func decide(
        systemTrusted: Bool,
        pinnedTrusted: Bool,
        caPinFailureReason: ServerTrustEvaluator.CAPinFailureReason? = nil
    ) -> ServerTrustDecision {
        (systemTrusted || pinnedTrusted) ? .trust : .reject(caPinFailureReason: caPinFailureReason)
    }
}

/// `URLSessionTaskDelegate` that evaluates each task's server-trust challenge via
/// `ServerTrustPolicy`, backed by a per-host pin lookup supplied by the caller (`ControlClient`
/// today; the Rust-facing `HttpTransport` once SH-03 lands). No view/UI dependencies — safe to
/// reuse from a headless context.
public final class ServerTrustEvaluator: NSObject, URLSessionTaskDelegate, @unchecked Sendable {
    private let pinForHost: (String) -> PinnedCertificate?

    /// - Parameter pinForHost: Synchronous lookup of the stored pin for a challenge's host. Must
    ///   not block on I/O (called from the session's delegate queue); pass an in-memory snapshot.
    public init(pinForHost: @escaping (String) -> PinnedCertificate?) {
        self.pinForHost = pinForHost
    }

    public func urlSession(
        _ session: URLSession,
        task: URLSessionTask,
        didReceive challenge: URLAuthenticationChallenge,
        completionHandler: @escaping (URLSession.AuthChallengeDisposition, URLCredential?) -> Void
    ) {
        guard challenge.protectionSpace.authenticationMethod == NSURLAuthenticationMethodServerTrust,
              let trust = challenge.protectionSpace.serverTrust
        else {
            // Not a server-trust challenge (e.g. HTTP auth) — defer to the system's normal
            // handling rather than deciding on their behalf.
            completionHandler(.performDefaultHandling, nil)
            return
        }

        let host = challenge.protectionSpace.host
        switch Self.decide(for: trust, host: host, pinForHost: pinForHost) {
        case .trust:
            completionHandler(.useCredential, URLCredential(trust: trust))
        case let .reject(caPinFailureReason):
            // Diagnostic only (PR #158 review) — the connection is refused either way. This
            // exists so the one specific, nameable cause of a CA-pin rejection (the certificate
            // the pinned authority issued is itself too long-lived for Apple's 398-day cap) shows
            // up in the Console log instead of looking identical to every other untrusted-
            // certificate failure. The reason came back on `decide`'s own return value (PR #158
            // re-review) — no second evaluation of `trust` happens here.
            if caPinFailureReason == .exceedsMaximumValidity {
                NSLog(
                    "ServerTrustEvaluator: rejected %@ — the certificate issued by the pinned CA " +
                    "exceeds Apple's 398-day maximum validity period; pin that certificate " +
                    "directly as a leaf instead, or have the CA reissue a shorter-lived one",
                    host
                )
            }
            completionHandler(.cancelAuthenticationChallenge, nil)
        }
    }

    /// The complete decision for one already-unwrapped `SecTrust` + host — everything
    /// `urlSession(_:task:didReceive:completionHandler:)` does after pulling `trust` and `host`
    /// out of the challenge, factored out so it is directly unit-testable (PR #84 second review,
    /// finding 4).
    ///
    /// This exists because Apple provides no public API to construct a `URLAuthenticationChallenge`/
    /// `URLProtectionSpace` carrying a synthetic `serverTrust` outside a real TLS handshake —
    /// `serverTrust` is populated by the URL Loading System itself, not by any initializer — so
    /// `urlSession(...)` itself cannot be invoked from a plain test executable. `decide(for:host:
    /// pinForHost:)` is the closest testable surface to that real entry point: it contains 100%
    /// of the actual decision logic, and `urlSession` is now only the challenge-unwrap/completion-
    /// handler glue around it.
    public static func decide(
        for trust: SecTrust,
        host: String,
        pinForHost: (String) -> PinnedCertificate?,
        now: Date = Date()
    ) -> ServerTrustDecision {
        let systemTrusted = SecTrustEvaluateWithError(trust, nil)
        guard !systemTrusted else {
            return ServerTrustPolicy.decide(systemTrusted: true, pinnedTrusted: false)
        }
        // Only reachable once system trust has already failed — the anchored path mutates
        // `trust`'s anchor set, so it must never run (and never gate) the common, already-
        // successful case above. (Verified directly: runDecideEntryPointSkipsAnchoredPathTests in
        // TransportSecurityTests.swift asserts the anchor set is untouched when system trust
        // already succeeded.) Which check even runs is decided by the pin's `kind` (issue #154) —
        // a `.leaf` pin never reaches the anchor-mutating path at all, and a `.ca` pin never
        // attempts the byte-identity check.
        guard let pin = pinForHost(host) else {
            return ServerTrustPolicy.decide(systemTrusted: false, pinnedTrusted: false)
        }
        switch pin.kind {
        case .leaf:
            let trusted = Self.matchesPinnedLeaf(trust, pin: pin, now: now)
            return ServerTrustPolicy.decide(systemTrusted: false, pinnedTrusted: trusted)
        case .ca:
            // One evaluation, not two (PR #158 re-review) — `evaluateCAPin` is the single call
            // both the trusted/not-trusted verdict and the failure reason come from.
            let (trusted, reason) = Self.evaluateCAPin(trust, pin: pin)
            return ServerTrustPolicy.decide(
                systemTrusted: false, pinnedTrusted: trusted, caPinFailureReason: reason
            )
        }
    }

    /// Whether the presented **leaf** is byte-for-byte the certificate the player pinned, and is
    /// currently within its own validity window.
    ///
    /// Read-only: it inspects the chain and never touches the trust object's anchors, so it is
    /// safe to run before `evaluateAgainstPin`. Only element 0 is considered — checking the whole
    /// chain would be the membership check `ServerTrustPolicy`'s documentation explains is a full
    /// MITM bypass.
    ///
    /// Expiry is enforced here rather than left to `SecTrust`, because the whole point of this
    /// path is that no SSL-policy evaluation of a long-lived self-signed certificate can succeed.
    /// A pinned certificate that has actually expired is still refused.
    public static func matchesPinnedLeaf(_ trust: SecTrust, pin: PinnedCertificate, now: Date = Date()) -> Bool {
        guard let chain = SecTrustCopyCertificateChain(trust) as? [SecCertificate],
              let leaf = chain.first
        else { return false }
        guard SecCertificateCopyData(leaf) as Data == pin.derData else { return false }
        return isWithinValidity(leaf, at: now)
    }

    /// Whether `cert` is inside its own validity window at `now`. A window that cannot be
    /// established is treated as no proof of validity, never as "valid forever".
    ///
    /// The two platforms answer this differently because `SecCertificateCopyValues` — the API
    /// that reads a certificate's fields directly — exists only on macOS. On iOS the equivalent
    /// is to ask the Security framework itself: build a trust object over the certificate with
    /// the certificate as its own and only anchor, pin the evaluation date, and evaluate. That
    /// enforces the same validity window using the OS's own X.509 date checking rather than a
    /// hand-rolled ASN.1 parser, which is not something this file should be growing.
    private static func isWithinValidity(_ cert: SecCertificate, at now: Date) -> Bool {
        #if canImport(AppKit)
        let keys: [CFString] = [kSecOIDX509V1ValidityNotBefore, kSecOIDX509V1ValidityNotAfter]
        guard let values = SecCertificateCopyValues(cert, keys as CFArray, nil) as? [CFString: [CFString: Any]],
              let before = values[kSecOIDX509V1ValidityNotBefore]?[kSecPropertyKeyValue] as? Double,
              let after = values[kSecOIDX509V1ValidityNotAfter]?[kSecPropertyKeyValue] as? Double
        else { return false }
        let notBefore = Date(timeIntervalSinceReferenceDate: before)
        let notAfter = Date(timeIntervalSinceReferenceDate: after)
        return now >= notBefore && now <= notAfter
        #else
        var probe: SecTrust?
        let policy = SecPolicyCreateBasicX509()
        guard SecTrustCreateWithCertificates(cert as CFTypeRef, policy, &probe) == errSecSuccess,
              let probe
        else { return false }
        // The certificate vouches for itself: this asks "are the dates good", not "does this
        // chain to a trusted root" — the caller already established identity by comparing DER.
        guard SecTrustSetAnchorCertificates(probe, [cert] as CFArray) == errSecSuccess,
              SecTrustSetAnchorCertificatesOnly(probe, true) == errSecSuccess,
              SecTrustSetVerifyDate(probe, now as CFDate) == errSecSuccess
        else { return false }
        return SecTrustEvaluateWithError(probe, nil)
        #endif
    }

    /// Re-evaluates `trust` with the player's pinned certificate installed as the ONLY trust
    /// anchor (`SecTrustSetAnchorCertificates` + `SecTrustSetAnchorCertificatesOnly(true)`, then
    /// `SecTrustEvaluateWithError` again), restoring full chain-building, validity, and hostname
    /// validation on the pin path instead of a bare "is this certificate present somewhere in the
    /// chain" membership check — see `ServerTrustPolicy`'s doc comment for why membership alone is
    /// a MITM bypass. This makes both leaf pins (the presented chain's leaf IS the pin) and
    /// private-CA pins (the pin issued the presented leaf) work correctly, and rejects a chain
    /// that merely contains the pinned certificate as an unrelated, non-issuing element.
    ///
    /// Mutates `trust`'s anchor set as a side effect — call this only once per challenge, and
    /// only after system trust has already failed (see caller above).
    public static func evaluateAgainstPin(_ trust: SecTrust, pin: PinnedCertificate) -> Bool {
        evaluateCAPin(trust, pin: pin).trusted
    }

    /// Why a `.ca` pin's anchored evaluation failed, when it can be told apart from an ordinary
    /// untrusted-issuer rejection (PR #158 review). Today this recognizes exactly one case: the
    /// presented leaf's own lifetime exceeds Apple's 398-day cap
    /// (`errSecCertificateValidityPeriodTooLong`, -67901), which `SecPolicyCreateSSL` enforces
    /// regardless of which certificate is installed as the anchor — see `ServerTrustPolicy`'s doc
    /// comment for why a CA pin gives a long-lived-leaf operator nothing over pinning the leaf
    /// directly. Distinguishing this from "the pinned CA never issued this leaf" or "wrong
    /// hostname" lets a caller surface a diagnostic that actually names the real limitation
    /// instead of a generic "untrusted certificate".
    ///
    /// `nil` covers both "this pin actually validated" and "it failed for an unrelated reason".
    public enum CAPinFailureReason: Equatable {
        case exceedsMaximumValidity
    }

    public static func caPinFailureReason(_ trust: SecTrust, pin: PinnedCertificate) -> CAPinFailureReason? {
        evaluateCAPin(trust, pin: pin).failureReason
    }

    /// The one real anchored-CA evaluation both `evaluateAgainstPin` and `caPinFailureReason`
    /// wrap (PR #158 re-review: `decide()` previously called `evaluateAgainstPin` for the
    /// trusted/not-trusted answer and then, on the caller's side, `caPinFailureReason` *again* —
    /// a second full `SecTrustSetAnchorCertificates` + `SecTrustEvaluateWithError` against a
    /// `trust` the first call had already mutated and decided. `decide` now calls this once and
    /// carries both the verdict and the reason forward in the `ServerTrustDecision` it returns, so
    /// nothing downstream needs to reconstruct the reason from a second evaluation.
    ///
    /// Mutates `trust`'s anchor set as a side effect (`SecTrustSetAnchorCertificates` +
    /// `SecTrustSetAnchorCertificatesOnly(true)`, then `SecTrustEvaluateWithError`) — call it at
    /// most once per challenge/dry-run, only after system trust has already failed for a real
    /// challenge (see `decide`'s caller), and only against a `trust` this call owns from here on.
    private static func evaluateCAPin(
        _ trust: SecTrust, pin: PinnedCertificate
    ) -> (trusted: Bool, failureReason: CAPinFailureReason?) {
        guard let pinnedCert = SecCertificateCreateWithData(nil, pin.derData as CFData),
              SecTrustSetAnchorCertificates(trust, [pinnedCert] as CFArray) == errSecSuccess,
              SecTrustSetAnchorCertificatesOnly(trust, true) == errSecSuccess
        else { return (false, nil) }
        var cfError: CFError?
        let trusted = SecTrustEvaluateWithError(trust, &cfError)
        if trusted { return (true, nil) }
        guard let cfError else { return (false, nil) }
        let reason: CAPinFailureReason? =
            statusCodes(in: cfError).contains(errSecCertificateValidityPeriodTooLong)
                ? .exceedsMaximumValidity
                : nil
        return (false, reason)
    }

    /// Walks a `SecTrustEvaluateWithError` error's `NSUnderlyingError` chain collecting every
    /// `NSOSStatusErrorDomain` code found — Apple nests the specific per-certificate reason (here,
    /// -67901) under a generic top-level "not standards compliant" error rather than surfacing it
    /// directly, so a single top-level code check would miss it.
    private static func statusCodes(in error: CFError) -> Set<OSStatus> {
        var codes: Set<OSStatus> = []
        var current: Error? = error as Error
        var guardCount = 0
        while let unwrapped = current, guardCount < 8 {
            guardCount += 1
            let nsError = unwrapped as NSError
            if nsError.domain == NSOSStatusErrorDomain {
                codes.insert(OSStatus(nsError.code))
            }
            current = nsError.userInfo[NSUnderlyingErrorKey] as? Error
        }
        return codes
    }

    /// Whether `certificate` is, by itself, already trusted by the system (a public root or
    /// intermediate already present in the platform's trust store) — used to warn the player
    /// before they pin a chain entry as this server's CA that turns out to already be a public
    /// authority (PR #158 review): pinning a public intermediate is a far wider grant than the
    /// trust sheet's copy implies, since that authority already vouches for arbitrary names, not
    /// just this self-hosted rig. Evaluated with `SecPolicyCreateBasicX509()` (no hostname to
    /// check — the certificate is being asked "are you trusted at all", not "for this host") and
    /// no custom anchors, so it reads the system's own trust store rather than anything this pin
    /// flow has configured.
    public static func isAlreadySystemTrusted(_ certificateDER: Data) -> Bool {
        guard let certificate = SecCertificateCreateWithData(nil, certificateDER as CFData) else {
            return false
        }
        var trust: SecTrust?
        guard SecTrustCreateWithCertificates(certificate, SecPolicyCreateBasicX509(), &trust) == errSecSuccess,
              let trust
        else { return false }
        return SecTrustEvaluateWithError(trust, nil)
    }

    // --- chain introspection (also used by the "fetch the chain to pin" flow) -----------------

    /// Builds the full trust-sheet model for a presented chain, including two per-entry
    /// evaluations the trust sheet used to compute itself, at render time, in `body` (PR #158
    /// re-review): whether the system already trusts this entry on its own
    /// (`isAlreadySystemTrusted`), and — for every entry but the leaf — whether pinning it as
    /// this server's CA would actually validate this exact chain (`caPinViability`). Both can
    /// call into `SecTrust`/`securityd` (an AIA/OCSP fetch, a fresh anchored evaluation), so this
    /// belongs on the fetch's own background queue, once, not on every SwiftUI body re-render.
    ///
    /// Mutates `trust`'s anchor set while dry-running each non-leaf entry's CA viability
    /// (`evaluateCAPin`) — safe here because `ServerCertificateFetcher.fetchChain`, the only
    /// caller, never uses `trust` for a real trust decision; it always cancels the handshake.
    public static func presentedCertificates(from trust: SecTrust) -> [PresentedCertificate] {
        guard let chain = SecTrustCopyCertificateChain(trust) as? [SecCertificate] else { return [] }
        return chain.enumerated().map { index, cert in
            let der = SecCertificateCopyData(cert) as Data
            let (subject, issuer, notAfter) = info(for: cert)
            let caPinViability: PresentedCertificate.CAPinViability?
            if index == 0 {
                caPinViability = nil
            } else {
                let candidatePin = PinnedCertificate(
                    derData: der, subject: subject, issuer: issuer, notAfter: notAfter, kind: .ca
                )
                let (trusted, reason) = evaluateCAPin(trust, pin: candidatePin)
                caPinViability = trusted ? .viable : .notViable(reason: reason)
            }
            return PresentedCertificate(
                derData: der,
                sha256Fingerprint: sha256Hex(der),
                subject: subject,
                issuer: issuer,
                notAfter: notAfter,
                isAlreadySystemTrusted: isAlreadySystemTrusted(der),
                caPinViability: caPinViability
            )
        }
    }

    /// Human-readable fields for the trust-review sheet.
    ///
    /// macOS reads the certificate's actual issuer and expiry. iOS has no public API for either
    /// (`SecCertificateCopyValues` is macOS-only), so it reports the subject and leaves the other
    /// two absent rather than guessing. That is a real reduction in what the sheet can show, and
    /// the reason it is acceptable is that the field the trust decision actually turns on — the
    /// SHA-256 fingerprint, which the sheet always shows — is computed from the DER itself and is
    /// identical on both platforms.
    private static func info(for cert: SecCertificate) -> (subject: String, issuer: String, notAfter: Date?) {
        let subject = (SecCertificateCopySubjectSummary(cert) as String?) ?? "Unknown subject"
        #if canImport(AppKit)
        var issuer = subject
        var notAfter: Date?
        let keys: [CFString] = [kSecOIDX509V1ValidityNotAfter, kSecOIDX509V1IssuerName]
        if let values = SecCertificateCopyValues(cert, keys as CFArray, nil) as? [CFString: [CFString: Any]] {
            if let notAfterValue = values[kSecOIDX509V1ValidityNotAfter]?[kSecPropertyKeyValue] as? Double {
                notAfter = Date(timeIntervalSinceReferenceDate: notAfterValue)
            }
            if let issuerItems = values[kSecOIDX509V1IssuerName]?[kSecPropertyKeyValue] as? [[CFString: Any]] {
                let parts = issuerItems.compactMap { $0[kSecPropertyKeyValue] as? String }
                if !parts.isEmpty { issuer = parts.joined(separator: ", ") }
            }
        }
        return (subject, issuer, notAfter)
        #else
        return (subject, "Unknown issuer", nil)
        #endif
    }

    public static func sha256Hex(_ data: Data) -> String {
        SHA256.hash(data: data).map { String(format: "%02x", $0) }.joined()
    }

    /// SHA-256 of `data` as upper-case, colon-separated hex (`AB:CD:…`): the form the control
    /// plane logs at startup and `openssl x509 -fingerprint -sha256` prints, so a person can
    /// compare it character for character (ACC-131). Display only; pins store `sha256Hex`.
    public static func sha256Display(_ data: Data) -> String {
        SHA256.hash(data: data).map { String(format: "%02X", $0) }.joined(separator: ":")
    }
}

public enum CertificateFetchError: Error, LocalizedError, Equatable {
    case unreachable
    case noCertificatePresented

    public var errorDescription: String? {
        switch self {
        case .unreachable:
            return "Could not reach the server to fetch its certificate."
        case .noCertificatePresented:
            return "The server did not present a TLS certificate."
        }
    }
}

/// Fetches the certificate chain a host presents on a TLS handshake, without ever trusting it —
/// used by the add-server flow (SH-06) to show the player what they would be pinning before they
/// confirm. The connection is always cancelled once the chain is captured; no HTTP request body
/// is ever exchanged, and this never calls `.useCredential`.
public enum ServerCertificateFetcher {
    public static func fetchChain(host url: URL) async throws -> [PresentedCertificate] {
        final class Capture: NSObject, URLSessionTaskDelegate, @unchecked Sendable {
            var chain: [PresentedCertificate] = []
            func urlSession(
                _ session: URLSession,
                task: URLSessionTask,
                didReceive challenge: URLAuthenticationChallenge,
                completionHandler: @escaping (URLSession.AuthChallengeDisposition, URLCredential?) -> Void
            ) {
                if challenge.protectionSpace.authenticationMethod == NSURLAuthenticationMethodServerTrust,
                   let trust = challenge.protectionSpace.serverTrust {
                    chain = ServerTrustEvaluator.presentedCertificates(from: trust)
                }
                // Read-only inspection: never trust this connection, regardless of the chain.
                completionHandler(.cancelAuthenticationChallenge, nil)
            }
        }

        guard var components = URLComponents(url: url, resolvingAgainstBaseURL: false) else {
            throw CertificateFetchError.unreachable
        }
        components.scheme = "https"
        guard let httpsURL = components.url else { throw CertificateFetchError.unreachable }

        let capture = Capture()
        let configuration = URLSessionConfiguration.ephemeral
        configuration.timeoutIntervalForRequest = 10
        let session = URLSession(configuration: configuration, delegate: capture, delegateQueue: nil)
        defer { session.invalidateAndCancel() }
        // The handshake is always cancelled by the delegate above, so this call always throws —
        // its only job is to drive the handshake far enough to populate `capture.chain`.
        _ = try? await session.data(from: httpsURL)

        guard !capture.chain.isEmpty else { throw CertificateFetchError.noCertificatePresented }
        return capture.chain
    }
}
