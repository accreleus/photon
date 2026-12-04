import CoreGraphics

/// The launch loader's four-step glyph rail, adapted from web's signal-driven phase machine
/// (`loaderPhases.ts`'s `derivePhase`) to Photon's ladder-based FSM.
///
/// Web derives each step from four independent transport booleans (`wsOpen`/`pcConnected`/
/// `firstFrame`/`inputOpen`) and takes a step "done" once its own signal OR any later one is true
/// -- monotone by construction, so a late-arriving earlier signal can never walk the rail
/// backwards (the signals do not arrive in a guaranteed order, and a control-plane poll can lag
/// the transport by up to a second). Photon's launch pipeline has no such race: `LaunchLadderStage`
/// is already a single total order driven straight off `FfiPlaybackPhase` transitions (see
/// `SessionRungPresentation.from`), so instead of four independent booleans this reads one
/// ordinal position plus two post-ladder flags (`isPlaying`, `isCaptured`) off that same order --
/// monotone for the same underlying reason web's is: nothing here ever decreases either.
///
/// Stage mapping (UI-parity brief: "map extra native stages into the nearest web phase,
/// documented"). Photon's ladder is coarser before signaling than web's socket-open instant, so
/// three ladder rungs collapse into the rail's first step:
///   - `.queued`, `.assigned`, `.starting` -> step 0 "connection" (the signalling exchange has not
///     meaningfully started from the player's point of view until the host session itself is up)
///   - `.signaling`                        -> step 0 done, step 1 "secure path" in flight
///   - `.waitingForFirstFrame`             -> step 1 done, step 2 "video channel" in flight
///   - playing, not yet captured           -> step 2 done, step 3 "input capture" in flight
///   - playing, captured                   -> step 3 done (rail step 4: handoff)
///
/// One native-only gap, called out rather than faked: web additionally holds the rail at step 3
/// with the app's own name as the word while `appLaunchState === "starting"` (the app process has
/// launched but has not yet presented, #484 §3.2) -- Photon's FFI surface carries no equivalent
/// app-boot signal today (GAP-HUD.md "NEEDS CORE"), so that hold is not implemented here; the rail
/// advances straight to "input capture" as soon as the transport signals allow it.
enum LoaderPhase: Equatable {
    /// One per glyph-rail step, in display order (web: `RAIL_STEPS`).
    enum Step: Int, CaseIterable, Hashable {
        case connection, securePath, videoChannel, inputCapture

        /// `PHASE_WORDS[0..3]` (web) -- the accent word under the static verb.
        var word: String {
            switch self {
            case .connection: return "connection"
            case .securePath: return "secure path"
            case .videoChannel: return "video channel"
            case .inputCapture: return "input capture"
            }
        }

        /// Screen-reader-only rail label (web: `RAIL_STEPS[*].label`) -- distinct from `word`
        /// above, which is the visible headline copy.
        var accessibilityLabel: String {
            switch self {
            case .connection: return "Signalling"
            case .securePath: return "Secure path"
            case .videoChannel: return "Video channel"
            case .inputCapture: return "Input capture"
            }
        }
    }

    enum StepStatus: Equatable { case pending, active, done }

    struct Derived: Equatable {
        /// 0-3 = the step now in flight; 4 = every step done (web's handoff index).
        let step: Int
        /// The accent word on the second line ("your stream" once `step == 4`).
        let word: String
        /// The static first line ("Establishing" pre-handoff, "Opening" at the handoff).
        let verb: String
        /// One status per `Step`, in `Step` order.
        let statuses: [StepStatus]
    }

    /// - Parameters:
    ///   - stage: the current pre-frame ladder rung, or `nil` once the phase has reached
    ///     `.playing` (there is no further ladder rung to show; steps 2/3 are driven by
    ///     `isPlaying`/`isCaptured` instead).
    ///   - isPlaying: `session.phase == .playing` (web's `firstFrame`-adjacent signal: Photon has
    ///     no separate "first decoded frame" boolean surfaced to the shell today, so reaching
    ///     `.playing` stands in for it).
    ///   - isCaptured: input capture has actually taken hold (`MediaSessionController.captured`)
    ///     -- the one signal Photon has that most directly matches web's `inputOpen`.
    static func derive(stage: LaunchLadderStage?, isPlaying: Bool, isCaptured: Bool) -> Derived {
        let stageIndex = stage?.rawValue ?? Int.max

        let connectionDone = isPlaying || stageIndex > LaunchLadderStage.starting.rawValue
        let securePathDone = isPlaying || stageIndex > LaunchLadderStage.signaling.rawValue
        let videoChannelDone = isPlaying
        let inputCaptureDone = isPlaying && isCaptured

        let doneFlags = [connectionDone, securePathDone, videoChannelDone, inputCaptureDone]
        let step = doneFlags.firstIndex(of: false) ?? Step.allCases.count

        let statuses: [StepStatus] = Step.allCases.map { candidate in
            if doneFlags[candidate.rawValue] { return .done }
            return candidate.rawValue == step ? .active : .pending
        }

        if step >= Step.allCases.count {
            return Derived(step: step, word: "your stream", verb: "Opening", statuses: statuses)
        }
        let current = Step(rawValue: step) ?? .connection
        return Derived(step: step, word: current.word, verb: "Establishing", statuses: statuses)
    }
}

