import SwiftUI
import QuasarCore
import QuasarPlayerKit

/// Email/password login, restyled to the v3 handoff (`login-v3.html`): a centered glass card on
/// the dark field, the accretion mark + Michroma-style wordmark as the heading (no separate
/// greeting — v3 explicitly drops it, see the card's own comment in login-v3.html), floating
/// labels above native fields, an in-field password reveal, and submit-only validation. On
/// success the token goes to the Keychain (handled by `AppState.login`) and the app moves to the
/// library. The form is intentionally minimal — no third-party SSO this phase (per the spec).
struct LoginView: View {
    @EnvironmentObject var app: AppState
    @EnvironmentObject var settings: Settings
    @EnvironmentObject var servers: ServerStore

    /// Handed down by `HomeView` (review #117, item 8) so this screen's Settings sheet gets
    /// gamepad roving focus the same as `LibraryView`'s -- `HomeView`'s `NavigationSplitView`
    /// shows `LoginView` as the detail pane exactly like `LibraryView`, so the sidebar is visible
    /// and the shared navigator exists here too, pre-session.
    let gamepadNav: GamepadUINavigator
    let onSettingsGamepadRelinquish: () -> Void

    @State private var email = ""
    @State private var password = ""
    @State private var rememberPassword = false
    @State private var showPassword = false
    @State private var didAttemptSubmit = false
    @FocusState private var focusedField: Field?
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    // NCR-16 finding: these three rows were `.frame(height:)` (a hard cap), which clips input/
    // button text at the largest accessibility text sizes. `@ScaledMetric` grows the *minimum*
    // itself with Dynamic Type instead of leaving a stale fixed number the row can only be taller
    // than by accident; paired with `.frame(minHeight:)` below (not `height:`) so a row can still
    // grow past this floor when its content needs more.
    @ScaledMetric(relativeTo: .body) private var fieldMinHeight: CGFloat = 34
    @ScaledMetric(relativeTo: .body) private var submitMinHeight: CGFloat = 36

    // NCR-09 item 1: distinct native outcomes instead of one generic error string. `outcome` is
    // recomputed from typed state (`ControlTransport.Failure?` + `FfiPlayerProblem?`) each time a
    // sign-in attempt finishes — never from matching text in a message.
    /// The review on screen and what trusting from it does, as one value (PR #305 review): an
    /// HTTPS-switch target can only ever belong to the review whose fingerprint is showing.
    @State private var presentation: CertificateReviewPresentation?
    @State private var certificateSheetFailure: String?
    /// Bumped by every certificate fetch; a fetch whose number is no longer current is dropped, so
    /// two interleaved fetches can never show review A and act on review B.
    @State private var reviewGeneration = 0

    // ACC-131: a plain-HTTP server cannot take a password (ACC-128), so the login card offers to
    // move the server to its HTTPS address and review that address's certificate instead.
    /// The HTTPS address the player is about to switch to, pre-filled with a suggestion.
    @State private var httpsAddress = ""
    @State private var httpsSwitchFailure: String?
    @State private var isFetchingHTTPSReview = false

    private enum Field { case email, password }

    /// The most recent sign-in attempt's outcome, or `nil` when there is nothing to report (never
    /// attempted, or the last attempt succeeded and the route has already moved on). Recomputed
    /// from the runtime's last transport failure and the policy's own problem — see
    /// `SignInOutcome.from`.
    private var outcome: SignInOutcome? {
        guard didAttemptSubmit else { return nil }
        return SignInOutcome.from(transportFailure: app.lastTransportFailure, problem: app.problem)
    }

    private var emailError: String? {
        guard didAttemptSubmit, email.isEmpty else { return nil }
        return "Email is required."
    }

    private var passwordError: String? {
        guard didAttemptSubmit, password.isEmpty else { return nil }
        return "Password is required."
    }

