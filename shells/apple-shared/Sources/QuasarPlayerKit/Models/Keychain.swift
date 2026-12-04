import Foundation
#if canImport(LocalAuthentication)
import LocalAuthentication
#endif
import Security

/// A save/delete outcome from a Keychain write that did not succeed (issue #33). `nil` — not a
/// case of this type — means success; every public save/delete returns `PersistenceFailure?`
/// rather than `Bool` so a caller that wants the reason (to retry, or to tell the player their
/// credentials were not remembered) can see it, while a caller that only wants "did it work" can
/// still just check `== nil`.
public enum PersistenceFailure: Error, Equatable {
    /// The vault itself is fine, but this particular attempt hit a condition that is expected to
    /// clear on its own or on a later attempt (locked, momentarily unavailable, interaction
    /// required but disallowed). Only the `Async` write facade (`saveTokenAsync`,
    /// `deleteCredentialsAsync`, ...) retries this internally with a short bounded backoff before
    /// surfacing it — see "sync vs async retry" below. A caller seeing `.transient` off the async
    /// facade means the retries were exhausted, not that none were tried; off the sync facade it
    /// means the single attempt hit a transient condition and was not retried at all.
    case transient(status: OSStatus)
    /// The write cannot succeed as attempted, regardless of retrying (bad entitlement, auth
    /// failure, disk/ACL problem, or any other status not recognized as transient).
    case terminal(status: OSStatus)
    /// The value could not even be serialized to write — never a SecItem status.
    case encodingFailed
}

/// The `SecItem*` calls `Keychain` needs, behind a protocol so tests can inject a fake vault
/// instead of touching the real one (issue #33's "no real keychain in tests"). Dictionary in,
/// dictionary/status out — the same shape `SecItemAdd`/`SecItemCopyMatching`/`SecItemUpdate`/
/// `SecItemDelete` already use, so `SecurityFrameworkBacking` below is a near-direct pass-through.
protocol SecItemBacking {
    func add(_ query: [String: Any]) -> OSStatus
    func copyMatching(_ query: [String: Any]) -> (status: OSStatus, result: Any?)
    func update(_ query: [String: Any], attributes: [String: Any]) -> OSStatus
    func delete(_ query: [String: Any]) -> OSStatus
}

/// The real vault: a thin wrapper around the four Security-framework calls `Keychain` uses.
struct SecurityFrameworkBacking: SecItemBacking {
    // LAContext.interactionNotAllowed covers the data-protection Keychain, but macOS
    // file-based Keychain ACL/unlock dialogs ignore it. Suppress those dialogs at the
    // Security-framework boundary too: inaccessible items must fail closed, not stall
    // launch. This process-wide setting is scoped and serialized across all our calls.
    // Keep the legacy API until the file-based Keychain supports the SecItem equivalent.
    private static let interactionLock = NSLock()

    private func withoutInteraction<T>(failure: (OSStatus) -> T, _ operation: () -> T) -> T {
        #if os(macOS)
            Self.interactionLock.lock()
            defer { Self.interactionLock.unlock() }
            var previous: DarwinBoolean = false
            let getStatus = SecKeychainGetUserInteractionAllowed(&previous)
            guard getStatus == errSecSuccess else { return failure(getStatus) }
            let setStatus = SecKeychainSetUserInteractionAllowed(false)
            guard setStatus == errSecSuccess else { return failure(setStatus) }
            defer { SecKeychainSetUserInteractionAllowed(previous.boolValue) }
        #endif
        return operation()
    }

    func add(_ query: [String: Any]) -> OSStatus {
        withoutInteraction(failure: { $0 }) { SecItemAdd(query as CFDictionary, nil) }
    }

    func copyMatching(_ query: [String: Any]) -> (status: OSStatus, result: Any?) {
        withoutInteraction(failure: { ($0, nil) }) {
            var result: AnyObject?
            let status = SecItemCopyMatching(query as CFDictionary, &result)
            return (status, result)
        }
    }

    func update(_ query: [String: Any], attributes: [String: Any]) -> OSStatus {
        withoutInteraction(failure: { $0 }) {
            SecItemUpdate(query as CFDictionary, attributes as CFDictionary)
        }
    }

    func delete(_ query: [String: Any]) -> OSStatus {
        withoutInteraction(failure: { $0 }) { SecItemDelete(query as CFDictionary) }
    }
}

