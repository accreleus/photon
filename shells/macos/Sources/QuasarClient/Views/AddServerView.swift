import AppKit
import SwiftUI
import QuasarPlayerKit

/// Add-server / onboarding flow (spec §3.2): name + URL → reachability probe → login → persist.
/// Used both as the first-run onboarding (no servers yet — `isOnboarding`, not dismissible) and
/// as the "+" sheet from Settings. Nothing is persisted until the probe **and** login succeed,
/// so a typo'd URL or bad credential never leaves a broken entry behind.
///
/// Two security gates live here (SH-01, SH-06), both explicit player actions — neither is ever
/// applied automatically:
///   - A plain-HTTP URL requires the player to confirm a native LAN-only warning before the app
///     will attempt the connection at all (`confirmInsecureHTTPWarning`).
///   - A certificate the system does not already trust requires the player to review the actual
///     presented chain and explicitly pin one certificate before it is accepted
///     (`offerCertificateTrust` / `CertificateTrustSheet`).
struct AddServerView: View {
    @EnvironmentObject var app: AppState
    @Environment(\.dismiss) private var dismiss

    /// First-run mode: fills the window instead of a sheet and offers no Cancel (there is
    /// nothing to go back to until one server exists).
    var isOnboarding = false
    var onBack: (() -> Void)?

    @State private var name = ""
    @State private var url = ""
    @State private var email = ""
    @State private var password = ""
    @State private var rememberPassword = false
    @State private var failure: String?
    @State private var isConnecting = false

    /// Set once the player has confirmed the LAN-only HTTP warning for the URL currently in the
    /// field (SH-01). Cleared whenever the URL text changes so editing it re-prompts.
    @State private var httpAcknowledgedForURL: String?
    /// The certificate review fetched after a probe/login hit an untrusted-certificate failure
    /// (SH-06): the presented chain plus the server's own offer for the leaf (ACC-131), offered
    /// to the player to review and optionally pin.
    @State private var presentation: CertificateReviewPresentation?
    /// The certificate the player explicitly chose to trust, if any, carried into the retried
    /// `addServer` call. Cleared whenever the URL changes.
    @State private var trustedPin: PinnedCertificate?

    var body: some View {
        ScrollView {
        VStack(alignment: .leading, spacing: 20) {
            if isOnboarding {
                Text("Quasar")
                    .font(.quasarDisplay(size: QuasarTypeScale.display, weight: .bold))
                    .foregroundStyle(QuasarTheme.textPrimary)
                Text("Add your first control-plane server to get started.")
                    .foregroundStyle(QuasarTheme.textSecondary)
            } else {
                Text("Add server")
                    .font(.quasarDisplay(size: QuasarTypeScale.h2, weight: .semibold))
                    .foregroundStyle(QuasarTheme.textPrimary)
            }

            VStack(alignment: .leading, spacing: 6) {
                Text("Server name").font(.headline)
                TextField("Home rig", text: $name).accessibilityLabel("Server name")
                Text("Server URL").font(.headline).padding(.top, 8)
                TextField("https://your-server", text: $url)
                    .accessibilityLabel("Server URL")
                    .disableAutocorrection(true)
                    .onChange(of: url) { _ in
                        httpAcknowledgedForURL = nil
                        trustedPin = nil
                    }
                    .accessibilityHint("The address of your Quasar server, including http or https.")
            }
            .textFieldStyle(.roundedBorder)

            VStack(alignment: .leading, spacing: 6) {
                Text("Account on this server").font(.headline)
                Text("Email").font(.callout)
                TextField("you@example.com", text: $email)
                    .accessibilityLabel("Email")
                    .textContentType(.username)
                    .disableAutocorrection(true)
                Text("Password").font(.callout).padding(.top, 8)
                SecureField("Password", text: $password)
                    .textContentType(.password)
                    .onSubmit(submit)
                Toggle("Remember password in Keychain", isOn: $rememberPassword)
                    .accessibilityHint("Stores the password securely in the macOS Keychain so you are not asked again on this Mac.")
            }
            .textFieldStyle(.roundedBorder)

            if let failure {
                Text(failure)
                    .foregroundStyle(QuasarTheme.danger)
                    .font(.callout)
            }

            HStack {
                if !isOnboarding {
                    Button("Back") { closePage() }.disabled(isConnecting)
                }
                Spacer()
                Button(action: submit) {
                    if isConnecting {
                        ProgressView().controlSize(.small)
                    } else {
                        Text("Connect").frame(minWidth: 100)
                    }
                }
                .buttonStyle(.bordered)
                .controlSize(.large)
                .tint(.primary)
                .disabled(!canSubmit)
                // NCR-16 audit follow-up: while isConnecting, the button's only content is a bare
                // ProgressView -- with no text label, VoiceOver announced this control as
                // unlabeled instead of "Connect, Connecting".
                .accessibilityLabel("Connect")
                .accessibilityValue(isConnecting ? "Connecting" : "")
            }
        }
        .padding(24)
        .frame(maxWidth: 580, alignment: .leading)
        .frame(maxWidth: .infinity, alignment: .leading)
        }
        .foregroundStyle(.primary)
        .tint(.primary)
        .navigationTitle("Add Server")
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background(Color(nsColor: .windowBackgroundColor))
        .sheet(item: $presentation) { shown in
            CertificateTrustSheet(
                serverName: name.isEmpty ? url : name,
                review: shown.review,
                context: shown.context,
                onTrust: { cert, kind in
                    guard shown.review.allowsPin(kind, in: shown.context),
                          shown.isCurrent(serverID: nil, address: url)
                    else {
                        presentation = nil
                        return
                    }
                    trustedPin = cert.asPin(kind: kind)
                    presentation = nil
                    submit()
                },
                onCancel: { presentation = nil }
            )
        }
    }

