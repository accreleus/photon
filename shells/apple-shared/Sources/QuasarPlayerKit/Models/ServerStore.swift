import Foundation

/// One control-plane endpoint the user has added (spec §3.2 — multi-control-plane server
/// switcher). The credential itself lives in the Keychain keyed by `id` (never here); this
/// record is non-secret and persists in `UserDefaults` as JSON.
public struct ServerEntry: Codable, Identifiable, Equatable {
    public let id: UUID
    public var name: String
    /// Control-plane base URL, normalized (no trailing slash).
    public var url: String
    public var lastUsedAt: Date?
    /// Per-server version-handshake state from the last login (`min_client_version` /
    /// `latest_client_version`, spec §2.5 — a server may be older/newer than another; the
    /// Phase-4 hard-gate/soft-warn decision is made per server from these).
    public var minClientVersion: String?
    public var latestClientVersion: String?
    // NOTE: the SH-01 HTTP acknowledgement and SH-06 certificate pin used to live here as
    // `allowsInsecureHTTP`/`insecureHTTPAcknowledgedAt`/`pinnedCertificate`. PR #84 review moved
    // both into the Keychain (`Keychain.SecurityPolicy`, `ServerStore.securityPolicy(for:)`) since
    // this struct round-trips through plain-JSON `UserDefaults`, which any user-level process can
    // rewrite — silently defeating both controls. Look them up via `ServerStore` instead of a
    // stored property on this struct.

    public init(id: UUID = UUID(), name: String, url: String) {
        self.id = id
        self.name = name
        self.url = Self.normalize(url)
    }

    public static func normalize(_ url: String) -> String {
        let trimmed = url.trimmingCharacters(in: .whitespacesAndNewlines)
        return trimmed.hasSuffix("/") ? String(trimmed.dropLast()) : trimmed
    }
}

/// The persisted server list + which one is active (spec §3.2). Exactly one server is active at a
/// time and drives the library/launch session; switching is an explicit user action handled by
/// `AppState.switchServer` (which also tears down any live session).
@MainActor
public final class ServerStore: ObservableObject {
    private static let serversKey = "quasar.servers"
    private static let activeKey = "quasar.activeServer"
    /// Pre-switcher single-URL key (`Settings.serverURL`), read once for migration.
    private static let legacyURLKey = "quasar.serverURL"

    @Published public private(set) var servers: [ServerEntry] = []
    @Published public private(set) var activeServerId: UUID?

    /// The `UserDefaults` this store reads/writes the server list and the pre-switcher legacy URL
    /// from. Always `.standard` in production; injectable so a test can drive the real migration
    /// logic (`migrateLegacySingleServerIfNeeded`) against an isolated suite instead of either
    /// touching the real `.standard` domain or re-implementing the migration by hand (PR #155
    /// review). Does NOT affect `migrateExperimentalBundleDefaultsIfNeeded`, which reads a
    /// different, hardcoded bundle-identifier suite by design (a one-time cross-identity migration,
    /// not something a test needs to control).
    private let defaults: UserDefaults

    public var active: ServerEntry? {
        guard let id = activeServerId else { return nil }
        return servers.first { $0.id == id }
    }

    public init(defaults: UserDefaults = .standard) {
        self.defaults = defaults
        load()
        migrateExperimentalBundleDefaultsIfNeeded()
        migrateLegacySingleServerIfNeeded()
    }

    // --- mutations (all persist) -----------------------------------------------------------

    public func add(_ entry: ServerEntry) {
        servers.append(entry)
        if activeServerId == nil { activeServerId = entry.id }
        save()
    }

    public func update(_ entry: ServerEntry) {
        guard let i = servers.firstIndex(where: { $0.id == entry.id }) else { return }
        servers[i] = entry
        save()
    }

    /// Remove a server and its Keychain items (token, credentials, and security policy). If it
    /// was active, the first remaining server becomes active (or none — the UI then shows
    /// onboarding).
    ///
    /// - Returns: `true` only if every one of the three Keychain deletes succeeded. The server
    ///   entry itself is always removed from the list either way — a Keychain failure here must
    ///   not leave a server the player asked to remove still showing in the switcher — but PR #155
    ///   review flagged that the three deletes' results were dropped entirely, so a leftover token/
    ///   credential/policy item (locked vault, transient failure) went unreported. Callers that
    ///   care can check this; every current caller still just discards it, unchanged.
    @discardableResult
    public func remove(id: UUID) -> Bool {
        let remaining = servers.filter { $0.id != id }
        activeServerId = Self.activeServerId(afterRemoving: id, current: activeServerId, remaining: remaining)
        servers = remaining
        let tokenDeleted = Keychain.delete(server: id) == nil
        let credentialsDeleted = Keychain.deleteCredentials(server: id) == nil
        let policyDeleted = Keychain.deleteSecurityPolicy(server: id) == nil
        save()
        return tokenDeleted && credentialsDeleted && policyDeleted
    }

