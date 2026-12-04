import Foundation
import QuasarCore
#if canImport(AppKit)
import AppKit
#elseif canImport(UIKit)
import UIKit
#endif

/// Posts VoiceOver announcements for policy-state transitions a screen-reader user could
/// otherwise miss entirely (NCR-16/#68 audit finding, ported to iOS for NCR-16's follow-up:
/// `PlayView`'s overlay swaps between structurally different views as the phase/problem changes,
/// and a *new* view appearing while VoiceOver's cursor is elsewhere is not announced the way a
/// value change on an element VO's cursor already sits on would be).
///
/// Shared between the two Apple shells rather than duplicated: the macOS shell keeps its own copy
/// (`shells/macos/Sources/QuasarClient/Models/AccessibilityAnnouncer.swift`, `#if canImport
/// (AppKit)` only, pending the shell de-duplication follow-up noted in this package's README) —
/// this copy is the one the iOS shell's `AppState` actually links, and it also covers macOS
/// through the same `#if`/`#elseif` split every other cross-platform file in this package uses
/// (see `Typography.swift`).
///
/// Driven from `AppState.state`'s `didSet` (old value vs. new value) on each platform, not from
/// any one view, so coverage doesn't depend on which screen happens to be visible when a
/// transition lands.
///
/// The diff logic (`announcements(from:to:)`) is pure — no AppKit/UIKit, no I/O — so it's
/// unit-testable without a running app; `announce(from:to:)` is the thin posting wrapper around
/// it, and `post(_:)` is the raw one-string primitive other call sites (the iOS launch ladder's
/// per-rung announcement) reuse rather than re-implementing the platform `#if`.
/// Deliberately **not** gated on `accessibilityReduceMotion`: reduced motion governs animation,
/// not whether a screen-reader user learns their session reconnected, so announcements always
/// fire regardless of that setting.
public enum AccessibilityAnnouncer {
    /// Compute the announcement(s) for one state transition, in a stable, readable order:
    /// session phase first (the most time-critical, mid-stream signal), then the sticky problem,
    /// then the library. A given field only produces an announcement when it actually changed —
    /// `AppState.state` republishes on every heartbeat tick whether or not anything moved, so
    /// this comparison *is* the deduplication: no field changed, no announcement.
    public static func announcements(from old: FfiPlayerState, to new: FfiPlayerState) -> [String] {
        [
            phaseAnnouncement(from: old.session?.phase, to: new.session?.phase),
            problemAnnouncement(from: old.problem, to: new.problem),
            libraryAnnouncement(from: old.library, to: new.library),
        ].compactMap { $0 }
    }

    /// Post every announcement for one transition.
    public static func announce(from old: FfiPlayerState, to new: FfiPlayerState) {
        for text in announcements(from: old, to: new) {
            post(text)
        }
    }

    /// Post one raw string as a VoiceOver announcement, on whichever platform's accessibility API
    /// is available.
    ///
    /// Deployment target is macOS 13 (`Info.plist`'s `LSMinimumSystemVersion`), but SwiftUI's
    /// `AccessibilityNotification.Announcement` API only exists from macOS 14 — so this posts
    /// through it when available and falls back to the older, equally-supported
    /// `NSAccessibility.post(element:notification:userInfo:)` `.announcementRequested` path
    /// (documented since 10.9) on 13, rather than silently doing nothing on the deployment floor.
    /// iOS has had `UIAccessibility.post(notification:argument:)` since iOS 4, so there is no
    /// equivalent floor concern there.
    public static func post(_ text: String) {
        #if canImport(AppKit)
        if #available(macOS 14, *) {
            AccessibilityNotification.Announcement(text).post()
        } else {
            NSAccessibility.post(
                element: NSApp as Any,
                notification: .announcementRequested,
                userInfo: [
                    .announcement: text,
                    .priority: NSAccessibilityPriorityLevel.high.rawValue,
                ]
            )
        }
        #elseif canImport(UIKit)
        UIAccessibility.post(notification: .announcement, argument: text)
        #endif
    }

    // MARK: - Session phase (includes reconnecting/failover — the task's explicit callouts)

    private static func phaseAnnouncement(from oldPhase: FfiPlaybackPhase?, to newPhase: FfiPlaybackPhase?) -> String? {
        guard let newPhase, newPhase != oldPhase else { return nil }
        return phaseMessage(newPhase)
    }

    /// `nil` for phases that are either too fast to be worth interrupting VoiceOver for
    /// (`launching`, `starting`, `connecting`, `signaling`, `waitingForFirstFrame`, `swapping`,
    /// `stopping`) or already covered by another announcement at the same transition
    /// (`rejected` surfaces through `problemAnnouncement` instead, since it always carries a
    /// `problem` with the reason). The iOS launch ladder announces its own pre-frame rungs
    /// separately (`LaunchJourneyView`, more granular than this phase-level diff) — this list
    /// deliberately stays coarse so the two announcement sources don't talk over each other.
    private static func phaseMessage(_ phase: FfiPlaybackPhase) -> String? {
        switch phase {
        case .launching, .starting, .connecting, .signaling, .waitingForFirstFrame, .swapping, .stopping:
            return nil
        case .queued:
            return "Queued for a host."
        case .assigned:
            return "Host assigned."
        case .playing:
            return "Session started."
        case .reconnecting:
            return "Reconnecting."
        case .reattaching:
            return "Connection dropped. Reattaching."
        case .hostLost:
            return "Host lost."
        case .failover:
            return "Switching to a new host."
        case .stopped:
            return "Session ended."
        case .failed:
            return "Session failed."
        case .rejected:
            return nil
        case .takenOver:
            return "Session taken over by another device."
        }
    }

    // MARK: - Problem appearance

    /// Only a genuinely new or changed problem announces — not a republish of the same sticky one
    /// on every heartbeat tick (`FfiPlayerProblem` survives the heartbeat until
    /// `AppState.dismissProblem()` clears it).
    private static func problemAnnouncement(from old: FfiPlayerProblem?, to new: FfiPlayerProblem?) -> String? {
        guard let new, new != old else { return nil }
        // A session-ended notice (a revoked entitlement) is not a problem to the user (ACC-129).
        switch ProblemTone(problem: new) {
        case .notice: return "Notice: \(new.message)"
        case .error: return "Problem: \(new.message)"
        }
    }

    // MARK: - Library load / failure

    private static func libraryAnnouncement(from old: FfiLibraryState, to new: FfiLibraryState) -> String? {
        switch (old, new) {
        case let (.loading, .ready(items, _)):
            return "Library loaded. \(items.count) app\(items.count == 1 ? "" : "s")."
        case (.loading, .failed):
            return "Library failed to load."
        default:
            return nil
        }
    }
}