    private func closePage() {
        if let onBack { onBack() } else { dismiss() }
    }

    private var canSubmit: Bool {
        guard !isConnecting, !name.isEmpty, !email.isEmpty, !password.isEmpty else { return false }
        return (try? TransportSecurity.serverURL(url)) != nil
    }

    private func submit() {
        guard canSubmit else { return }
        failure = nil

        guard let validated = try? TransportSecurity.serverURL(url) else { return }
        if validated.scheme?.lowercased() == "http", httpAcknowledgedForURL != url {
            guard confirmInsecureHTTPWarning() else { return }
            httpAcknowledgedForURL = url
        }

        isConnecting = true
        Task {
            defer { isConnecting = false }
            do {
                try await app.addServer(
                    name: name,
                    url: url,
                    email: email,
                    password: password,
                    rememberPassword: rememberPassword,
                    allowsInsecureHTTP: httpAcknowledgedForURL == url,
                    pinnedCertificate: trustedPin
                )
                closePage()
            } catch ControlTransport.Failure.certificate {
                await offerCertificateTrust()
            } catch let e as ControlTransport.Failure {
                failure = e.errorDescription
            } catch {
                failure = "\(error)"
            }
        }
    }

    /// After a probe/login failure classified as an untrusted certificate, fetch the chain the
    /// server actually presented and its certificate offer, and let the player review them before
    /// deciding whether to pin one (SH-06, ACC-131). Never trusts anything on its own.
    private func offerCertificateTrust() async {
        do {
            let reviewedAddress = url
            presentation = CertificateReviewPresentation(
                review: try await ServerCertificateFetcher.review(serverURL: reviewedAddress),
                serverID: nil,
                reviewedAddress: reviewedAddress
            )
        } catch {
            failure = ControlTransport.Failure.certificate.errorDescription
        }
    }
}

/// Native, blocking confirmation for SH-01 — the app must never attempt plain HTTP to a server
/// without this. `runModal` is appropriate here: it always runs on the main actor, synchronously
/// in response to the player's own "Connect" action. `LoginView` no longer offers it: a password
/// never goes over plain HTTP (ACC-128), so the login screen points at HTTPS instead (ACC-131).
/// The copy is shared with iOS (`TransportSecurity.lanAcknowledgementMessage`, ADR 0003).
func confirmInsecureHTTPWarning() -> Bool {
    let alert = NSAlert()
    alert.messageText = "Connect without encryption?"
    alert.informativeText = TransportSecurity.lanAcknowledgementMessage
    alert.alertStyle = .warning
    alert.addButton(withTitle: "Connect Anyway")
    alert.addButton(withTitle: "Cancel")
    return alert.runModal() == .alertFirstButtonReturn
}

