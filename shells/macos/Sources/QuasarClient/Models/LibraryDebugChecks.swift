import Foundation
import QuasarCore
import QuasarPlayerKit

/// Stand-in for a unit test target on `LibraryGrouping`/`LibrarySearch` (the pure functions Track
/// C1 asks be unit-testable). `shells/macos/Package.swift` has no test target and adding one
/// would restructure the package beyond this change's scope (no `testTarget`, no
/// `.testTarget`-compatible layout for `QuasarClientCore.xcframework`'s binary target); this
/// runs the same assertions as a `XCTAssert` suite would, at debug-build launch, via `assert` —
/// which is compiled out entirely in release builds (`swiftc -O` disables `assert`), so this has
/// zero release-build cost.
///
/// If a proper `swift test` target is added later (Track E3's `shells/apple/QuasarKit` split is
/// the natural point — a library target can carry a `testTarget` cleanly), move these into
/// `XCTestCase`s and delete this file.
#if DEBUG
enum LibraryDebugChecks {
    static func runOnce() {
        checkClassifyKeywords()
        checkClassifyByWireKind()
        checkClassifyFallsBackToKeywordsOnlyForUnknownKind()
        checkGroupOrderingAndEmptySections()
        checkGroupSingleSectionIsFlat()
        checkOverrideWins()
        checkFuzzyPrefixMatch()
        checkIsSubsequence()
        checkFilterTextAndChips()
        checkFilterPerformanceBudgetOnLargeLibrary()
        checkContinuePlayingChipSignals()
    }

    /// Builds one fixture directly.
    ///
    /// It used to round-trip a JSON literal through `JSONDecoder` (SH-11), which only held while
    /// every call site's arguments happened to stay JSON-safe. A library item is a plain value the
    /// policy hands over now, so the fixture is just that value — nothing to decode, nothing to
    /// fail, and no fixture-shaped copy of a wire model to drift.
    // `.unknown` by default: the keyword-heuristic checks below classify by name/description
    // alone, and would silently stop exercising that path if the fixture's `kind` were ever
    // itself a recognized value (the switch in `LibraryGrouping.classify` would short-circuit
    // before reaching the keyword fallback).
    private static func app(
        _ id: String, _ name: String, _ description: String = "", kind: FfiAppKind = .unknown(value: "")
    ) -> LibraryApp {
        LibraryApp(
            id: id,
            name: name,
            description: description,
            coverUrl: nil,
            heroUrl: nil,
            advertisedStream: nil,
            favourite: false,
            kind: kind
        )
    }

    private static func checkClassifyKeywords() {
        let a1 = app("1", "Steam Racer")
        let a2 = app("2", "Remote Desktop")
        let a3 = app("3", "Notes")
        let a4 = app("4", "Notes", "An RPG-adjacent note taker")
        assert(LibraryGrouping.classify(app: a1) == .games)
        assert(LibraryGrouping.classify(app: a2) == .desktops)
        assert(LibraryGrouping.classify(app: a3) == .apps)
        assert(LibraryGrouping.classify(app: a4) == .games)
    }

    /// D8 fix: with a real `kind` on the wire, classification reads it directly and never
    /// consults the keyword heuristic, even when the name/description would have suggested a
    /// different bucket.
    private static func checkClassifyByWireKind() {
        assert(LibraryGrouping.classify(app: app("1", "Anything", kind: .game)) == .games)
        assert(LibraryGrouping.classify(app: app("2", "Anything", kind: .desktop)) == .desktops)
        // A launcher (Steam) is not itself a game — it lands in Apps.
        assert(LibraryGrouping.classify(app: app("3", "Steam", kind: .launcher)) == .apps)

        // The exact regression from the coordinator's observed capture (D8): "Games" contained
        // only Steam, and these six real games landed under "Apps" because the keyword heuristic
        // never matched their names. With `kind: .game` supplied, none may land outside Games.
        let regressionTitles = [
            "Diablo IV", "Hades", "Hades II", "No Man's Sky",
            "Warhammer 40,000: Space Marine", "Redout",
        ]
        let regressionApps = regressionTitles.enumerated().map { index, title in
            app("regression-\(index)", title, kind: .game)
        }
        for regressionApp in regressionApps {
            let section = LibraryGrouping.classify(app: regressionApp)
            assert(section == .games, "\(regressionApp.name) classified as \(section.rawValue), expected Games")
        }
        let groups = LibraryGrouping.group(regressionApps + [app("steam", "Steam", kind: .launcher)])
        assert(groups.first(where: { $0.section == .games })?.apps.count == regressionTitles.count)
        assert(groups.first(where: { $0.section == .apps })?.apps.map(\.id) == ["steam"])
    }

