import Foundation

/// One remembered launch profile choice for an app, for the one-interaction launch path (plan
/// Track C2). `profileId == nil` means the remembered choice was explicitly "server default" —
/// distinct from *no* remembered entry at all, which routes through the detail sheet instead.
struct TVLastProfileEntry: Codable, Equatable {
    let appId: String
    let profileId: String?
    var codec: String? = nil
}

/// Local stream-quality memory, scoped to server, account and game. Older server-only entries
/// are intentionally not migrated: their account cannot be established safely.
enum TVLastProfileStore {
    private static func key(server: UUID, account: String) -> String {
        "quasar.lastProfile.v2.\(server.uuidString).\(Data(account.utf8).base64EncodedString())"
    }

    /// Record the profile used to launch `appId` on `server` (nil = server default), replacing
    /// any prior entry for the same app.
    static func record(appId: String, profileId: String?, server: UUID, account: String, codec: String? = nil, defaults: UserDefaults = .standard) {
        var entries = loadAll(server: server, account: account, defaults: defaults)
        entries.removeAll { $0.appId == appId }
        entries.append(TVLastProfileEntry(appId: appId, profileId: profileId, codec: codec))
        save(entries, server: server, account: account, defaults: defaults)
    }

    /// The remembered entry for `appId` on `server`, or `nil` if this app has never been
    /// launched from this client (or this server) before.
    static func entry(forApp appId: String, server: UUID, account: String, defaults: UserDefaults = .standard) -> TVLastProfileEntry? {
        loadAll(server: server, account: account, defaults: defaults).first { $0.appId == appId }
    }

    private static func loadAll(server: UUID, account: String, defaults: UserDefaults = .standard) -> [TVLastProfileEntry] {
        guard let data = defaults.data(forKey: key(server: server, account: account)),
              let list = try? JSONDecoder().decode([TVLastProfileEntry].self, from: data)
        else { return [] }
        return list
    }

    private static func save(_ entries: [TVLastProfileEntry], server: UUID, account: String, defaults: UserDefaults = .standard) {
        guard let data = try? JSONEncoder().encode(entries) else { return }
        defaults.set(data, forKey: key(server: server, account: account))
    }
}

enum TVDefaultProfileStore {
    private static func key(server: UUID, account: String) -> String {
        "quasar.defaultProfile.v1.\(server.uuidString).\(Data(account.utf8).base64EncodedString())"
    }

    static func entry(server: UUID, account: String, defaults: UserDefaults = .standard) -> TVLastProfileEntry? {
        guard let data = defaults.data(forKey: key(server: server, account: account)) else { return nil }
        return try? JSONDecoder().decode(TVLastProfileEntry.self, from: data)
    }

    static func record(profileId: String?, server: UUID, account: String, codec: String?, defaults: UserDefaults = .standard) {
        let value = TVLastProfileEntry(appId: "*", profileId: profileId, codec: codec)
        if let data = try? JSONEncoder().encode(value) { defaults.set(data, forKey: key(server: server, account: account)) }
    }
}

/// A removed or newly ineligible saved profile must never be sent by quick launch.
enum TVLaunchProfileSelection {
    static func resolve(saved: TVLastProfileEntry?, available: Set<String>, recommended: String?) -> String? {
        if let saved {
            guard let id = saved.profileId else { return nil }
            if available.contains(id) { return id }
        }
        return recommended.flatMap { available.contains($0) ? $0 : nil }
    }
}