    /// Whether the active server's stored address is plain HTTP, where no sign-in can succeed.
    private var activeIsPlainHTTP: Bool {
        guard let url = servers.active?.url else { return false }
        return (try? TransportSecurity.serverURL(url))?.scheme == "http"
    }

    var body: some View {
        ZStack {
            // v3 dark field: base bg + a soft accent bloom behind the card (web's `login.css`
            // `.auth-scene`: `linear-gradient(150deg, var(--bg), oklch(0.13 0.012 267) 58%,
            // var(--core))`).
            LinearGradient(
                colors: [QuasarTheme.Ink.bg, QuasarTheme.loginFieldMidpoint, QuasarTheme.Ink.core],
                startPoint: .topLeading, endPoint: .bottomTrailing
            )
            .ignoresSafeArea()

            RadialGradient(
                colors: [QuasarTheme.Accent.base.opacity(0.16), .clear],
                center: .center, startRadius: 0, endRadius: 260
            )
            .frame(width: 520, height: 520)
            .ignoresSafeArea()

            // The HTTPS panel (and any outcome message) makes the card taller than a minimum-size
            // window, which would clip the top and bottom with no way to reach them: scroll then.
            GeometryReader { geo in
                ScrollView {
                    card
                        .padding(.vertical, 16)
                        .frame(maxWidth: .infinity, minHeight: geo.size.height)
                }
            }
        }
        .frame(minWidth: 420, minHeight: 360)
        .overlay {
            if case let .incompatibleVersion(minVersion, latestVersion, message) = outcome {
                ZStack {
                    Color.black.opacity(0.55).ignoresSafeArea()
                    StatusOverlay(
                        systemImage: "arrow.triangle.2.circlepath.circle",
                        title: "This client can\u{2019}t sign in to this server",
                        detail: incompatibleVersionDetail(minVersion: minVersion, latestVersion: latestVersion, message: message)
                    )
                }
            }
        }

        .sheet(item: $presentation) { shown in
            CertificateTrustSheet(
                serverName: servers.active?.name ?? "this server",
                review: shown.review,
                context: shown.context,
                onTrust: { cert, kind in
                    guard let id = servers.activeServerId,
                          shown.review.allowsPin(kind, in: shown.context),
                          shown.isCurrent(serverID: id, address: servers.active?.url)
                    else {
                        // The server changed under the open sheet: this review is not about it.
                        presentation = nil
                        return
                    }
                    presentation = nil
                    let pin = cert.asPin(kind: kind)
                    if let httpsURL = shown.httpsSwitchTarget {
                        Task { await switchToHTTPS(httpsURL, pin: pin, server: id) }
                        return
                    }
                    Task {
                        await app.setPinnedCertificate(pin, server: id)
                        performLogin()
                    }
                },
                onCancel: { presentation = nil }
            )
        }
    }

    /// Both versions, structurally sourced from `FfiPlayerProblem` (story 8) — this reads "you
    /// need at least X; the server also offers Y" rather than dumping the server's raw message,
    /// but falls back to that message when either version is missing.
    private func incompatibleVersionDetail(minVersion: String?, latestVersion: String?, message: String) -> String {
        guard let minVersion else { return message }
        var detail = "This server requires at least client version \(minVersion)."
        if let latestVersion, latestVersion != minVersion {
            detail += " The latest available client is \(latestVersion)."
        }
        detail += " Update Photon to sign in."
        return detail
    }

