import Foundation
import QuasarPlayerKit

/// Non-secret preferences that persist across launches. Tokens live in the Keychain (keyed per
/// server) and the control-plane list lives in `ServerStore`; nothing sensitive is here.
///
/// The macOS shell's equivalent (`Models/Settings.swift`) also carries two debug levers — the
/// H.264 High profile override and the input-trace opt-in. Neither is carried here: both are
/// levers on a live stream, and iOS has no media engine yet.
final class AppSettings: ObservableObject {
    /// Stable, privacy-preserving per-device id for the capability report (`native-client.md`
    /// `device_key`). Non-secret, generated once, and **not** derived from hardware — deleting the
    /// app yields a new id, which is acceptable best-effort device grouping.
    ///
    /// It matters more here than on the Mac: native profile lift resolves the server-side
    /// capability probe by device key, so a client that changes it every launch is floored to
    /// constrained baseline forever.
    ///
    /// nil when the vault could not be read at launch (locked, prewarm) and nothing is persisted
    /// yet; never a made-up value. `PlayerRuntime` re-asks `deviceKeyResolver` right before sign-in.
    let deviceKey: String?
    let deviceKeyResolver: @Sendable () -> String? = {
        DeviceKeyStore.resolve(legacyDefaultsKey: DeviceKeyStore.sharedLegacyDefaultsKey)
    }

    init() {
        // Keychain-backed; moves a pre-ACC-127 UserDefaults value across on first launch.
        self.deviceKey = DeviceKeyStore.resolve(legacyDefaultsKey: DeviceKeyStore.sharedLegacyDefaultsKey)
    }
}
