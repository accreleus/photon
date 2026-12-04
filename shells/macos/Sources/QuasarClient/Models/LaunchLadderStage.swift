/// One rung of the launch ladder (NCR-11 criterion 2) -- distinct title/detail/progress per
/// `FfiPlaybackPhase`, not the three coarse buckets this used to collapse them into. Pure and
/// Theme-independent on purpose: `SessionRungPresentation.from` (the phase -> stage mapping) and
/// this type are both plain data, so the mapping is self-testable without pulling in SwiftUI/the
/// Theme layer. `LoaderPhase.derive` reads `rawValue` directly to place a stage on the web-parity
/// glyph rail, and `SessionLoaderView` is what turns a `Stage` into pixels.
enum LaunchLadderStage: Int, CaseIterable, Equatable {
    case queued, assigned, starting, signaling, waitingForFirstFrame

    var title: String {
        switch self {
        case .queued: return "Queued…"
        case .assigned: return "Allocating GPU…"
        case .starting: return "Starting session…"
        case .signaling: return "Connecting stream…"
        case .waitingForFirstFrame: return "Waiting for first frame…"
        }
    }

    var detail: String {
        switch self {
        case .queued: return "Waiting for a host slot."
        case .assigned: return "Reserving GPU capacity."
        case .starting: return "Bringing the host session up."
        case .signaling: return "Negotiating the video and audio channels."
        case .waitingForFirstFrame: return "Both channels are up; the first frame is on its way."
        }
    }

    /// Progress-bar fraction for this stage — advances per FSM transition, not on a timer.
    var progress: Double { Double(rawValue + 1) / Double(Self.allCases.count) }
}
