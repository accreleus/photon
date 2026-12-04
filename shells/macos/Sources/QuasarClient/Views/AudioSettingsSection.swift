import AppKit
import QuasarCore
import SwiftUI
import QuasarPlayerKit

/// Settings -> Audio (NCR-14, issue #66, story 30): an output-device picker and microphone
/// enable/mute + device picker. Lives in its own file (SettingsView embeds it) because it carries
/// its own device-list state and permission flow, not just static toggles.
struct AudioSettingsSection: View {
    @EnvironmentObject var app: AppState

    @State private var outputDevices: [FfiAudioDevice] = []
    @State private var inputDevices: [FfiAudioDevice] = []
    /// The player's own choice, tracked locally only so the Picker has something to bind before
    /// the first dispatch — once a session exists, `app.activeSession?.audioOutput` (engine-
    /// reported) is what's actually shown as "applied", per NCR-14's own distinction: the picker
    /// is intent, `audioOutput` is truth (it also reflects an engine-forced fallback the picker
    /// never asked for).
    @State private var selectedOutputUID: String?
    @State private var selectedInputUID: String?
    /// Local mirror of the mic toggle. Kept separate from `app.activeSession?.microphone` so the
    /// switch can move immediately on tap instead of waiting a round trip, but reset to the
    /// engine's own value whenever a session actually reports one (`.onChange` below) so a
    /// rejected toggle (no session, or launched without a mic) snaps back to the truth.
    @State private var micEnabled = false
    @State private var micPermissionDenied = false

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            Text("Audio")
                .font(.quasarUI(size: QuasarTypeScale.base, weight: .semibold, relativeTo: .headline))
                .foregroundStyle(.primary)

            outputPicker
            microphoneControls

