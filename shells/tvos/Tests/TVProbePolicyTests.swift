import Foundation
@main struct TVProbePolicyTests {
    static func main() {
        precondition(!TVProbePolicy.isFresh(postedAt: nil, now: 10))
        precondition(!TVProbePolicy.isFresh(postedAt: 20, now: 10))
        precondition(TVProbePolicy.isFresh(postedAt: 10, now: 11))
        precondition(!TVProbePolicy.isFresh(postedAt: 10, now: 86410))
        precondition(TVProbePolicy.bandwidthKbps(bytes: 49_999, seconds: 1, network: true) == nil)
        precondition(TVProbePolicy.bandwidthKbps(bytes: 100_000, seconds: 0, network: true) == nil)
        precondition(TVProbePolicy.bandwidthKbps(bytes: 100_000, seconds: 0.1, network: false) == nil)
        precondition(TVProbePolicy.bandwidthKbps(bytes: 100_000, seconds: 0.1, network: true) == 8_000)
        let origin = URL(string: "https://example.com/")!
        precondition(TVProbePolicy.asset(in: "<script src='https://evil.example/assets/a.js'></script>", origin: origin) == nil)
        precondition(TVProbePolicy.asset(in: "<script type='module' src='/assets/main.js'></script>", origin: origin)?.absoluteString == "https://example.com/assets/main.js")
        precondition(!TVProbePolicy.sameOrigin(origin, URL(string: "http://example.com/assets/main.js")!))
        print("TVProbePolicyTests passed")
    }
}
