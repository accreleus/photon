import Foundation

/// One remembered launch profile choice for an app, for the one-interaction launch path (plan
/// Track C2). `profileId == nil` means the remembered choice was explicitly "server default" —
/// distinct from *no* remembered entry at all, which routes through the detail sheet instead.
public struct LastProfileEntry: Codable, Equatable {
    public let appId: String
    public let profileId: String?
    public var codec: String? = nil

    public init(appId: String, profileId: String?, codec: String? = nil) {
        self.appId = appId
        self.profileId = profileId
        self.codec = codec
    }
}

/// Local stream-quality memory, scoped to server, account and game. Older entries are
/// intentionally not migrated: v1 (server-only) because its account cannot be established safely,
/// v2 because the detail sheet used to preselect the server's recommendation and every launch saved
/// it, so most v2 entries record a recommendation the user never chose and would pin it forever.
public enum LastProfileStore {
    private static func key(server: UUID, account: String) -> String {
        "quasar.lastProfile.v3.\(server.uuidString).\(Data(account.utf8).base64EncodedString())"
    }

    /// Record the profile used to launch `appId` on `server` (nil = server default), replacing
    /// any prior entry for the same app.
    public static func record(appId: String, profileId: String?, server: UUID, account: String, codec: String? = nil, defaults: UserDefaults = .standard) {
        var entries = loadAll(server: server, account: account, defaults: defaults)
        entries.removeAll { $0.appId == appId }
        entries.append(LastProfileEntry(appId: appId, profileId: profileId, codec: codec))
        save(entries, server: server, account: account, defaults: defaults)
    }

    /// The remembered entry for `appId` on `server`, or `nil` if this app has never been
    /// launched from this client (or this server) before.
    public static func entry(forApp appId: String, server: UUID, account: String, defaults: UserDefaults = .standard) -> LastProfileEntry? {
        loadAll(server: server, account: account, defaults: defaults).first { $0.appId == appId }
    }

    private static func loadAll(server: UUID, account: String, defaults: UserDefaults = .standard) -> [LastProfileEntry] {
        guard let data = defaults.data(forKey: key(server: server, account: account)),
              let list = try? JSONDecoder().decode([LastProfileEntry].self, from: data)
        else { return [] }
        return list
    }

    private static func save(_ entries: [LastProfileEntry], server: UUID, account: String, defaults: UserDefaults = .standard) {
        guard let data = try? JSONEncoder().encode(entries) else { return }
        defaults.set(data, forKey: key(server: server, account: account))
    }
}

/// A removed or newly ineligible saved profile must never be sent by quick launch.
public enum LaunchProfileSelection {
    public static func resolve(saved: LastProfileEntry?, available: Set<String>, recommended: String?) -> String? {
        if let saved {
            guard let id = saved.profileId else { return nil }
            if available.contains(id) { return id }
        }
        return recommended.flatMap { available.contains($0) ? $0 : nil }
    }
}