    private var card: some View {
        VStack(spacing: QuasarSpacing.s6) {
            lockup

            if activeIsPlainHTTP {
                httpsSwitchPanel
            }

            VStack(spacing: QuasarSpacing.s4) {
                field(
                    label: "Email", error: emailError, isSecure: false,
                    text: $email, field: .email, placeholder: "you@example.com",
                    contentType: .username
                )

                VStack(alignment: .leading, spacing: QuasarSpacing.s2) {
                    // Web-parity gap #9: web deliberately ships no "Forgot password?" link — no
                    // reset flow exists server-side, and the web team's own reasoning (login.css
                    // header comment) is that a dead link is worse than none. Native used to show
                    // an inert no-op stub here; removed to match that intent rather than wire a
                    // flow that doesn't exist.
                    Text("Password")
                        .font(.quasarUI(size: 12, weight: .medium, relativeTo: .caption))
                        .foregroundStyle(QuasarTheme.textSecondary)
                    ZStack(alignment: .trailing) {
                        Group {
                            if showPassword {
                                TextField("Your password", text: $password)
                                    .textContentType(.password)
                            } else {
                                SecureField("Your password", text: $password)
                                    .textContentType(.password)
                            }
                        }
                        .focused($focusedField, equals: .password)
                        .onSubmit(submit)
                        .textFieldStyle(.plain)
                        .padding(.horizontal, QuasarSpacing.s3)
                        .padding(.trailing, 52)
                        .frame(minHeight: fieldMinHeight)
                        .background(fieldBackground(isFocused: focusedField == .password, isInvalid: passwordError != nil))

                        Button(showPassword ? "Hide" : "Show") { showPassword.toggle() }
                            .buttonStyle(.plain)
                            .font(.quasarUI(size: 11, weight: .medium, relativeTo: .caption2))
                            .foregroundStyle(QuasarTheme.textSecondary)
                            .padding(.trailing, QuasarSpacing.s3)
                            .accessibilityLabel(showPassword ? "Hide password" : "Show password")
                    }
                    if let passwordError {
                        Text(passwordError)
                            .font(.quasarUI(size: 11, relativeTo: .caption2))
                            .foregroundStyle(QuasarTheme.danger)
                            .accessibilityHidden(false)
                    }
                }

                Toggle("Keep me signed in on this device", isOn: $rememberPassword)
                    .toggleStyle(.checkbox)
                    .font(.quasarUI(size: 12, relativeTo: .caption))
                    .foregroundStyle(QuasarTheme.textSecondary)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .accessibilityHint("Stores the password in the Keychain to sign in again after this server's access token expires.")
            }

            outcomeMessage

            Button(action: submit) {
                Group {
                    if app.isBusy {
                        ProgressView().controlSize(.small).tint(.white)
                    } else {
                        Text("Sign in")
                            .font(.quasarUI(size: QuasarTypeScale.base, weight: .semibold, relativeTo: .body))
                    }
                }
                .frame(maxWidth: .infinity)
                .frame(minHeight: submitMinHeight)
            }
            .buttonStyle(.plain)
            .foregroundStyle(.white)
            .background(RoundedRectangle(cornerRadius: QuasarRadius.control).fill(QuasarTheme.Accent.action))
            .disabled(app.isBusy)
            .accessibilityLabel("Sign in")
            .accessibilityHint(email.isEmpty || password.isEmpty ? "Email and password are required." : "")

            // Web-parity gap #10 (`LoginPage.tsx`'s `.link-line`, "Have an invite? Create an
            // account" → `/register`): opens the active server's own web register page in the
            // system browser -- there is no native registration flow, and the server's web
            // client already owns that form.
            registerLinkLine

            Button("Settings…") { app.showSettings = true }
                .foregroundStyle(.primary)
                .buttonStyle(.link)
                .tint(.primary)
                .font(.quasarUI(size: 12, relativeTo: .caption))
                .foregroundStyle(.primary)

            if let active = servers.active {
                Text("Server: \(active.name) — \(active.url)")
                    .font(.quasarMono(size: 11, relativeTo: .caption2))
                    .foregroundStyle(QuasarTheme.textTertiary)
            }
        }
        .padding(.horizontal, 24)
        .padding(.vertical, 26)
        .frame(width: min(392, 480))
        .quasarGlass(.strong, cornerRadius: QuasarRadius.feature, elevation: QuasarElevation.lg)
    }