/// A tiny lock-guarded box, used only to make `Keychain.backing` safe to read/write from more than
/// one thread (review on PR #155: an unsynchronized `static var` is a data race even though
/// production never actually mutates it after launch — tests do, from their own thread, and nothing
/// stops a future caller from reassigning it later than launch).
private final class Locked<Value>: @unchecked Sendable {
    private let lock = NSLock()
    private var value: Value
    init(_ value: Value) { self.value = value }
    func get() -> Value { lock.lock(); defer { lock.unlock() }; return value }
    func set(_ newValue: Value) { lock.lock(); defer { lock.unlock() }; value = newValue }
}

/// The Keychain service names, and the dev-build namespacing of them (ACC-135).
///
/// A dev or debug launch must never read, create or alter the owner's real install's items, so a
/// build compiled with `PHOTON_DEV_TOOLS` or `DEBUG` appends `.dev.<namespace>` to every service
/// name. The account names (`device_key`, a server UUID) stay as they are: they are scoped by
/// service, so a namespaced service already gives a disjoint set of items.
///
/// Namespace sources, first non-empty wins: the `PhotonKeychainNamespace` Info.plist key (which
/// `scripts/dev/dev-app.sh` embeds, so a LaunchServices `open` stays isolated), the
/// `PHOTON_KEYCHAIN_NAMESPACE` environment variable, a bundle id that differs from the release one.
/// A dev/debug build with no source at all uses the fixed `fallbackNamespace`, so it never touches
/// the real items.
///
/// The guarantee for release builds is compile-time: with neither flag, `active` is the constant
/// `nil` namespace and no code reads the environment, the plist or the bundle id, so the names are
/// the exact release strings. The pure helpers below are always compiled (a self-test needs them)
/// but only the flagged branch feeds them process state.
public enum KeychainNamespace {
    /// The release bundle identifier. A dev build running under any other identifier is isolated.
    public static let releaseBundleIdentifier = "com.quasar.photon"
    /// Environment variable that picks the namespace explicitly (dev/debug builds only).
    public static let environmentVariable = "PHOTON_KEYCHAIN_NAMESPACE"
    /// Info.plist key `dev-app.sh` writes (dev/debug builds only).
    public static let infoPlistKey = "PhotonKeychainNamespace"
    /// Used by a dev/debug build when no other source exists.
    public static let fallbackNamespace = "dev"

    public struct Names: Equatable {
        public let token: String
        public let credentials: String
        public let securityPolicy: String
        public let deviceKey: String
    }

    static func isReleaseBundleIdentifier(_ id: String?) -> Bool {
        id?.lowercased() == releaseBundleIdentifier.lowercased()
    }

    private static func nonEmpty(_ value: String?) -> String? {
        guard let v = value?.trimmingCharacters(in: .whitespaces), !v.isEmpty else { return nil }
        return v
    }

    /// The namespace from the given sources (plist, then env, then a non-release bundle id), or nil.
    public static func resolveNamespace(
        infoPlist: String? = nil, explicit: String?, bundleIdentifier: String?
    ) -> String? {
        if let v = nonEmpty(infoPlist) { return v }
        if let v = nonEmpty(explicit) { return v }
        if let id = nonEmpty(bundleIdentifier), !isReleaseBundleIdentifier(id) { return id }
        return nil
    }

    public static func qualify(_ base: String, namespace: String?) -> String {
        guard let namespace, !namespace.isEmpty else { return base }
        return "\(base).dev.\(namespace)"
    }

    public static func names(namespace: String?) -> Names {
        Names(
            token: qualify("com.quasar.photon.token", namespace: namespace),
            credentials: qualify("com.quasar.photon.credentials", namespace: namespace),
            securityPolicy: qualify("com.quasar.photon.securitypolicy", namespace: namespace),
            deviceKey: qualify("com.quasar.photon.devicekey", namespace: namespace))
    }

    /// True when the Keychain is namespaced but the process still runs under the release bundle id,
    /// i.e. UserDefaults.standard is the REAL install's domain. Legacy defaults must then not be
    /// read, migrated or removed.
    static func sharesReleaseDefaults(namespace: String?, bundleIdentifier: String?) -> Bool {
        namespace != nil && isReleaseBundleIdentifier(bundleIdentifier)
    }

