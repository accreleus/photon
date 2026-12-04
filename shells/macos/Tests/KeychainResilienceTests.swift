import Foundation
import LocalAuthentication
import Security
import SwiftUI

/// Self-test for issue #33 (Keychain resilience) and PR #155's follow-up review: OSStatus
/// classification, retry that only ever runs off the main actor (never on a sync call, never for a
/// read), the try-add-then-update-on-duplicate upsert (with the update path carrying the same
/// interaction-not-allowed context and re-asserted accessibility class the add path does), delete
/// failures actually being surfaced, and the legacy-migration gate retrying a failed write into the
/// *same* entry instead of either losing the token or duplicating the entry. No XCTest — same
/// swiftc-compiled-executable + precondition pattern as `KeychainSignOutTests.swift` — but unlike
/// that test, everything here runs against `FakeSecItemBacking` (injected via `Keychain.backing`),
/// never the real vault: the whole point is to script OSStatus sequences a real Keychain will not
/// reliably reproduce on demand (a locked vault, a mid-retry recovery, a hard write failure).
///
/// `Keychain.backing` is `internal`, not `private` — reachable here because this file is compiled
/// together with `Keychain.swift` (and `ServerStore.swift`, for the migration test) in one `swiftc`
/// invocation (see `scripts/check/swift-tests.sh macos-keychain-resilience`), the same "no `@testable import`"
/// convention `KeychainSignOutTests.swift` already uses. `import SwiftUI` is here only because
/// `ServerStore.swift` uses `Array.move(fromOffsets:toOffset:)`, a SwiftUI extension — Swift
/// resolves it as long as *some* file in this compilation imports SwiftUI, and this test file compiling
/// `ServerStore.swift` in is the reason one needs to.

/// A fake vault: an in-memory dictionary keyed by "service|account", plus an optional scripted
/// sequence of statuses for one operation kind. While the script has entries left, calls to that
/// operation consume one entry each (in order) instead of touching the dictionary; once the
/// script is empty (or for every other operation), calls fall through to ordinary in-memory
/// add/read/update/delete semantics — including `errSecDuplicateItem` on a second `add` for the
/// same key, exactly like the real Security framework.
final class FakeSecItemBacking: SecItemBacking {
    enum Op: Equatable { case add, copyMatching, update, delete }

    private var script: [OSStatus] = []
    private var scriptedOp: Op?
    private(set) var callCounts: [Op: Int] = [:]
    private var stored: [String: Data] = [:]
    /// The query/attributes passed to the most recent `update` call, for asserting on what
    /// `upsert`'s duplicate-item fallback actually sends (PR #155 review: the update path was
    /// missing the `LAContext`/`kSecUseAuthenticationContext` `read`/`remove` carry, and was not
    /// re-asserting `kSecAttrAccessible`).
    private(set) var lastUpdateQuery: [String: Any]?
    private(set) var lastUpdateAttributes: [String: Any]?

    /// Script `statuses` to be returned, in order, for the next calls to `op`. Once exhausted,
    /// `op` reverts to real in-memory behavior.
    func script(_ op: Op, _ statuses: [OSStatus]) {
        scriptedOp = op
        script = statuses
    }

    private func key(_ query: [String: Any]) -> String {
        let service = query[kSecAttrService as String] as? String ?? ""
        let account = query[kSecAttrAccount as String] as? String ?? ""
        return "\(service)|\(account)"
    }

    private func nextScripted(_ op: Op) -> OSStatus? {
        callCounts[op, default: 0] += 1
        guard scriptedOp == op, !script.isEmpty else { return nil }
        return script.removeFirst()
    }

    func add(_ query: [String: Any]) -> OSStatus {
        if let scripted = nextScripted(.add) {
            if scripted == errSecSuccess { stored[key(query)] = query[kSecValueData as String] as? Data }
            return scripted
        }
        let k = key(query)
        if stored[k] != nil { return errSecDuplicateItem }
        stored[k] = query[kSecValueData as String] as? Data
        return errSecSuccess
    }

    func copyMatching(_ query: [String: Any]) -> (status: OSStatus, result: Any?) {
        if let scripted = nextScripted(.copyMatching) {
            return (scripted, scripted == errSecSuccess ? stored[key(query)] : nil)
        }
        guard let data = stored[key(query)] else { return (errSecItemNotFound, nil) }
        return (errSecSuccess, data)
    }