    /// Web-parity gap #10: web's `link-line` ("Have an invite? Create an account") under the
    /// submit button. Native has no in-app registration flow, so this opens the active server's
    /// own `/register` page (the same web client the control plane already serves) in the
    /// system browser rather than reimplementing that form natively.
    @Environment(\.openURL) private var openURL

    @ViewBuilder
    private var registerLinkLine: some View {
        if let active = servers.active, let registerURL = URL(string: active.url)?.appendingPathComponent("register") {
            HStack(spacing: 4) {
                Text("Have an invite?")
                    .font(.quasarUI(size: 12, relativeTo: .caption))
                    .foregroundStyle(QuasarTheme.textSecondary)
                Button("Create an account") { openURL(registerURL) }
                    .buttonStyle(.link)
                .tint(.primary)
                    .font(.quasarUI(size: 12, relativeTo: .caption))
                    .foregroundStyle(.primary)
                    .accessibilityHint("Opens this server's account registration page in your browser.")
            }
            .frame(maxWidth: .infinity, alignment: .center)
        }
    }

    private var lockup: some View {
        VStack(spacing: 12) {
            AccretionMark(size: 44)
                .accessibilityHidden(true)
            Text("Quasar")
                .quasarWordmark(size: 14)
                .foregroundStyle(QuasarTheme.textPrimary)
        }
        .accessibilityElement(children: .combine)
        .accessibilityLabel("Quasar")
        .accessibilityAddTraits(.isHeader)
    }

    @ViewBuilder
    private func field(
        label: String, error: String?, isSecure: Bool,
        text: Binding<String>, field: Field, placeholder: String,
        contentType: NSTextContentType?
    ) -> some View {
        VStack(alignment: .leading, spacing: QuasarSpacing.s2) {
            Text(label)
                .font(.quasarUI(size: 12, weight: .medium, relativeTo: .caption))
                .foregroundStyle(QuasarTheme.textSecondary)
            TextField(placeholder, text: text)
                .focused($focusedField, equals: field)
                .textContentType(contentType)
                .disableAutocorrection(true)
                .onSubmit { focusedField = .password }
                .textFieldStyle(.plain)
                .padding(.horizontal, QuasarSpacing.s3)
                .frame(minHeight: fieldMinHeight)
                .background(fieldBackground(isFocused: focusedField == field, isInvalid: error != nil))
                .accessibilityLabel(label)
            if let error {
                Text(error)
                    .font(.quasarUI(size: 11, relativeTo: .caption2))
                    .foregroundStyle(QuasarTheme.danger)
            }
        }
    }

    private func fieldBackground(isFocused: Bool, isInvalid: Bool) -> some View {
        RoundedRectangle(cornerRadius: QuasarRadius.control)
            .fill(Color(hex: "#030406", opacity: 0x8F / 255.0))
            .overlay(
                RoundedRectangle(cornerRadius: QuasarRadius.control)
                    .stroke(
                        isInvalid ? QuasarTheme.danger
                            : (isFocused ? QuasarTheme.Accent.base : QuasarTheme.Line.strong),
                        lineWidth: isFocused || isInvalid ? 1.5 : 1
                    )
            )
            .overlay(
                RoundedRectangle(cornerRadius: QuasarRadius.control)
                    .stroke(QuasarTheme.Accent.soft, lineWidth: isFocused ? 3 : 0)
                    .padding(-1.5)
            )
            .quasarAnimation(QuasarMotion.ease(QuasarMotion.fast), reduceMotion: reduceMotion, value: isFocused)
    }

    private func submit() {
        didAttemptSubmit = true
        guard !email.isEmpty, !password.isEmpty else { return }
        performLogin()
    }

    private func performLogin() {
        app.login(email: email, password: password, rememberPassword: rememberPassword)
    }