    #if PHOTON_DEV_TOOLS || DEBUG
    public static let active: String? =
        resolveNamespace(
            infoPlist: Bundle.main.object(forInfoDictionaryKey: infoPlistKey) as? String,
            explicit: ProcessInfo.processInfo.environment[environmentVariable],
            bundleIdentifier: Bundle.main.bundleIdentifier) ?? fallbackNamespace
    #else
    public static let active: String? = nil
    #endif

    /// The names this process uses.
    public static let activeNames = names(namespace: active)

    /// True when this process must leave the legacy UserDefaults alone (see above).
    static var bypassLegacyDefaults: Bool {
        sharesReleaseDefaults(namespace: active, bundleIdentifier: Bundle.main.bundleIdentifier)
    }
}

public enum Keychain {
    private static let service = KeychainNamespace.activeNames.token
    private static let credentialsService = KeychainNamespace.activeNames.credentials
    private static let securityPolicyService = KeychainNamespace.activeNames.securityPolicy
    private static let deviceKeyService = KeychainNamespace.activeNames.deviceKey

    /// The four service names the statics above actually hold. Test-visible so a self-test can
    /// prove the live statics resolve through `KeychainNamespace.activeNames`.
    static var liveServiceNames: KeychainNamespace.Names {
        .init(
            token: service, credentials: credentialsService, securityPolicy: securityPolicyService,
            deviceKey: deviceKeyService)
    }
    private static let deviceKeyAccount = "device_key"
    private static let legacyAccount = "bearer"

    private static let backingBox = Locked<SecItemBacking>(SecurityFrameworkBacking())

    /// Swapped out by tests to inject a fake vault (`SecItemBacking`); production always uses the
    /// real one. Not `private` so a bare-`swiftc`-compiled test file compiled alongside this
    /// source (the existing `KeychainSignOutTests.swift` convention — no `@testable import`) can
    /// reach it. Lock-guarded (see `Locked`) rather than a bare `static var`.
    static var backing: SecItemBacking {
        get { backingBox.get() }
        set { backingBox.set(newValue) }
    }

    public struct StoredToken: Codable, Equatable {
        public let accessToken: String
        public let expiresAtUnixMs: Int64?

        public init(accessToken: String, expiresAtUnixMs: Int64?) {
            self.accessToken = accessToken
            self.expiresAtUnixMs = expiresAtUnixMs
        }
    }

    public struct Credentials: Codable, Equatable {
        public let email: String
        public let password: String

        public init(email: String, password: String) {
            self.email = email
            self.password = password
        }
    }

    public struct SecurityPolicy: Codable, Equatable {
        public var allowsInsecureHTTP: Bool = false
        public var insecureHTTPAcknowledgedAt: Date?
        public var pinnedCertificate: PinnedCertificate?

        public init(
            allowsInsecureHTTP: Bool = false,
            insecureHTTPAcknowledgedAt: Date? = nil,
            pinnedCertificate: PinnedCertificate? = nil
        ) {
            self.allowsInsecureHTTP = allowsInsecureHTTP
            self.insecureHTTPAcknowledgedAt = insecureHTTPAcknowledgedAt
            self.pinnedCertificate = pinnedCertificate
        }

        public static let none = SecurityPolicy()
    }

    // --- sync API: ONE attempt, never retried, safe to call from @MainActor -------------------
    //
    // PR #155 review: `Thread.sleep`-based retry reachable from a synchronous @MainActor call site
    // (e.g. `PlayerRuntime.init` reading the security policy at app launch) blocks the main thread
    // for the retry's whole backoff window, and does so precisely when it is least likely to help —
    // a locked device returns `errSecInteractionNotAllowed` immediately and stays locked for the
    // rest of the app's foreground session, so retrying inline just adds a guaranteed-wasted stall
    // to a main-thread call. Every sync function below makes exactly one attempt. Retrying belongs
    // only on the `Async` facade below, which already runs off the main actor.

    @discardableResult
    public static func saveToken(_ token: StoredToken, server id: UUID) -> PersistenceFailure? {
        guard let data = try? JSONEncoder().encode(token),
              let json = String(data: data, encoding: .utf8) else { return .encodingFailed }
        return upsert(account: id.uuidString, token: json)
    }

    public static func loadToken(server id: UUID) -> StoredToken? {
        guard let stored = read(account: id.uuidString) else { return nil }
        if let token = try? JSONDecoder().decode(StoredToken.self, from: Data(stored.utf8)) {
            return token
        }
        return StoredToken(accessToken: stored, expiresAtUnixMs: nil)
    }