    func update(_ query: [String: Any], attributes: [String: Any]) -> OSStatus {
        lastUpdateQuery = query
        lastUpdateAttributes = attributes
        if let scripted = nextScripted(.update) {
            if scripted == errSecSuccess { stored[key(query)] = attributes[kSecValueData as String] as? Data }
            return scripted
        }
        let k = key(query)
        guard stored[k] != nil else { return errSecItemNotFound }
        stored[k] = attributes[kSecValueData as String] as? Data
        return errSecSuccess
    }

    func delete(_ query: [String: Any]) -> OSStatus {
        if let scripted = nextScripted(.delete) { return scripted }
        let k = key(query)
        guard stored[k] != nil else { return errSecItemNotFound }
        stored.removeValue(forKey: k)
        return errSecSuccess
    }
}

@main
enum KeychainResilienceTests {
    @MainActor
    static func main() async {
        testSyncSaveDoesNotRetryTransient()
        await testAsyncSaveRetriesTransientThenSucceeds()
        await testAsyncSaveExhaustsRetriesReturnsTypedFailure()
        testTerminalStatusNeverRetriedSync()
        await testTerminalStatusNeverRetriedAsync()
        testDuplicateItemFallsThroughToUpdateWithContextAndAccessibility()
        testDeleteFailureIsSurfaced()
        await testAsyncDeleteRetriesTransientThenSucceeds()
        await testReadNeverRetriesEvenOffTheAsyncFacade()
        testLegacyMigrationRetriesAfterTransientFailureThenSucceeds()
        testLegacyMigrationReadFailureLeavesKeyAndCreatesNoEntry()
        testLegacyMigrationReadNotFoundClearsKey()
        print("==> KeychainResilienceTests: all checks passed")
    }

    // --- sync vs async retry (PR #155 review) --------------------------------------------------
    //
    // A `Thread.sleep`-based retry reachable from a synchronous call is reachable from an
    // `@MainActor` context (e.g. `PlayerRuntime.init` reading the security policy at launch) and
    // fires precisely when it cannot help: a locked device returns `errSecInteractionNotAllowed`
    // immediately and stays locked, so retrying inline just stalls the main thread for nothing.
    // Retry now lives only on the write half of the `Async` facade.

    private static func testSyncSaveDoesNotRetryTransient() {
        let fake = FakeSecItemBacking()
        Keychain.backing = fake
        fake.script(.add, [errSecInteractionNotAllowed, errSecSuccess])

        let id = UUID()
        let failure = Keychain.saveToken(.init(accessToken: "sync", expiresAtUnixMs: nil), server: id)

        precondition(failure == .transient(status: errSecInteractionNotAllowed), "the sync path must not retry")
        precondition(fake.callCounts[.add] == 1, "expected exactly one attempt on the sync path")
        precondition(Keychain.loadToken(server: id) == nil)
    }

    private static func testAsyncSaveRetriesTransientThenSucceeds() async {
        let fake = FakeSecItemBacking()
        Keychain.backing = fake
        fake.script(.add, [errSecInteractionNotAllowed, errSecSuccess])

        let id = UUID()
        let token = Keychain.StoredToken(accessToken: "async", expiresAtUnixMs: nil)
        let failure = await Keychain.saveTokenAsync(token, server: id)

        precondition(failure == nil, "a transient failure that clears on retry must not be surfaced")
        precondition(fake.callCounts[.add] == 2, "expected exactly one retry (2 total attempts)")
        precondition(Keychain.loadToken(server: id) == token, "the retried write must actually land")
    }

    private static func testAsyncSaveExhaustsRetriesReturnsTypedFailure() async {
        let fake = FakeSecItemBacking()
        Keychain.backing = fake
        // The retry caps at 3 attempts; script exactly 3 transient statuses so the loop stops on
        // exhaustion, not because the script ran dry into unscripted (successful) behavior.
        fake.script(.add, [errSecInteractionNotAllowed, errSecInteractionNotAllowed, errSecInteractionNotAllowed])

        let id = UUID()
        let failure = await Keychain.saveTokenAsync(.init(accessToken: "t2", expiresAtUnixMs: nil), server: id)

        precondition(failure == .transient(status: errSecInteractionNotAllowed), "expected a typed transient failure")
        precondition(fake.callCounts[.add] == 3, "expected exactly 3 attempts (bounded retry cap)")
        precondition(Keychain.loadToken(server: id) == nil, "an exhausted write must not appear to have landed")
    }

