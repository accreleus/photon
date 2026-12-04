import AppKit
import Foundation
import QuartzCore
import QuasarCore
import QuasarPlayerKit

/// What the play screen still owns of media after the policy took the engine (SH-03).
///
/// The `FfiPlayer` owns the whole pipeline — signaling, decode, present, recovery — so there is no
/// session object here to start or stop. Three things remain, and all three are platform facilities
/// the policy cannot reach into:
///
/// * the `CAMetalLayer` it renders into, handed over as an opaque pointer;
/// * the display link that paces presentation to the panel;
/// * the OS event streams (keyboard/mouse/gamepad), forwarded to the policy's lock-free input sink.
///
/// Everything it forwards goes through `FfiPlayer`'s non-dispatch paths, so none of it can queue
/// behind an in-flight control-plane call.
@MainActor
final class MediaSessionController: ObservableObject {
    /// True while input capture (pointer-lock-equivalent) is active. Bound to
    /// `InputCapture.onCaptureChange` so SwiftUI re-renders when Esc releases capture.
    @Published private(set) var captured = false

    /// Mirrors `SessionShelf`'s expanded state, so `PlayView`'s stage click can tell "dismiss the
    /// open shelf" from "recapture" (P06-040).
    @Published var isShelfExpanded = false
    /// Bumped by a stage click while the shelf is open; `SessionShelf` collapses on each change.
    @Published private(set) var shelfDismissRequest = 0

    /// Ask the open shelf to collapse. Does not touch capture.
    func requestShelfDismiss() {
        shelfDismissRequest &+= 1
    }

    /// Input capture forwarding NSEvents → FfiInputEvent → the policy's input sink.
    let inputCapture = InputCapture()
    /// Gamepad capture forwarding `GCController` state → `FfiInputEvent.gamepad`. Attached with
    /// the play screen, independent of `inputCapture.isCaptured` — see `GamepadCapture`'s docs.
    let gamepadCapture = GamepadCapture()

    /// Display-synced present pacing. One `presentTick()` per vsync once the surface view is in a
    /// window, so ProMotion locks to the stream fps instead of hunting.
    private let pacer = DisplayLinkPacer()
    /// Set only after the display link delivers its first real tick. Arming a link is not proof it
    /// is firing (for example while a view is not yet visible), and enabling pacing earlier would
    /// strand decoded frames behind a clock that never advances.
    private var pacingActive = false
    /// The Metal surface view, captured at `makeNSView` time. Weak: the view hierarchy owns it.
    private weak var surfaceView: NSView?
    private var runtime: PlayerRuntime?
    private var player: FfiPlayer? { runtime?.player }
    /// The layer, held until there is a runtime to give it to.
    ///
    /// `MetalLayerView` reports its layer from `viewDidMoveToWindow`, which SwiftUI can run either
    /// side of the play screen's `onAppear`. Whichever arrives second performs the attach, so the
    /// stream cannot come up against a surface the policy was never told about.
    private var pendingLayer: CAMetalLayer?
    /// The server-resolved stream rate for the session being presented. The pacer pins the display
    /// link to it; `nil` falls back to 60.
    var expectedStreamFps: Int?
    /// The layer last handed to the policy, so a fullscreen toggle / display change can
    /// reconfigure against it without the caller needing to keep its own reference (NCR-13).
    private weak var currentLayer: CAMetalLayer?
    /// Bumped on every *applied* reconfigure within the current attach's lifetime and reset to 0
    /// on each fresh `attach(layer:)` (review #117 item 4: "unify the shell's counter with the
    /// attach generation") -- attach is generation 0, and every reconfigure after it counts up
    /// from there. Currently informational only: the engine logs it (see
    /// `media_gstreamer/apple.rs`'s `WorkerStep::Reconfigure` handling) but does not yet compare
    /// it against a stored "current" generation to reject a stale rebind, because the single-
    /// consumer, per-session `command_tx` channel it travels over cannot itself deliver
    /// reconfigures out of order, and a session teardown drops that channel outright rather than
    /// leaving stale messages in flight for a *new* session to receive. If that channel's
    /// ordering guarantee ever changes, this field's value should also become the thing compared.
    private var surfaceGeneration: UInt64 = 0
    /// The (width, height, contentsScale) last actually sent to the engine, so a burst of
    /// `layout()` calls during a resize/fullscreen animation -- one per frame -- reconfigures only
    /// when the surface truly changed shape, instead of taking the media mutex and pushing a
    /// command on every single frame (review #117 item 3).
    private var lastAppliedSurface: (width: UInt32, height: UInt32, scale: CGFloat)?

