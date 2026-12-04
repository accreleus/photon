import Foundation

/// One recorded launch, for the local "Continue playing" rail (plan Track C1 — **interim: local
/// history only**; upgrade to server truth once `GET /v1/sessions` lands, plan Track A step 4).
public struct ContinuePlayingEntry: Codable, Equatable {
    public let appId: String
    public let playedAt: Date
}

/// Local last-played history, persisted to `UserDefaults` per server (spec key includes the
/// server id — history from one control plane shouldn't bleed into another's library). Recorded
/// on every successful launch; capped to the 10 most recent, most-recent-first.
///
/// SERVER-TRUTH HOOK (A4): once `GET /v1/sessions` (list, with history) lands, replace
/// `AppState.continuePlaying`'s read of `ContinuePlayingStore.load` with a query against that
/// endpoint and retire the local persistence here — the recording call site
/// (`AppState.performLaunch`) can be deleted at the same time.
public enum ContinuePlayingStore {
    private static let cap = 10

    private static func key(server: UUID) -> String {
        "quasar.continuePlaying.\(server.uuidString)"
    }

    /// Record a successful launch of `appId` on `server`, most-recent-first, capped at 10.
    public static func recordLaunch(appId: String, server: UUID) {
        var entries = load(server: server)
        entries.removeAll { $0.appId == appId }
        entries.insert(ContinuePlayingEntry(appId: appId, playedAt: Date()), at: 0)
        if entries.count > cap {
            entries = Array(entries.prefix(cap))
        }
        save(entries, server: server)
    }

    /// The persisted history for `server`, most-recent-first.
    public static func load(server: UUID) -> [ContinuePlayingEntry] {
        guard let data = UserDefaults.standard.data(forKey: key(server: server)),
              let list = try? JSONDecoder().decode([ContinuePlayingEntry].self, from: data)
        else { return [] }
        return list
    }

    /// App ids this device has launched from `server` at all, all-time (bounded by `cap`) — the
    /// "Installed" filter chip's proxy (`LibraryFilterChip.installed`; see its doc comment for why
    /// this is the closest signal the contract offers).
    public static func installedAppIds(server: UUID) -> Set<String> {
        Set(load(server: server).map(\.appId))
    }

    /// App ids launched from `server` within the last `within` seconds of `now` — the "Recently
    /// Played" filter chip (`LibraryFilterChip.recentlyPlayed`), narrower than `installedAppIds`.
    public static func recentlyPlayedAppIds(
        server: UUID, within: TimeInterval = 7 * 24 * 60 * 60, now: Date = Date()
    ) -> Set<String> {
        Set(load(server: server).filter { now.timeIntervalSince($0.playedAt) <= within }.map(\.appId))
    }

    private static func save(_ entries: [ContinuePlayingEntry], server: UUID) {
        guard let data = try? JSONEncoder().encode(entries) else { return }
        UserDefaults.standard.set(data, forKey: key(server: server))
    }
}