    @discardableResult
    public static func delete(server id: UUID) -> PersistenceFailure? {
        remove(account: id.uuidString)
    }

    @discardableResult
    public static func saveCredentials(_ credentials: Credentials, server id: UUID) -> PersistenceFailure? {
        guard let data = try? JSONEncoder().encode(credentials),
              let json = String(data: data, encoding: .utf8) else { return .encodingFailed }
        return upsert(account: id.uuidString, token: json, service: credentialsService)
    }

    public static func loadCredentials(server id: UUID) -> Credentials? {
        guard let json = read(account: id.uuidString, service: credentialsService),
              let creds = try? JSONDecoder().decode(Credentials.self, from: Data(json.utf8))
        else { return nil }
        return creds
    }

    @discardableResult
    public static func deleteCredentials(server id: UUID) -> PersistenceFailure? {
        remove(account: id.uuidString, service: credentialsService)
    }

    public static func hasSignIn(server id: UUID) -> Bool {
        loadToken(server: id) != nil || loadCredentials(server: id) != nil
    }

    @discardableResult
    public static func saveSecurityPolicy(_ policy: SecurityPolicy, server id: UUID) -> PersistenceFailure? {
        guard let data = try? JSONEncoder().encode(policy),
              let json = String(data: data, encoding: .utf8) else { return .encodingFailed }
        return upsert(account: id.uuidString, token: json, service: securityPolicyService)
    }

    public static func loadSecurityPolicy(server id: UUID) -> SecurityPolicy {
        guard let json = read(account: id.uuidString, service: securityPolicyService),
              let policy = try? JSONDecoder().decode(SecurityPolicy.self, from: Data(json.utf8))
        else { return .none }
        return policy
    }

    @discardableResult
    public static func deleteSecurityPolicy(server id: UUID) -> PersistenceFailure? {
        remove(account: id.uuidString, service: securityPolicyService)
    }

    // --- device_key (ACC-127) ------------------------------------------------------------------
    //
    // One app-wide item (not per server): the login body's `device_key` identifies this install,
    // not a server. It deliberately has no delete: sign-out must never rotate it (a rotated key
    // orphans the server-side `user_devices` row). Unlike the other items it is stored
    // AfterFirstUnlock rather than WhenUnlocked: iOS/tvOS can launch before first unlock or while
    // locked (prewarm, background launch) and the shells read it at init. `upsert`'s update path
    // re-asserts the class, so an item stored under another class is upgraded on the next write.
    // The vault uses a service per item kind, hence the dedicated service.

    static func loadDeviceKeyOutcome() -> ReadOutcome {
        readOutcome(account: deviceKeyAccount, service: deviceKeyService)
    }

    @discardableResult
    static func saveDeviceKey(_ key: String) -> PersistenceFailure? {
        upsert(
            account: deviceKeyAccount, token: key, service: deviceKeyService,
            accessible: kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly)
    }

    public static func loadLegacyToken() -> String? {
        read(account: legacyAccount)
    }

    /// The legacy item's full read outcome (`.found`/`.absent`/`.failed`) — see `ReadOutcome`'s
    /// doc comment. `ServerStore.migrateLegacySingleServerIfNeeded` uses this instead of
    /// `loadLegacyToken()` specifically so a locked/unavailable vault at the migrating launch
    /// cannot be mistaken for "there was never a legacy token to migrate".
    static func loadLegacyTokenOutcome() -> ReadOutcome {
        readOutcome(account: legacyAccount)
    }

    /// Callers must only invoke this after confirming the migration target actually persisted —
    /// see `ServerStore.migrateLegacySingleServerIfNeeded()`. Deleting the legacy item first and
    /// unconditionally would lose the token entirely if the per-server write then failed.
    @discardableResult
    public static func deleteLegacy() -> PersistenceFailure? {
        remove(account: legacyAccount)
    }

    // --- off-main-actor facade (NCR-09 item 3) -------------------------------------------------
    //
    // These wrap the sync functions above via `Keychain`'s dedicated queue, so a caller already in
    // an `async` context never blocks the main actor waiting on `securityd`. Writes (save/delete)
    // additionally retry a transient failure here — never on the sync path above, and never for a
    // read (see `withWriteRetry` below and PR #155's review).

    private static let queue = DispatchQueue(label: "com.quasar.photon.keychain", qos: .userInitiated)

