import SwiftUI
import QuasarPlayerKit

/// The full-bleed launch scene (web parity: `SessionLoader.tsx` + `.css`, handoff-v3 §D) --
/// 3-layer dark background, the Quasar lockup, the accretion visual, the verb/word status block,
/// the glyph rail, and the stream handoff. Replaces `QuasarOrbLoader` (single rotating orb + a
/// determinate progress bar) for every pre-frame ladder rung and the aperture-to-stream handoff;
/// `PlayView.stateOverlay` is the only caller.
///
/// One divergence from the mock, kept deliberately: `SessionLoader.css`'s own
/// `@media (prefers-reduced-motion: reduce)` block does **not** gate `sl-status-lock`/
/// `sl-quasar-lock`/`sl-aperture` -- the handoff keyframes still run at full amplitude even under
/// reduced motion on web. That reads as an oversight rather than a design intent (every other
/// looping/pulsing thing in the same file *is* gated), and it would contradict this shell's own
/// accessibility bar (`AGENTS.md`: "keep reduced-motion guards"), so under
/// `accessibilityReduceMotion` this view collapses the whole handoff to one plain cross-fade
/// instead -- matching `QuasarOrbLoader`'s prior behavior, not the mock's CSS. Called out here and
/// in the PR body rather than silently ported.
struct SessionLoaderView<Extra: View>: View {
    /// The current pre-frame ladder rung, or `nil` once `phase == .playing`.
    let stage: LaunchLadderStage?
    /// The handoff's own scene (`.idle` while `stage` is non-nil; `.locking`/`.streaming` drive
    /// the aperture once the reveal gate opens). Owned by `PlayView`, not this view -- the same
    /// split web keeps between `SessionLoader.tsx`'s `scene` state and this view's own rendering.
    let scene: LoaderScene
    let isPlaying: Bool
    let isCaptured: Bool
    let reduceMotion: Bool
    /// Edges the session HUD bar occupies on top of this view (ACC-137): the status block, and
    /// the Cancel button in `extra`, are laid out clear of them so the bar never covers a control.
    var hudInsets: LoaderHudInsets = .zero
    /// Extra controls under the rail (Cancel / a retry countdown) -- web's `.sl-stall .sl-actions`
    /// slot, generalized: Photon's pre-frame ladder always offers Cancel, where web only shows
    /// this block once a stall is actually detected (this port does not implement the stall
    /// detector itself -- see the PR body's descope list).
    @ViewBuilder var extra: () -> Extra

    @State private var displayed: LoaderPhase.Derived = LoaderPhase.derive(
        stage: .queued, isPlaying: false, isCaptured: false
    )
    @State private var changing = false
    @State private var swapWorkItem: DispatchWorkItem?
    @State private var apertureStep: ApertureStep = .hidden

    private enum ApertureStep: Equatable { case hidden, blooming, whiteout, gone }

    private var derived: LoaderPhase.Derived {
        LoaderPhase.derive(stage: stage, isPlaying: isPlaying, isCaptured: isCaptured)
    }

    private var isLocking: Bool { scene == .locking }
    private var isStreaming: Bool { scene == .streaming }

    var body: some View {
        ZStack {
            background

            lockup

            AccretionVisual(reduceMotion: reduceMotion)
                .scaleEffect(isLocking || isStreaming ? 0.02 : 1)
                .brightness(isLocking || isStreaming ? 6 : 0)
                .opacity(isLocking || isStreaming ? 0 : 1)
                .animation(
                    reduceMotion ? nil : .easeIn(duration: LoaderTiming.quasarLockSeconds), value: scene
                )

            statusBlock

            aperture
        }
        .opacity(isStreaming ? 0 : 1)
        .animation(
            .easeInOut(duration: reduceMotion ? LoaderTiming.reducedMotionCrossFadeSeconds : LoaderTiming.rootFadeSeconds),
            value: scene
        )
        .allowsHitTesting(!isStreaming)
        .onAppear {
            displayed = derived
            if isLocking { beginApertureBloom() }
        }
        .onChange(of: derived) { newValue in scheduleSwap(to: newValue) }
        .onChange(of: scene) { newScene in
            if newScene == .locking { beginApertureBloom() }
            if newScene == .idle { apertureStep = .hidden }
        }
    }

    // MARK: - Background (`.sl-root`'s composite background)

    private var background: some View {
        ZStack {
            QuasarTheme.Ink.bg
            // `radial-gradient(circle at 50% 44%, var(--accent-soft), transparent 32%)`
            RadialGradient(
                colors: [QuasarTheme.Accent.soft, .clear],
                center: UnitPoint(x: 0.5, y: 0.44), startRadius: 0, endRadius: 420
            )
            // `radial-gradient(circle at 84% 12%, oklch(... / 7%), transparent 30%)`
            RadialGradient(
                colors: [QuasarTheme.Accent.base.opacity(0.07), .clear],
                center: UnitPoint(x: 0.84, y: 0.12), startRadius: 0, endRadius: 380
            )
            // `linear-gradient(150deg, var(--bg), oklch(0.13 .012 267) 58%, var(--core))`. 150deg
            // in CSS space (0deg = up, clockwise) resolves to this start/end unit-point pair;
            // `--ink-3`'s in-between tone has no token of its own between `--bg` and `--core`, so
            // the middle stop reuses `Ink.core` (closest existing token) rather than a new hex.
            LinearGradient(
                stops: [
                    .init(color: QuasarTheme.Ink.bg, location: 0),
                    .init(color: QuasarTheme.Ink.core, location: 0.58),
                    .init(color: QuasarTheme.Ink.core, location: 1),
                ],
                startPoint: UnitPoint(x: 0.25, y: 0.067),
                endPoint: UnitPoint(x: 0.75, y: 0.933)
            )
        }
        .ignoresSafeArea()
    }