    /// Point the capture paths at the policy. Called when the play screen appears.
    func bind(to runtime: PlayerRuntime) {
        let player = runtime.player
        self.runtime = runtime
        // P06-040: the core owns the capture lifecycle and the forwarding gate
        // (`InputSink::send`), and sends the held-input release itself on every capture loss.
        // `inputCapture` reports events here and renders the outcome; it is lock-free on the Rust
        // side, like `sendInput`, so a click never waits on a control-plane call.
        inputCapture.reportCapture = { [weak player] event in
            player?.inputCapture(event: event)
        }
        inputCapture.onCaptureChange = { [weak self] on in
            Task { @MainActor [weak self] in self?.captured = on }
        }
        inputCapture.onHeldInputReleased = { [weak self] in
            // The core already released keys, buttons and pads (POL-13). The shell only forgets
            // its own de-duplication state.
            self?.gamepadCapture.forgetPendingState()
        }
        // `sendInput` is the lock-free sink: it shares the engine handle with the policy but not
        // its lock, so a 1000 Hz mouse never queues behind an in-flight launch (P92-1).
        inputCapture.send = { [weak player] event in
            try? player?.sendInput(event: event)
        }
        gamepadCapture.send = { [weak player] event in
            try? player?.sendInput(event: event)
        }
        gamepadCapture.attach()
        // Gamepad forwarding policy (CONNECT-SPEC step 9): keep forwarding only while Photon is
        // frontmost AND the session view is visible -- unlike keyboard/mouse, it does not follow
        // `InputCapture.isCaptured` at all (`GamepadCapture`'s own doc comment). "Session view
        // visible" is this object's `bind()`...`release()` lifetime (`PlayView.onAppear`/
        // `onDisappear`), already what scopes `gamepadCapture.attach()`/`detach()`; "frontmost" is
        // not, so it needs its own observer -- without one, a controller left resting near a
        // stick deadzone kept driving the game after Cmd-Tabbing away, exactly the leak this
        // capture-release fix closes for keyboard/mouse.
        gamepadCapture.isForwardingActive = NSApp.isActive
        startObservingAppActivation()
        if let pending = pendingLayer {
            pendingLayer = nil
            attach(layer: pending)
        }
    }

    private var appActivationObserver: NSObjectProtocol?
    private var appDeactivationObserver: NSObjectProtocol?

    private func startObservingAppActivation() {
        appActivationObserver = NotificationCenter.default.addObserver(
            forName: NSApplication.didBecomeActiveNotification, object: NSApp, queue: .main
        ) { [weak self] _ in self?.gamepadCapture.isForwardingActive = true }
        appDeactivationObserver = NotificationCenter.default.addObserver(
            forName: NSApplication.didResignActiveNotification, object: NSApp, queue: .main
        ) { [weak self] _ in self?.gamepadCapture.isForwardingActive = false }
    }

    private func stopObservingAppActivation() {
        if let o = appActivationObserver { NotificationCenter.default.removeObserver(o) }
        if let o = appDeactivationObserver { NotificationCenter.default.removeObserver(o) }
        appActivationObserver = nil
        appDeactivationObserver = nil
    }

    /// Remember the Metal surface view so pacing can bind to it once it is in a window.
    func bindSurface(_ view: NSView) {
        surfaceView = view
    }

    /// Hand the Swift-owned `CAMetalLayer` to the policy as an opaque pointer. The policy passes
    /// it straight to the engine and never reads it.
    func attach(layer: CAMetalLayer) {
        guard let runtime else {
            // The surface arrived before the play screen bound the policy; `bind` replays it.
            pendingLayer = layer
            return
        }
        let scale = layer.contentsScale
        let width = UInt32(max(1, (layer.bounds.width * scale).rounded()))
        let height = UInt32(max(1, (layer.bounds.height * scale).rounded()))
        let pointer = UInt64(UInt(bitPattern: Unmanaged.passUnretained(layer).toOpaque()))
        currentLayer = layer
        surfaceGeneration = 0
        lastAppliedSurface = (width, height, scale)
        runtime.attachMetalLayer(pointer: pointer, widthPx: width, heightPx: height)
        startPacingIfEnabled()
    }