    private static func testTerminalStatusNeverRetriedSync() {
        let fake = FakeSecItemBacking()
        Keychain.backing = fake
        fake.script(.add, [errSecAuthFailed])

        let id = UUID()
        let failure = Keychain.saveToken(.init(accessToken: "t3", expiresAtUnixMs: nil), server: id)

        precondition(failure == .terminal(status: errSecAuthFailed), "expected a typed terminal failure")
        precondition(fake.callCounts[.add] == 1, "a terminal status must not be retried")
    }

    private static func testTerminalStatusNeverRetriedAsync() async {
        let fake = FakeSecItemBacking()
        Keychain.backing = fake
        fake.script(.add, [errSecAuthFailed])

        let id = UUID()
        let failure = await Keychain.saveTokenAsync(.init(accessToken: "t3b", expiresAtUnixMs: nil), server: id)

        precondition(failure == .terminal(status: errSecAuthFailed), "expected a typed terminal failure")
        precondition(fake.callCounts[.add] == 1, "a terminal status must not be retried even off the async facade")
    }

    private static func testDuplicateItemFallsThroughToUpdateWithContextAndAccessibility() {
        let fake = FakeSecItemBacking()
        Keychain.backing = fake
        let id = UUID()

        let first = Keychain.StoredToken(accessToken: "first", expiresAtUnixMs: nil)
        precondition(Keychain.saveToken(first, server: id) == nil, "first save must succeed via plain add")

        // Second save for the same account: the fake's unscripted `add` returns
        // `errSecDuplicateItem` for an existing key, same as the real Security framework —
        // `upsert` must fall through to `update`, not fail or silently drop the write.
        let second = Keychain.StoredToken(accessToken: "second", expiresAtUnixMs: nil)
        let failure = Keychain.saveToken(second, server: id)

        precondition(failure == nil, "a duplicate-item add must succeed via the update fallback")
        precondition(fake.callCounts[.update] == 1, "expected exactly one update call")
        precondition(Keychain.loadToken(server: id) == second, "the update must actually replace the stored value")

        // PR #155 review: the update path must carry the same `interactionNotAllowed` context
        // `read`/`remove` do (an update can trigger the same OS auth prompt a copy-matching or
        // delete can), and must re-assert `kSecAttrAccessible` rather than leaving it implicit.
        precondition(
            fake.lastUpdateQuery?[kSecUseAuthenticationContext as String] != nil,
            "the update query must carry an authentication context"
        )
        precondition(
            (fake.lastUpdateQuery?[kSecUseAuthenticationContext as String] as? LAContext)?.interactionNotAllowed == true,
            "the update's context must disallow interaction, same as read/remove"
        )
        precondition(
            fake.lastUpdateAttributes?[kSecAttrAccessible as String] != nil,
            "the update attributes must re-assert kSecAttrAccessible"
        )
    }

    private static func testDeleteFailureIsSurfaced() {
        let fake = FakeSecItemBacking()
        Keychain.backing = fake
        fake.script(.delete, [errSecAuthFailed])

        let id = UUID()
        let failure = Keychain.delete(server: id)

        precondition(failure == .terminal(status: errSecAuthFailed), "a delete failure must be surfaced, not swallowed")
    }

    private static func testAsyncDeleteRetriesTransientThenSucceeds() async {
        let fake = FakeSecItemBacking()
        Keychain.backing = fake
        let id = UUID()
        precondition(fake.add([
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: "com.quasar.photon.token",
            kSecAttrAccount as String: id.uuidString,
            kSecValueData as String: Data("x".utf8),
        ]) == errSecSuccess, "test setup: seed an item to delete")

        fake.script(.delete, [errSecInteractionNotAllowed, errSecSuccess])
        let failure = await Keychain.deleteAsync(server: id)

        precondition(failure == nil, "a transient delete failure that clears on retry must not be surfaced")
        precondition(fake.callCounts[.delete] == 2, "expected exactly one retry (2 total attempts)")
    }

