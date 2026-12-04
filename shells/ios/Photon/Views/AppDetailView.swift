import QuasarCore
import QuasarPlayerKit
import SwiftUI

/// One app, with the stream profiles the server says this device can sustain.
///
/// Ineligible profiles are shown **disabled with their reasons**, never hidden: a player whose
/// device cannot hold 4K120 learns why, instead of wondering where the option went. That
/// classification is the server's, carried through the policy — the shell renders it and does not
/// second-guess it.
struct AppDetailView: View {
    @EnvironmentObject private var app: AppState

    let item: LibraryApp

    @State private var selectedProfileId: String?
    @State private var microphone = false

    var body: some View {
        ZStack {
            QuasarTheme.background.ignoresSafeArea()
            ScrollView {
                VStack(alignment: .leading, spacing: QuasarSpacing.s5) {
                    hero

                    if !item.description.isEmpty {
                        Text(item.description)
                            .font(.quasarUI(size: QuasarTypeScale.base, relativeTo: .body))
                            .foregroundStyle(QuasarTheme.textSecondary)
                    }

                    profileSection

                    Toggle("Send microphone", isOn: $microphone)
                        .font(.quasarUI(size: QuasarTypeScale.sm, relativeTo: .callout))
                        .foregroundStyle(QuasarTheme.textSecondary)
                        .accessibilityHint(
                            "The microphone m-line rides the first audio offer, so a session "
                                + "started without it cannot gain it later."
                        )

                    Button {
                        app.launch(app: item, profileId: selectedProfileId, microphone: microphone)
                    } label: {
                        Text(app.isBusy ? "Starting…" : "Play")
                            .frame(maxWidth: .infinity)
                    }
                    .buttonStyle(.borderedProminent)
                    .tint(QuasarTheme.Accent.action)
                    .controlSize(.large)
                    .disabled(app.isBusy)
                    .accessibilityLabel("Play \(item.name)")
                    .accessibilityHint("Starts a session using the selected stream profile.")
                    .accessibilityValue(app.isBusy ? "Starting" : "")
                }
                .padding(QuasarSpacing.s4)
            }
        }
        .navigationTitle(item.name)
        .navigationBarTitleDisplayMode(.inline)
        .task {
            app.loadProfiles()
        }
    }

    private var hero: some View {
        CoverArtView(url: item.heroUrl ?? item.coverUrl, title: item.name, identity: item.id)
            .aspectRatio(16.0 / 9.0, contentMode: .fill)
            .frame(maxWidth: .infinity)
            .clipShape(RoundedRectangle(cornerRadius: QuasarRadius.feature))
    }

    @ViewBuilder
    private var profileSection: some View {
        VStack(alignment: .leading, spacing: QuasarSpacing.s2) {
            Text("Stream profile")
                .font(.quasarDisplay(
                    size: QuasarTypeScale.h3,
                    weight: .semibold,
                    relativeTo: .headline
                ))
                .foregroundStyle(QuasarTheme.textPrimary)

            if app.profiles.isEmpty {
                Text("The server has not offered profiles for this device yet.")
                    .font(.quasarUI(size: QuasarTypeScale.sm, relativeTo: .callout))
                    .foregroundStyle(QuasarTheme.textTertiary)
            } else {
                ForEach(app.profiles, id: \.id) { profile in
                    ProfileRow(
                        profile: profile,
                        isSelected: selectedProfileId == profile.id,
                        onSelect: { selectedProfileId = profile.id }
                    )
                }
            }
        }
        .onChange(of: app.profiles.map(\.id)) {
            guard selectedProfileId == nil else { return }
            selectedProfileId = app.profiles.first { $0.recommended && $0.eligible }?.id
                ?? app.profiles.first { $0.eligible }?.id
        }
    }
}

private struct ProfileRow: View {
    let profile: FfiProfileOption
    let isSelected: Bool
    let onSelect: () -> Void
    // NCR-16 review #159: Increase Contrast support for the ineligible-profile states below.
    @Environment(\.colorSchemeContrast) private var colorSchemeContrast

    var body: some View {
        Button(action: onSelect) {
            HStack(alignment: .top, spacing: QuasarSpacing.s3) {
                Image(systemName: isSelected ? "largecircle.fill.circle" : "circle")
                    .foregroundStyle(
                        profile.eligible
                            ? QuasarIncreaseContrast.resolvedAccentBase(for: colorSchemeContrast)
                            : QuasarIncreaseContrast.resolvedTextQuaternary(for: colorSchemeContrast)
                    )
                VStack(alignment: .leading, spacing: 2) {
                    HStack(spacing: QuasarSpacing.s2) {
                        Text(profile.name)
                            .font(.quasarUI(
                                size: QuasarTypeScale.base,
                                weight: .medium,
                                relativeTo: .body
                            ))
                            .foregroundStyle(
                                profile.eligible
                                    ? QuasarTheme.textPrimary
                                    : QuasarIncreaseContrast.resolvedTextQuaternary(for: colorSchemeContrast)
                            )
                        if profile.recommended {
                            Text("Recommended")
                                .font(.quasarMono(size: QuasarTypeScale.xs))
                                .foregroundStyle(QuasarTheme.Accent.text)
                                .padding(.horizontal, QuasarSpacing.s2)
                                .padding(.vertical, 2)
                                .background(QuasarTheme.Accent.soft, in: Capsule())
                        }
                    }
                    ForEach(profile.reasons, id: \.self) { reason in
                        Text(reason)
                            .font(.quasarUI(size: QuasarTypeScale.xs, relativeTo: .caption))
                            .foregroundStyle(QuasarTheme.State.warning.text)
                    }
                }
                Spacer()
            }
            .padding(QuasarSpacing.s3)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(QuasarTheme.Ink.surface, in: RoundedRectangle(cornerRadius: QuasarRadius.panel))
        }
        .buttonStyle(.plain)
        .disabled(!profile.eligible)
        .accessibilityElement(children: .ignore)
        .accessibilityAddTraits(isSelected ? [.isSelected] : [])
        .accessibilityLabel(accessibilityLabel)
        .accessibilityHint(
            profile.eligible
                ? "Selects this stream profile."
                : "Not available on this device: " + profile.reasons.joined(separator: ". ")
        )
    }

    private var accessibilityLabel: String {
        var parts = [profile.name]
        if profile.recommended { parts.append("recommended") }
        if !profile.eligible { parts.append("unavailable") }
        return parts.joined(separator: ", ")
    }
}