    /// The keyword heuristic is a fallback for `.unknown` only — never a second vote against a
    /// recognized `kind`.
    private static func checkClassifyFallsBackToKeywordsOnlyForUnknownKind() {
        // "Remote Desktop" would keyword-match `.desktops`, but an explicit `.game` kind wins.
        assert(LibraryGrouping.classify(app: app("1", "Remote Desktop", kind: .game)) == .games)
        // `.unknown` still falls back to the keyword heuristic.
        assert(LibraryGrouping.classify(app: app("2", "Remote Desktop", kind: .unknown(value: "widget"))) == .desktops)
    }

    private static func checkGroupOrderingAndEmptySections() {
        let apps = [app("1", "Steam Racer"), app("2", "Notes"), app("3", "Remote Desktop")]
        let groups = LibraryGrouping.group(apps)
        assert(groups.map(\.section) == [.games, .apps, .desktops])
        assert(groups[0].apps.map(\.id) == ["1"])
    }

    private static func checkGroupSingleSectionIsFlat() {
        let apps = [app("1", "Notes"), app("2", "Files")]
        let groups = LibraryGrouping.group(apps)
        assert(groups.count == 1, "single non-empty section should collapse callers to a flat grid")
    }

    private static func checkOverrideWins() {
        let a = app("1", "Steam Racer")
        assert(LibraryGrouping.classify(app: a, overrides: ["1": .apps]) == .apps)
    }

    private static func checkFuzzyPrefixMatch() {
        let apps = [app("1", "Portal"), app("2", "Portal 2"), app("3", "Half-Life")]
        let results = LibrarySearch.fuzzyPrefixMatch(query: "por", in: apps)
        assert(results.map(\.id) == ["1", "2"])
        assert(LibrarySearch.fuzzyPrefixMatch(query: "", in: apps).count == 3)
        assert(LibrarySearch.fuzzyPrefixMatch(query: "zzz", in: apps).isEmpty)
    }

    private static func checkIsSubsequence() {
        assert(LibrarySearch.isSubsequence("hl", of: "half-life"))
        assert(!LibrarySearch.isSubsequence("lh", of: "half-life"))
    }

    private static func checkFilterTextAndChips() {
        let apps = [app("1", "Portal"), app("2", "Portal 2"), app("3", "Half-Life")]
        // Text only.
        assert(LibrarySearch.filter(apps: apps, query: "portal", chips: []).map(\.id) == ["1", "2"])
        // A chip with an empty membership set excludes everything, even with no search text.
        assert(LibrarySearch.filter(apps: apps, query: "", chips: [.installed]).isEmpty)
        // Text AND chip both narrow — an app must satisfy both.
        let onlyOneInstalled = LibrarySearch.filter(
            apps: apps, query: "portal", chips: [.installed], installedIds: ["2"]
        )
        assert(onlyOneInstalled.map(\.id) == ["2"])
        // No chips selected: every text match passes regardless of membership sets.
        assert(LibrarySearch.filter(apps: apps, query: "", chips: []).count == 3)
    }

    /// NCR-10 (issue #62) story 2: "run filtering off the main actor for ≥500 items… assert the
    /// filter completes under a budget." `LibrarySearch.filter` itself is what
    /// `AppState.scheduleDisplayedAppsUpdate` hands to `Task.detached` — this measures exactly
    /// that call, synchronously, so a regression here is a regression there.
    private static func checkFilterPerformanceBudgetOnLargeLibrary() {
        let synthetic = (0..<2_000).map { i in
            app("app-\(i)", "Synthetic App \(i)", i.isMultiple(of: 7) ? "A racer" : "An office tool")
        }
        let installed = Set(synthetic.prefix(200).map(\.id))

        let clock = ContinuousClock()
        let elapsed = clock.measure {
            for query in ["", "synthetic", "app 199", "zzz-no-match"] {
                _ = LibrarySearch.filter(
                    apps: synthetic, query: query, chips: [.installed], installedIds: installed
                )
            }
        }
        // Four passes over 2,000 items should stay well under 200ms even on a loaded CI runner;
        // native `String.contains` on ~20-char strings is not the bottleneck a naive concern would
        // suggest, so this budget is generous on purpose — it exists to catch an accidental
        // quadratic blow-up (e.g. re-deriving a Set per element), not to chase microseconds.
        assert(elapsed < .milliseconds(200), "library filter over 2,000 items took \(elapsed)")
    }

    private static func checkContinuePlayingChipSignals() {
        let server = UUID()
        defer { UserDefaults.standard.removeObject(forKey: "quasar.continuePlaying.\(server.uuidString)") }

        ContinuePlayingStore.recordLaunch(appId: "old", server: server)
        assert(ContinuePlayingStore.installedAppIds(server: server) == ["old"])
        // 30 days ago is outside the default 7-day "recently played" window, but still
        // "installed" (all-time) — recordLaunch always stamps `Date()`, so exercise the window
        // directly rather than trying to backdate the entry.
        assert(
            ContinuePlayingStore.recentlyPlayedAppIds(
                server: server, now: Date().addingTimeInterval(31 * 24 * 60 * 60)
            ).isEmpty
        )
        assert(ContinuePlayingStore.recentlyPlayedAppIds(server: server).contains("old"))
    }
}
#endif