    /// "None for read": a locked-vault read gains nothing from retrying (it already fails closed
    /// to "absent" on any error, sync or async), so it is never wrapped in the write retry — even
    /// through the async facade, which does retry writes.
    private static func testReadNeverRetriesEvenOffTheAsyncFacade() async {
        let fake = FakeSecItemBacking()
        Keychain.backing = fake
        let id = UUID()
        fake.script(.copyMatching, [errSecInteractionNotAllowed, errSecSuccess])

        let result = await Keychain.loadTokenAsync(server: id)

        precondition(result == nil, "a transient read failure must fail closed, not be retried into a stale success")
        precondition(fake.callCounts[.copyMatching] == 1, "a read must make exactly one attempt, even off the async facade")
    }

    // --- legacy migration gate (issue #33 / PR #155 review) -----------------------------------
    //
    // Drives `ServerStore`'s real `migrateLegacySingleServerIfNeeded()` through its actual
    // constructor against an injected `UserDefaults` suite (not `.standard`), rather than
    // hand-simulating its guarded-delete shape against `Keychain` alone — PR #155 review flagged
    // that the previous version of this test proved the shape in isolation but never exercised
    // `ServerStore` itself, which is what could actually regress.

    @MainActor
    private static func testLegacyMigrationRetriesAfterTransientFailureThenSucceeds() {
        let fake = FakeSecItemBacking()
        Keychain.backing = fake
        let suiteName = "com.quasar.photon.tests.\(UUID().uuidString)"
        guard let defaults = UserDefaults(suiteName: suiteName) else {
            preconditionFailure("test setup: could not create an isolated UserDefaults suite")
        }
        defer { defaults.removePersistentDomain(forName: suiteName) }

        // `ServerStore.init` also runs `migrateExperimentalBundleDefaultsIfNeeded()`, which reads
        // a SEPARATE, hardcoded suite ("com.quasar.client") that is not the one this test injects.
        // On a machine that has ever run a real (pre-Photon-rename) build, that suite can carry
        // real leftover server data, which would silently make `servers.isEmpty` false here and
        // invalidate every assertion below. Neutralize it for the duration of this test.
        let legacyBundleDefaults = UserDefaults(suiteName: "com.quasar.client")
        let priorLegacyBundleServersData = legacyBundleDefaults?.data(forKey: "quasar.servers")
        legacyBundleDefaults?.removeObject(forKey: "quasar.servers")
        defer {
            if let priorLegacyBundleServersData {
                legacyBundleDefaults?.set(priorLegacyBundleServersData, forKey: "quasar.servers")
            }
        }

        // Seed the pre-switcher shape: a legacy URL in this suite, and a legacy token in the vault.
        let legacyURL = "https://legacy.quasar.test"
        defaults.set(legacyURL, forKey: "quasar.serverURL")
        let legacyQuery: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: "com.quasar.photon.token",
            kSecAttrAccount as String: "bearer",
            kSecValueData as String: Data("legacy-token".utf8),
        ]
        precondition(fake.add(legacyQuery) == errSecSuccess, "test setup: seed the legacy item")

        // First launch: the per-server token write fails (terminal, so it will not resolve on its
        // own retries either) — the entry must still be created, so the player is not stuck
        // without a server to sign into, but the legacy item and the legacy URL key must both
        // survive so a later launch can retry.
        fake.script(.add, [errSecAuthFailed])
        let first = ServerStore(defaults: defaults)
        precondition(first.servers.count == 1, "the entry must be created even when the token migration fails")
        let entryId = first.servers[0].id
        precondition(
            defaults.string(forKey: "quasar.serverURL") == legacyURL,
            "a failed migration must not clear the legacy URL key"
        )
        precondition(Keychain.loadLegacyToken() == "legacy-token", "a failed migration must not lose the legacy token")
        precondition(Keychain.loadToken(server: entryId) == nil)