/// The handoff's own scene machine (web: `SessionLoader.tsx`'s `scene` state -- `idle -> locking ->
/// streaming`, mutually exclusive by construction). Kept here, next to `LoaderPhase`, since both
/// are plain data `SessionLoaderView` reads -- no view code, same "typed state in, distinct
/// rendering out" split `SessionRungPresentation` already uses for the rest of the play screen.
enum LoaderScene: Equatable {
    /// Pre-frame: the ladder/glyph rail is progressing normally.
    case idle
    /// The reveal gate has opened: the status block drops out, the accretion visual collapses to
    /// a point of light, and the aperture blooms -- `LoaderTiming.lockToStreamSeconds` total.
    case locking
    /// The loader has faded out over the now-live video and is inert.
    case streaming
}

/// Timing constants for the loader's stage-word swap and the aperture handoff (web parity:
/// `SessionLoader.tsx`'s `STAGE_SWAP_MS`/`LOCK_TO_STREAM_MS` and `SessionLoader.css`'s
/// `sl-status-lock`/`sl-quasar-lock`/`sl-aperture` animation durations). Named constants, not
/// literals at each call site, so a future re-tuning pass -- or a drift check against the web
/// source -- has one place to look, and `LoaderPhaseTests.swift` has something to pin.
enum LoaderTiming {
    /// `STAGE_SWAP_MS` (SessionLoader.tsx): how long the outgoing phase word stays hidden before
    /// its replacement's text is swapped in.
    static let stageSwapSeconds: Double = 0.110
    /// `.sl-stage` CSS transition duration (SessionLoader.css): the fade+lift each word does on
    /// either side of the swap above.
    static let stageTransitionSeconds: Double = 0.140
    /// `.sl-stage.changing`'s `translateY(0.4rem)`, in points -- `0.4rem` at the mock's 16px root
    /// size is 6.4pt; `QuasarSpacing` has no step at that value, so this stays a literal derived
    /// directly from the mock rather than a token the scale doesn't carry.
    static let stageLiftPoints: CGFloat = 6.4
    /// `sl-status-lock`: the status block's own fade+drop+scale before the aperture bloom.
    static let statusLockSeconds: Double = 0.400
    /// `sl-quasar-lock`: the accretion visual's collapse to a point of light.
    static let quasarLockSeconds: Double = 0.900
    /// `sl-aperture`: the white bloom that whitewashes the transition. Split into the mock's own
    /// three keyframe segments (0-37%, 37-62%, 62-100%) so the discrete Swift state machine that
    /// drives it (`SessionLoaderView`) can animate each leg at the mock's own pace rather than one
    /// flat lerp from empty to full-bloom.
    static let apertureSeconds: Double = 1.650
    static let apertureBloomSeconds: Double = apertureSeconds * 0.37
    static let apertureWhiteoutSeconds: Double = apertureSeconds * (0.62 - 0.37)
    static let apertureFadeSeconds: Double = apertureSeconds * (1 - 0.62)
    /// `LOCK_TO_STREAM_MS` (SessionLoader.tsx): total time in the `locking` scene before the whole
    /// loader fades out over the video, revealing it.
    static let lockToStreamSeconds: Double = 1.180
    /// `.sl-root`'s own opacity transition once `is-streaming` -- the loader's final fade, after
    /// which it is fully invisible and safe to unmount.
    static let rootFadeSeconds: Double = 0.220
    /// Reduced-motion handoff: a Photon-only accessibility guard (the mock's CSS does not gate the
    /// handoff keyframes under `prefers-reduced-motion` at all -- see `SessionLoaderView`'s header
    /// comment) -- a plain cross-fade instead of collapse+bloom, matching every other
    /// reduced-motion guard in this shell.
    static let reducedMotionCrossFadeSeconds: Double = 0.220
}
