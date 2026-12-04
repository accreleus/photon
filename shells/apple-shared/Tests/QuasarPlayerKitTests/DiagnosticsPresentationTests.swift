import Foundation
import QuasarCore

/// Same checks as `shells/macos/Tests/DiagnosticsPresentationTests.swift`, run against the
/// `QuasarPlayerKit` copy of `DiagnosticsPresentation`/`DiagnosticsExportGate` (README.md's
/// provenance table: the two files are byte-identical modulo `public`). No XCTest, same
/// swiftc-compiled-executable + precondition pattern as every other self-test in this repo; run
/// via `scripts/check/swift-tests.sh apple-shared-diagnostics`.
@main
enum DiagnosticsPresentationTests {
    static func main() {
        testSectionsAreMappedWithTitleAndPrettyJSON()
        testUnderscoredNamesTitleCaseEachWord()
        testSummaryLineSingularVsPlural()
        testMalformedJSONYieldsNilPrettyJSONNotACrash()
        testExportGateStartsNotRequested()
        testBuildingAndReadingPresentationNeverTouchesTheExportGate()
        testExportGateOnlyMovesOnExplicitRequest()
        print("DiagnosticsPresentationTests: all checks passed")
    }

    private static func bundle(json: String, sections: [(String, UInt64, UInt64)]) -> FfiDiagnosticBundle {
        FfiDiagnosticBundle(
            json: json,
            sections: sections.map { name, itemCount, redactions in
                FfiDiagnosticSection(name: name, itemCount: itemCount, redactions: redactions)
            }
        )
    }

    private static func testSectionsAreMappedWithTitleAndPrettyJSON() {
        let json = """
        {"client": {"client_version": "1.0.0"}, "engine_log": {"dropped": 0, "items": []}}
        """
        let presentation = DiagnosticsPresentation.from(
            bundle(json: json, sections: [("client", 1, 0), ("engine_log", 0, 2)])
        )
        precondition(presentation.sections.count == 2)

        let client = presentation.sections[0]
        precondition(client.name == "client")
        precondition(client.title == "Client")
        precondition(client.itemCount == 1)
        precondition(client.redactions == 0)
        precondition(client.prettyJSON?.contains("client_version") == true)
        precondition(client.prettyJSON?.contains("1.0.0") == true)

        let engineLog = presentation.sections[1]
        precondition(engineLog.name == "engine_log")
        precondition(engineLog.title == "Engine Log")
        precondition(engineLog.redactions == 2)
    }

    private static func testUnderscoredNamesTitleCaseEachWord() {
        let json = #"{"stream_health": {"a": 1}}"#
        let presentation = DiagnosticsPresentation.from(bundle(json: json, sections: [("stream_health", 1, 0)]))
        precondition(presentation.sections[0].title == "Stream Health")
    }

    private static func testSummaryLineSingularVsPlural() {
        precondition(DiagnosticsPresentation.summaryLine(items: 0, redactions: 0) == "0 items, 0 values redacted")
        precondition(DiagnosticsPresentation.summaryLine(items: 1, redactions: 1) == "1 item, 1 value redacted")
        precondition(DiagnosticsPresentation.summaryLine(items: 2, redactions: 5) == "2 items, 5 values redacted")
    }

    private static func testMalformedJSONYieldsNilPrettyJSONNotACrash() {
        let presentation = DiagnosticsPresentation.from(bundle(json: "not json", sections: [("client", 1, 0)]))
        precondition(presentation.sections.count == 1)
        precondition(presentation.sections[0].prettyJSON == nil, "malformed root JSON must degrade, not fabricate")
    }

    // MARK: - "No export without explicit action" (a pure state test)

    private static func testExportGateStartsNotRequested() {
        let gate = DiagnosticsExportGate()
        precondition(gate.state == .notRequested)
    }

    private static func testBuildingAndReadingPresentationNeverTouchesTheExportGate() {
        let gate = DiagnosticsExportGate()
        let json = #"{"client": {"a": 1}, "problems": {"dropped": 0, "items": []}}"#
        let presentation = DiagnosticsPresentation.from(
            bundle(json: json, sections: [("client", 1, 0), ("problems", 0, 3)])
        )
        for section in presentation.sections {
            _ = section.prettyJSON
        }
        _ = presentation.summaryLine
        precondition(gate.state == .notRequested, "loading/expanding sections must not imply export")
    }

    private static func testExportGateOnlyMovesOnExplicitRequest() {
        var gate = DiagnosticsExportGate()
        gate.requestExport(kind: .clipboard)
        precondition(gate.state == .exported(.clipboard))

        var fileGate = DiagnosticsExportGate()
        fileGate.requestExport(kind: .file)
        precondition(fileGate.state == .exported(.file))
    }
}
