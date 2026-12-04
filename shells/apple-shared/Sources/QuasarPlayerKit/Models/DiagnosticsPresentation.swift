import Foundation
import QuasarCore

/// Pure presentation over the FFI diagnostic bundle (NCR-15): what `DiagnosticsView` shows before
/// anything is exported. `FfiDiagnosticBundle.json` is one document; this splits it back out by
/// section so a player can expand one at a time, pretty-printed on its own, without re-reading the
/// whole thing.
public struct DiagnosticsSectionRow: Equatable, Identifiable {
    public var id: String { name }
    /// The section's raw name, exactly as it appears as a key in the root JSON document
    /// (`"engine_log"`, not `"Engine Log"`) -- kept alongside `title` so a section can always be
    /// re-located in the parsed root even if `title` ever diverges cosmetically.
    public let name: String
    public let title: String
    public let itemCount: UInt64
    public let redactions: UInt64
    /// This section's own slice of the document, pretty-printed on its own. `nil` only if the
    /// bundle's JSON failed to parse at all (never happens against a real bundle; guards a shell
    /// that somehow got handed a malformed one rather than force-unwrapping).
    public let prettyJSON: String?

    public init(name: String, title: String, itemCount: UInt64, redactions: UInt64, prettyJSON: String?) {
        self.name = name
        self.title = title
        self.itemCount = itemCount
        self.redactions = redactions
        self.prettyJSON = prettyJSON
    }
}

public struct DiagnosticsPresentation: Equatable {
    /// "N items, M values redacted" -- shown before the player expands anything, so the summary
    /// alone is enough to judge whether there is anything sensitive-looking in here at all.
    public let summaryLine: String
    public let sections: [DiagnosticsSectionRow]

    public init(summaryLine: String, sections: [DiagnosticsSectionRow]) {
        self.summaryLine = summaryLine
        self.sections = sections
    }

    public static func from(_ bundle: FfiDiagnosticBundle) -> DiagnosticsPresentation {
        let root = parseRoot(bundle.json)
        let rows = bundle.sections.map { section in
            DiagnosticsSectionRow(
                name: section.name,
                title: title(for: section.name),
                itemCount: section.itemCount,
                redactions: section.redactions,
                prettyJSON: root.flatMap { prettyJSON(for: $0[section.name]) }
            )
        }
        let totalItems = bundle.sections.reduce(UInt64(0)) { $0 + $1.itemCount }
        let totalRedactions = bundle.sections.reduce(UInt64(0)) { $0 + $1.redactions }
        return DiagnosticsPresentation(
            summaryLine: summaryLine(items: totalItems, redactions: totalRedactions),
            sections: rows
        )
    }

    public static func summaryLine(items: UInt64, redactions: UInt64) -> String {
        "\(items) item\(items == 1 ? "" : "s"), \(redactions) value\(redactions == 1 ? "" : "s") redacted"
    }

    private static func parseRoot(_ json: String) -> [String: Any]? {
        guard let data = json.data(using: .utf8) else { return nil }
        return try? JSONSerialization.jsonObject(with: data) as? [String: Any]
    }

    private static func prettyJSON(for value: Any?) -> String? {
        guard let value, JSONSerialization.isValidJSONObject(value) else { return nil }
        guard let data = try? JSONSerialization.data(withJSONObject: value, options: [.prettyPrinted, .sortedKeys]),
              let text = String(data: data, encoding: .utf8)
        else { return nil }
        return text
    }

    /// A human label for a section name that reads as one ("engine_log" -> "Engine Log"); every
    /// other name is already a single readable word, capitalized.
    private static func title(for name: String) -> String {
        name.split(separator: "_").map { $0.prefix(1).uppercased() + $0.dropFirst() }.joined(separator: " ")
    }
}

/// The diagnostics inspector's export gate (NCR-15 item 4): the bundle is only ever written
/// anywhere -- clipboard or disk -- in response to an explicit `.export`/`.copy` call, never as a
/// side effect of building or displaying it. Small enough to be a pure, directly testable state
/// machine, independent of the SwiftUI buttons that drive it.
public enum DiagnosticsExportKind: Equatable {
    case file
    case clipboard
}

public enum DiagnosticsExportState: Equatable {
    case notRequested
    case exported(DiagnosticsExportKind)
}

public struct DiagnosticsExportGate: Equatable {
    public private(set) var state: DiagnosticsExportState = .notRequested

    public init() {}

    public mutating func requestExport(kind: DiagnosticsExportKind) {
        state = .exported(kind)
    }
}
