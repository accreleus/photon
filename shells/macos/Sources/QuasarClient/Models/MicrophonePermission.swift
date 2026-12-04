import AVFoundation

/// The macOS microphone TCC prompt, requested explicitly (NCR-14) — distinct from `AppDetailView`'s
/// launch-time mic toggle, which lets the media engine's own device open trigger the system prompt
/// implicitly when the session starts. Settings' mic control can flip the microphone on *during* a
/// running session, so it asks up front: a denial there must clear the toggle's own state
/// immediately, rather than silently dispatching `setMicrophone(enabled: true, ...)` into a policy
/// action that would go on to fail against a media engine that never got a capture device.
enum MicrophonePermission {
    /// Deep link into System Settings' microphone privacy pane, for an "Open System Settings"
    /// affordance on a denied toggle (review #117 item 8) -- there is no in-app way to grant a
    /// permission once denied; the OS makes the player do that themselves.
    static let systemSettingsURL = URL(string: "x-apple.systempreferences:com.apple.preference.security?Privacy_Microphone")!

    /// Request access if not yet determined; resolve immediately (no prompt) otherwise. Always
    /// returns on the main actor, since every caller uses the result to drive UI state.
    @MainActor
    static func requestAccess() async -> Bool {
        switch AVCaptureDevice.authorizationStatus(for: .audio) {
        case .authorized:
            return true
        case .denied, .restricted:
            return false
        case .notDetermined:
            return await withCheckedContinuation { continuation in
                AVCaptureDevice.requestAccess(for: .audio) { granted in
                    Task { @MainActor in continuation.resume(returning: granted) }
                }
            }
        @unknown default:
            return false
        }
    }
}
