import QuasarCore
import QuasarPlayerKit
import SwiftUI

/// Sign in to the active server. Reached only when a server exists but has no usable stored
/// sign-in — a restored token or saved credential signs in silently and never shows this screen.
///
/// A failed attempt does not become a red sentence. It becomes a `SignInOutcome`, mapped from
/// typed state, and each outcome gets the treatment it actually needs: an untrusted certificate
/// opens the same review-and-pin sheet the add-server flow uses, a plain-HTTP URL is pointed at
/// the server's HTTPS address and its certificate pin (ACC-131: no password goes over plain HTTP,
/// so acknowledging the LAN warning would not help), and a version floor gets a blocking card that
/// says which version, because none of those are things the player can fix by reading an error
/// and trying again.
struct LoginView: View {
    @EnvironmentObject private var app: AppState
    @EnvironmentObject private var servers: ServerStore

    @State private var email = ""
    @State private var password = ""
    /// Mirrors the macOS login card's show/hide reveal (PR follow-up from #158/#164: iOS had no
    /// way to check the password before submitting). Styled with the shared kit's tokens
    /// (QuasarTheme/QuasarSpacing/QuasarTypeScale) so it matches the macOS control's look and
    /// accessibility wording -- the view itself stays per-shell, per this package's own
    /// "adapter and tokens, not a view library" boundary (shells/apple-shared/README.md).
    @State private var showPassword = false
    @State private var rememberPassword = true
    @State private var showServerList = false
    /// The review on screen and what trusting from it does, as one value (PR #305 review): an
    /// HTTPS-switch target can only ever belong to the review whose fingerprint is showing.
    @State private var presentation: CertificateReviewPresentation?
    @State private var certificateFetchFailed = false
    /// Bumped by every certificate fetch; a fetch whose number is no longer current is dropped.
    @State private var reviewGeneration = 0
    /// ACC-131: the HTTPS address the player is about to switch a plain-HTTP server to.
    @State private var httpsAddress = ""
    @State private var httpsSwitchFailure: String?
    @State private var isFetchingHTTPSReview = false

    /// Whether the active server's stored address is plain HTTP, where no sign-in can succeed.
    private var activeIsPlainHTTP: Bool {
        guard let url = servers.active?.url else { return false }
        return (try? TransportSecurity.serverURL(url))?.scheme == "http"
    }

