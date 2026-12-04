import Foundation
import QuasarCore

/// Pure presentation data for one resumable session's "Continue playing" card (NCR-12 item 1).
/// Reads `FfiSessionRecord.startedAtUnixMs`/`.hostId` -- both landed in this same NCR-12 branch,
/// specifically because the card had nothing to read before.
public struct ResumableSessionPresentation: Equatable {
    public let sessionId: String
    public let appId: String
    /// "Started 12m ago", or `nil` if the server never reported a start time (a session that has
    /// not yet reached `Running`, or an older server build that predates the field).
    public let elapsedText: String?
    /// A short, stable host label, or `nil` if the server never named a host.
    public let hostLabel: String?

    // A public struct's memberwise initialiser is internal, so this has to be spelled out (same
    // as Keychain.swift's StoredToken/Credentials/SecurityPolicy -- see README.md's provenance
    // table). No behaviour change from the macOS twin this was duplicated from.
    public init(sessionId: String, appId: String, elapsedText: String?, hostLabel: String?) {
        self.sessionId = sessionId
        self.appId = appId
        self.elapsedText = elapsedText
        self.hostLabel = hostLabel
    }

    /// Takes the raw `FfiSessionRecord` (not the `AppState`-only `ResumableSession` alias for it)
    /// so this file stays compilable standalone against just `QuasarCore`, the same way
    /// `SessionRungPresentation`/`AdmissionFailure` do for their self-tests.
    public static func from(_ session: FfiSessionRecord, now: Date) -> ResumableSessionPresentation {
        ResumableSessionPresentation(
            sessionId: session.id,
            appId: session.appId,
            elapsedText: session.startedAtUnixMs.map { elapsedText(startedAtUnixMs: $0, now: now) },
            hostLabel: session.hostId.map(hostLabel(hostId:))
        )
    }

    /// Coarse buckets (just-now / minutes / hours) rather than exact durations -- a "Continue
    /// playing" card is a glance, not a stopwatch, and an exact "37m12s ago" reads as more
    /// precision than the affordance needs.
    public static func elapsedText(startedAtUnixMs: Int64, now: Date) -> String {
        let started = Date(timeIntervalSince1970: Double(startedAtUnixMs) / 1000)
        let seconds = max(0, now.timeIntervalSince(started))
        let minutes = Int(seconds / 60)
        if minutes < 1 { return "Started just now" }
        if minutes < 60 { return "Started \(minutes)m ago" }
        let hours = minutes / 60
        return "Started \(hours)h ago"
    }

    /// There is no host display name in the control-plane API today, only its id -- shown
    /// shortened rather than the full UUID, which is noise on a glance-card.
    public static func hostLabel(hostId: String) -> String {
        "Host \(hostId.prefix(8))"
    }
}
