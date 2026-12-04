import QuasarCore
import QuasarPlayerKit
import SwiftUI

/// Settings: audio routing, the account, and About. Server management lives in the server list,
/// not here.
///
/// A plain `Form` on purpose. The v3 glass treatment is for canvas and chrome — the library, the
/// session surface, the login card — and a settings screen that does not look and behave like a
/// system settings screen is a settings screen people get lost in.
struct SettingsView: View {
    @EnvironmentObject private var app: AppState
    @EnvironmentObject private var servers: ServerStore
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        NavigationStack {
            Form {
                AudioSettingsSection()
                accountSection
                Section {
                    NavigationLink("Diagnostics") { DiagnosticsView() }
                } footer: {
                    // Story 42 wording: says plainly where metrics go, and where they explicitly
                    // do not, right next to the link that builds a document of them.
                    Text("Metrics go only to the Quasar instance you're signed in to. No vendor "
                        + "telemetry. Nothing is sent anywhere unless you export or copy it.")
                }
                Section {
                    NavigationLink("About Photon") { AboutView() }
                } footer: {
                    Text("Version, protocol pin, and this server's compatibility status.")
                }
            }
            .scrollContentBackground(.hidden)
            .background(QuasarTheme.background)
            .navigationTitle("Settings")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .confirmationAction) {
                    Button("Done") { dismiss() }
                }
            }
        }
    }

    @ViewBuilder
    private var accountSection: some View {
        Section("Account") {
            if let user = app.user {
                LabeledContent("Signed in as", value: user.username)
                LabeledContent("Email", value: user.email)
                Button("Sign out", role: .destructive) {
                    app.logout()
                    dismiss()
                }
            } else {
                Text("Not signed in")
                    .foregroundStyle(QuasarTheme.textSecondary)
            }
        }
    }
}

/// Audio routing for the session: which output the host's audio plays through, which microphone
/// it captures from, and whether that microphone is being sent.
///
/// Both device lists are the engine's, read through `listAudioOutputDevices()` and
/// `listAudioInputDevices()`. On iOS today both are always empty, because there is no media
/// engine — and the honest thing to render for an empty list is a sentence saying so, not a
/// picker with nothing in it or a fake "Default" row that implies a choice exists. When an engine
/// lands this section starts working with no change here.
struct AudioSettingsSection: View {
    @EnvironmentObject private var app: AppState

    /// `nil` means "follow the system default" — a real, selectable option rather than the
    /// absence of one, which is why it is a distinct tag rather than an empty selection.
    @State private var selectedOutputUid: String?

    var body: some View {
        Section {
            if app.audioOutputs.isEmpty {
                unavailable(
                    title: "No audio outputs",
                    detail: "This build has no media engine for iOS, so it cannot enumerate or "
                        + "route audio outputs. Playback routing follows the system."
                )
            } else {
                Picker("Output", selection: $selectedOutputUid) {
                    Text("System default").tag(String?.none)
                    ForEach(app.audioOutputs, id: \.uid) { device in
                        Text(device.isDefault ? "\(device.name) (default)" : device.name)
                            .tag(String?.some(device.uid))
                    }
                }
                .accessibilityHint("Chooses which device the host audio plays through.")
                .onChange(of: selectedOutputUid) { _, uid in
                    app.selectAudioOutput(uid: uid)
                }
            }
        } header: {
            Text("Audio output")
        } footer: {
            Text(
                "Where the host's audio plays. The session reports the device actually in use, "
                    + "so an unplug that forces a fallback shows up here on its own."
            )
        }

        Section {
            if app.audioInputs.isEmpty {
                unavailable(
                    title: "No microphones",
                    detail: "This build has no media engine for iOS, so it cannot enumerate "
                        + "capture devices. Nothing is being captured."
                )
            } else {
                Picker("Microphone", selection: microphoneDeviceBinding) {
                    Text("System default").tag(String?.none)
                    ForEach(app.audioInputs, id: \.uid) { device in
                        Text(device.isDefault ? "\(device.name) (default)" : device.name)
                            .tag(String?.some(device.uid))
                    }
                }
                .accessibilityHint("Chooses which microphone the session captures from.")
            }

            Toggle("Send microphone", isOn: microphoneBinding)
                .disabled(!microphoneNegotiated || !microphoneAvailable)
                .accessibilityHint(microphoneFooter)
            if microphoneNegotiated && !microphoneAvailable {
                Text("The selected microphone device is unavailable right now.")
                    .font(.quasarUI(size: QuasarTypeScale.xs, relativeTo: .caption))
                    .foregroundStyle(QuasarTheme.textTertiary)
            }
        } header: {
            Text("Microphone")
        } footer: {
            Text(microphoneFooter)
        }
        .task { app.loadAudioDevices() }
        .onAppear { selectedOutputUid = app.state.session?.audioOutput }
    }

    private func unavailable(title: String, detail: String) -> some View {
        VStack(alignment: .leading, spacing: 2) {
            Text(title)
                .foregroundStyle(QuasarTheme.textSecondary)
            Text(detail)
                .font(.quasarUI(size: QuasarTypeScale.xs, relativeTo: .caption))
                .foregroundStyle(QuasarTheme.textTertiary)
        }
        .accessibilityElement(children: .combine)
    }

    /// Unlike the output picker, this reads the shell's own last choice rather than the session:
    /// the policy echoes `audioOutput` back in `FfiActiveSession` but has no field for the input
    /// device, so there is no engine truth to read.
    private var microphoneDeviceBinding: Binding<String?> {
        Binding(
            get: { app.selectedMicrophoneUid },
            set: { app.selectMicrophone(uid: $0) }
        )
    }

    /// The microphone m-line rides the first and only audio offer, so a session launched without
    /// one can never gain it later. The toggle is disabled rather than hidden in that case, with
    /// the footer saying why — hiding it would leave the player hunting for a control that is
    /// legitimately unavailable for this session.
    private var microphoneNegotiated: Bool {
        app.state.session?.stream?.microphoneGranted ?? false
    }

    /// NCR-14 mic removal: `true` at session start; the engine sets this `false` the moment it
    /// notices the selected capture device is gone (unplugged mid-session), independently of
    /// `microphone` itself (which the engine also forces off in lockstep) -- this is what lets
    /// the toggle read as disabled-because-unavailable rather than disabled-because-muted. Re-arms
    /// on replug without resuming capture on its own, so the toggle stays off until the user
    /// re-enables it explicitly.
    private var microphoneAvailable: Bool {
        app.state.session?.microphoneAvailable ?? true
    }

    private var microphoneBinding: Binding<Bool> {
        Binding(
            get: { app.state.session?.microphone ?? false },
            set: { app.setMicrophone(enabled: $0) }
        )
    }

    private var microphoneFooter: String {
        if app.state.session == nil {
            return "Whether a session captures a microphone is decided when it launches; there "
                + "is no session yet. A device chosen here is used by the next launch."
        }
        if !microphoneNegotiated {
            return "This session was launched without a microphone, so one cannot be added to "
                + "it. Launch again with the microphone enabled."
        }
        if !microphoneAvailable {
            return "The microphone this session was using is no longer available -- unplugged, "
                + "most likely. Reconnect it, or choose a different device above, then turn the "
                + "toggle back on; it does not resume on its own."
        }
        return "Mutes and unmutes the microphone for the running session. Changing the device "
            + "while it is live applies immediately."
    }
}