    public func move(fromOffsets: IndexSet, toOffset: Int) {
        servers.move(fromOffsets: fromOffsets, toOffset: toOffset)
        save()
    }

    public func setActive(_ id: UUID) {
        guard servers.contains(where: { $0.id == id }) else { return }
        activeServerId = id
        touch(id: id)
        save()
    }

    /// Record the last-login handshake advisories + last-used stamp for a server (spec §2.5).
    public func recordLogin(id: UUID, minClientVersion: String?, latestClientVersion: String?) {
        guard let i = servers.firstIndex(where: { $0.id == id }) else { return }
        servers[i].minClientVersion = minClientVersion
        servers[i].latestClientVersion = latestClientVersion
        servers[i].lastUsedAt = Date()
        save()
    }

    /// The server's security policy (SH-01 HTTP acknowledgement + SH-06 certificate pin),
    /// Keychain-backed (see `Keychain.SecurityPolicy`'s doc comment for why). `.none` for a
    /// server with no stored policy item — never assume acknowledgement/trust for an unknown id.
    public func securityPolicy(for id: UUID) -> Keychain.SecurityPolicy {
        Keychain.loadSecurityPolicy(server: id)
    }

    /// The active server's security policy, or `.none` when there is no active server.
    public var activeSecurityPolicy: Keychain.SecurityPolicy {
        guard let id = activeServerId else { return .none }
        return securityPolicy(for: id)
    }

    /// Persist the player's explicit, one-time LAN-only HTTP acknowledgement for a server
    /// (SH-01). There is no corresponding blanket/global setting — this always targets one
    /// server, and reverting it (e.g. by removing the server) requires re-acknowledging.
    ///
    /// - Returns: `false` if the Keychain write itself failed (e.g. the Keychain is locked or
    ///   unavailable). The security posture still fails closed either way — a server whose policy
    ///   never actually saved reads back as `.none` (HTTP refused) on the next lookup, same as a
    ///   server that was never acknowledged — but PR #84 review flagged that the caller silently
    ///   discarded this result, so the UI could report success when the write never landed.
    ///   Callers must check this and surface a failure instead of assuming success.
    @discardableResult
    public func acknowledgeInsecureHTTP(id: UUID) -> Bool {
        var policy = Keychain.loadSecurityPolicy(server: id)
        policy.allowsInsecureHTTP = true
        policy.insecureHTTPAcknowledgedAt = Date()
        let saved = Keychain.saveSecurityPolicy(policy, server: id) == nil
        objectWillChange.send()
        return saved
    }

    /// Persist (or clear, passing `nil`) the certificate the player explicitly trusted for a
    /// server (SH-06), from the add-server "trust this certificate" flow.
    ///
    /// - Returns: `false` if the Keychain write itself failed — see `acknowledgeInsecureHTTP`'s
    ///   doc comment; the same "fails closed but must not silently report success" reasoning
    ///   applies here (a pin that didn't actually save reads back as no pin, so the server would
    ///   simply fail cert validation on the next connection rather than trust the wrong thing —
    ///   but the player still needs to know the "Trust this certificate" action didn't take).
    @discardableResult
    public func setPinnedCertificate(_ pin: PinnedCertificate?, id: UUID) -> Bool {
        var policy = Keychain.loadSecurityPolicy(server: id)
        policy.pinnedCertificate = pin
        let saved = Keychain.saveSecurityPolicy(policy, server: id) == nil
        objectWillChange.send()
        return saved
    }

    // --- off-main-actor facade (NCR-09 item 3) ------------------------------------------------
    //
    // These wrap the same Keychain reads/writes above via `Keychain`'s dedicated queue (see its
    // "off-main-actor facade" section) so a caller that is already in an `async` context — the
    // add-server flow, a server switch — never blocks the main actor waiting on `securityd`. The
    // synchronous versions above stay in place for the few call sites that must read the policy
    // synchronously (constructing a `PlayerRuntime` at `AppState.init`, before the first frame).

