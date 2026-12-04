import Foundation
import Security

/// Self-test for ACC-127: the device_key lives in the Keychain vault and an existing UserDefaults
/// value migrates across unchanged. Runs entirely against an in-memory `SecItemBacking` and an
/// in-memory defaults store (never the real vault). Same swiftc-compiled executable + precondition
/// pattern as the other Keychain self-tests; compiled together with Keychain.swift and
/// DeviceKeyStore.swift (see scripts/check/swift-tests.sh).

final class FakeVault: SecItemBacking {
    var items: [String: Data] = [:]
    var readStatus: OSStatus?
    var writeStatus: OSStatus?
    var writes = 0
    var lastAddQuery: [String: Any] = [:]
    var lastUpdateAttributes: [String: Any] = [:]

    private func key(_ q: [String: Any]) -> String {
        "\(q[kSecAttrService as String] ?? "")|\(q[kSecAttrAccount as String] ?? "")"
    }
    func add(_ query: [String: Any]) -> OSStatus {
        writes += 1
        if let s = writeStatus { return s }
        if items[key(query)] != nil { return errSecDuplicateItem }
        items[key(query)] = query[kSecValueData as String] as? Data
        lastAddQuery = query
        return errSecSuccess
    }
    func copyMatching(_ query: [String: Any]) -> (status: OSStatus, result: Any?) {
        if let s = readStatus { return (s, nil) }
        guard let d = items[key(query)] else { return (errSecItemNotFound, nil) }
        return (errSecSuccess, d)
    }
    func update(_ query: [String: Any], attributes: [String: Any]) -> OSStatus {
        writes += 1
        if let s = writeStatus { return s }
        lastUpdateAttributes = attributes
        items[key(query)] = attributes[kSecValueData as String] as? Data
        return errSecSuccess
    }
    func delete(_ query: [String: Any]) -> OSStatus {
        items[key(query)] = nil
        return errSecSuccess
    }
}

final class FakeDefaults: LegacyDeviceKeyDefaults {
    var store: [String: String] = [:]
    func string(forKey key: String) -> String? { store[key] }
    func set(_ value: Any?, forKey key: String) { store[key] = value as? String }
    func removeObject(forKey key: String) { store[key] = nil }
}

@main
enum DeviceKeyStoreTests {
    static let legacyKey = DeviceKeyStore.sharedLegacyDefaultsKey

    static func run(_ name: String, _ body: (FakeVault, FakeDefaults) -> Void) {
        let vault = FakeVault()
        let defaults = FakeDefaults()
        Keychain.backing = vault
        body(vault, defaults)
        print("ok  \(name)")
    }

    static func resolve(_ d: FakeDefaults) -> String? {
        DeviceKeyStore.resolve(legacyDefaultsKey: legacyKey, defaults: d)
    }

