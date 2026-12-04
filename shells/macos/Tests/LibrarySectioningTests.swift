import QuasarCore
#if canImport(QuasarPlayerKit)
import QuasarPlayerKit
#endif

/// Self-test for `LibraryGrouping.classify`/`.group` (D8: the "Games" section misclassifying
/// real games as "Apps"). No XCTest, same swiftc-compiled-executable + `precondition` pattern as
/// `SessionRungPresentationTests.swift` -- needs the `QuasarCore` module for `FfiAppKind` and
/// `QuasarPlayerKit`'s `LibraryApp` typealias/`FfiLibraryItem` initializer.
@main
enum LibrarySectioningTests {
    static func main() {
        testClassifyByWireKindWinsOverName()
        testUnknownKindFallsBackToKeywordHeuristic()
        testLauncherIsNotAGame()
        testOverrideWinsOverKind()
        testObservedRegressionSixGamesClassifyAsGames()
        testGroupOrderingAndEmptySections()
        print("==> LibrarySectioningTests: all checks passed")
    }

    private static func app(
        _ id: String, _ name: String, _ description: String = "", kind: FfiAppKind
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

    /// D8's fix: a real `kind` on the wire is authoritative, even when the name/description would
    /// have suggested a different bucket under the old keyword-only heuristic.
    private static func testClassifyByWireKindWinsOverName() {
        let a = app("1", "Remote Desktop", kind: .game)
        precondition(LibraryGrouping.classify(app: a) == .games)
        let b = app("2", "Space Marine Battle Racer", kind: .desktop)
        precondition(LibraryGrouping.classify(app: b) == .desktops)
    }

    /// The keyword heuristic survives, but only as the fallback for a `kind` this build does not
    /// recognize (`FfiAppKind.unknown`) -- e.g. a catalogue entry an older client has never seen.
    private static func testUnknownKindFallsBackToKeywordHeuristic() {
        let desktop = app("1", "Remote Desktop", kind: .unknown(value: "widget"))
        precondition(LibraryGrouping.classify(app: desktop) == .desktops)
        let game = app("2", "Steam Racer", kind: .unknown(value: "widget"))
        precondition(LibraryGrouping.classify(app: game) == .games)
        let plain = app("3", "Notes", kind: .unknown(value: "widget"))
        precondition(LibraryGrouping.classify(app: plain) == .apps)
    }

    /// A launcher (Steam) is not itself a game -- this client's own call, since the web client has
    /// no "Games" bucket to mirror (it filters by kind rather than sectioning by it).
    private static func testLauncherIsNotAGame() {
        let steam = app("1", "Steam", kind: .launcher)
        precondition(LibraryGrouping.classify(app: steam) == .apps)
    }

    private static func testOverrideWinsOverKind() {
        let a = app("1", "Diablo IV", kind: .game)
        precondition(LibraryGrouping.classify(app: a, overrides: ["1": .apps]) == .apps)
    }

    /// The exact regression the coordinator observed on the running build (D8): "Games" contained
    /// only Steam, and these six real games landed under "Apps" because their names never matched
    /// the keyword list. With `kind: .game` supplied (as PR #231's wire contract now sends), none
    /// of the six may land outside "Games", and Steam (a launcher) must land in "Apps".
    private static func testObservedRegressionSixGamesClassifyAsGames() {
        let titles = [
            "Diablo IV", "Hades", "Hades II", "No Man's Sky",
            "Warhammer 40,000: Space Marine", "Redout",
        ]
        let games = titles.enumerated().map { index, title in app("game-\(index)", title, kind: .game) }
        for g in games {
            let section = LibraryGrouping.classify(app: g)
            precondition(section == .games, "\(g.name) classified as \(section.rawValue), expected Games")
        }
        let steam = app("steam", "Steam", kind: .launcher)
        let groups = LibraryGrouping.group(games + [steam])
        let gamesGroup = groups.first { $0.section == .games }
        let appsGroup = groups.first { $0.section == .apps }
        precondition(gamesGroup?.apps.count == titles.count)
        precondition(appsGroup?.apps.map(\.id) == ["steam"])
    }

    private static func testGroupOrderingAndEmptySections() {
        let apps = [
            app("1", "Diablo IV", kind: .game),
            app("2", "Notes", kind: .launcher),
            app("3", "Ubuntu Desktop", kind: .desktop),
        ]
        let groups = LibraryGrouping.group(apps)
        precondition(groups.map(\.section) == [.games, .apps, .desktops])
        precondition(groups[0].apps.map(\.id) == ["1"])
    }
}