    public func securityPolicyAsync(for id: UUID) async -> Keychain.SecurityPolicy {
        await Keychain.loadSecurityPolicyAsync(server: id)
    }

    @discardableResult
    public func acknowledgeInsecureHTTPAsync(id: UUID) async -> Bool {
        var policy = await Keychain.loadSecurityPolicyAsync(server: id)
        policy.allowsInsecureHTTP = true
        policy.insecureHTTPAcknowledgedAt = Date()
        let saved = await Keychain.saveSecurityPolicyAsync(policy, server: id) == nil
        objectWillChange.send()
        return saved
    }

    @discardableResult
    public func setPinnedCertificateAsync(_ pin: PinnedCertificate?, id: UUID) async -> Bool {
        var policy = await Keychain.loadSecurityPolicyAsync(server: id)
        policy.pinnedCertificate = pin
        let saved = await Keychain.saveSecurityPolicyAsync(policy, server: id) == nil
        objectWillChange.send()
        return saved
    }

    /// Async counterpart to `remove(id:)`'s Keychain cleanup, for callers already off the main
    /// thread's synchronous path. The list mutation itself stays synchronous — `@Published`
    /// writes must happen on the main actor and are cheap; only the Keychain I/O is dispatched.
    ///
    /// The active server is promoted *before* the list changes and before the Keychain awaits
    /// (PR #304 review). Promoting it afterwards left a window, as long as three Keychain deletes,
    /// in which `active` was `nil` while other servers remained: the iOS route read that as "no
    /// server", flashed onboarding, and closed the play screen.
    public func removeAsync(id: UUID) async {
        let remaining = servers.filter { $0.id != id }
        activeServerId = Self.activeServerId(afterRemoving: id, current: activeServerId, remaining: remaining)
        servers = remaining
        async let deleteToken = Keychain.deleteAsync(server: id)
        async let deleteCreds = Keychain.deleteCredentialsAsync(server: id)
        async let deletePolicy = Keychain.deleteSecurityPolicyAsync(server: id)
        _ = await (deleteToken, deleteCreds, deletePolicy)
        save()
    }

    /// Which server is active once `removed` is gone: the current one if it survives, otherwise
    /// the first remaining server, otherwise none (the UI then shows onboarding). Pure, so the
    /// removal paths can set it before mutating the list.
    nonisolated static func activeServerId(afterRemoving removed: UUID, current: UUID?, remaining: [ServerEntry]) -> UUID? {
        guard current == removed else { return current }
        return remaining.first?.id
    }

    private func touch(id: UUID) {
        guard let i = servers.firstIndex(where: { $0.id == id }) else { return }
        servers[i].lastUsedAt = Date()
    }

    // --- persistence -------------------------------------------------------------------------

    private func load() {
        if let data = defaults.data(forKey: Self.serversKey),
           let list = try? JSONDecoder().decode([ServerEntry].self, from: data) {
            servers = list
        }
        if let raw = defaults.string(forKey: Self.activeKey), let id = UUID(uuidString: raw),
           servers.contains(where: { $0.id == id }) {
            activeServerId = id
        } else {
            activeServerId = servers.first?.id
        }
    }

    private func save() {
        if let data = try? JSONEncoder().encode(servers) {
            defaults.set(data, forKey: Self.serversKey)
        }
        defaults.set(activeServerId?.uuidString, forKey: Self.activeKey)
    }

    /// Preserve the non-secret saved-server list while moving from the stale experimental
    /// `com.quasar.client` identity to Photon. Credentials intentionally do not migrate across
    /// the Keychain ACL boundary; the user signs in once under Photon's stable identity.
    private func migrateExperimentalBundleDefaultsIfNeeded() {
        guard servers.isEmpty,
              let legacy = UserDefaults(suiteName: "com.quasar.client"),
              let data = legacy.data(forKey: Self.serversKey),
              let list = try? JSONDecoder().decode([ServerEntry].self, from: data),
              !list.isEmpty
        else { return }

        servers = list
        if let raw = legacy.string(forKey: Self.activeKey),
           let id = UUID(uuidString: raw),
           list.contains(where: { $0.id == id }) {
            activeServerId = id
        } else {
            activeServerId = list.first?.id
        }
        save()
    }