            // Retryable-and-.media only, matching what the PR actually claims to surface here
            // (an AudioOutputChanged-shaped fallback) -- a non-retryable Media problem is a
            // harder failure the player can't do anything about from this toggle/picker, and
            // gets its own treatment elsewhere rather than a banner offering a dismiss that
            // implies "try again" (review #117 item 7).
            if let problem = app.problem, problem.kind == .media, problem.retryable {
                AdvisoryBanner(
                    systemImage: "speaker.slash",
                    message: problem.message,
                    tone: .warning,
                    onDismiss: {
                        // Re-check at tap time, not render time: app.problem is global state that
                        // could have moved on to something unrelated (e.g. a compatibility
                        // problem) between this banner rendering and the player tapping Dismiss;
                        // dismissProblem() clears whatever is current, so this must only fire
                        // while that is still the audio problem this banner is showing (review
                        // #117 item 7).
                        if app.problem?.kind == .media { app.dismissProblem() }
                    }
                )
            }
        }
        .task {
            // Polls rather than reacting to a device-change event because GStreamer's
            // GstDeviceMonitor events aren't exposed across the FFI boundary today (review #117
            // item 7) -- 2s is frequent enough that a plugged/unplugged device shows up while the
            // player is still looking at this sheet, without polling so tightly it is noticeable
            // work for a sheet that is usually just sitting open. Cancelled automatically by
            // SwiftUI when this view leaves the hierarchy (the sheet closes).
            while !Task.isCancelled {
                outputDevices = listAudioOutputDevices()
                inputDevices = listAudioInputDevices()
                try? await Task.sleep(nanoseconds: 2_000_000_000)
            }
        }
        .onChange(of: app.activeSession?.audioOutput) { applied in
            selectedOutputUID = applied
        }
        .onChange(of: app.activeSession?.microphone) { applied in
            if let applied { micEnabled = applied }
        }
    }

    /// `true` at session start; `false` once the engine reports the selected capture device
    /// gone. `true` (not `false`) with no session at all -- there is nothing to be unavailable
    /// yet, and the toggle's own `.disabled` already covers "no session" through `micEnabled`'s
    /// own binding logic reaching `app.setMicrophone` on a session that will refuse it.
    private var microphoneAvailable: Bool {
        app.activeSession?.microphoneAvailable ?? true
    }

    private var outputPicker: some View {
        VStack(alignment: .leading, spacing: 4) {
            Picker("Output device", selection: outputSelectionBinding) {
                Text("System Default").tag(String?.none)
                ForEach(outputDevices, id: \.uid) { device in
                    Text(device.name).tag(String?.some(device.uid))
                }
            }
            .accessibilityHint("Chooses which device Photon's host audio plays through.")
            if let applied = app.activeSession?.audioOutput {
                Text("Applied: \(deviceName(applied, in: outputDevices) ?? applied)")
                    .font(.quasarUI(size: QuasarTypeScale.xs, relativeTo: .caption))
                    .foregroundStyle(.secondary)
            } else if app.activeSession != nil {
                Text("Applied: System Default")
                    .font(.quasarUI(size: QuasarTypeScale.xs, relativeTo: .caption))
                    .foregroundStyle(.secondary)
            }
        }
    }

    private var outputSelectionBinding: Binding<String?> {
        Binding(
            get: { selectedOutputUID },
            set: { newValue in
                selectedOutputUID = newValue
                app.setAudioOutput(deviceUid: newValue)
            }
        )
    }

    private var microphoneControls: some View {
        VStack(alignment: .leading, spacing: 4) {
            Toggle("Microphone", isOn: microphoneToggleBinding)
                .toggleStyle(.switch)
                .disabled(!microphoneAvailable)
                .accessibilityHint(
                    microphoneAvailable
                        ? "Enables or mutes the microphone for the current session. Only takes "
                            + "effect while playing a session launched with a microphone."
                        : "The selected microphone device is unavailable right now, so this "
                            + "cannot be turned on."
                )
            if !microphoneAvailable {
                // NCR-14 mic removal: the engine noticed the selected capture device vanish
                // mid-session and stopped the branch on its own (`microphone_available` false in
                // `FfiActiveSession`) -- this reads that fact rather than inferring it from the
                // toggle being off, which is also true for an ordinary mute and must not look
                // the same. Re-arms on replug without resuming capture; the player still has to
                // flip the toggle back on themselves.
                Text("Unavailable -- the microphone this session was using was unplugged (or "
                    + "otherwise vanished). Reconnect it, or pick a different device below, then "
                    + "turn the toggle back on.")
                    .font(.quasarUI(size: QuasarTypeScale.xs, relativeTo: .caption))
                    .foregroundStyle(.secondary)
            }
            if !inputDevices.isEmpty {
                // Review #163: never disabled, including while `!microphoneAvailable` -- picking
                // a different device is exactly how a player works around an unavailable one
                // (`inputSelectionBinding` already only dispatches `SetMicrophone` when
                // `micEnabled` is true; while muted or unavailable it just records the choice for
                // the next explicit enable, same as iOS's `AudioSettingsSection` equivalent
                // picker, which never disables this either).
                Picker("Microphone device", selection: inputSelectionBinding) {
                    Text("System Default").tag(String?.none)
                    ForEach(inputDevices, id: \.uid) { device in
                        Text(device.name).tag(String?.some(device.uid))
                    }
                }
            }
            if micPermissionDenied {
                Text("Microphone access was denied. Enable it for Photon in System Settings -> "
                    + "Privacy & Security -> Microphone, then try again. Video is unaffected.")
                    .font(.quasarUI(size: QuasarTypeScale.xs, relativeTo: .caption))
                    .foregroundStyle(QuasarTheme.danger)
                Button("Open System Settings") {
                    NSWorkspace.shared.open(MicrophonePermission.systemSettingsURL)
                }
                .buttonStyle(.link)
                .font(.quasarUI(size: QuasarTypeScale.xs, relativeTo: .caption))
                .accessibilityHint("Opens System Settings to Photon's microphone permission.")
            }
        }
    }

    private var microphoneToggleBinding: Binding<Bool> {
        Binding(
            get: { micEnabled },
            set: { enabled in
                if !enabled {
                    micEnabled = false
                    micPermissionDenied = false
                    app.setMicrophone(enabled: false, deviceId: selectedInputUID)
                    return
                }
                // Ask for the OS permission explicitly before dispatching (NCR-14): a denial here
                // must clear the toggle immediately rather than dispatching an action the media
                // engine would go on to fail against a capture device it was never granted. Video
                // is a separate peer connection and is never touched by this.
                Task {
                    let granted = await MicrophonePermission.requestAccess()
                    if granted {
                        micPermissionDenied = false
                        micEnabled = true
                        app.setMicrophone(enabled: true, deviceId: selectedInputUID)
                    } else {
                        micPermissionDenied = true
                        micEnabled = false
                    }
                }
            }
        )
    }

    private var inputSelectionBinding: Binding<String?> {
        Binding(
            get: { selectedInputUID },
            set: { newValue in
                selectedInputUID = newValue
                if micEnabled {
                    app.setMicrophone(enabled: true, deviceId: newValue)
                }
            }
        )
    }

    private func deviceName(_ uid: String, in devices: [FfiAudioDevice]) -> String? {
        devices.first { $0.uid == uid }?.name
    }
}
