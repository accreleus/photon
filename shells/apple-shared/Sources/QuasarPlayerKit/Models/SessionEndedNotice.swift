import Foundation
import QuasarCore

/// The short library notice for a session the server ended (ACC-138).
///
/// ACC-129 sends the shell straight back to the library when the host ends a session, which on its
/// own reads as a crash: the stream was there and now it is not. This is the words for that.
///
/// Whether to show it, by what ended the session:
///
/// | ended by                                  | notice                              | why |
/// |-------------------------------------------|-------------------------------------|-----|
/// | game exited on the host (`gameExited`)    | "<Game> -- session ended"           | the only silent end |
/// | user (End Session, Cancel, Return)        | none                                | they just did it |
/// | access revoked (`entitlementRevoked`)     | none from here                      | the core already raises a `sessionEnded` problem the library banner shows |
/// | an error                                  | none from here                      | errors have their own problem card paths |
///
/// Pure and QuasarCore-only, so the self-test compiles it directly.
public enum SessionEndedNotice {
    /// How long the notice stays before dismissing itself. Long enough to read one line, short
    /// enough to be gone before it nags.
    public static let autoDismissSeconds: Double = 6

    /// The notice text, or nil when the library should stay quiet.
    ///
    /// - Parameters:
    ///   - reason: the end reason the core reported on this snapshot.
    ///   - userLeftSession: the shell had already left the session on the user's say-so when the
    ///     reason arrived (End Session, Cancel, Return to library).
    ///   - appName: the ended session's game, when the library still knows it.
    public static func text(
        reason: FfiSessionEndReason?,
        userLeftSession: Bool,
        appName: String?
    ) -> String? {
        guard reason == .gameExited, !userLeftSession else { return nil }
        let name = appName?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
        return name.isEmpty ? "Session ended" : "\(name) \u{2014} session ended"
    }

    /// The notice for one state change, or nil: the ACC-129 edge (the server's end reason first
    /// appears, `SessionEndPresentation.returnsToLibrary`) gated by `text`. This is what
    /// `AppState`'s `state` observer calls, so the ordering that matters is testable: the caller
    /// passes `sessionDismissed` as it was BEFORE the observer marks the session dismissed.
    ///
    /// - Parameters:
    ///   - userLeftSession: `AppState.sessionDismissed` before this change is applied.
    ///   - appName: resolves an app id to its library name (nil when the library lacks it).
    public static func text(
        from old: FfiPlayerState,
        to new: FfiPlayerState,
        userLeftSession: Bool,
        appName: (String) -> String?
    ) -> String? {
        guard SessionEndPresentation.returnsToLibrary(from: old, to: new) else { return nil }
        let appId = old.session?.appId ?? new.session?.appId
        return text(
            reason: new.sessionEndReason,
            userLeftSession: userLeftSession,
            appName: appId.flatMap(appName)
        )
    }

}
