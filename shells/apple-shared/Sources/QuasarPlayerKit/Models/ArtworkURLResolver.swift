import Foundation
import QuasarCore

/// Resolves the control plane's possibly-relative artwork URLs against the server origin the
/// shell already knows.
///
/// The control plane's asset store returns `cover_url`/`hero_url` as a path-absolute reference —
/// `"/v1/artwork/" + asset` (`control-plane/internal/artwork/store.go`'s `AssetURL`) — because the
/// web client resolves it against `window.location.origin` for free (`web/src/lib/appArtwork.ts`
/// just hands the string to `<img src>`). A native client has no page origin, so
/// `URL(string: item.coverUrl)` on that same string parses to a host-less URL and `AsyncImage`
/// fails silently (the confirmed bug: cover art renders on web, only the lettered fallback on
/// Photon).
///
/// `core/src/control/mod.rs` deliberately carries no base URL of its own — `ClientConfig`'s doc
/// comment is explicit that the injected `HttpTransport` owns URL resolution, and a `base_url`
/// field there was removed once already for going dead (quasar-client#9). Threading the origin
/// through the FFI boundary just to resolve two string fields would be a contract change for a
/// policy question the shell already has the answer to — `PlayerRuntime` is handed the same
/// `baseURL` its `PlayerTransport` resolves every request against. So this resolver lives here,
/// applied once at that boundary (`PlayerRuntime.dispatch`/`snapshot`), not patched into each
/// artwork-rendering view (`CoverArtView`, `AppDetailView`, `HeroPalette`, `GameTile`, …).
public enum ArtworkURLResolver {
    /// Resolve one artwork URL against `origin`.
    ///
    /// Handles every shape the control plane or an operator-entered provider URL can produce:
    /// - path-absolute (`/v1/artwork/<asset>`) — `AssetURL`'s own output, the common case.
    /// - protocol-relative (`//host/path`) — not emitted by the control plane today, but a legal
    ///   RFC 3986 reference and cheap to honor.
    /// - already-absolute (`https://provider.example/cover.png`) — a manually-set provider URL on
    ///   an app the control plane doesn't host art for; passed through unchanged.
    ///
    /// Returns `nil` for a `nil`/empty input, an input `Foundation.URL` cannot parse even with
    /// `origin` as its base, or one that resolves to a non-http(s) scheme (`data:`, `file:`, an
    /// origin string that isn't itself a URL, …) — never a URL a view could load as something
    /// other than an image over HTTP(S).
    public static func resolve(origin: String, value: String?) -> String? {
        guard let value, !value.isEmpty else { return nil }
        guard let originURL = URL(string: origin) else { return nil }
        guard let resolved = URL(string: value, relativeTo: originURL)?.absoluteURL else { return nil }
        guard let scheme = resolved.scheme?.lowercased(), scheme == "http" || scheme == "https" else {
            return nil
        }
        return resolved.absoluteString
    }

    /// Per-load counts for the one-line info log `PlayerRuntime` emits after a library load —
    /// counts only, the URLs themselves never appear in a log line.
    public struct Counts: Equatable {
        public var relative = 0
        public var absolute = 0
        public var missing = 0
    }

    /// Resolve every library item's `coverUrl`/`heroUrl` against `origin`.
    ///
    /// Each of the two fields on each item contributes independently to `Counts` — an item with a
    /// relative cover and no hero counts one `relative` and one `missing`, matching what the log
    /// line is meant to answer: how much of the art crossing the FFI this load needed rewritten.
    public static func resolveLibrary(
        _ items: [FfiLibraryItem],
        origin: String
    ) -> (items: [FfiLibraryItem], counts: Counts) {
        var counts = Counts()
        let resolved = items.map { item -> FfiLibraryItem in
            var item = item
            item.coverUrl = classify(item.coverUrl, origin: origin, counts: &counts)
            item.heroUrl = classify(item.heroUrl, origin: origin, counts: &counts)
            return item
        }
        return (resolved, counts)
    }

    /// Resolve one field, tallying its shape into `counts` before returning the resolved value
    /// (or `nil`, if `value` was missing or resolution rejected it).
    private static func classify(_ value: String?, origin: String, counts: inout Counts) -> String? {
        guard let value, !value.isEmpty else {
            counts.missing += 1
            return nil
        }
        // Path-absolute ("/v1/artwork/x") and protocol-relative ("//host/x") references both
        // start with "/"; anything else that made it this far already carries its own scheme.
        if value.hasPrefix("/") {
            counts.relative += 1
        } else {
            counts.absolute += 1
        }
        return resolve(origin: origin, value: value)
    }
}
