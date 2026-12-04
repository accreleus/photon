import Foundation
import QuasarCore

/// ACC-131 self-tests, run via `scripts/check/swift-tests.sh apple-shared-player-runtime-trust`.
///
/// 1. `PlayerRuntime` declares `FfiTrustPolicy.serverUrl` equal to its transport's base URL, at
///    construction and after a policy update (it reads it from the transport, so this pins the
///    construction rather than a coincidence of two strings).
/// 2. The core refuses credentials, locally, when a declaration and a real `PlayerTransport`
///    disagree. The transport must never be reached: `PlayerTransport.execute` asserts it is off
///    the main thread and this runs on it, so a call would fail the test before any I/O. The host
///    is under `.invalid` for the same reason.
/// 3. `CertificateReview.leafVerdict` offers a leaf only when the offer, its connection and the
///    listed chain all agree.
///
/// No XCTest, same swiftc-compiled-executable + precondition pattern as the other self-tests.
/// Contacts no server.
@main
enum PlayerRuntimeTrustTests {
    static func main() {
        testRuntimeDeclaresTheTransportBase()
        testMismatchedDeclarationIsRefusedLocally()
        testLeafVerdict()
        testSHA256DisplayShape()
        print("PlayerRuntimeTrustTests: all checks passed")
    }

    private static func testRuntimeDeclaresTheTransportBase() {
        for base in ["https://photon-selftest.invalid:8443", "http://photon-selftest.invalid:8080"] {
            let runtime = PlayerRuntime(
                baseURL: base,
                deviceKey: nil,
                securityPolicy: Keychain.SecurityPolicy(allowsInsecureHTTP: base.hasPrefix("http:"))
            )
            precondition(runtime.transportBaseURL == base, "transport base \(runtime.transportBaseURL)")
            precondition(runtime.declaredTrust.serverUrl == runtime.transportBaseURL)

            runtime.updateSecurityPolicy(Keychain.SecurityPolicy(allowsInsecureHTTP: false))
            precondition(runtime.declaredTrust.serverUrl == runtime.transportBaseURL)
            precondition(runtime.declaredTrust.allowsInsecureHttp == false)
        }
    }

    private static func signIn(_ player: FfiPlayer) -> FfiPlayerState {
        do {
            return try player.dispatch(action: .signIn(email: "player@example.com", password: "hunter2"))
        } catch {
            preconditionFailure("dispatch threw: \(error)")
        }
    }

    private static func testMismatchedDeclarationIsRefusedLocally() {
        // Declares https; the transport talks plain HTTP (acknowledged, so its own gate would let
        // the request through). Only the core's binding stands between the password and the wire.
        let transport = PlayerTransport(
            baseURL: "http://photon-selftest.invalid:8443",
            allowsInsecureHTTP: true,
            pinnedCertificate: nil
        )
        let player = FfiPlayer(
            transport: transport,
            deviceKey: nil,
            trust: FfiTrustPolicy(
                serverUrl: "https://photon-selftest.invalid:8443",
                pin: nil,
                allowsInsecureHttp: true
            )
        )
        let state = signIn(player)
        precondition(state.problem?.kind == .httpsRequired, "problem \(String(describing: state.problem))")
        precondition(transport.lastTransportFailure == nil, "the transport was reached")
        precondition(player.sessionToken() == nil)
    }

    private static func testLeafVerdict() {
        let der = Data([0x30, 0x82, 0x01, 0x0A, 0x02, 0x01])
        let other = Data([0x30, 0x82, 0x01, 0x0A, 0x02, 0x02])
        let display = ServerTrustEvaluator.sha256Display(der)

        precondition(
            CertificateReview.leafVerdict(
                offerDER: der, offerSHA256Display: display, handshakeLeafDER: der, chainLeafDER: der
            ) == .offered(sha256Display: display)
        )
        // No chain listed (nothing to disagree with) is still an offer.
        precondition(
            CertificateReview.leafVerdict(
                offerDER: der, offerSHA256Display: display, handshakeLeafDER: der, chainLeafDER: nil
            ) == .offered(sha256Display: display)
        )

        let refusals: [(Data, String, Data?, Data?)] = [
            // The display string is not the digest of the offered bytes.
            (der, ServerTrustEvaluator.sha256Display(other), der, der),
            (der, display.lowercased(), der, der),
            // The connection that carried the offer presented no leaf, or a different one.
            (der, display, nil, der),
            (der, display, other, der),
            // The chain the sheet lists has a different leaf.
            (der, display, der, other),
        ]
        for (offerDER, shown, handshake, chain) in refusals {
            let verdict = CertificateReview.leafVerdict(
                offerDER: offerDER, offerSHA256Display: shown, handshakeLeafDER: handshake, chainLeafDER: chain
            )
            precondition(verdict == .unavailable(reason: CertificateReview.mismatchReason), "\(verdict)")
        }
    }

    private static func testSHA256DisplayShape() {
        let display = ServerTrustEvaluator.sha256Display(Data("quasar".utf8))
        precondition(display.count == 32 * 2 + 31)
        precondition(display == display.uppercased())
        precondition(display.filter { $0 == ":" }.count == 31)
        precondition(display.replacingOccurrences(of: ":", with: "").lowercased()
            == ServerTrustEvaluator.sha256Hex(Data("quasar".utf8)))
    }
}