    public static func loadTokenAsync(server id: UUID) async -> StoredToken? {
        await withCheckedContinuation { continuation in
            queue.async { continuation.resume(returning: loadToken(server: id)) }
        }
    }

    @discardableResult
    public static func saveTokenAsync(_ token: StoredToken, server id: UUID) async -> PersistenceFailure? {
        await withCheckedContinuation { continuation in
            queue.async { continuation.resume(returning: withWriteRetry { saveToken(token, server: id) }) }
        }
    }

    @discardableResult
    public static func deleteAsync(server id: UUID) async -> PersistenceFailure? {
        await withCheckedContinuation { continuation in
            queue.async { continuation.resume(returning: withWriteRetry { delete(server: id) }) }
        }
    }

    public static func loadCredentialsAsync(server id: UUID) async -> Credentials? {
        await withCheckedContinuation { continuation in
            queue.async { continuation.resume(returning: loadCredentials(server: id)) }
        }
    }

    @discardableResult
    public static func saveCredentialsAsync(_ credentials: Credentials, server id: UUID) async -> PersistenceFailure? {
        await withCheckedContinuation { continuation in
            queue.async {
                continuation.resume(returning: withWriteRetry { saveCredentials(credentials, server: id) })
            }
        }
    }

    @discardableResult
    public static func deleteCredentialsAsync(server id: UUID) async -> PersistenceFailure? {
        await withCheckedContinuation { continuation in
            queue.async { continuation.resume(returning: withWriteRetry { deleteCredentials(server: id) }) }
        }
    }

    public static func hasSignInAsync(server id: UUID) async -> Bool {
        await withCheckedContinuation { continuation in
            queue.async { continuation.resume(returning: hasSignIn(server: id)) }
        }
    }

    public static func loadSecurityPolicyAsync(server id: UUID) async -> SecurityPolicy {
        await withCheckedContinuation { continuation in
            queue.async { continuation.resume(returning: loadSecurityPolicy(server: id)) }
        }
    }

    @discardableResult
    public static func saveSecurityPolicyAsync(_ policy: SecurityPolicy, server id: UUID) async -> PersistenceFailure? {
        await withCheckedContinuation { continuation in
            queue.async {
                continuation.resume(returning: withWriteRetry { saveSecurityPolicy(policy, server: id) })
            }
        }
    }

    @discardableResult
    public static func deleteSecurityPolicyAsync(server id: UUID) async -> PersistenceFailure? {
        await withCheckedContinuation { continuation in
            queue.async {
                continuation.resume(returning: withWriteRetry { deleteSecurityPolicy(server: id) })
            }
        }
    }

    // --- OSStatus classification + write-only bounded retry (issue #33, PR #155 review) -------
    //
    // Transient: the vault itself is fine, but this attempt hit interaction-required-but-disallowed
    // or momentary unavailability — expected to clear without user action. Everything else
    // (auth failure, missing entitlement, ACL/disk problems, ...) is terminal: retrying will not
    // help. `errSecDuplicateItem` is neither — it is handled inline in `upsert` as "fall through
    // to update", never passed to `classify`/`isTransient`.
    //
    // Retrying lives at the `PersistenceFailure` level (`withWriteRetry`, used only by the write
    // half of the `Async` facade above), not at the raw-`OSStatus` level: a retry re-runs the whole
    // sync operation — including `upsert`'s add-then-maybe-update sequence — from scratch, which is
    // simpler to reason about than resuming mid-sequence. It is never applied to a read (a stale-
    // but-unlocked-soon vault read gains nothing from blocking the caller, and every read already
    // fails closed to "absent" on any error) and never applied on the sync path (see above).

    private static func isTransient(_ status: OSStatus) -> Bool {
        switch status {
        case errSecInteractionNotAllowed, errSecNotAvailable:
            return true
        default:
            return false
        }
    }

    private static func failure(for status: OSStatus) -> PersistenceFailure {
        isTransient(status) ? .transient(status: status) : .terminal(status: status)
    }

    /// Short bounded backoff, run only off the main actor (this is only ever called from inside
    /// `queue.async` in the `Async` facade above) so a locked/momentarily-unavailable vault gets a
    /// couple of chances without ever risking a main-thread stall.
    private static func withWriteRetry(maxAttempts: Int = 3, _ operation: () -> PersistenceFailure?) -> PersistenceFailure? {
        let backoffs: [TimeInterval] = [0.02, 0.06]
        var result = operation()
        var attempt = 1
        while attempt < maxAttempts, case .some(.transient) = result {
            Thread.sleep(forTimeInterval: backoffs[min(attempt - 1, backoffs.count - 1)])
            result = operation()
            attempt += 1
        }
        return result
    }