    // MARK: - Lockup (`.sl-lockup`)

    private var lockup: some View {
        VStack {
            HStack(spacing: QuasarSpacing.s3) {
                AccretionMark(size: 38)
                Text("Quasar")
                    .quasarWordmark(size: 11.5) // `.72rem`
                    .foregroundStyle(QuasarTheme.textPrimary)
            }
            .padding(.top, QuasarSpacing.s6)
            .padding(.leading, QuasarSpacing.s6)
            Spacer()
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
        .accessibilityHidden(true) // the container's own accessibilityLabel/value speaks for it
    }

    // MARK: - Status block (`.sl-status`)

    private var statusBlock: some View {
        VStack {
            Spacer()
            VStack(spacing: QuasarSpacing.s2) {
                VStack(spacing: 2) {
                    Text(displayed.verb)
                        .font(.quasarDisplay(size: QuasarTypeScale.h1, weight: .medium, relativeTo: .title))
                        .foregroundStyle(QuasarTheme.textPrimary)
                    Text(displayed.word)
                        .font(.quasarDisplay(size: QuasarTypeScale.h1, weight: .medium, relativeTo: .title))
                        .foregroundStyle(QuasarTheme.Accent.base)
                        .opacity(changing ? 0 : 1)
                        .offset(y: changing ? LoaderTiming.stageLiftPoints : 0)
                        .animation(.easeOut(duration: LoaderTiming.stageTransitionSeconds), value: changing)
                }
                GlyphRail(statuses: displayed.statuses, reduceMotion: reduceMotion)
                    .padding(.top, QuasarSpacing.s4)
                extra()
            }
            .multilineTextAlignment(.center)
            .frame(maxWidth: 544) // `min(90vw, 34rem)`
            // See `LoaderHudInset`: the reservation replaces the usual bottom margin, and side docks
            // pad both sides so the block stays centred on the orb.
            .padding(.bottom, LoaderHudInset.bottomPadding(base: Double(QuasarSpacing.s8), insets: hudInsets))
            .padding(.top, hudInsets.top)
            .padding(.leading, hudInsets.leading)
            .padding(.trailing, hudInsets.trailing)
            .opacity(isLocking || isStreaming ? 0 : 1)
            .scaleEffect(isLocking || isStreaming ? 0.98 : 1)
            .offset(y: isLocking || isStreaming ? 20 : 0) // `translateY(1.25rem)`
            .animation(
                reduceMotion ? nil : .easeInOut(duration: LoaderTiming.statusLockSeconds), value: scene
            )
        }
        .accessibilityElement(children: .combine)
        .accessibilityLabel("Establishing stream connection")
        .accessibilityValue("\(displayed.verb) \(displayed.word)")
    }

    // MARK: - Handoff aperture (`.sl-aperture`)

    private var aperture: some View {
        let (scale, opacity, duration): (CGFloat, Double, Double)
        switch apertureStep {
        case .hidden: (scale, opacity, duration) = (0, 0, 0)
        case .blooming: (scale, opacity, duration) = (2, 1, LoaderTiming.apertureBloomSeconds)
        case .whiteout: (scale, opacity, duration) = (180, 1, LoaderTiming.apertureWhiteoutSeconds)
        case .gone: (scale, opacity, duration) = (230, 0, LoaderTiming.apertureFadeSeconds)
        }
        return Circle()
            .fill(Color.white)
            .frame(width: 10, height: 10)
            .shadow(color: QuasarTheme.Accent.text, radius: 30)
            .shadow(color: QuasarTheme.Accent.base, radius: 100)
            .scaleEffect(scale)
            .opacity(opacity)
            .allowsHitTesting(false)
            .accessibilityHidden(true)
            .animation(reduceMotion ? nil : .easeInOut(duration: duration), value: apertureStep)
    }

    private func beginApertureBloom() {
        guard !reduceMotion else { return }
        apertureStep = .blooming
        let toWhiteout = DispatchWorkItem { apertureStep = .whiteout }
        let toGone = DispatchWorkItem { apertureStep = .gone }
        DispatchQueue.main.asyncAfter(deadline: .now() + LoaderTiming.apertureBloomSeconds, execute: toWhiteout)
        DispatchQueue.main.asyncAfter(
            deadline: .now() + LoaderTiming.apertureBloomSeconds + LoaderTiming.apertureWhiteoutSeconds,
            execute: toGone
        )
    }

    // MARK: - Stage-word swap (`.sl-stage`/`STAGE_SWAP_MS`)

    private func scheduleSwap(to newValue: LoaderPhase.Derived) {
        guard newValue.word != displayed.word || newValue.verb != displayed.verb else {
            displayed = newValue // statuses can still change even when the headline word does not
            return
        }
        swapWorkItem?.cancel()
        if reduceMotion {
            displayed = newValue
            return
        }
        changing = true
        let work = DispatchWorkItem {
            displayed = newValue
            changing = false
        }
        swapWorkItem = work
        DispatchQueue.main.asyncAfter(deadline: .now() + LoaderTiming.stageSwapSeconds, execute: work)
    }
}

extension SessionLoaderView where Extra == EmptyView {
    init(stage: LaunchLadderStage?, scene: LoaderScene, isPlaying: Bool, isCaptured: Bool, reduceMotion: Bool) {
        self.init(
            stage: stage, scene: scene, isPlaying: isPlaying, isCaptured: isCaptured,
            reduceMotion: reduceMotion, extra: { EmptyView() }
        )
    }
}