    var body: some View {
        NavigationStack {
            ZStack {
                QuasarTheme.background.ignoresSafeArea()
                ScrollView {
                    VStack(spacing: QuasarSpacing.s5) {
                        header
                        if activeIsPlainHTTP {
                            httpsSwitchCard
                        }
                        credentials
                        outcomeTreatment
                        if app.isBusy {
                            ProgressView().tint(QuasarTheme.Accent.base)
                        }
                    }
                    .padding(QuasarSpacing.s4)
                    .frame(maxWidth: 520)
                    .frame(maxWidth: .infinity)
                }
            }
            .navigationTitle("Sign in")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .topBarTrailing) {
                    Button("Servers") { showServerList = true }
                        .accessibilityHint("Shows the list of saved servers.")
                }
            }
            .sheet(isPresented: $showServerList) {
                ServerListView()
            }
            .sheet(item: $presentation) { shown in
                CertificateTrustSheet(
                    serverName: servers.active?.name ?? "this server",
                    review: shown.review,
                    context: shown.context,
                    onTrust: { certificate, kind in
                        guard shown.review.allowsPin(kind, in: shown.context),
                              shown.isCurrent(serverID: servers.activeServerId, address: servers.active?.url)
                        else {
                            // The server changed under the open sheet: this review is not about it.
                            presentation = nil
                            return
                        }
                        presentation = nil
                        let pin = certificate.asPin(kind: kind)
                        if let httpsURL = shown.httpsSwitchTarget {
                            Task { await switchToHTTPS(httpsURL, pin: pin) }
                            return
                        }
                        app.trustCertificateAndRetry(
                            pin,
                            email: email,
                            password: password,
                            rememberPassword: rememberPassword
                        )
                    },
                    onCancel: { presentation = nil }
                )
            }
        }
    }

    private var header: some View {
        VStack(spacing: QuasarSpacing.s2) {
            Text("Quasar").quasarWordmark(size: QuasarTypeScale.h1)
                .foregroundStyle(QuasarTheme.textPrimary)
            if let server = servers.active {
                Text(server.name)
                    .font(.quasarUI(size: QuasarTypeScale.sm, relativeTo: .callout))
                    .foregroundStyle(QuasarTheme.textSecondary)
                Text(server.url)
                    .font(.quasarMono(size: QuasarTypeScale.xs))
                    .foregroundStyle(QuasarTheme.textTertiary)
            }
        }
        .padding(.top, QuasarSpacing.s9)
    }

    private var credentials: some View {
        VStack(spacing: QuasarSpacing.s3) {
            TextField("Email", text: $email)
                .textContentType(.username)
                .textInputAutocapitalization(.never)
                .autocorrectionDisabled()
                .keyboardType(.emailAddress)
                .accessibilityLabel("Email")
            Group {
                if showPassword {
                    TextField("Password", text: $password)
                } else {
                    SecureField("Password", text: $password)
                }
            }
            .textContentType(.password)
            // NCR follow-up (#167 review): SecureField already suppresses autocorrection/
            // autocapitalization/predictive text on its own, but the revealed TextField branch
            // above does not -- without these, iOS would autocapitalize the first character and
            // offer autocorrect suggestions while the password is shown in plain text, silently
            // rewriting what the player typed. macOS's equivalent control needs no such fix: a
            // plain NSTextField has no iOS-style autocapitalization/autocorrection to suppress.
            .textInputAutocapitalization(.never)
            .autocorrectionDisabled()
            .keyboardType(.asciiCapable)
            .onSubmit(submit)
            .accessibilityLabel("Password")
            .overlay(alignment: .trailing) {
                Button(showPassword ? "Hide" : "Show") { showPassword.toggle() }
                    .buttonStyle(.plain)
                    .font(.quasarUI(size: QuasarTypeScale.xs, relativeTo: .caption2))
                    .foregroundStyle(QuasarTheme.textSecondary)
                    .padding(.trailing, QuasarSpacing.s3)
                    .accessibilityLabel(showPassword ? "Hide password" : "Show password")
                    .accessibilityValue(showPassword ? "Password is visible" : "Password is hidden")
            }
            Toggle("Remember password in Keychain", isOn: $rememberPassword)
                .font(.quasarUI(size: QuasarTypeScale.sm, relativeTo: .callout))
                .accessibilityHint(
                    "Stores the password in the Keychain to sign in again after this server's " +
                    "access token expires."
                )
            Button(action: submit) {
                Text("Sign in").frame(maxWidth: .infinity)
            }
            .buttonStyle(.borderedProminent)
            .tint(QuasarTheme.Accent.action)
            .disabled(!canSubmit)
            .accessibilityLabel("Sign in")
            .accessibilityHint(email.isEmpty || password.isEmpty ? "Email and password are required." : "")
        }
        .textFieldStyle(.roundedBorder)
        .padding(QuasarSpacing.s5)
        .quasarGlass(.strong, cornerRadius: QuasarRadius.feature)
    }

    /// One treatment per outcome. Deliberately a `switch` over the typed value rather than a
    /// message with conditional buttons: the compiler then tells us when a new outcome is added
    /// and nothing here handles it.
    @ViewBuilder
    private var outcomeTreatment: some View {
        switch app.signInOutcome {
        case nil:
            EmptyView()
        case .certificateUntrusted:
            OutcomeCard(
                systemImage: "lock.trianglebadge.exclamationmark",
                tone: .warning,
                title: "Untrusted certificate",
                detail: certificateFetchFailed
                    ? "This server's certificate could not be fetched for review. Check that the "
                        + "server is reachable and try again."
                    : "This server presented a certificate iOS does not trust. Review it before "
                        + "deciding — only trust a certificate for a server you control.",
                actionTitle: certificateFetchFailed ? nil : "Review certificate",
                action: { Task { await reviewCertificate() } }
            )
        case .insecureHTTPNotAcknowledged, .httpsRequired:
            // ACC-131: acknowledging the LAN warning cannot make a sign-in work (no password goes
            // over plain HTTP). On a plain-HTTP address `httpsSwitchCard` above is the way on;
            // anywhere else this is the core's refusal and says so.
            if !activeIsPlainHTTP {
                OutcomeCard(
                    systemImage: "lock.open",
                    tone: .warning,
                    title: "Sign-in needs HTTPS",
                    detail: TransportSecurity.httpsRequiredForSignInMessage,
                    actionTitle: nil,
                    action: nil
                )
            }
        case let .incompatibleVersion(minVersion, latestVersion, message):
            OutcomeCard(
                systemImage: "arrow.up.circle",
                tone: .danger,
                title: "Update required",
                detail: versionDetail(min: minVersion, latest: latestVersion, message: message),
                actionTitle: nil,
                action: nil
            )
        case let .authenticationFailed(message):
            OutcomeCard(
                systemImage: "person.badge.key",
                tone: .danger,
                title: "Sign-in rejected",
                detail: message,
                actionTitle: nil,
                action: nil
            )
        case let .unreachable(message), let .invalidURL(message):
            OutcomeCard(
                systemImage: "wifi.exclamationmark",
                tone: .danger,
                title: "Could not reach the server",
                detail: message,
                actionTitle: "Try again",
                action: submit
            )
        case let .other(message, retryable):
            OutcomeCard(
                systemImage: "exclamationmark.triangle",
                tone: .danger,
                title: "Sign-in failed",
                detail: message,
                actionTitle: retryable ? "Try again" : nil,
                action: retryable ? submit : nil
            )
        }
    }

    private func versionDetail(min: String?, latest: String?, message: String) -> String {
        var parts: [String] = [message]
        if let min {
            parts.append("This server requires client \(min) or later.")
        }
        if let latest {
            parts.append("The newest build it knows about is \(latest).")
        }
        return parts.joined(separator: " ")
    }

    private var canSubmit: Bool {
        !app.isBusy && !email.isEmpty && !password.isEmpty
    }

    private func submit() {
        guard canSubmit else { return }
        certificateFetchFailed = false
        app.login(email: email, password: password, rememberPassword: rememberPassword)
    }

    /// Fetch the chain the server actually presents and its certificate offer (ACC-131), so the
    /// player reviews the real certificate rather than being asked to trust something described
    /// only in prose. Never trusts anything on its own.
    private func reviewCertificate() async {
        guard let url = servers.active?.url, presentation == nil else { return }
        let serverID = servers.activeServerId
        reviewGeneration += 1
        // Any HTTPS fetch still running is now stale; its result is dropped, so its button must
        // not stay disabled waiting for it.
        isFetchingHTTPSReview = false
        let generation = reviewGeneration
        do {
            let review = try await ServerCertificateFetcher.review(serverURL: url)
            guard generation == reviewGeneration else { return }
            certificateFetchFailed = review.chain.isEmpty
            if !review.chain.isEmpty {
                presentation = CertificateReviewPresentation(
                    review: review, serverID: serverID, reviewedAddress: url
                )
            }
        } catch {
            guard generation == reviewGeneration else { return }
            certificateFetchFailed = true
        }
    }

    /// ACC-131: shown instead of a sign-in that cannot work. Explains why, takes the server's
    /// HTTPS address (pre-filled with a suggestion), and opens the certificate review for it.
    private var httpsSwitchCard: some View {
        VStack(alignment: .leading, spacing: QuasarSpacing.s2) {
            Label("Sign-in needs HTTPS", systemImage: "lock.open")
                .font(.quasarUI(size: QuasarTypeScale.base, weight: .semibold, relativeTo: .headline))
                .foregroundStyle(AdvisoryBanner.Tone.warning.colors.text)
                .accessibilityAddTraits(.isHeader)
            Text(TransportSecurity.httpsRequiredForSignInMessage)
                .font(.quasarUI(size: QuasarTypeScale.sm, relativeTo: .callout))
                .foregroundStyle(QuasarTheme.textSecondary)
                .fixedSize(horizontal: false, vertical: true)
            TextField("https://your-server:8443", text: $httpsAddress)
                .textFieldStyle(.roundedBorder)
                .textContentType(.URL)
                .keyboardType(.URL)
                .textInputAutocapitalization(.never)
                .autocorrectionDisabled()
                .onSubmit { reviewHTTPSCertificate() }
                .accessibilityLabel("HTTPS address")
                .accessibilityHint("The server's HTTPS address. Its HTTPS port is usually different from the HTTP one.")
            if let httpsSwitchFailure {
                Text(httpsSwitchFailure)
                    .font(.quasarUI(size: QuasarTypeScale.xs, relativeTo: .caption))
                    .foregroundStyle(QuasarTheme.danger)
                    .fixedSize(horizontal: false, vertical: true)
            }
            Button {
                reviewHTTPSCertificate()
            } label: {
                if isFetchingHTTPSReview {
                    ProgressView()
                } else {
                    Text("Review HTTPS certificate")
                }
            }
            .buttonStyle(.bordered)
            .disabled(isFetchingHTTPSReview || httpsAddress.isEmpty)
            .accessibilityLabel("Review HTTPS certificate")
            .accessibilityValue(isFetchingHTTPSReview ? "Fetching" : "")
            .accessibilityHint("Fetches the certificate at the HTTPS address so you can compare its fingerprint before trusting it.")
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding(QuasarSpacing.s4)
        .background(
            AdvisoryBanner.Tone.warning.colors.background,
            in: RoundedRectangle(cornerRadius: QuasarRadius.panel)
        )
        .overlay(
            RoundedRectangle(cornerRadius: QuasarRadius.panel)
                .stroke(AdvisoryBanner.Tone.warning.colors.line, lineWidth: 1)
        )
        .accessibilityElement(children: .contain)
        .onAppear {
            if httpsAddress.isEmpty, let url = servers.active?.url {
                httpsAddress = TransportSecurity.suggestedHTTPSAddress(for: url) ?? ""
            }
        }
    }

    /// Fetch the review for the HTTPS address the player entered. Nothing changes until they
    /// trust the certificate in the sheet; cancelling leaves the server exactly as it was.
    private func reviewHTTPSCertificate() {
        // `.onSubmit` does not honour the button's `.disabled`, so guard here too (PR #305
        // review): one fetch at a time, and none while a review is already on screen.
        guard !isFetchingHTTPSReview, presentation == nil else { return }
        httpsSwitchFailure = nil
        guard let validated = try? TransportSecurity.serverURL(httpsAddress),
              validated.scheme == "https"
        else {
            httpsSwitchFailure = "Enter an https:// address, for example https://your-server:8443."
            return
        }
        let httpsURL = ServerEntry.normalize(validated.absoluteString)
        let serverID = servers.activeServerId
        let currentAddress = servers.active?.url ?? ""
        isFetchingHTTPSReview = true
        reviewGeneration += 1
        let generation = reviewGeneration
        Task {
            defer { if generation == reviewGeneration { isFetchingHTTPSReview = false } }
            do {
                let review = try await ServerCertificateFetcher.review(serverURL: httpsURL)
                guard generation == reviewGeneration else { return }
                presentation = CertificateReviewPresentation(
                    review: review,
                    httpsSwitchTarget: httpsURL,
                    serverID: serverID,
                    reviewedAddress: currentAddress
                )
            } catch {
                guard generation == reviewGeneration else { return }
                httpsSwitchFailure = "Could not reach \(httpsURL) over HTTPS. Check the address and its port."
            }
        }
    }

    /// The player trusted the leaf at `httpsURL`. The move goes through `AppState.changeServer`
    /// (`ServerAddressChange`): this server's stored token and saved password are deleted first
    /// (they belong to the old address, which may be another host), the policy becomes just the
    /// compared leaf with no LAN acknowledgement, and only then does the address move (PR #305
    /// review). Nothing is restored on the new address; the player signs in explicitly.
    private func switchToHTTPS(_ httpsURL: String, pin: PinnedCertificate) async {
        guard let id = servers.activeServerId,
              var moved = servers.servers.first(where: { $0.id == id })
        else { return }
        guard let policy = HTTPSSwitch.policy(pinning: pin) else {
            httpsSwitchFailure = HTTPSSwitch.notALeafPinMessage
            return
        }
        moved.url = httpsURL
        httpsSwitchFailure = await app.changeServer(moved, policyForNewOrigin: policy)?.message
    }
}

