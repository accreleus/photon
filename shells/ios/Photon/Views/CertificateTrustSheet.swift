import QuasarPlayerKit
import SwiftUI

/// Certificate review + trust sheet (SH-06): shows the chain a server presented (subject, issuer,
/// SHA-256 fingerprint, expiry) so the player can make an informed decision before pinning one
/// certificate for this server's future connections.
///
/// Issue #154: the leaf (index 0, what the server actually terminates TLS with) can only be
/// pinned as a leaf — an exact, byte-identical match. Every other chain element (an issuer the
/// system does not already trust) can only be pinned as the certificate authority for this server
/// — a chain-building match that keeps working across a certificate rotation. Which button an
/// entry gets is decided purely by its position in the presented chain, not by inspecting
/// `basicConstraints`: pinning a non-leaf entry as a leaf could never match anything
/// `ServerTrustEvaluator.matchesPinnedLeaf` looks for (the server does not present it as its own
/// leaf), so offering that choice would just be a dead end.
///
/// ACC-131: the leaf's fingerprint is the control plane's own certificate offer
/// (`CertificateReview.leaf`, from the core's `fetchCertificateOffer` over a throwaway transport),
/// in the upper-case colon form the server logs, with the instruction to compare the two. When no
/// matching offer could be fetched, the leaf gets the reason and no trust button.
struct CertificateTrustSheet: View {
    let serverName: String
    let review: CertificateReview
    /// What trusting from this sheet does; decides which pins it offers (`allowsPin`).
    let context: CertificateReview.PinContext
    let onTrust: (PresentedCertificate, PinnedCertificate.Kind) -> Void
    let onCancel: () -> Void

    private var certificates: [PresentedCertificate] { review.chain }

    var body: some View {
        NavigationStack {
            List {
                Section {
                    Text(
                        "“\(serverName)” presented a certificate iOS does not already trust. " +
                        "Review it carefully before trusting it — only do this for a server you " +
                        "control."
                    )
                    .font(.quasarUI(size: QuasarTypeScale.sm, relativeTo: .callout))
                    .foregroundStyle(QuasarTheme.textSecondary)
                }
                ForEach(Array(certificates.enumerated()), id: \.element.id) { index, certificate in
                    Section {
                        VStack(alignment: .leading, spacing: QuasarSpacing.s1) {
                            Text(certificate.subject)
                                .font(.quasarMono(size: QuasarTypeScale.sm, weight: .semibold))
                            Text("Issuer: \(certificate.issuer)")
                                .font(.quasarUI(size: QuasarTypeScale.xs, relativeTo: .caption))
                                .foregroundStyle(QuasarTheme.textSecondary)
                            if index != 0 {
                                Text("SHA-256: \(certificate.sha256Display)")
                                    .font(.quasarMono(size: QuasarTypeScale.xs))
                                    .foregroundStyle(QuasarTheme.textSecondary)
                                    .textSelection(.enabled)
                            }
                            if let notAfter = certificate.notAfter {
                                Text(
                                    "Expires: " +
                                    notAfter.formatted(date: .abbreviated, time: .shortened)
                                )
                                .font(.quasarUI(size: QuasarTypeScale.xs, relativeTo: .caption))
                                .foregroundStyle(QuasarTheme.textSecondary)
                            }
                        }
                        if index == 0 {
                            switch review.leaf {
                            case let .offered(sha256Display):
                                VStack(alignment: .leading, spacing: QuasarSpacing.s1) {
                                    Text("SHA-256 fingerprint")
                                        .font(.quasarUI(size: QuasarTypeScale.xs, relativeTo: .caption))
                                        .foregroundStyle(QuasarTheme.textSecondary)
                                    Text(sha256Display)
                                        .font(.quasarMono(size: QuasarTypeScale.xs))
                                        .foregroundStyle(QuasarTheme.textPrimary)
                                        .textSelection(.enabled)
                                        .fixedSize(horizontal: false, vertical: true)
                                }
                                .accessibilityElement(children: .ignore)
                                .accessibilityLabel("SHA-256 fingerprint")
                                .accessibilityValue(sha256Display)
                                Text(CertificateReview.comparisonInstruction)
                                    .font(.quasarUI(size: QuasarTypeScale.xs, relativeTo: .caption))
                                    .foregroundStyle(QuasarTheme.warning)
                                Button("Trust this certificate for \(serverName)") {
                                    onTrust(certificate, .leaf)
                                }
                                Text("Stops working the next time \(serverName) rotates its certificate.")
                                    .font(.quasarUI(size: QuasarTypeScale.xs, relativeTo: .caption))
                                    .foregroundStyle(QuasarTheme.textSecondary)
                            case let .unavailable(reason):
                                Text(reason)
                                    .font(.quasarUI(size: QuasarTypeScale.xs, relativeTo: .caption))
                                    .foregroundStyle(QuasarTheme.danger)
                            }
                        } else if !review.allowsPin(.ca, in: context) {
                            // PR #305 review: an authority has no fingerprint the server logs, so
                            // it is offered only beside a matched leaf, and never from the login
                            // screen's switch to HTTPS.
                            Text(CertificateReview.authorityPinUnavailableExplanation(in: context))
                                .font(.quasarUI(size: QuasarTypeScale.xs, relativeTo: .caption))
                                .foregroundStyle(QuasarTheme.textSecondary)
                        } else if let explanation = certificate.caPinViability?.unavailableExplanation {
                            // PR #158 re-review, Critical: this candidate was dry-run against the
                            // actual presented chain when it was fetched
                            // (ServerCertificateFetcher.fetchChain) and would not validate -- most
                            // commonly because the presented leaf itself exceeds Apple's 398-day
                            // cap, which the anchored path enforces regardless of what is pinned
                            // as the anchor. No button is offered for it; the leaf above is the
                            // working choice.
                            Text(explanation)
                                .font(.quasarUI(size: QuasarTypeScale.xs, relativeTo: .caption))
                                .foregroundStyle(QuasarTheme.textSecondary)
                        } else if certificate.isAlreadySystemTrusted {
                            // PR #158 review: this entry is already a public authority iOS trusts
                            // on its own — pinning it here would grant it explicitly for this
                            // server too, a far wider trust than "my home rig's own CA". Warn
                            // rather than withhold: an operator who genuinely re-signed with a
                            // public intermediate for some reason can still proceed. Names the
                            // authority itself (PR #158 re-review), not the server -- it is
                            // "\(certificate.subject)" that is already public, not \(serverName).
                            Text(
                                "“\(certificate.subject)” is already trusted publicly — pinning it as " +
                                "\(serverName)'s authority is unnecessary and grants it explicitly for this " +
                                "server too. If this is unexpected, cancel and investigate instead."
                            )
                            .font(.quasarUI(size: QuasarTypeScale.xs, relativeTo: .caption))
                            .foregroundStyle(QuasarTheme.warning)
                            Button("Trust this authority to issue for \(serverName) anyway") {
                                onTrust(certificate, .ca)
                            }
                        } else {
                            Button("Trust this authority to issue for \(serverName)") {
                                onTrust(certificate, .ca)
                            }
                            Text(
                                "Keeps working after \(serverName) rotates its certificate, as long as the " +
                                "new one is still issued for \(serverName)'s address by this same authority, " +
                                "and is itself valid for 398 days or less."
                            )
                            .font(.quasarUI(size: QuasarTypeScale.xs, relativeTo: .caption))
                            .foregroundStyle(QuasarTheme.textSecondary)
                        }
                    }
                }
            }
            .navigationTitle("Untrusted certificate")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cancel", role: .cancel, action: onCancel)
                }
            }
        }
    }
}
