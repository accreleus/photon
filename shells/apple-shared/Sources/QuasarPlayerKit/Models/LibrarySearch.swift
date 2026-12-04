import Foundation

/// v3 filter chips over the library (NCR-10, issue #62 story 2), rendered as `console-v3.css`
/// `.chip` pills in `LibraryView`. `id`/`title` are separate: `title` is the user-facing label
/// (kept exactly as specced — "Installed"), `id` is the stable identity `Set<LibraryFilterChip>`
/// and `ForEach` key on.
public enum LibraryFilterChip: String, CaseIterable, Identifiable, Hashable {
    /// Proxy for "installed": the contract has no server-side install/ownership flag for a
    /// cloud-streamed app, so this reads the local `ContinuePlayingStore` — "launched from this
    /// client, on this server, at least once" — the closest available signal. Revisit if/when the
    /// library contract grows a real ownership field.
    case installed
    /// Local launch history within the last 7 days (`ContinuePlayingStore`), narrower than
    /// `.installed`'s all-time membership.
    case recentlyPlayed
    /// The device has an eligible, recommended stream profile *and* the app advertises a stream
    /// to launch. Profile eligibility is account/device-wide in the current contract, not
    /// per-app — see `AppState.eligibleAtRecommendedAppIds`.
    case eligibleAtRecommended

    public var id: String { rawValue }

    public var title: String {
        switch self {
        case .installed: return "Installed"
        case .recentlyPlayed: return "Recently Played"
        case .eligibleAtRecommended: return "Eligible"
        }
    }
}

/// Pure search helpers for the library. No I/O — used by the restyled search field/filter chips
/// (via `AppState.displayedApps`) and the ⌘K quick launcher's type-ahead.
public enum LibrarySearch {
    /// Search text + filter chips over `apps`, in one pass. Pure and I/O-free by design: the
    /// caller resolves "installed"/"recently played"/"eligible" id-set membership from whatever
    /// local store or state backs it (`AppState.scheduleDisplayedAppsUpdate`) and hands the sets
    /// in, so this stays cheap to call off the main actor and cheap to unit-test with synthetic
    /// libraries (see `LibraryDebugChecks.checkFilterPerformanceBudget`).
    public static func filter(
        apps: [LibraryApp],
        query: String,
        chips: Set<LibraryFilterChip>,
        recentlyPlayedIds: Set<String> = [],
        installedIds: Set<String> = [],
        eligibleIds: Set<String> = []
    ) -> [LibraryApp] {
        let q = query.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        return apps.filter { app in
            if !q.isEmpty,
               !app.name.lowercased().contains(q), !app.description.lowercased().contains(q) {
                return false
            }
            if chips.contains(.installed), !installedIds.contains(app.id) { return false }
            if chips.contains(.recentlyPlayed), !recentlyPlayedIds.contains(app.id) { return false }
            if chips.contains(.eligibleAtRecommended), !eligibleIds.contains(app.id) { return false }
            return true
        }
    }
    /// Fuzzy prefix match over app names, case-insensitive: exact-prefix matches rank first,
    /// then substring matches, then loose subsequence matches (e.g. "qcr" matches "Quasar Core
    /// Racer"); everything else is excluded. Empty query returns `apps` unchanged.
    public static func fuzzyPrefixMatch(query: String, in apps: [LibraryApp]) -> [LibraryApp] {
        let q = query.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        guard !q.isEmpty else { return apps }

        func rank(_ name: String) -> Int? {
            let n = name.lowercased()
            if n.hasPrefix(q) { return 0 }
            if n.contains(q) { return 1 }
            if isSubsequence(q, of: n) { return 2 }
            return nil
        }

        return apps
            .compactMap { app -> (LibraryApp, Int)? in
                guard let r = rank(app.name) else { return nil }
                return (app, r)
            }
            .sorted { lhs, rhs in
                lhs.1 == rhs.1 ? lhs.0.name < rhs.0.name : lhs.1 < rhs.1
            }
            .map(\.0)
    }

    /// True when every character of `needle` appears in `haystack`, in order (not necessarily
    /// contiguous).
    public static func isSubsequence(_ needle: String, of haystack: String) -> Bool {
        var hIt = haystack.makeIterator()
        for ch in needle {
            var found = false
            while let h = hIt.next() {
                if h == ch { found = true; break }
            }
            if !found { return false }
        }
        return true
    }
}