    static func main() {
        run("fresh install generates once and persists in the vault only") { vault, defaults in
            let first = resolve(defaults)!
            precondition(UUID(uuidString: first) != nil)
            precondition(defaults.store.isEmpty, "a successful vault write leaves nothing in defaults")
            precondition(resolve(defaults) == first, "key survives a restart")
            precondition(vault.items.count == 1)
            precondition(
                vault.lastAddQuery[kSecAttrAccessible as String] as? String
                    == kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly as String,
                "device key must be readable while locked after first unlock")
        }

        run("legacy UserDefaults key migrates with the same value, then is removed") { vault, defaults in
            defaults.store[legacyKey] = "LEGACY-KEY-1"
            precondition(resolve(defaults) == "LEGACY-KEY-1")
            precondition(defaults.store[legacyKey] == nil, "legacy copy removed after a good write")
            precondition(vault.items.count == 1)
            precondition(resolve(defaults) == "LEGACY-KEY-1", "second launch reads the vault")
            precondition(vault.writes == 1, "idempotent: no second write")
        }

        run("failed vault write keeps the legacy value and retries next launch") { vault, defaults in
            defaults.store[legacyKey] = "LEGACY-KEY-2"
            vault.writeStatus = errSecInteractionNotAllowed
            precondition(resolve(defaults) == "LEGACY-KEY-2")
            precondition(defaults.store[legacyKey] == "LEGACY-KEY-2", "legacy kept on failure")
            precondition(vault.items.isEmpty)
            vault.writeStatus = nil
            precondition(resolve(defaults) == "LEGACY-KEY-2", "retry keeps the same key")
            precondition(defaults.store[legacyKey] == nil)
            precondition(vault.items.count == 1)
        }

        run("vault already holding a key wins and clears a stale legacy copy") { vault, defaults in
            precondition(Keychain.saveDeviceKey("VAULT-KEY") == nil)
            defaults.store[legacyKey] = "STALE-LEGACY"
            precondition(resolve(defaults) == "VAULT-KEY")
            precondition(defaults.store[legacyKey] == nil)
        }

        run("unreadable vault yields no key, then the same key once readable") { vault, defaults in
            precondition(Keychain.saveDeviceKey("VAULT-KEY-2") == nil)
            let writesBefore = vault.writes
            vault.readStatus = errSecInteractionNotAllowed
            precondition(resolve(defaults) == nil, "no key may be used while the vault is unreadable")
            vault.readStatus = errSecAuthFailed
            precondition(resolve(defaults) == nil, "any non-entitlement failure also yields no key")
            precondition(defaults.store.isEmpty && vault.writes == writesBefore, "nothing persisted")
            vault.readStatus = nil
            precondition(resolve(defaults) == "VAULT-KEY-2", "same key after recovery")
        }

        run("unreadable vault with nothing stored: nil, then one persisted key afterwards") { vault, defaults in
            vault.readStatus = errSecInteractionNotAllowed
            precondition(resolve(defaults) == nil)
            precondition(defaults.store.isEmpty && vault.items.isEmpty && vault.writes == 0)
            vault.readStatus = nil
            let key = resolve(defaults)
            precondition(key != nil && resolve(defaults) == key)
        }

        run("legacy value still honoured and kept while the vault is unreadable") { vault, defaults in
            vault.readStatus = errSecInteractionNotAllowed
            defaults.store[legacyKey] = "LEGACY-KEY-3"
            precondition(resolve(defaults) == "LEGACY-KEY-3")
            precondition(defaults.store[legacyKey] == "LEGACY-KEY-3" && vault.writes == 0)
        }

        run("vault key differing from legacy copy wins") { vault, defaults in
            precondition(Keychain.saveDeviceKey("X") == nil)
            defaults.store[legacyKey] = "Y"
            precondition(resolve(defaults) == "X")
            precondition(defaults.store[legacyKey] == nil)
        }

        run("update path re-asserts the accessibility class") { vault, defaults in
            precondition(Keychain.saveDeviceKey("K1") == nil)
            precondition(Keychain.saveDeviceKey("K2") == nil, "second save goes through update")
            precondition(
                vault.lastUpdateAttributes[kSecAttrAccessible as String] as? String
                    == kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly as String,
                "an existing item's class is upgraded on update")
        }

        run("fresh install with a vault that rejects writes stays stable via defaults") { vault, defaults in
            vault.writeStatus = errSecMissingEntitlement
            let first = resolve(defaults)!
            precondition(defaults.store[legacyKey] == first)
            precondition(resolve(defaults) == first, "stable across restarts")
            vault.writeStatus = nil
            precondition(resolve(defaults) == first, "later migrates the same value")
            precondition(defaults.store[legacyKey] == nil && vault.items.count == 1)
        }

        run("tvOS legacy defaults key migrates too") { vault, defaults in
            defaults.store[DeviceKeyStore.tvOSLegacyDefaultsKey] = "TV-KEY"
            precondition(
                DeviceKeyStore.resolve(legacyDefaultsKey: DeviceKeyStore.tvOSLegacyDefaultsKey, defaults: defaults)
                    == "TV-KEY")
            precondition(defaults.store.isEmpty)
        }

        run("sign-out paths do not touch the device key") { vault, defaults in
            let key = resolve(defaults)
            let server = UUID()
            _ = Keychain.saveToken(.init(accessToken: "t", expiresAtUnixMs: nil), server: server)
            Keychain.delete(server: server)
            Keychain.deleteCredentials(server: server)
            precondition(resolve(defaults) == key)
        }
        print("DeviceKeyStoreTests: all passed")
    }
}
