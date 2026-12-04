import Foundation
import QuasarCore

/// Self-test for `ArtworkURLResolver` (the fix for cover/hero art rendering on web but only the
/// lettered fallback on Photon: the control plane's `AssetURL` emits a path-absolute
/// `"/v1/artwork/<asset>"`, which a plain `URL(string:)` in a SwiftUI view parses as host-less).
///
/// No XCTest, same swiftc-compiled-executable + precondition pattern as every other self-test in
/// this repo; run via `scripts/check/swift-tests.sh apple-shared-artwork-url-resolver`.
@main
enum ArtworkURLResolverTests {
    static func main() {
        testPathAbsoluteResolvesAgainstOrigin()
        testProtocolRelativeTakesTheOriginsScheme()
        testAlreadyAbsoluteHttpsPassesThroughUnchanged()
        testNilInputResolvesToNil()
        testEmptyInputResolvesToNil()
        testNonHttpSchemeIsRejected()
        testMalformedOriginResolvesToNil()
        testOriginWithTrailingSlashDoesNotDoubleUpTheSlash()
        testResolveLibraryRewritesBothFieldsAndTalliesCounts()
        testResolveLibraryCountsMissingFieldsSeparately()
        testResolveLibraryIsIdempotent()
        print("ArtworkURLResolverTests: all checks passed")
    }

    private static let origin = "https://10.0.0.5:8443"

    // MARK: - `resolve(origin:value:)`

    private static func testPathAbsoluteResolvesAgainstOrigin() {
        let resolved = ArtworkURLResolver.resolve(origin: origin, value: "/v1/artwork/abc123")
        precondition(resolved == "https://10.0.0.5:8443/v1/artwork/abc123", "got \(resolved ?? "nil")")
    }

    private static func testProtocolRelativeTakesTheOriginsScheme() {
        let resolved = ArtworkURLResolver.resolve(origin: origin, value: "//cdn.example.com/art.png")
        precondition(resolved == "https://cdn.example.com/art.png", "got \(resolved ?? "nil")")
    }

    private static func testAlreadyAbsoluteHttpsPassesThroughUnchanged() {
        let absolute = "https://provider.example/cover.png"
        precondition(ArtworkURLResolver.resolve(origin: origin, value: absolute) == absolute)
    }

    private static func testNilInputResolvesToNil() {
        precondition(ArtworkURLResolver.resolve(origin: origin, value: nil) == nil)
    }

    private static func testEmptyInputResolvesToNil() {
        precondition(ArtworkURLResolver.resolve(origin: origin, value: "") == nil)
    }

    private static func testNonHttpSchemeIsRejected() {
        precondition(ArtworkURLResolver.resolve(origin: origin, value: "data:image/png;base64,AA==") == nil)
        precondition(ArtworkURLResolver.resolve(origin: origin, value: "file:///etc/passwd") == nil)
    }

    private static func testMalformedOriginResolvesToNil() {
        // A blank origin (e.g. no server selected yet) must never crash or hand back a bare path.
        precondition(ArtworkURLResolver.resolve(origin: "", value: "/v1/artwork/abc123") == nil)
    }

    private static func testOriginWithTrailingSlashDoesNotDoubleUpTheSlash() {
        let resolved = ArtworkURLResolver.resolve(origin: "https://10.0.0.5:8443/", value: "/v1/artwork/abc123")
        precondition(resolved == "https://10.0.0.5:8443/v1/artwork/abc123", "got \(resolved ?? "nil")")
    }

    // MARK: - `resolveLibrary(_:origin:)`

    private static func testResolveLibraryRewritesBothFieldsAndTalliesCounts() {
        let items = [
            item(id: "1", cover: "/v1/artwork/a", hero: "/v1/artwork/a-hero"),
            item(id: "2", cover: "https://provider.example/b.png", hero: nil),
        ]
        let (resolved, counts) = ArtworkURLResolver.resolveLibrary(items, origin: origin)
        precondition(resolved[0].coverUrl == "https://10.0.0.5:8443/v1/artwork/a")
        precondition(resolved[0].heroUrl == "https://10.0.0.5:8443/v1/artwork/a-hero")
        precondition(resolved[1].coverUrl == "https://provider.example/b.png")
        precondition(resolved[1].heroUrl == nil)
        // relative: item 1's cover + hero. absolute: item 2's cover. missing: item 2's hero.
        precondition(counts == ArtworkURLResolver.Counts(relative: 2, absolute: 1, missing: 1), "got \(counts)")
    }

    private static func testResolveLibraryCountsMissingFieldsSeparately() {
        let items = [item(id: "1", cover: nil, hero: nil)]
        let (resolved, counts) = ArtworkURLResolver.resolveLibrary(items, origin: origin)
        precondition(resolved[0].coverUrl == nil)
        precondition(resolved[0].heroUrl == nil)
        precondition(counts == ArtworkURLResolver.Counts(relative: 0, absolute: 0, missing: 2), "got \(counts)")
    }

    private static func testResolveLibraryIsIdempotent() {
        let once = ArtworkURLResolver.resolveLibrary(
            [item(id: "1", cover: "/v1/artwork/a", hero: nil)],
            origin: origin
        ).items
        let twice = ArtworkURLResolver.resolveLibrary(once, origin: origin).items
        precondition(once == twice, "resolving an already-resolved library must not change it")
    }

    // MARK: - fixture

    private static func item(id: String, cover: String?, hero: String?) -> FfiLibraryItem {
        FfiLibraryItem(
            id: id,
            name: "App \(id)",
            description: "",
            coverUrl: cover,
            heroUrl: hero,
            advertisedStream: nil,
            favourite: false,
            kind: .game
        )
    }
}