    @discardableResult
    private static func upsert(
        account: String,
        token: String,
        service: String = Keychain.service,
        accessible: CFString = kSecAttrAccessibleWhenUnlockedThisDeviceOnly
    ) -> PersistenceFailure? {
        let data = Data(token.utf8)
        let addQuery: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: service,
            kSecAttrAccount as String: account,
            kSecValueData as String: data,
            kSecAttrAccessible as String: accessible,
        ]
        let addStatus = backing.add(addQuery)
        if addStatus == errSecSuccess { return nil }
        guard addStatus == errSecDuplicateItem else { return failure(for: addStatus) }

        // Item already exists — update it in place. (The old behavior was an unconditional
        // delete-then-add, which is not atomic: a failed add after a successful delete would
        // leave the account with nothing stored.) The match query carries the same
        // `interactionNotAllowed` context as `read`/`remove` below — an update can trigger the
        // same OS auth prompt a copy-matching or delete can, and this must never block on one —
        // and the attributes re-assert `kSecAttrAccessible` rather than leaving it implicit, so
        // the update path can never silently leave an item under a different accessibility class
        // than the add path would have created it with.
        var matchQuery: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: service,
            kSecAttrAccount as String: account,
        ]
        #if !os(tvOS)
            let context = LAContext()
            context.interactionNotAllowed = true
            matchQuery[kSecUseAuthenticationContext as String] = context
        #endif
        let attributes: [String: Any] = [
            kSecValueData as String: data,
            kSecAttrAccessible as String: accessible,
        ]
        let updateStatus = backing.update(matchQuery, attributes: attributes)
        return updateStatus == errSecSuccess ? nil : failure(for: updateStatus)
    }

    /// A read's full outcome — unlike `read`, this distinguishes "genuinely nothing stored"
    /// (`.absent`, `errSecItemNotFound`) from "could not tell" (`.failed`, any other non-success
    /// status). `read`/`loadToken`/etc. collapse both into `nil` on purpose, because for a normal
    /// sign-in check "no token" and "could not check" both mean "show the login screen" — but the
    /// legacy-migration gate (`ServerStore.migrateLegacySingleServerIfNeeded`) needs the
    /// distinction: a locked-vault read failure must never be treated as "there was never a legacy
    /// token", or the one-time migration tracking gets cleared with no way to retry (PR #155
    /// re-review).
    enum ReadOutcome {
        case found(String)
        case absent
        case failed(PersistenceFailure)
    }

    private static func readOutcome(account: String, service: String = Keychain.service) -> ReadOutcome {
        var query: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: service,
            kSecAttrAccount as String: account,
            kSecReturnData as String: true,
            kSecMatchLimit as String: kSecMatchLimitOne,
        ]
        #if !os(tvOS)
            let context = LAContext()
            context.interactionNotAllowed = true
            query[kSecUseAuthenticationContext as String] = context
        #endif
        let (status, result) = backing.copyMatching(query)
        if status == errSecItemNotFound { return .absent }
        guard status == errSecSuccess,
              let data = result as? Data,
              let token = String(data: data, encoding: .utf8)
        else { return .failed(failure(for: status)) }
        return .found(token)
    }

    /// Collapses `readOutcome` to "no sign-in" on either `.absent` or `.failed` — the right
    /// default for every ordinary read (a locked vault must fail closed, same as no item at all;
    /// PR #31). Never retried (see the block comment above `isTransient`). Callers that need to
    /// tell "absent" and "failed" apart use `readOutcome` (or, for the legacy item specifically,
    /// `loadLegacyTokenOutcome`) directly.
    private static func read(account: String, service: String = Keychain.service) -> String? {
        if case let .found(token) = readOutcome(account: account, service: service) { return token }
        return nil
    }

    @discardableResult
    private static func remove(account: String, service: String = Keychain.service) -> PersistenceFailure? {
        var query: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: service,
            kSecAttrAccount as String: account,
        ]
        #if !os(tvOS)
            let context = LAContext()
            context.interactionNotAllowed = true
            query[kSecUseAuthenticationContext as String] = context
        #endif
        let status = backing.delete(query)
        if status == errSecSuccess || status == errSecItemNotFound { return nil }
        return failure(for: status)
    }
}
