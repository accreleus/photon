import SwiftUI
import QuasarPlayerKit

@testable import Photon
@testable import QuasarPlayerKit

/// ACC-131 / PR #305 visual-check scenes: the HTTPS-required sign-in card, the certificate trust
/// sheet (valid offer and failed check) and the server-settings pinned-certificate block. Every
/// one is fed constructed fixtures; nothing here contacts a server or touches the Keychain.
@MainActor
enum CertificateScenes {
    private static let leafDER = Data((0..<64).map { UInt8(($0 * 7 + 3) & 0xFF) })
    private static let caDER = Data((0..<64).map { UInt8(($0 * 11 + 5) & 0xFF) })

    private static func presented(
        _ der: Data, subject: String, issuer: String, isLeaf: Bool
    ) -> PresentedCertificate {
        PresentedCertificate(
            derData: der,
            sha256Fingerprint: ServerTrustEvaluator.sha256Hex(der),
            subject: subject,
            issuer: issuer,
            notAfter: Date(timeIntervalSince1970: 1_800_000_000),
            isAlreadySystemTrusted: false,
            caPinViability: isLeaf ? nil : .viable
        )
    }

    private static var chain: [PresentedCertificate] {
        [
            presented(leafDER, subject: "10.0.0.5", issuer: "Quasar Home CA", isLeaf: true),
            presented(caDER, subject: "Quasar Home CA", issuer: "Quasar Home CA", isLeaf: false),
        ]
    }

    static var pin: PinnedCertificate {
        PinnedCertificate(
            derData: leafDER, subject: "10.0.0.5", issuer: "Quasar Home CA",
            notAfter: Date(timeIntervalSince1970: 1_800_000_000), kind: .leaf)
    }

    static func content(_ scene: PreviewScene, appState: AppState, settings: Photon.Settings) -> AnyView {
        let suite = "com.quasar.photon.hud-preview.certificate-scenes"
        let defaults = UserDefaults(suiteName: suite)!
        defaults.removePersistentDomain(forName: suite)
        let servers = ServerStore(defaults: defaults)
        let entry = ServerEntry(
            id: UUID(uuidString: "cccccccc-cccc-4ccc-8ccc-cccccccccccc")!,
            name: "Living Room Rig", url: "http://10.0.0.5:8080")
        servers.add(entry)
        servers.setActive(entry.id)

        switch scene {
        case .loginHttp:
            return AnyView(
                LoginView(gamepadNav: GamepadUINavigator(), onSettingsGamepadRelinquish: {})
                    .environmentObject(appState).environmentObject(settings)
                    .environmentObject(servers))
        case .trustValid, .trustValidCurrent:
            let review = CertificateReview(
                chain: chain,
                leaf: .offered(sha256Display: ServerTrustEvaluator.sha256Display(leafDER)))
            return AnyView(
                sheet(review, context: scene == .trustValid ? .switchToHTTPS : .currentAddress))
        case .trustFailed:
            let review = CertificateReview(
                chain: chain,
                leaf: .unavailable(
                    reason: ControlTransport.Failure.certificate.errorDescription ?? "failed"))
            return AnyView(sheet(review, context: .switchToHTTPS))
        case .serverSettings:
            return AnyView(
                ServerConfigView(entry: entry, onClose: {}, previewPinnedCertificate: pin)
                    .padding(24).frame(width: 520)
                    .background(QuasarTheme.background)
                    .environmentObject(appState).environmentObject(servers))
        default:
            return AnyView(EmptyView())
        }
    }

    private static func sheet(
        _ review: CertificateReview, context: CertificateReview.PinContext
    ) -> some View {
        CertificateTrustSheet(
            serverName: "Living Room Rig", review: review, context: context,
            onTrust: { _, _ in }, onCancel: {})
    }
}