/// Certificate review + trust sheet (SH-06): shows the chain a server presented (subject, issuer,
/// SHA-256 fingerprint, expiry) so the player can make an informed decision before pinning one
/// certificate for this server's future connections. Shared by `AddServerView` and `LoginView`
/// (NCR-09 item 1).
///
/// ACC-131: the leaf's fingerprint is the control plane's own certificate offer
/// (`CertificateReview.leaf`, from the core's `fetchCertificateOffer` over a throwaway transport),
/// in the upper-case colon form the server logs, with the instruction to compare the two. When no
/// matching offer could be fetched, the leaf gets the reason and no trust button.
///
/// Issue #154: the leaf (index 0, what the server actually terminates TLS with) can only be
/// pinned as a leaf — an exact, byte-identical match. Every other chain element (an issuer the
/// system does not already trust) can only be pinned as the certificate authority for this server
/// — a chain-building match that keeps working across a certificate rotation. Which button an
/// entry gets is decided purely by its position in the presented chain, not by inspecting
/// `basicConstraints`: pinning a non-leaf entry as a leaf could never match anything
/// `ServerTrustEvaluator.matchesPinnedLeaf` looks for (the server does not present it as its own
/// leaf), so offering that choice would just be a dead end.
struct CertificateTrustSheet: View {
    let serverName: String
    let review: CertificateReview
    /// What trusting from this sheet does; decides which pins it offers (`allowsPin`).
    let context: CertificateReview.PinContext
    let onTrust: (PresentedCertificate, PinnedCertificate.Kind) -> Void
    let onCancel: () -> Void

    private var certificates: [PresentedCertificate] { review.chain }

