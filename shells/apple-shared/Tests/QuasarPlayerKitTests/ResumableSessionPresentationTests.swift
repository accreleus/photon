import Foundation
import QuasarCore

/// Same checks as `shells/macos/Tests/ResumableSessionPresentationTests.swift`, run against the
/// `QuasarPlayerKit` copy of `ResumableSessionPresentation` (README.md's provenance table: the two
/// files are byte-identical modulo `public`, and the macOS one has no tests of its own -- this is
/// what actually exercises the shared logic both shells read). No XCTest, same swiftc-compiled-
/// executable + precondition pattern as every other self-test in this repo; run via
/// `scripts/check/swift-tests.sh apple-shared-resumable-session`, which builds a throwaway QuasarCore module
/// from the tracked apple-shared bindings the same way `build-ios-core.sh --check` verifies them.
@main
enum ResumableSessionPresentationTests {
    static func main() {
        testJustNowBucket()
        testMinutesBucket()
        testHoursBucket()
        testNilStartTimeProducesNilElapsedText()
        testNilHostProducesNilHostLabel()
        testHostLabelShortensToEightChars()
        print("ResumableSessionPresentationTests: all checks passed")
    }

    private static func testJustNowBucket() {
        let now = Date(timeIntervalSince1970: 1_000)
        let startedAtUnixMs = Int64((now.timeIntervalSince1970 - 10) * 1000) // 10s ago
        precondition(
            ResumableSessionPresentation.elapsedText(startedAtUnixMs: startedAtUnixMs, now: now)
                == "Started just now"
        )
    }

    private static func testMinutesBucket() {
        let now = Date(timeIntervalSince1970: 1_000)
        let startedAtUnixMs = Int64((now.timeIntervalSince1970 - 12 * 60) * 1000) // 12m ago
        precondition(
            ResumableSessionPresentation.elapsedText(startedAtUnixMs: startedAtUnixMs, now: now) == "Started 12m ago"
        )
    }

    private static func testHoursBucket() {
        let now = Date(timeIntervalSince1970: 1_000)
        let startedAtUnixMs = Int64((now.timeIntervalSince1970 - 3 * 3600) * 1000) // 3h ago
        precondition(
            ResumableSessionPresentation.elapsedText(startedAtUnixMs: startedAtUnixMs, now: now) == "Started 3h ago"
        )
    }

    private static func testNilStartTimeProducesNilElapsedText() {
        let session = FfiSessionRecord(
            id: "s1", appId: "app1", serverState: "running", stateDetail: nil,
            stream: FfiStreamDescription(
                width: 1920, height: 1080, fps: 60, bitrateKbps: 20_000, codec: .h264, microphoneGranted: false,
                rungs: [], externalResizeSupported: nil, externalWidth: nil, externalHeight: nil,
                externalOwner: nil
            ),
            startedAtUnixMs: nil, hostId: "host-abcdef01"
        )
        let presentation = ResumableSessionPresentation.from(session, now: Date())
        precondition(presentation.elapsedText == nil, "no start time reported must not fabricate one")
        precondition(presentation.hostLabel == "Host host-abc")
    }

    private static func testNilHostProducesNilHostLabel() {
        let session = FfiSessionRecord(
            id: "s1", appId: "app1", serverState: "running", stateDetail: nil,
            stream: FfiStreamDescription(
                width: 1920, height: 1080, fps: 60, bitrateKbps: 20_000, codec: .h264, microphoneGranted: false,
                rungs: [], externalResizeSupported: nil, externalWidth: nil, externalHeight: nil,
                externalOwner: nil
            ),
            startedAtUnixMs: 0, hostId: nil
        )
        let presentation = ResumableSessionPresentation.from(session, now: Date())
        precondition(presentation.hostLabel == nil, "no host reported must not fabricate one")
    }

    private static func testHostLabelShortensToEightChars() {
        precondition(ResumableSessionPresentation.hostLabel(hostId: "0123456789abcdef") == "Host 01234567")
    }
}