    /// One-time migration from the pre-switcher shape: the single `quasar.serverURL` string
    /// becomes the first server entry, and the legacy single Keychain token moves to that
    /// entry's per-server item. A fresh install (no legacy URL) starts with an empty list and
    /// the add-server onboarding flow.
    ///
    /// PR #155 review: the previous version cleared `legacyURLKey` unconditionally after the token
    /// migration attempt, regardless of whether `Keychain.saveToken` actually succeeded. Once
    /// cleared, this whole function becomes a no-op forever (its only trigger is a non-empty
    /// `legacyURLKey`) — so a transient Keychain failure at exactly this moment orphaned the
    /// legacy token permanently and left the new entry with nothing to sign in with, which reads
    /// to the player as a silent, unrecoverable sign-out. `legacyURLKey` now stays set until the
    /// token migration actually lands, and a later launch retries just that leftover step against
    /// the *same* entry (matched by URL) instead of creating a duplicate "Default" server.
    ///
    /// PR #155 re-review: `Keychain.loadLegacyToken()` fails closed to `nil` on ANY read error,
    /// not just genuine absence — so treating `nil` as "nothing to migrate" meant a locked/
    /// unavailable vault at exactly the migrating launch cleared `legacyURLKey` permanently while
    /// the legacy token was still sitting there, unreachable, forever. This now reads
    /// `Keychain.loadLegacyTokenOutcome()` instead, which distinguishes `.absent` (genuinely
    /// nothing to migrate — safe to stop tracking) from `.failed` (could not tell — must retry).
    /// A `.failed` read on the very first launch (`servers.isEmpty`) additionally defers creating
    /// the entry itself: creating it half-migrated would leave no way to tell "entry exists, token
    /// still needs migrating" apart from "entry exists, migration already finished" without the
    /// URL key, so the whole first launch's migration is retried as a unit instead.
    private func migrateLegacySingleServerIfNeeded() {
        guard let legacyURL = defaults.string(forKey: Self.legacyURLKey), !legacyURL.isEmpty else {
            return
        }

        if servers.isEmpty {
            switch Keychain.loadLegacyTokenOutcome() {
            case .failed:
                return // legacyURLKey stays set; retry the whole thing (entry + token) next launch
            case .absent:
                createLegacyEntry(url: legacyURL, token: nil)
            case let .found(token):
                createLegacyEntry(url: legacyURL, token: token)
            }
            return
        }

        guard let existing = servers.first(where: { $0.url == legacyURL }) else {
            // The entry this URL would have produced is gone (renamed or removed since) — there is
            // nothing sensible left to retry into. Stop tracking the migration.
            defaults.removeObject(forKey: Self.legacyURLKey)
            return
        }
        // A previous launch already created the entry but the legacy token failed to persist into
        // it — finish that leftover step without creating a second "Default" entry.
        finishLegacyTokenMigration(into: existing.id)
    }

    /// First-launch path: the entry did not exist yet, and the legacy-token read gave a
    /// definitive answer (`token` is `nil` only for a confirmed-absent legacy item, never for a
    /// failed read — callers must not call this for `.failed`).
    private func createLegacyEntry(url: String, token: String?) {
        let created = ServerEntry(name: "Default", url: url)
        servers = [created]
        activeServerId = created.id
        save()
        guard let token else {
            // Confirmed nothing to migrate — the entry is done, so the URL no longer needs
            // tracking either.
            defaults.removeObject(forKey: Self.legacyURLKey)
            return
        }
        migrateLegacyToken(token, into: created.id)
    }

    /// Retry path: the entry already exists from an earlier launch; re-reads the legacy item
    /// (rather than assuming it is still there) since this can itself run again after another
    /// failed read.
    private func finishLegacyTokenMigration(into entryId: UUID) {
        switch Keychain.loadLegacyTokenOutcome() {
        case .failed:
            return // legacyURLKey stays set; retry again next launch
        case .absent:
            defaults.removeObject(forKey: Self.legacyURLKey)
        case let .found(token):
            migrateLegacyToken(token, into: entryId)
        }
    }

    /// The pre-switcher item carried no expiry, so there is none to migrate; the next sign-in
    /// writes one. Only remove the legacy item and stop tracking the URL once the per-server write
    /// actually landed — clearing either unconditionally would lose the token (or the ability to
    /// retry) if the new write failed.
    private func migrateLegacyToken(_ token: String, into entryId: UUID) {
        if Keychain.saveToken(.init(accessToken: token, expiresAtUnixMs: nil), server: entryId) == nil {
            Keychain.deleteLegacy()
            defaults.removeObject(forKey: Self.legacyURLKey)
        }
    }
}
