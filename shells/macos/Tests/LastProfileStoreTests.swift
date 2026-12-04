import Foundation

@main
enum LastProfileStoreTests {
    static func main() {
        let suite = "photon-profile-test-\(UUID().uuidString)"
        let defaults = UserDefaults(suiteName: suite)!
        defer { defaults.removePersistentDomain(forName: suite) }
        let server = UUID()
        LastProfileStore.record(appId: "game", profileId: "high", server: server, account: "alice", codec: "h265", defaults: defaults)
        precondition(LastProfileStore.entry(forApp: "game", server: server, account: "alice", defaults: defaults)?.profileId == "high")
        precondition(LastProfileStore.entry(forApp: "game", server: server, account: "alice", defaults: defaults)?.codec == "h265")
        precondition(LastProfileStore.entry(forApp: "game", server: server, account: "bob", defaults: defaults) == nil)
        precondition(LastProfileStore.entry(forApp: "game", server: UUID(), account: "alice", defaults: defaults) == nil)
        precondition(LastProfileStore.entry(forApp: "other-game", server: server, account: "alice", defaults: defaults) == nil)
        LastProfileStore.record(appId: "game", profileId: nil, server: server, account: "alice", defaults: defaults)
        let explicitDefault = LastProfileStore.entry(forApp: "game", server: server, account: "alice", defaults: defaults)
        precondition(explicitDefault != nil && explicitDefault?.profileId == nil)
        precondition(LaunchProfileSelection.resolve(saved: explicitDefault, available: ["high"], recommended: "high") == nil)
        let stale = LastProfileEntry(appId: "game", profileId: "removed")
        precondition(LaunchProfileSelection.resolve(saved: stale, available: ["safe"], recommended: "safe") == "safe")
        precondition(LaunchProfileSelection.resolve(saved: stale, available: ["safe"], recommended: "ineligible") == nil)
        let valid = LastProfileEntry(appId: "game", profileId: "safe")
        precondition(LaunchProfileSelection.resolve(saved: valid, available: ["safe", "high"], recommended: "high") == "safe")
        print("==> LastProfileStoreTests: all checks passed")
    }
}