    var body: some View {
        VStack(alignment: .leading, spacing: 16) {
            Text("Untrusted certificate")
                .font(.quasarDisplay(size: QuasarTypeScale.h2, weight: .semibold))
                .foregroundStyle(QuasarTheme.textPrimary)
            Text(
                "\u{201C}\(serverName)\u{201D} presented a certificate macOS does not already " +
                "trust. Review it carefully before trusting it \u{2014} only do this for a " +
                "server you control."
            )
            .foregroundStyle(QuasarTheme.textSecondary)
            .font(.callout)

            ScrollView {
                VStack(alignment: .leading, spacing: 12) {
                    ForEach(Array(certificates.enumerated()), id: \.element.id) { index, cert in
                        VStack(alignment: .leading, spacing: 4) {
                            Text(cert.subject)
                                .font(.system(.body, design: .monospaced))
                                .bold()
                            Text("Issuer: \(cert.issuer)")
                                .font(.caption)
                                .foregroundStyle(QuasarTheme.textSecondary)
                            if index != 0 {
                                Text("SHA-256: \(cert.sha256Display)")
                                    .font(.system(.caption, design: .monospaced))
                                    .foregroundStyle(QuasarTheme.textSecondary)
                                    .textSelection(.enabled)
                            }
                            if let notAfter = cert.notAfter {
                                Text("Expires: \(notAfter.formatted(date: .abbreviated, time: .shortened))")
                                    .font(.caption)
                                    .foregroundStyle(QuasarTheme.textSecondary)
                            }
                            if index == 0 {
                                switch review.leaf {
                                case let .offered(sha256Display):
                                    VStack(alignment: .leading, spacing: 2) {
                                        Text("SHA-256 fingerprint")
                                            .font(.caption)
                                            .foregroundStyle(QuasarTheme.textSecondary)
                                        Text(sha256Display)
                                            .font(.system(.caption, design: .monospaced))
                                            .foregroundStyle(QuasarTheme.textPrimary)
                                            .textSelection(.enabled)
                                            .fixedSize(horizontal: false, vertical: true)
                                    }
                                    .accessibilityElement(children: .ignore)
                                    .accessibilityLabel("SHA-256 fingerprint")
                                    .accessibilityValue(sha256Display)
                                    Text(CertificateReview.comparisonInstruction)
                                        .font(.caption)
                                        .foregroundStyle(QuasarTheme.warning)
                                        .fixedSize(horizontal: false, vertical: true)
                                    Button("Trust this certificate for \(serverName)") { onTrust(cert, .leaf) }
                                        .buttonStyle(.bordered)
                                        .padding(.top, 4)
                                    Text("Stops working the next time \(serverName) rotates its certificate.")
                                        .font(.caption2)
                                        .foregroundStyle(QuasarTheme.textSecondary)
                                case let .unavailable(reason):
                                    Text(reason)
                                        .font(.caption)
                                        .foregroundStyle(QuasarTheme.danger)
                                        .fixedSize(horizontal: false, vertical: true)
                                }
                            } else if !review.allowsPin(.ca, in: context) {
                                // PR #305 review: an authority has no fingerprint the server logs,
                                // so it is offered only beside a matched leaf, and never from the
                                // login screen's switch to HTTPS.
                                Text(CertificateReview.authorityPinUnavailableExplanation(in: context))
                                    .font(.caption2)
                                    .foregroundStyle(QuasarTheme.textSecondary)
                            } else if let explanation = cert.caPinViability?.unavailableExplanation {
                                // PR #158 re-review, Critical: this candidate was dry-run against
                                // the actual presented chain when it was fetched
                                // (ServerCertificateFetcher.fetchChain) and would not validate --
                                // most commonly because the presented leaf itself exceeds Apple's
                                // 398-day cap, which the anchored path enforces regardless of what
                                // is pinned as the anchor. No button is offered for it; the leaf
                                // above is the working choice.
                                Text(explanation)
                                    .font(.caption2)
                                    .foregroundStyle(QuasarTheme.textSecondary)
                            } else if cert.isAlreadySystemTrusted {
                                // PR #158 review: this entry is already a public authority macOS
                                // trusts on its own — pinning it here would grant it explicitly for
                                // this server too, a far wider trust than "my home rig's own CA".
                                // Warn rather than withhold: an operator who genuinely re-signed
                                // with a public intermediate for some reason can still proceed.
                                // Names the authority itself (PR #158 re-review), not the server --
                                // it is "\(cert.subject)" that is already public, not \(serverName).
                                Text(
                                    "\u{201C}\(cert.subject)\u{201D} is already trusted publicly — pinning it as " +
                                    "\(serverName)'s authority is unnecessary and grants it explicitly for this " +
                                    "server too. If this is unexpected, cancel and investigate instead."
                                )
                                .font(.caption2)
                                .foregroundStyle(QuasarTheme.warning)
                                Button("Trust this authority to issue for \(serverName) anyway") {
                                    onTrust(cert, .ca)
                                }
                                .buttonStyle(.bordered)
                                .padding(.top, 4)
                            } else {
                                Button("Trust this authority to issue for \(serverName)") { onTrust(cert, .ca) }
                                    .buttonStyle(.bordered)
                                    .padding(.top, 4)
                                Text(
                                    "Keeps working after \(serverName) rotates its certificate, as long as the " +
                                    "new one is still issued for \(serverName)'s address by this same authority, " +
                                    "and is itself valid for 398 days or less."
                                )
                                .font(.caption2)
                                .foregroundStyle(QuasarTheme.textSecondary)
                            }
                        }
                        .padding(10)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .overlay(RoundedRectangle(cornerRadius: 8).strokeBorder(QuasarTheme.textSecondary.opacity(0.3)))
                    }
                }
            }
            .frame(maxHeight: 260)

            HStack {
                Spacer()
                Button("Cancel", role: .cancel, action: onCancel)
            }
        }
        .padding(24)
        .frame(width: 460)
        .background(QuasarTheme.background)
    }
}
