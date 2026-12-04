import QuasarCore

/// The library item a tile renders.
///
/// Both shells had this typealias in their own `AppState`, which was fine while nothing else
/// needed it — but `LibrarySearch` and `LibraryFilterChip` are pure library logic that belongs in
/// this package, and they cannot live here while the type they operate on is defined per-shell.
public typealias LibraryApp = FfiLibraryItem

/// A server-side session the account can resume, as the policy discovered it.
public typealias ResumableSession = FfiSessionRecord

// The generated record already carries a stable `id`; SwiftUI needs the conformance spelled out.
// Declared here rather than in each shell, so an app that links this package does not add a
// second, redundant conformance to the same type.
extension FfiLibraryItem: @retroactive Identifiable {}

extension FfiLibraryItem {
    /// Mono spec-pill text ("1440p60") for a library tile, from the stream the server advertises
    /// for this app. `nil` when the server advertised nothing usable — the tile omits the pill
    /// rather than inventing a number.
    public var specPillText: String? {
        guard let stream = advertisedStream, stream.height > 0, stream.fps > 0 else { return nil }
        return "\(stream.height)p\(stream.fps)"
    }
}
