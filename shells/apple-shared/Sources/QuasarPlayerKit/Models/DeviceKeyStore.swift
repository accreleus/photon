import Foundation
import Security

/// The slice of `UserDefaults` the device_key migration needs, so tests can inject an in-memory
/// store. `UserDefaults` conforms below.
protocol LegacyDeviceKeyDefaults: AnyObject {
    func string(forKey key: String) -> String?
    func set(_ value: Any?, forKey key: String)
    func removeObject(forKey key: String)
}

extension UserDefaults: LegacyDeviceKeyDefaults {}

/// The stable per-install `device_key` sent at login (spec P06-018), stored in the Keychain vault
/// (`Keychain.saveDeviceKey`). Older builds kept it in `UserDefaults`; `resolve` moves that value
/// across with the same string, then removes the old copy.
///
/// Invariants:
///  * A new key is generated only when neither the Keychain nor the legacy defaults hold one.
///  * The legacy copy is removed only after the Keychain write succeeded (or the Keychain
///    already holds a key), so a failed write keeps the old value and retries next launch.
///  * If the Keychain read fails (other than a missing entitlement), the vault might still hold
///    a key we cannot see, so nothing is generated: `resolve` returns nil and the caller
///    retries later (the shells re-resolve right before sign-in; the core omits `device_key`
///    when it is nil). An unpersisted key is never handed out.
///  * Sign-out never touches this item.
public enum DeviceKeyStore {
    /// macOS and iOS used this UserDefaults key.
    public static let sharedLegacyDefaultsKey = "quasar.deviceKey"
    /// tvOS used this one.
    public static let tvOSLegacyDefaultsKey = "photon.tvos.deviceKey"

    public static func resolve(legacyDefaultsKey: String) -> String? {
        resolve(legacyDefaultsKey: legacyDefaultsKey, defaults: UserDefaults.standard)
    }

    /// Serialises resolves so two concurrent callers (init and the sign-in refresh) cannot both
    /// see "absent" and each generate a key.
    private static let resolveLock = NSLock()

    /// Stands in for UserDefaults when a dev/debug build runs under the release bundle id: the real
    /// install's `quasar.deviceKey` must be neither read, migrated nor deleted (ACC-135).
    private final class ScratchDefaults: LegacyDeviceKeyDefaults {
        private var store: [String: Any] = [:]
        func string(forKey key: String) -> String? { store[key] as? String }
        func set(_ value: Any?, forKey key: String) { store[key] = value }
        func removeObject(forKey key: String) { store[key] = nil }
    }

    private static let scratchDefaults = ScratchDefaults()

    static func resolve(legacyDefaultsKey: String, defaults realDefaults: LegacyDeviceKeyDefaults) -> String? {
        resolveLock.lock()
        defer { resolveLock.unlock() }
        let defaults: LegacyDeviceKeyDefaults =
            KeychainNamespace.bypassLegacyDefaults ? scratchDefaults : realDefaults
        let legacy = defaults.string(forKey: legacyDefaultsKey).flatMap { $0.isEmpty ? nil : $0 }
        switch Keychain.loadDeviceKeyOutcome() {
        case let .found(existing) where !existing.isEmpty:
            // The vault is the persisted identity and wins. A leftover legacy copy is redundant.
            if let legacy {
                if legacy != existing {
                    NSLog("device_key: vault key and legacy defaults key differ; keeping the vault key and dropping the legacy copy")
                }
                defaults.removeObject(forKey: legacyDefaultsKey)
            }
            return existing
        case .found, .absent:
            if let legacy {
                if Keychain.saveDeviceKey(legacy) == nil {
                    defaults.removeObject(forKey: legacyDefaultsKey)
                }
                // On failure keep the legacy value; the next launch retries.
                return legacy
            }
            let fresh = UUID().uuidString
            if Keychain.saveDeviceKey(fresh) != nil {
                // Keep it stable across launches until the vault accepts a write; the next
                // launch then migrates it like any legacy value.
                defaults.set(fresh, forKey: legacyDefaultsKey)
            }
            return fresh
        case let .failed(failure):
            if let legacy { return legacy }
            // Only a missing entitlement proves the vault can never have held a key for this
            // build. Every other failure (locked, unavailable, auth, ACL, ...) may hide a stored
            // key, so nothing is generated or persisted.
            if case let .terminal(status) = failure, status == errSecMissingEntitlement {
                let fresh = UUID().uuidString
                defaults.set(fresh, forKey: legacyDefaultsKey)
                return fresh
            }
            return nil
        }
    }
}
