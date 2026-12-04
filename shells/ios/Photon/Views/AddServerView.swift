import QuasarPlayerKit
import SwiftUI

/// Add-server / onboarding flow (spec §3.2): name + URL → login → persist. Used both as first-run
/// onboarding (no servers yet — `isOnboarding`, not dismissible) and as the "+" sheet from the
/// server list. Nothing is persisted until login succeeds, so a typo'd URL or a bad credential
/// never leaves a broken entry behind.
///
/// The two security gates are ported from the macOS shell unchanged in substance (SH-01, SH-06);
/// only their presentation is device-native:
///   - A plain-HTTP URL requires the player to confirm a LAN-only warning before the app will
///     attempt the connection at all. On macOS that is a modal `NSAlert`; iOS has no modal
///     run-loop alert, so it is a SwiftUI `.alert` and `submit` re-enters after the choice.
///   - A certificate the system does not already trust requires the player to review the actual
///     presented chain and explicitly pin one certificate before it is accepted.
struct AddServerView: View {
    @EnvironmentObject private var app: AppState
    @Environment(\.dismiss) private var dismiss

    var isOnboarding = false

    @State private var name = ""
    @State private var url = ""
    @State private var email = ""
    @State private var password = ""
    @State private var rememberPassword = false
    @State private var failure: String?
    @State private var isConnecting = false

    /// Set once the player has confirmed the LAN-only HTTP warning for the URL currently in the
    /// field (SH-01). Cleared whenever the URL text changes, so editing it re-prompts.
    @State private var httpAcknowledgedForURL: String?
    @State private var showInsecureHTTPWarning = false
    /// The certificate review fetched after a login hit an untrusted-certificate failure (SH-06):
    /// the presented chain plus the server's own offer for the leaf (ACC-131), offered to the
    /// player to review and optionally pin.
    @State private var presentation: CertificateReviewPresentation?
    /// The certificate the player explicitly chose to trust, carried into the retried
    /// `addServer` call. Cleared whenever the URL changes.
    @State private var trustedPin: PinnedCertificate?

    var body: some View {
        NavigationStack {
            Form {
                if isOnboarding {
                    Section {
                        VStack(alignment: .leading, spacing: QuasarSpacing.s2) {
                            Text("Quasar").quasarWordmark(size: QuasarTypeScale.h1)
                                .foregroundStyle(QuasarTheme.textPrimary)
                            Text("Add your first control-plane server to get started.")
                                .font(.quasarUI(size: QuasarTypeScale.base, relativeTo: .body))
                                .foregroundStyle(QuasarTheme.textSecondary)
                        }
                        .padding(.vertical, QuasarSpacing.s2)
                    }
                }

                Section("Server") {
                    TextField("Name (e.g. Home rig)", text: $name)
                        .textContentType(.organizationName)
                    TextField("URL (http://host or https://host)", text: $url)
                        .textInputAutocapitalization(.never)
                        .autocorrectionDisabled()
                        .keyboardType(.URL)
                        .onChange(of: url) {
                            httpAcknowledgedForURL = nil
                            trustedPin = nil
                        }
                        .accessibilityHint("The address of your Quasar server, including http or https.")
                }

                Section("Account on this server") {
                    TextField("Email", text: $email)
                        .textContentType(.username)
                        .textInputAutocapitalization(.never)
                        .autocorrectionDisabled()
                        .keyboardType(.emailAddress)
                    SecureField("Password", text: $password)
                        .textContentType(.password)
                        .onSubmit(submit)
                    Toggle("Remember password in Keychain", isOn: $rememberPassword)
                        .accessibilityHint("Stores the password securely in the Keychain so you are not asked again on this device.")
                }

                if let failure {
                    Section {
                        Text(failure)
                            .font(.quasarUI(size: QuasarTypeScale.sm, relativeTo: .callout))
                            .foregroundStyle(QuasarTheme.danger)
                    }
                }
            }
            .scrollContentBackground(.hidden)
            .background(QuasarTheme.background)
            .navigationTitle(isOnboarding ? "Welcome" : "Add server")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                if !isOnboarding {
                    ToolbarItem(placement: .cancellationAction) {
                        Button("Cancel") { dismiss() }
                    }
                }
                ToolbarItem(placement: .confirmationAction) {
                    // NCR-16 iOS parity: this used to swap the whole toolbar item between a bare
                    // `ProgressView` and a `Button` while connecting -- VoiceOver lost the
                    // "Connect" association during the busy state, and the toolbar item's
                    // identity change could drop VoiceOver focus entirely. One `Button` whose
                    // content swaps, matching the macOS shell's `AddServerView` fix for the same
                    // finding: the label stays "Connect" throughout, and the value announces the
                    // busy state on top of it ("Connect, Connecting").
                    Button(action: submit) {
                        if isConnecting {
                            ProgressView().controlSize(.small)
                        } else {
                            Text("Connect")
                        }
                    }
                    .disabled(!canSubmit)
                    .accessibilityLabel("Connect")
                    .accessibilityValue(isConnecting ? "Connecting" : "")
                }
            }
        }
        .alert("Connect without encryption?", isPresented: $showInsecureHTTPWarning) {
            Button("Connect Anyway", role: .destructive) {
                httpAcknowledgedForURL = url
                submit()
            }
            Button("Cancel", role: .cancel) {}
        } message: {
            // Shared with macOS so the two cannot drift (ADR 0003, ACC-131).
            Text(TransportSecurity.lanAcknowledgementMessage)
        }
        .sheet(item: $presentation) { shown in
            CertificateTrustSheet(
                serverName: name.isEmpty ? url : name,
                review: shown.review,
                context: shown.context,
                onTrust: { certificate, kind in
                    guard shown.review.allowsPin(kind, in: shown.context),
                          shown.isCurrent(serverID: nil, address: url)
                    else {
                        presentation = nil
                        return
                    }
                    trustedPin = certificate.asPin(kind: kind)
                    presentation = nil
                    submit()
                },
                onCancel: { presentation = nil }
            )
        }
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
            // Unlike the Mac's `runModal`, this returns immediately; the alert's button re-enters
            // `submit()` once the acknowledgement is recorded.
            showInsecureHTTPWarning = true
            return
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
                if !isOnboarding { dismiss() }
            } catch ControlTransport.Failure.certificate {
                await offerCertificateTrust()
            } catch let error as ControlTransport.Failure {
                failure = error.errorDescription
            } catch {
                failure = error.localizedDescription
            }
        }
    }

    /// After a login failure classified as an untrusted certificate, fetch the chain the server
    /// actually presented and its certificate offer, and let the player review them before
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
