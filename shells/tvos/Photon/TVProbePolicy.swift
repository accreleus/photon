import Foundation

/// Shared arithmetic for the tvOS probe: unknown measurements stay unknown.
enum TVProbePolicy {
    static func isFresh(postedAt: Double?, now: Double) -> Bool {
        guard let postedAt else { return false }
        return now >= postedAt && now - postedAt < 86_400
    }
    static func bandwidthKbps(bytes: Int64, seconds: Double, network: Bool) -> Int64? {
        guard network, bytes >= 50_000, seconds.isFinite, seconds > 0 else { return nil }
        let value = Double(bytes) * 8 / seconds / 1000
        guard value.isFinite, value >= 100, value < Double(Int64.max) else { return nil }
        return Int64(value.rounded())
    }
    static func sameOrigin(_ a: URL, _ b: URL) -> Bool {
        a.scheme == b.scheme && a.host == b.host && (a.port ?? 443) == (b.port ?? 443)
    }
    static func asset(in html: String, origin: URL) -> URL? {
        let pattern = #"<script\b[^>]*\bsrc\s*=\s*["']([^"']+)["']"#
        guard let regex = try? NSRegularExpression(pattern: pattern, options: .caseInsensitive) else { return nil }
        let urls = regex.matches(in: html, range: NSRange(html.startIndex..., in: html)).compactMap { match -> URL? in
            guard let range = Range(match.range(at: 1), in: html), let url = URL(string: String(html[range]), relativeTo: origin)?.absoluteURL,
                  sameOrigin(origin, url) else { return nil }
            return url
        }
        return urls.first(where: { $0.path.contains("/assets/") }) ?? urls.first
    }
}