    /// Tell the engine the surface changed shape or identity, without re-attaching (NCR-13): a
    /// fullscreen toggle or a display/backing-scale change. Deliberately calls `FfiPlayer`
    /// directly rather than going through `PlayerRuntime`'s dispatch queue — `dispatch` can be
    /// mid-flight on a slow control-plane call, and this must never queue behind it (same
    /// lock-free discipline as `sendInput`/`presentTick` above).
    func reconfigureSurface(layer: CAMetalLayer) {
        currentLayer = layer
        applyReconfigure(to: layer)
    }

    /// Reconfigure against whatever layer is already attached — for a signal (fullscreen
    /// enter/exit notification) that doesn't carry a fresh `CAMetalLayer` of its own. A no-op
    /// before the first attach.
    func reconfigureCurrentSurface() {
        guard let layer = currentLayer else { return }
        applyReconfigure(to: layer)
    }

    private func applyReconfigure(to layer: CAMetalLayer) {
        guard let player else { return }
        let scale = layer.contentsScale
        let width = UInt32(max(1, (layer.bounds.width * scale).rounded()))
        let height = UInt32(max(1, (layer.bounds.height * scale).rounded()))
        // `layout()` fires once per frame for the whole resize/fullscreen animation, not once at
        // its end -- without this guard every one of those frames would take the media mutex and
        // push a command for a surface that, most of the time, hasn't actually changed since the
        // last one that did (review #117 item 3).
        guard lastAppliedSurface.map({ $0 != (width, height, scale) }) ?? true else { return }
        lastAppliedSurface = (width, height, scale)
        surfaceGeneration += 1
        player.reconfigureSurface(widthPx: width, heightPx: height, generation: surfaceGeneration)
    }

    /// Bring up display-synced present pacing once the surface is mounted, unless disabled via
    /// `QUASAR_PRESENT_PACING=off` or the display link is unavailable (pre-macOS-14) — in which
    /// case the engine keeps free-running.
    private func startPacingIfEnabled() {
        let environment = ProcessInfo.processInfo.environment
        guard environment["QUASAR_PRESENT_PACING"] != "off" else {
            NSLog("media: present pacing disabled (QUASAR_PRESENT_PACING=off); free-running")
            return
        }
        guard let view = surfaceView else {
            NSLog("media: no surface view for pacing; free-running")
            return
        }
        // Pin to the stream rate: env override (A/B rig) > the server-resolved rate from the
        // session > 60 as the last-resort assumption. A 120fps stream must tick at 120 or half
        // its frames drop.
        let fps = environment["QUASAR_PRESENT_FPS"].flatMap(Float.init)
            ?? expectedStreamFps.map(Float.init)
            ?? 60
        let armed = pacer.start(on: view, fps: fps) { [weak self] in
            guard let self, let player = self.player else { return }
            if !self.pacingActive {
                try? player.setPresentPacing(enabled: true)
                self.pacingActive = true
                NSLog("media: display-synced present pacing active at \(fps) fps")
            }
            try? player.presentTick()
        }
        NSLog(
            armed
                ? "media: display-synced present pacing armed at \(fps) fps"
                : "media: CADisplayLink unavailable (pre-macOS-14); present free-running"
        )
    }

    /// Leave the play screen: stop the display link, detach the OS event streams, and let go of
    /// the player. Tearing the *session* down is `AppState.endSession()` — policy owns that.
    func release() {
        pacer.stop()
        if pacingActive, let player {
            try? player.setPresentPacing(enabled: false)
        }
        pacingActive = false
        // Detach input first: `suspend()` reports focus loss while the data channel is still
        // alive, so the core's held-input release goes out before the teardown can strand a held
        // key on the host, and the core's capture gate closes with it.
        inputCapture.detach()
        gamepadCapture.detach()
        stopObservingAppActivation()
        runtime = nil
        pendingLayer = nil
        surfaceView = nil
        currentLayer = nil
        lastAppliedSurface = nil
    }

    #if DEBUG || PHOTON_DEV_TOOLS
    /// `HudPreview`-only hook: sets `captured` directly. Real capture requires an actual
    /// pointer-lock-equivalent grab through `InputCapture`'s NSEvent monitors, which the preview
    /// harness has no window-server pointer to drive — this lets `--capture on` still exercise
    /// the shelf's captured-state rendering (see `SessionShelf`'s capture toggle button).
    func setCapturedForPreview(_ value: Bool) {
        captured = value
    }
    #endif
}