/// A sign-in outcome, as a card with at most one action. Distinct from `AdvisoryBanner` because
/// these are blocking answers to "why did that not work", not passing notes.
private struct OutcomeCard: View {
    let systemImage: String
    let tone: AdvisoryBanner.Tone
    let title: String
    let detail: String
    var actionTitle: String?
    var action: (() -> Void)?

    var body: some View {
        VStack(alignment: .leading, spacing: QuasarSpacing.s2) {
            Label(title, systemImage: systemImage)
                .font(.quasarUI(
                    size: QuasarTypeScale.base,
                    weight: .semibold,
                    relativeTo: .headline
                ))
                .foregroundStyle(tone.colors.text)
            Text(detail)
                .font(.quasarUI(size: QuasarTypeScale.sm, relativeTo: .callout))
                .foregroundStyle(QuasarTheme.textSecondary)
                .fixedSize(horizontal: false, vertical: true)
            if let actionTitle, let action {
                Button(actionTitle, action: action)
                    .buttonStyle(.bordered)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding(QuasarSpacing.s4)
        .background(tone.colors.background, in: RoundedRectangle(cornerRadius: QuasarRadius.panel))
        .overlay(
            RoundedRectangle(cornerRadius: QuasarRadius.panel)
                .stroke(tone.colors.line, lineWidth: 1)
        )
        .accessibilityElement(children: .contain)
        .accessibilityLabel(title)
        .accessibilityValue(detail)
    }
}