    /// The distinct treatment for the current `outcome` (NCR-09 item 1): certificate and
    /// LAN-HTTP failures offer the same native affordances `AddServerView` uses instead of a
    /// dead-end error string; an incompatible-version failure gets its own blocking card with
    /// both versions; everything else falls back to a plain inline message.
    @ViewBuilder
    private var outcomeMessage: some View {
        switch outcome {
        case .certificateUntrusted:
            Button("Review server certificate…") { offerCertificateTrust() }
                .buttonStyle(.link)
                .tint(.primary)
                .font(.quasarUI(size: 13, relativeTo: .callout))
                .foregroundStyle(QuasarTheme.danger)
            if let certificateSheetFailure {
                Text(certificateSheetFailure)
                    .foregroundStyle(QuasarTheme.danger)
                    .font(.quasarUI(size: 12, relativeTo: .caption))
            }
        case .insecureHTTPNotAcknowledged:
            // ACC-131: acknowledging the LAN warning cannot make a sign-in work (no password goes
            // over plain HTTP), so this no longer offers it. `httpsSwitchPanel` above is the way on.
            if !activeIsPlainHTTP {
                errorText(TransportSecurity.httpsRequiredForSignInMessage)
            }
        case let .httpsRequired(message):
            if !activeIsPlainHTTP {
                errorText(message)
            }
        case let .unreachable(message):
            errorText(message)
        case let .invalidURL(message):
            errorText(message)
        case let .authenticationFailed(message):
            errorText(message)
        case let .other(message, _):
            errorText(message)
        case .incompatibleVersion, .none:
            // Incompatible-version renders as a full blocking card (see `.overlay` below), not
            // inline text; `.none` means nothing to show.
            EmptyView()
        }
    }

    private func errorText(_ message: String) -> some View {
        Text(message)
            .foregroundStyle(QuasarTheme.danger)
            .font(.quasarUI(size: 13, relativeTo: .callout))
            .multilineTextAlignment(.center)
            .accessibilityLabel("Sign-in error: \(message)")
    }

    /// After a sign-in attempt hits an untrusted certificate (SH-06), fetch the chain the server
    /// actually presented and its certificate offer (ACC-131) — the same flow `AddServerView`
    /// uses — and let the player review them.
    private func offerCertificateTrust() {
        guard let url = servers.active?.url, presentation == nil else { return }
        let serverID = servers.activeServerId
        certificateSheetFailure = nil
        reviewGeneration += 1
        // Any HTTPS fetch still running is now stale; its result is dropped, so its button must
        // not stay disabled waiting for it.
        isFetchingHTTPSReview = false
        let generation = reviewGeneration
        Task {
            do {
                let review = try await ServerCertificateFetcher.review(serverURL: url)
                guard generation == reviewGeneration else { return }
                presentation = CertificateReviewPresentation(
                    review: review, serverID: serverID, reviewedAddress: url
                )
            } catch {
                guard generation == reviewGeneration else { return }
                certificateSheetFailure = ControlTransport.Failure.certificate.errorDescription
            }
        }
    }