        // Second launch, same suite and vault, this time unscripted (so `add` succeeds): must
        // retry into the SAME entry rather than creating a second "Default" server.
        let second = ServerStore(defaults: defaults)
        precondition(second.servers.count == 1, "a retried migration must not create a duplicate entry")
        precondition(second.servers[0].id == entryId, "the retry must land in the same entry the first launch created")
        precondition(
            Keychain.loadToken(server: entryId)?.accessToken == "legacy-token",
            "the retry must actually migrate the token"
        )
        precondition(Keychain.loadLegacyToken() == nil, "a successful retry must clear the legacy item")
        precondition(
            defaults.string(forKey: "quasar.serverURL") == nil,
            "a successful retry must stop tracking the legacy URL"
        )
    }

    /// PR #155 re-review: a *read* failure on the legacy item (not a write failure — the previous
    /// test already covers that) must not be mistaken for "there was never a legacy token". Before
    /// this fix, `Keychain.loadLegacyToken()` collapsed a locked/unavailable-vault read to `nil`,
    /// identically to genuine absence, so the migration would create the entry, conclude there was
    /// nothing to migrate, and clear `legacyURLKey` — permanently orphaning the still-present
    /// legacy token with no way to retry. Now a failed read defers the entire first-launch
    /// migration (entry included): the URL key survives, and no entry is created at all.
    @MainActor
    private static func testLegacyMigrationReadFailureLeavesKeyAndCreatesNoEntry() {
        let fake = FakeSecItemBacking()
        Keychain.backing = fake
        let suiteName = "com.quasar.photon.tests.\(UUID().uuidString)"
        guard let defaults = UserDefaults(suiteName: suiteName) else {
            preconditionFailure("test setup: could not create an isolated UserDefaults suite")
        }
        defer { defaults.removePersistentDomain(forName: suiteName) }

        let legacyBundleDefaults = UserDefaults(suiteName: "com.quasar.client")
        let priorLegacyBundleServersData = legacyBundleDefaults?.data(forKey: "quasar.servers")
        legacyBundleDefaults?.removeObject(forKey: "quasar.servers")
        defer {
            if let priorLegacyBundleServersData {
                legacyBundleDefaults?.set(priorLegacyBundleServersData, forKey: "quasar.servers")
            }
        }

        let legacyURL = "https://legacy-read-failure.quasar.test"
        defaults.set(legacyURL, forKey: "quasar.serverURL")
        // Seed a legacy item so the fake's in-memory store actually has something at that key —
        // the scripted `.copyMatching` failure below intercepts the read before the seed would
        // even matter, but this keeps the test honest about what scenario it represents (a real
        // legacy token exists; the read of it failed).
        let legacyQuery: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: "com.quasar.photon.token",
            kSecAttrAccount as String: "bearer",
            kSecValueData as String: Data("legacy-token".utf8),
        ]
        precondition(fake.add(legacyQuery) == errSecSuccess, "test setup: seed the legacy item")

        fake.script(.copyMatching, [errSecInteractionNotAllowed])
        let store = ServerStore(defaults: defaults)

        precondition(store.servers.isEmpty, "a failed legacy-token read must not create the entry")
        precondition(
            defaults.string(forKey: "quasar.serverURL") == legacyURL,
            "a failed legacy-token read must not clear the legacy URL key"
        )
    }

    /// The counterpart to the read-failure case: a genuinely absent legacy token (`errSecItemNotFound`,
    /// distinct from a read failure) means the migration is definitively done — the entry is still
    /// created from the legacy URL (there is a server to set up either way), and the URL key is
    /// safe to clear since there is nothing left to retry.
    @MainActor
    private static func testLegacyMigrationReadNotFoundClearsKey() {
        let fake = FakeSecItemBacking()
        Keychain.backing = fake
        let suiteName = "com.quasar.photon.tests.\(UUID().uuidString)"
        guard let defaults = UserDefaults(suiteName: suiteName) else {
            preconditionFailure("test setup: could not create an isolated UserDefaults suite")
        }
        defer { defaults.removePersistentDomain(forName: suiteName) }

        let legacyBundleDefaults = UserDefaults(suiteName: "com.quasar.client")
        let priorLegacyBundleServersData = legacyBundleDefaults?.data(forKey: "quasar.servers")
        legacyBundleDefaults?.removeObject(forKey: "quasar.servers")
        defer {
            if let priorLegacyBundleServersData {
                legacyBundleDefaults?.set(priorLegacyBundleServersData, forKey: "quasar.servers")
            }
        }

        let legacyURL = "https://legacy-not-found.quasar.test"
        defaults.set(legacyURL, forKey: "quasar.serverURL")
        // No legacy item seeded at all — the fake's unscripted `copyMatching` already returns
        // `errSecItemNotFound` for a key with nothing stored, so no explicit script is needed.

        let store = ServerStore(defaults: defaults)

        precondition(store.servers.count == 1, "a confirmed-absent legacy token must still create the entry")
        precondition(
            defaults.string(forKey: "quasar.serverURL") == nil,
            "a confirmed-absent legacy token must clear the legacy URL key"
        )
    }
}
