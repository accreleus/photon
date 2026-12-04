import Foundation
import QuasarCore
#if canImport(QuasarPlayerKit)
import QuasarPlayerKit
#endif

/// Client-side library sections (plan Track C1). The contract now carries a real `kind` field
/// (`FfiAppKind`, PR #231) — `LibraryGrouping.classify` reads it directly (`.game` → `.games`,
/// `.desktop` → `.desktops`, `.launcher` → `.apps`) and falls back to the keyword heuristic only
/// for `.unknown`, i.e. a build that has never seen this `kind` value or a catalogue entry the
/// server has not classified. The web client's own `kind === "desktop"` grouping
/// (`librarySources.ts`) is the same idea, one level up (provider/manual/desktops rather than
/// games/apps/desktops); there is no web precedent for a `.games` bucket to mirror because the
/// web library page filters by kind instead of sectioning by it (`libraryGrid.ts`
/// `filterLibraryApps`), so `.launcher` → `.apps` here is this client's own call: a launcher
/// (Steam) is not itself a game.
enum AppSection: String, CaseIterable, Identifiable, Hashable {
    case games = "Games"
    case apps = "Apps"
    case desktops = "Desktops"

    var id: String { rawValue }
}

/// Pure, unit-testable grouping logic — no I/O, no UserDefaults, no SwiftUI. `LibraryView` wires
/// this to the persisted override map (`SectionOverrideStore`) and the live app list.
enum LibraryGrouping {
    private static let desktopKeywords = [
        "desktop", "remote desktop", "vnc", "rdp", "workstation", "terminal", "shell",
        "ubuntu", "xfce", "gnome", "kde", "windows desktop", "linux desktop",
    ]
    private static let gameKeywords = [
        "game", "steam", "unreal", "unity engine", "arena", "quest", "battle", "racer",
        "racing", "shooter", "rpg", "fps", "moba", "roguelike", "platformer", "adventure game",
    ]

    /// Classify one app: manual override first, else the wire `kind` when the build recognizes
    /// it, else (unknown/unrecognized `kind`) the case-insensitive name/description keyword
    /// heuristic, else `.apps` (ungroupable default, per plan).
    static func classify(app: LibraryApp, overrides: [String: AppSection] = [:]) -> AppSection {
        if let override = overrides[app.id] { return override }
        switch app.kind {
        case .game: return .games
        case .desktop: return .desktops
        case .launcher: return .apps
        case .unknown: return classifyByKeyword(app)
        }
    }

    /// The pre-`kind` fallback: a case-insensitive name/description keyword match. Only reached
    /// for `.unknown` `kind` values now — kept as its own function so `classify`'s switch reads as
    /// the real classification and this stays testable on its own.
    private static func classifyByKeyword(_ app: LibraryApp) -> AppSection {
        let haystack = (app.name + " " + app.description).lowercased()
        if desktopKeywords.contains(where: haystack.contains) { return .desktops }
        if gameKeywords.contains(where: haystack.contains) { return .games }
        return .apps
    }

    /// Group apps into `(section, apps)` pairs in `Games / Apps / Desktops` order, dropping
    /// empty sections. Each app's within-section relative order is preserved from the input.
    /// Callers should render a single flat grid (no section headers) when the result has at
    /// most one entry (plan: "single flat grid when only one section is non-empty").
    static func group(
        _ apps: [LibraryApp],
        overrides: [String: AppSection] = [:]
    ) -> [(section: AppSection, apps: [LibraryApp])] {
        var buckets: [AppSection: [LibraryApp]] = [:]
        for app in apps {
            buckets[classify(app: app, overrides: overrides), default: []].append(app)
        }
        return AppSection.allCases.compactMap { section in
            guard let items = buckets[section], !items.isEmpty else { return nil }
            return (section, items)
        }
    }
}

/// Persisted manual section overrides (plan: "manual override map persisted in UserDefaults"),
/// keyed by app id, global across servers (app ids are server-scoped but a collision here just
/// means a stale override from another server — harmless, since it only ever narrows a
/// heuristic guess).
enum SectionOverrideStore {
    private static let key = "quasar.librarySectionOverrides"

    static func load() -> [String: AppSection] {
        guard let raw = UserDefaults.standard.dictionary(forKey: key) as? [String: String] else {
            return [:]
        }
        return raw.compactMapValues { AppSection(rawValue: $0) }
    }

    /// Set (or clear, passing `nil`) the manual section for one app id.
    static func setOverride(_ section: AppSection?, forAppId appId: String) {
        var raw = (UserDefaults.standard.dictionary(forKey: key) as? [String: String]) ?? [:]
        if let section {
            raw[appId] = section.rawValue
        } else {
            raw.removeValue(forKey: appId)
        }
        UserDefaults.standard.set(raw, forKey: key)
    }
}