    /// ACC-131: shown instead of a sign-in that cannot work. Explains why, takes the server's
    /// HTTPS address (pre-filled with a suggestion), and opens the certificate review for it.
    private var httpsSwitchPanel: some View {
        VStack(alignment: .leading, spacing: QuasarSpacing.s2) {
            Label("Sign-in needs HTTPS", systemImage: "lock.open")
                .font(.quasarUI(size: 13, weight: .semibold, relativeTo: .callout))
                .foregroundStyle(QuasarTheme.warning)
                .accessibilityAddTraits(.isHeader)
            Text(TransportSecurity.httpsRequiredForSignInMessage)
                .font(.quasarUI(size: 12, relativeTo: .caption))
                .foregroundStyle(QuasarTheme.textSecondary)
                .fixedSize(horizontal: false, vertical: true)
            Text("HTTPS address")
                .font(.quasarUI(size: 12, weight: .medium, relativeTo: .caption))
                .foregroundStyle(QuasarTheme.textSecondary)
            TextField("https://your-server:8443", text: $httpsAddress)
                .disableAutocorrection(true)
                .textFieldStyle(.plain)
                .padding(.horizontal, QuasarSpacing.s3)
                .frame(minHeight: fieldMinHeight)
                .background(fieldBackground(isFocused: false, isInvalid: httpsSwitchFailure != nil))
                .onSubmit(reviewHTTPSCertificate)
                .accessibilityLabel("HTTPS address")
                .accessibilityHint("The server's HTTPS address. Its HTTPS port is usually different from the HTTP one.")
            if let httpsSwitchFailure {
                Text(httpsSwitchFailure)
                    .font(.quasarUI(size: 11, relativeTo: .caption2))
                    .foregroundStyle(QuasarTheme.danger)
                    .fixedSize(horizontal: false, vertical: true)
            }
            Button(action: reviewHTTPSCertificate) {
                if isFetchingHTTPSReview {
                    ProgressView().controlSize(.small)
                } else {
                    Text("Review HTTPS certificate…")
                }
            }
            .buttonStyle(.bordered)
            .disabled(isFetchingHTTPSReview || httpsAddress.isEmpty)
            .accessibilityLabel("Review HTTPS certificate")
            .accessibilityValue(isFetchingHTTPSReview ? "Fetching" : "")
            .accessibilityHint("Fetches the certificate at the HTTPS address so you can compare its fingerprint before trusting it.")
        }
        .padding(QuasarSpacing.s3)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(
            RoundedRectangle(cornerRadius: QuasarRadius.control)
                .stroke(QuasarTheme.warning.opacity(0.6), lineWidth: 1)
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
    private func switchToHTTPS(_ httpsURL: String, pin: PinnedCertificate, server id: UUID) async {
        guard var moved = servers.servers.first(where: { $0.id == id }) else { return }
        guard let policy = HTTPSSwitch.policy(pinning: pin) else {
            httpsSwitchFailure = HTTPSSwitch.notALeafPinMessage
            return
        }
        moved.url = httpsURL
        if let failure = await app.changeServer(moved, policyForNewOrigin: policy) {
            httpsSwitchFailure = failure.message
        } else {
            httpsSwitchFailure = nil
            didAttemptSubmit = false
        }
    }
}

/// The v3 accretion mark (`login-v3.html`'s inline `<svg class="mark">`): a tilted elliptical
/// ring + filled core disc + bright center highlight, reproduced as native SwiftUI shapes rather
/// than importing the SVG (no asset-catalog pipeline exists yet in this target). This is the
/// static **brand mark** — distinct from `QuasarOrbLoader`'s animated FSM-driven loader — so it
/// keeps the logo's own violet→blue→cyan gradient identity — matches the shipped web mark,
/// `quasar/web/src/components/QuasarMark.tsx`'s inline `#6A45F5`/`#5B6BFF`/`#00C0FF` gradient
/// stops, verbatim — even though general UI chrome is single-hue per v3's `--brand-grad`.
struct AccretionMark: View {
    let size: CGFloat

    private var markGradient: LinearGradient {
        LinearGradient(
            colors: [Color(hex: "#6A45F5"), Color(hex: "#5B6BFF"), Color(hex: "#00C0FF")],
            startPoint: .topLeading, endPoint: .bottomTrailing
        )
    }

    var body: some View {
        ZStack {
            Ellipse()
                .stroke(markGradient, lineWidth: size * 0.05)
                .frame(width: size * 0.89, height: size * 0.34)
                .rotationEffect(.degrees(-30))
                .opacity(0.75)
            Circle()
                .fill(markGradient)
                .frame(width: size * 0.39, height: size * 0.39)
            Circle()
                .fill(.white)
                .frame(width: size * 0.13, height: size * 0.13)
        }
        .frame(width: size, height: size)
    }
}
