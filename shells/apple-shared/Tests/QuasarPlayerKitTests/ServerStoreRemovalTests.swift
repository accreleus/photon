import Combine
import Foundation
import Security
import SwiftUI

/// Self-test for PR #304's review finding: removing the active server must promote the next one
/// before the list changes and before the Keychain deletes are awaited, so `active` is never `nil`
/// while other servers remain (the iOS route read that window as "no server" and flashed
/// onboarding over a live session).
///
/// Same bare-`swiftc` pattern as `KeychainResilienceTests.swift`: compiled together with
/// `Keychain.swift` and `ServerStore.swift` (see `scripts/check/swift-tests.sh
/// apple-shared-server-store-removal`), with `Keychain.backing` swapped for an empty fake vault so
/// the real Keychain is never touched. `import SwiftUI` is for `ServerStore.swift`'s use of
/// `Array.move(fromOffsets:toOffset:)`.

/// A vault with nothing in it: reads find nothing, writes and deletes succeed.
struct EmptyVault: SecItemBacking {
    func add(_ query: [String: Any]) -> OSStatus { errSecSuccess }
    func copyMatching(_ query: [String: Any]) -> (status: OSStatus, result: Any?) { (errSecItemNotFound, nil) }
    func update(_ query: [String: Any], attributes: [String: Any]) -> OSStatus { errSecSuccess }
    func delete(_ query: [String: Any]) -> OSStatus { errSecSuccess }
}

@main
enum ServerStoreRemovalTests {
    @MainActor
    static func main() async {
        Keychain.backing = EmptyVault()
        testActiveServerIdAfterRemoving()
        await testRemoveAsyncNeverPublishesAnOrphanedActiveServer(removingActive: true)
        await testRemoveAsyncNeverPublishesAnOrphanedActiveServer(removingActive: false)
        await testRemovingTheLastServerClearsActive()
        print("ServerStoreRemovalTests: all passed")
    }

    static func entry(_ name: String) -> ServerEntry {
        ServerEntry(name: name, url: "https://\(name).invalid")
    }

    static func testActiveServerIdAfterRemoving() {
        let a = entry("a"), b = entry("b"), c = entry("c")
        // Removing the active server promotes the first survivor.
        precondition(ServerStore.activeServerId(afterRemoving: a.id, current: a.id, remaining: [b, c]) == b.id)
        // Removing another server keeps the active one.
        precondition(ServerStore.activeServerId(afterRemoving: b.id, current: a.id, remaining: [a, c]) == a.id)
        // Removing the only server leaves none.
        precondition(ServerStore.activeServerId(afterRemoving: a.id, current: a.id, remaining: []) == nil)
        // No active server stays none.
        precondition(ServerStore.activeServerId(afterRemoving: a.id, current: nil, remaining: [b]) == nil)
    }

    /// Records every published (servers, activeServerId) pair as SwiftUI would see it on the next
    /// render, and checks none of them has servers left but an active id that names none of them.
    @MainActor
    static func testRemoveAsyncNeverPublishesAnOrphanedActiveServer(removingActive: Bool) async {
        let suite = "photon-server-store-removal-\(UUID().uuidString)"
        let defaults = UserDefaults(suiteName: suite)!
        defer { defaults.removePersistentDomain(forName: suite) }
        let store = ServerStore(defaults: defaults)
        let a = entry("a"), b = entry("b"), c = entry("c")
        store.add(a)
        store.add(b)
        store.add(c)
        store.setActive(a.id)

        var violations: [String] = []
        // `@Published` emits in `willSet`, so inside each sink the *other* property still holds
        // its current value: exactly the pair a render triggered by this change would read.
        let serversSink = store.$servers.dropFirst().sink { servers in
            if !servers.isEmpty, !servers.contains(where: { $0.id == store.activeServerId }) {
                violations.append("servers=\(servers.map(\.name)) active=\(String(describing: store.activeServerId))")
            }
        }
        let activeSink = store.$activeServerId.dropFirst().sink { active in
            let survivors = store.servers
            if !survivors.isEmpty, !survivors.contains(where: { $0.id == active }) {
                violations.append("active=\(String(describing: active)) servers=\(survivors.map(\.name))")
            }
        }

        let removed = removingActive ? a : b
        // Computed from the store, not assumed to be `b`: `ServerStore.init` may migrate entries
        // from a hardcoded legacy bundle suite this test cannot isolate.
        let expectedActive = removingActive ? store.servers.first { $0.id != a.id }?.id : a.id
        await store.removeAsync(id: removed.id)
        serversSink.cancel()
        activeSink.cancel()

        precondition(violations.isEmpty, "orphaned active server published: \(violations)")
        precondition(!store.servers.contains(where: { $0.id == removed.id }))
        precondition(store.activeServerId == expectedActive)
        precondition(store.active != nil)
    }

    @MainActor
    static func testRemovingTheLastServerClearsActive() async {
        let suite = "photon-server-store-removal-\(UUID().uuidString)"
        let defaults = UserDefaults(suiteName: suite)!
        defer { defaults.removePersistentDomain(forName: suite) }
        let store = ServerStore(defaults: defaults)
        // Remove whatever `init` may have migrated in, then the one server this test adds.
        for existing in store.servers { await store.removeAsync(id: existing.id) }
        let only = entry("only")
        store.add(only)
        await store.removeAsync(id: only.id)
        precondition(store.servers.isEmpty)
        precondition(store.activeServerId == nil)
        precondition(store.active == nil)
    }
}
